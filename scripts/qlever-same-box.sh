#!/usr/bin/env bash
# sq-52fo — dedicated same-box QLever index->server->query->teardown recipe.
#
# WHY THIS SCRIPT EXISTS
#   QLever is NOT a simple file-in/answer-out CLI like Oxigraph or EYE. To benchmark a
#   QLever query you must (1) build an on-disk INDEX over the dataset with qlever-index (the
#   modern binary; was IndexBuilderMain), then (2) start a long-lived qlever-server (was
#   ServerMain) HTTP server on a port, then (3) query it over HTTP, then (4) STOP the server
#   and delete the index. The old same-box gather inlined a
#   fragile version of this in gather-ec2-sparql.sh's user-data heredoc with NO server
#   teardown and weak bounds, so a failed/slow index build or a server that never became
#   ready left the gather hanging and could leak a running container.
#
# USAGE
#   scripts/qlever-same-box.sh <corpus-file> <format> <queries-dir> <iters> <out-tsv>
#     <corpus-file>  path to the dataset (Turtle .ttl or N-Triples .nt)
#     <format>       ttl | nt   (QLever -F file-format for IndexBuilderMain)
#     <queries-dir>  dir of *.rq SPARQL queries (e.g. bench/sp2b/queries)
#     <iters>        min-of-K per query
#     <out-tsv>      where to write the result TSV (<name>\t<rows>\t<best_us>)
#
#   Exit status: 0 if the index built, the server became ready, and at least one query
#   produced a non-ERROR row; non-zero otherwise. The caller treats a non-zero exit as
#   "qlever skipped/failed" and keeps the dashboard cell honest-n/a — it NEVER hangs the
#   gather, because every step here is timeout-bounded.
#
# TUNABLES (env; all have safe defaults):
#   QLEVER_IMAGE        Docker image                 (default docker.io/adfreiburg/qlever:latest)
#   QLEVER_PORT         server port                  (default 7001)
#   QLEVER_INDEX_TIMEOUT  index-build hard cap, s    (default 1200 = 20 min)
#   QLEVER_PULL_TIMEOUT   image-pull hard cap, s     (default 600  = 10 min)
#   QLEVER_READY_TIMEOUT  server-readiness cap, s    (default 120  = 2 min)
#   QLEVER_QUERY_TIMEOUT  per-HTTP-query cap, s      (default 60)
#   QLEVER_JOBS         ServerMain worker threads    (default 4)
#   QLEVER_MIN_FREE_GB  abort index if free disk <   (default 10)
#   QLEVER_NAME         container name               (default qlever-srv-$$)
#   SAME_BOX_MEMORY_MAX Docker memory limit for index and server, no swap (default unset)
#
# OUTPUT TSV FORMAT (matches the harness's <name>\t<rows>\t<best_us>):
#   q01<TAB>123<TAB>4567.8        — rows + best wall micros over <iters> runs
#   q07<TAB>ERROR<TAB>qlever      — query failed (server error / timeout)
# The caller (gather-ec2-sparql.sh) JSON-encodes this file into the same-box envelope's
# "qlever_tsv" field and sets qlever_status from this script's exit code.
#
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/lib/same-box.sh
source "$SCRIPT_DIR/lib/same-box.sh"
sb_init qlever
sb_http_inputs 1 "$@"

QLEVER_IMAGE="${QLEVER_IMAGE:-docker.io/adfreiburg/qlever:latest}"
QLEVER_PORT="${QLEVER_PORT:-7001}"
QLEVER_INDEX_TIMEOUT="${QLEVER_INDEX_TIMEOUT:-1200}"
QLEVER_PULL_TIMEOUT="${QLEVER_PULL_TIMEOUT:-600}"
QLEVER_READY_TIMEOUT="${QLEVER_READY_TIMEOUT:-120}"
QLEVER_QUERY_TIMEOUT="${QLEVER_QUERY_TIMEOUT:-60}"
QLEVER_JOBS="${QLEVER_JOBS:-4}"
QLEVER_MIN_FREE_GB="${QLEVER_MIN_FREE_GB:-10}"
QLEVER_NAME="${QLEVER_NAME:-qlever-srv-$$}"

have docker || die "docker not installed (required for the QLever image)"
# sq-vw3ax.12.1 — DAEMON PREFLIGHT (fixes the Wave-0 fast-fail). Wave 0 apt-installed
# docker.io but the daemon never came up (`systemctl start docker` swallowed by `|| true`), so
# `have docker` PASSED, the bounded `docker pull` printed "pull failed/slow — continuing", and the
# first `docker run` (index build) failed ~instantly with "Cannot connect to the Docker daemon" —
# an opaque ~9s cascade recorded only as qlever_status:"failed". Probe the daemon ONCE, up front,
# and die with an ACTIONABLE message instead. (gather-ec2-sparql.sh now also does
# `systemctl enable --now docker` + a socket wait before invoking this recipe.)
sb_docker_up || die "Docker daemon not reachable (start it: 'sudo systemctl enable --now docker' and wait for the socket) — refusing to run; this is the Wave-0 fast-fail (binary present, daemon down)"

sb_scratch qlever-idx "$QLEVER_MIN_FREE_GB"
INDEX_DIR="$TMP"
INDEX_BASE="$INDEX_DIR/idx"

# ---- 0. pull the image (bounded) -------------------------------------------------------
if [ "${SAME_BOX_PREPULLED:-0}" != 1 ]; then
  log "pulling $QLEVER_IMAGE (<= ${QLEVER_PULL_TIMEOUT}s)"
  sb_timed "$QLEVER_PULL_TIMEOUT" docker pull -q "$QLEVER_IMAGE" \
    || log "pull failed/slow — continuing with any locally cached image"
fi

# Resolve a host path the container can bind-mount. Both the corpus and the index dir are
# mounted read-only/read-write respectively under /data.
CORPUS_DIR="$(cd "$(dirname "$CORPUS")" && pwd)"
CORPUS_FILE="$(basename "$CORPUS")"

# ---- 1. INDEX BUILD (bounded) ----------------------------------------------------------
# sq-vw3ax.12.1 — REWRITTEN for the modern QLever image (>= 0.5.x; tested against
# 0.5.48). TWO recipe bugs are fixed here (the real breakage under the Wave-0 daemon symptom):
#   (a) BINARY RENAME: `IndexBuilderMain` -> `qlever-index`, `ServerMain` -> `qlever-server`.
#       The old names are gone, so the old `docker run ... IndexBuilderMain` failed outright.
#   (b) SETTINGS-JSON QUOTING: the old `bash -lc "IndexBuilderMain ... -s '$SETTINGS' < file"`
#       embedded a JSON blob CONTAINING double-quotes inside a double-quoted `-lc` string, so
#       the shell aborted with `unexpected EOF while looking for matching "` (rc=2) before the
#       build even started. The settings file is OPTIONAL; we drop it and pass the corpus as a
#       plain FILE (`-f`) instead of stdin, which removes the `bash -lc "... < file"` wrapper
#       (and its quoting hazard) entirely.
# We also BYPASS the image ENTRYPOINT (`--entrypoint qlever-index`) — that entrypoint remaps
# UID/GID and demands the `-c "..."` form — and run as root (`-u 0:0`) so writes to the mounted
# index dir Just Work regardless of the host uid. The binaries live in /qlever (already on PATH).
#   qlever-index -i <base> -F <fmt> -f <file>   (writes <base>.index.* files)
log "building index (<= ${QLEVER_INDEX_TIMEOUT}s) from $CORPUS_FILE [$FORMAT]"
memory_args=()
if [ -n "${SAME_BOX_MEMORY_MAX:-}" ]; then
  memory_args+=("--memory=$SAME_BOX_MEMORY_MAX" "--memory-swap=$SAME_BOX_MEMORY_MAX")
fi
index_args=("${memory_args[@]}")
if [ -n "${QLEVER_INDEX_NAME:-}" ]; then
  index_args+=(--name "$QLEVER_INDEX_NAME" --cidfile "$TMP/index.cid")
  sb_defer _sb_stop_container "$TMP/index.cid" rm -f
fi
if sb_timed "$QLEVER_INDEX_TIMEOUT" docker run --rm "${index_args[@]}" -u 0:0 --entrypoint qlever-index \
      -v "$CORPUS_DIR":/in:ro -v "$INDEX_DIR":/data \
      "$QLEVER_IMAGE" \
      -i /data/idx -F "$FORMAT" -f "/in/$CORPUS_FILE" \
      >&2; then
  log "index build OK"
else
  rc=$?
  [ "$rc" = 124 ] && die "index build hit the ${QLEVER_INDEX_TIMEOUT}s timeout — aborting (no hang)"
  die "index build failed (rc=$rc)"
fi
# Modern QLever writes permutation files as <base>.index.<perm>; keep the legacy .meta probe too.
[ -e "${INDEX_BASE}.index.pos" ] || [ -e "${INDEX_BASE}.meta" ] || ls "$INDEX_DIR" >&2 || true

# ---- 2. START SERVER + bounded readiness poll ------------------------------------------
# qlever-server (was ServerMain) serves the built index over HTTP:
#   -i <base>   the index base built above
#   -p <port>   listen port
#   -j <n>      simultaneous queries
# Bypass the entrypoint + run as root (same reasons as the index build). Run detached (-d)
# with a fixed --name and publish the port.
log "starting qlever-server on :$QLEVER_PORT (container '$QLEVER_NAME')"
server_args=()
if [ -n "${QLEVER_SERVER_TIMEOUT:-}" ]; then
  server_args+=(--default-query-timeout "${QLEVER_SERVER_TIMEOUT}s")
fi
sb_detach "$QLEVER_PULL_TIMEOUT" rm --name "$QLEVER_NAME" "${memory_args[@]}" -u 0:0 --entrypoint qlever-server \
  -p "${QLEVER_PORT}:${QLEVER_PORT}" \
  -v "$INDEX_DIR":/data "$QLEVER_IMAGE" \
  -i /data/idx -p "$QLEVER_PORT" -j "$QLEVER_JOBS" "${server_args[@]}" \
  || die "failed to start qlever-server container"

ENDPOINT="http://localhost:${QLEVER_PORT}"
sb_client "http://127.0.0.1:${QLEVER_PORT}/" "$QLEVER_NAME"
sb_wait_ready "$QLEVER_READY_TIMEOUT" 2 sb_container_alive "$SB_CID" - sb_sparql_probe "$ENDPOINT"
log "server ready"

# Ordinary QLever rows use one decimal place. Profile rows use integers.
sb_http_queries qlever "$QLEVER_QUERY_TIMEOUT" decimal
