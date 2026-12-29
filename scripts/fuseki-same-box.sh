#!/usr/bin/env bash
# sq-vw3ax.12.1 — dedicated same-box Apache Jena Fuseki load->serve->query->teardown
# recipe.
#
# WHY THIS SCRIPT EXISTS
#   Fuseki (competitors.json id `fuseki`, kind `http-sparql`) is the Tier-1 SPARQL-1.1
#   reference SERVER + a correctness oracle. Like QLever it is NOT a file-in/answer-out CLI:
#   to benchmark it you must (1) BULK-LOAD the corpus into a TDB2 store (tdb2.tdbloader),
#   then (2) start a long-lived fuseki-server HTTP endpoint, then (3) query it over HTTP via
#   the SHARED scripts/bench-adapters/http_sparql_adapter.py (the same POST->SPARQL-JSON->count
#   unit the QLever + Virtuoso paths use), then (4) STOP the server and delete the store.
#
# TWO BACKENDS (same Apache-2.0 bits -> identical results; pick per box):
#   * jena  : the apache-jena / apache-jena-fuseki tarballs (pure Java, NO Docker/root).
#             Set FUSEKI_SERVER=<.../fuseki-server> and TDBLOADER=<.../tdb2.tdbloader>
#             (or put them on PATH), or let the recipe AUTO-FETCH the sha512-PINNED
#             Apache tarballs (FUSEKI_FETCH=1, the default when java is present) into
#             FUSEKI_CACHE_DIR. This is Fuseki's INTENDED bulk path (offline
#             tdb2.tdbloader, then serve) and the exact competitors.json run_recipe.
#   * docker: a community Fuseki image (default stain/jena-fuseki). CAUTION — root-caused
#             sq-7d3dj.34: that image (a) ships NO tdb2.tdbloader at all (only
#             TDB1 tdbloader/tdbloader2, not on PATH), and (b) its /docker-entrypoint.sh
#             does `exec "$@" &` then polls http://localhost:3030 in an UNBOUNDED loop —
#             so a one-shot loader command never exits and the container hangs forever.
#             That produced the deterministic 1800 s "fuseki load timeout" FAILED rows in
#             the 2026-07-07 canonical matrix. The docker backend now (1) PREFLIGHTS that
#             the image actually contains tdb2.tdbloader (bounded, fails FAST with this
#             root cause) and (2) bypasses the entrypoint with --entrypoint for both the
#             loader and the server.
#   Default: `jena` when java (or an auto-fetch) is available — the intended bulk path;
#   else `docker` when a daemon is reachable. Override with FUSEKI_BACKEND=jena|docker.
#
# USAGE
#   scripts/fuseki-same-box.sh <corpus-file> <ttl|nt> <queries-dir> <iters> <out-tsv>
#     <corpus-file>  dataset (Turtle .ttl or N-Triples .nt)
#     <format>       ttl | nt
#     <queries-dir>  dir of *.rq SPARQL queries (e.g. bench/sp2b/queries)
#     <iters>        min-of-K per query
#     <out-tsv>      where to write the result TSV (<name>\t<rows>\t<best_us>)
#
#   Exit status: 0 if the store loaded, the server became ready, and >=1 query produced a
#   non-ERROR row; non-zero otherwise. The caller treats a non-zero exit as "fuseki
#   skipped/failed" and keeps the dashboard cell honest-n/a — it NEVER hangs the gather.
#
# TUNABLES (env; all have safe defaults):
#   FUSEKI_BACKEND        jena | docker                (default: jena if java/fetch, else docker)
#   FUSEKI_SERVER         path to fuseki-server        (jena backend; else PATH/auto-fetch)
#   TDBLOADER             path to tdb2.tdbloader       (jena backend; else PATH/auto-fetch)
#   FUSEKI_FETCH          1 = allow auto-fetch of the pinned Apache tarballs (default 1)
#   FUSEKI_JENA_VERSION   Apache Jena version to fetch (default 6.1.0; pins below match it)
#   FUSEKI_CACHE_DIR      tarball/extract cache        (default /tmp/sparq-jena-cache)
#   FUSEKI_IMAGE          Docker image (docker backend)(default docker.io/stain/jena-fuseki)
#   FUSEKI_PORT           HTTP port                    (default 3030)
#   FUSEKI_DS             dataset path segment         (default ds)
#   FUSEKI_LOAD_TIMEOUT   bulk-load hard cap, s        (default 900)
#   FUSEKI_PULL_TIMEOUT   image-pull hard cap, s       (default 600, docker backend)
#   FUSEKI_READY_TIMEOUT  server-readiness cap, s      (default 120)
#   FUSEKI_QUERY_TIMEOUT  per-HTTP-query cap, s        (default 60)
#   FUSEKI_MIN_FREE_GB    abort load if free disk <    (default 10)
#   FUSEKI_NAME           docker container name        (default fuseki-srv-$$)
#   JAVA_HOME             JDK home for the jena backend (auto-detected from `java` if unset)
#   HTTP_PROFILE          1 = 6-col TTFB/keep-alive/fresh profile rows (default 0)
#
# OUTPUT TSV FORMAT (matches the harness's <name>\t<rows>\t<best_us>, like sparq/oxigraph):
#   q01<TAB>1<TAB>4567.8        — rows + best wall micros over <iters> runs
#   q07<TAB>ERROR<TAB>fuseki    — query failed (server error / timeout)
# With HTTP_PROFILE=1 rows are 6-col:
#   <name>\t<rows>\t<ka_best_us>\t<ka_ttfb_us>\t<fresh_best_us>\t<fresh_ttfb_us>
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/lib/same-box.sh
source "$SCRIPT_DIR/lib/same-box.sh"
sb_init fuseki
sb_http_inputs 1 "$@"

FUSEKI_PORT="${FUSEKI_PORT:-3030}"
FUSEKI_DS="${FUSEKI_DS:-ds}"
FUSEKI_IMAGE="${FUSEKI_IMAGE:-docker.io/stain/jena-fuseki}"
FUSEKI_LOAD_TIMEOUT="${FUSEKI_LOAD_TIMEOUT:-900}"
FUSEKI_PULL_TIMEOUT="${FUSEKI_PULL_TIMEOUT:-600}"
FUSEKI_READY_TIMEOUT="${FUSEKI_READY_TIMEOUT:-120}"
FUSEKI_QUERY_TIMEOUT="${FUSEKI_QUERY_TIMEOUT:-60}"
FUSEKI_MIN_FREE_GB="${FUSEKI_MIN_FREE_GB:-10}"
FUSEKI_NAME="${FUSEKI_NAME:-fuseki-srv-$$}"
FUSEKI_FETCH="${FUSEKI_FETCH:-1}"
FUSEKI_JENA_VERSION="${FUSEKI_JENA_VERSION:-6.1.0}"
FUSEKI_CACHE_DIR="${FUSEKI_CACHE_DIR:-/tmp/sparq-jena-cache}"

# sq-7d3dj.34 — sha512 pins for the auto-fetched Apache tarballs (Jena 6.1.0,
# from downloads.apache.org/jena/binaries/*.sha512, verified 2026-07-07). Overriding
# FUSEKI_JENA_VERSION requires overriding BOTH pins too (the fetch refuses unpinned bits).
FUSEKI_JENA_SHA512="${FUSEKI_JENA_SHA512:-6aa4bb8eeb41c0d05c30f3c91a7eb065bd867af00a6a95fd10f7873b90271c62734b28aebd7ae648d5be6b1e185c9037df90633c471a68b791b19026fd03ea3a}"
FUSEKI_FUSEKI_SHA512="${FUSEKI_FUSEKI_SHA512:-75457f45d14397876a41ed51abe7ae5d2f1e708dfe1315765f858158bc5c6813bc036ec1539ddc4dffd26201f5cc31fadec299ca5c3dc2548b723513ed31d326}"

# ---- auto-fetch the pinned Apache tarballs (jena backend) -------------------------------
# sq-7d3dj.34: makes the INTENDED bulk path (offline tdb2.tdbloader -> serve)
# self-contained on a fresh gather box: download the two official Apache tarballs,
# sha512-verify against the pins above, extract into FUSEKI_CACHE_DIR (idempotent across
# recipe invocations — the canonical gather runs this 4x). Refuses unpinned bits.
fetch_jena() {
  local base="https://downloads.apache.org/jena/binaries"
  local alt="https://archive.apache.org/dist/jena/binaries"
  mkdir -p "$FUSEKI_CACHE_DIR"
  local name sha dir
  for name in "apache-jena-${FUSEKI_JENA_VERSION}" "apache-jena-fuseki-${FUSEKI_JENA_VERSION}"; do
    case "$name" in
      *fuseki*) sha="$FUSEKI_FUSEKI_SHA512" ;;
      *)        sha="$FUSEKI_JENA_SHA512" ;;
    esac
    dir="$FUSEKI_CACHE_DIR/$name"
    if [ -d "$dir" ]; then log "cached: $dir"; continue; fi
    local tgz="$FUSEKI_CACHE_DIR/$name.tar.gz"
    log "fetching $name.tar.gz (sha512-pinned)"
    sb_timed "$FUSEKI_PULL_TIMEOUT" curl -fsSL -o "$tgz" "$base/$name.tar.gz" \
      || sb_timed "$FUSEKI_PULL_TIMEOUT" curl -fsSL -o "$tgz" "$alt/$name.tar.gz" \
      || { rm -f "$tgz"; return 1; }
    local act; act="$(sha512sum "$tgz" | cut -d' ' -f1)"
    if [ "$act" != "$sha" ]; then
      rm -f "$tgz"
      die "sha512 MISMATCH for $name.tar.gz (expected $sha, got $act) — refusing unpinned bits"
    fi
    tar -C "$FUSEKI_CACHE_DIR" -xzf "$tgz" && rm -f "$tgz"
    [ -d "$dir" ] || return 1
  done
  TDBLOADER="$FUSEKI_CACHE_DIR/apache-jena-${FUSEKI_JENA_VERSION}/bin/tdb2.tdbloader"
  FUSEKI_SERVER="$FUSEKI_CACHE_DIR/apache-jena-fuseki-${FUSEKI_JENA_VERSION}/fuseki-server"
  chmod +x "$TDBLOADER" "$FUSEKI_SERVER" 2>/dev/null || true
  export TDBLOADER FUSEKI_SERVER
}

# ---- pick a backend --------------------------------------------------------------------
jena_binaries_present() { have "${TDBLOADER:-tdb2.tdbloader}" && have "${FUSEKI_SERVER:-fuseki-server}"; }
BACKEND="${FUSEKI_BACKEND:-}"
if [ -z "$BACKEND" ]; then
  # Default preference is the INTENDED bulk path: jena when its binaries are already
  # available, or when java + the auto-fetch can provide them; docker is the fallback.
  if jena_binaries_present; then
    BACKEND="jena"
  elif [ "$FUSEKI_FETCH" = "1" ] && have java && have curl; then
    BACKEND="jena"
  elif sb_docker_up; then
    BACKEND="docker"
  else
    BACKEND="jena"   # fails below with the actionable fuseki-server/tdbloader message
  fi
fi
case "$BACKEND" in
  jena|docker) ;;
  *) die "FUSEKI_BACKEND must be 'jena' or 'docker' (got '$BACKEND')" ;;
esac
if [ "$BACKEND" = "jena" ] && ! jena_binaries_present; then
  if [ "$FUSEKI_FETCH" = "1" ] && have java && have curl; then
    fetch_jena || die "auto-fetch of the pinned Apache Jena ${FUSEKI_JENA_VERSION} tarballs failed"
  fi
fi
if [ "${FUSEKI_PREPARE_ONLY:-0}" = 1 ]; then
  jena_binaries_present || die "Jena tools unavailable"
  exit 0
fi
log "backend: $BACKEND (port $FUSEKI_PORT, dataset /$FUSEKI_DS)"

sb_scratch fuseki-db "$FUSEKI_MIN_FREE_GB"
STORE_DIR="$TMP"

CORPUS_DIR="$(cd "$(dirname "$CORPUS")" && pwd)"
CORPUS_FILE="$(basename "$CORPUS")"
ENDPOINT="http://localhost:${FUSEKI_PORT}/${FUSEKI_DS}/query"

# ======================================================================================
# BACKEND: jena tarball (pure Java; the competitors.json run_recipe)
# ======================================================================================
start_jena() {
  local fs="${FUSEKI_SERVER:-fuseki-server}" tl="${TDBLOADER:-tdb2.tdbloader}"
  have "$fs" || die "fuseki-server not found — set FUSEKI_SERVER=<apache-jena-fuseki/fuseki-server> or put it on PATH"
  have "$tl" || die "tdb2.tdbloader not found — set TDBLOADER=<apache-jena/bin/tdb2.tdbloader> or put it on PATH"
  # ensure JAVA_HOME so the jena launcher scripts find a JDK
  if [ -z "${JAVA_HOME:-}" ] && have java; then
    JAVA_HOME="$(dirname "$(dirname "$(readlink -f "$(command -v java)")")")"
    export JAVA_HOME
  fi
  log "bulk-load (<= ${FUSEKI_LOAD_TIMEOUT}s) via $tl --loc $STORE_DIR $CORPUS_FILE [$FORMAT]"
  sb_timed "$FUSEKI_LOAD_TIMEOUT" "$tl" --loc "$STORE_DIR" "$CORPUS" >&2 || {
    local rc=$?
    [ "$rc" = 124 ] && die "tdb2.tdbloader hit the ${FUSEKI_LOAD_TIMEOUT}s timeout"
    die "tdb2.tdbloader failed (rc=$rc)"
  }
  log "starting fuseki-server on :$FUSEKI_PORT over the TDB2 store"
  # FUSEKI_BASE into the scratch dir so fuseki-server does NOT litter the caller's
  # cwd with a `run/` working area (backups/logs/system_files/templates). Without this the repo
  # root gets polluted every run; the scratch dir is removed by the EXIT trap.
  export FUSEKI_BASE="$STORE_DIR/fuseki-base"
  mkdir -p "$FUSEKI_BASE"
  # --tdb2 --loc serves the bulk-loaded store; /$FUSEKI_DS mounts query+data endpoints.
  local server_args=()
  if [ -n "${FUSEKI_SERVER_TIMEOUT_MS:-}" ]; then
    server_args+=("--timeout=$FUSEKI_SERVER_TIMEOUT_MS")
  fi
  "$fs" "${server_args[@]}" --port "$FUSEKI_PORT" --tdb2 --loc "$STORE_DIR" "/$FUSEKI_DS" >>"$STORE_DIR/fuseki.log" 2>&1 &
  SRV_PID=$!
  sb_defer sb_stop_pid "$SRV_PID"
}

# ======================================================================================
# BACKEND: docker (official/community Fuseki image; bundles tdb2.tdbloader)
# ======================================================================================
start_docker() {
  sb_docker_up || die "docker backend selected but the Docker daemon is not reachable (start it, or FUSEKI_BACKEND=jena)"
  log "pulling $FUSEKI_IMAGE (<= ${FUSEKI_PULL_TIMEOUT}s)"
  sb_timed "$FUSEKI_PULL_TIMEOUT" docker pull -q "$FUSEKI_IMAGE" >/dev/null \
    || log "pull failed/slow — continuing with any locally cached image"
  log "preflight: does $FUSEKI_IMAGE contain tdb2.tdbloader?"
  if ! sb_timed 60 docker run --rm --entrypoint sh "$FUSEKI_IMAGE" \
        -c 'command -v tdb2.tdbloader >/dev/null 2>&1 || [ -x /jena/bin/tdb2.tdbloader ] || [ -x /jena-fuseki/bin/tdb2.tdbloader ]' >/dev/null 2>&1; then
    die "image $FUSEKI_IMAGE has NO tdb2.tdbloader (stain/jena-fuseki ships only TDB1 tools; its entrypoint also hangs forever on non-server commands — the 2026-07-07 canonical 1800s 'load timeout'). Use FUSEKI_BACKEND=jena (auto-fetches the pinned Apache tarballs when java is present) or point FUSEKI_IMAGE at an image that ships TDB2 tools."
  fi
  log "bulk-load (<= ${FUSEKI_LOAD_TIMEOUT}s) via tdb2.tdbloader inside $FUSEKI_IMAGE (--entrypoint bypass)"
  sb_timed "$FUSEKI_LOAD_TIMEOUT" docker run --rm --entrypoint sh \
        -v "$CORPUS_DIR":/in:ro -v "$STORE_DIR":/db "$FUSEKI_IMAGE" \
        -c "exec \"\$(command -v tdb2.tdbloader || echo /jena/bin/tdb2.tdbloader)\" --loc /db '/in/$CORPUS_FILE'" >&2 || {
    local rc=$?
    [ "$rc" = 124 ] && die "tdb2.tdbloader (docker) hit the ${FUSEKI_LOAD_TIMEOUT}s timeout"
    die "tdb2.tdbloader (docker) failed (rc=$rc)"
  }
  log "starting fuseki-server container '$FUSEKI_NAME' on :$FUSEKI_PORT (--entrypoint bypass)"
  sb_detach "$FUSEKI_PULL_TIMEOUT" rm --name "$FUSEKI_NAME" -p "${FUSEKI_PORT}:${FUSEKI_PORT}" \
    -v "$STORE_DIR":/db --entrypoint /jena-fuseki/fuseki-server "$FUSEKI_IMAGE" \
    --port "$FUSEKI_PORT" --tdb2 --loc /db "/$FUSEKI_DS" \
    || die "failed to start fuseki-server container"
}

if [ "$BACKEND" = jena ]; then
  start_jena
  sb_client "$ENDPOINT" "$SRV_PID"
  sb_wait_ready "$FUSEKI_READY_TIMEOUT" 2 sb_pid_alive "$SRV_PID" "$STORE_DIR/fuseki.log" sb_sparql_probe "$ENDPOINT"
else
  start_docker
  sb_client "$ENDPOINT" "$SB_CID"
  sb_wait_ready "$FUSEKI_READY_TIMEOUT" 2 sb_container_alive "$SB_CID" - sb_sparql_probe "$ENDPOINT"
fi
log "server ready at $ENDPOINT"
sb_http_queries fuseki "$FUSEKI_QUERY_TIMEOUT"
