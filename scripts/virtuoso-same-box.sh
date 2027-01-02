#!/usr/bin/env bash
# sq-vw3ax.12.1 — dedicated same-box Virtuoso OSS bulk-load->serve->query->teardown
# recipe.
#
# WHY THIS SCRIPT EXISTS
#   Virtuoso OSS (competitors.json id `virtuoso`, kind `http-sparql`) is a Tier-1 mainstream
#   SPARQL store — the store behind the public DBpedia endpoint — and a widely-cited baseline.
#   Like QLever + Fuseki it is a long-lived SERVER, not a file-in/answer-out CLI: to benchmark
#   it you must (1) start the Virtuoso container, (2) BULK-LOAD the corpus via the isql bulk
#   loader (ld_dir + rdf_loader_run), (3) query the /sparql HTTP endpoint via the SHARED
#   scripts/bench-adapters/http_sparql_adapter.py (the same POST->SPARQL-JSON->count unit the
#   QLever + Fuseki paths use), then (4) STOP the server and delete scratch.
#
#   Virtuoso OSS has no pure-Java/tarball drop-in the way Fuseki does, so this recipe is
#   Docker-only (openlink/virtuoso-opensource-7). It fails fast with a clear message if no
#   Docker daemon is reachable, and the caller keeps the dashboard cell honest-n/a.
#
# USAGE
#   scripts/virtuoso-same-box.sh <corpus-file> <ttl|nt> <queries-dir> <iters> <out-tsv>
#     <corpus-file>  dataset (Turtle .ttl or N-Triples .nt)
#     <format>       ttl | nt  (only the file extension matters to Virtuoso's loader)
#     <queries-dir>  dir of *.rq SPARQL queries (e.g. bench/sp2b/queries)
#     <iters>        min-of-K per query
#     <out-tsv>      where to write the result TSV (<name>\t<rows>\t<best_us>)
#
#   Exit status: 0 if the corpus loaded, the endpoint became ready, and >=1 query produced a
#   non-ERROR row; non-zero otherwise. A non-zero exit means "virtuoso skipped/failed".
#
# TUNABLES (env; all have safe defaults):
#   VIRTUOSO_IMAGE        Docker image                 (default docker.io/openlink/virtuoso-opensource-7:latest)
#   VIRTUOSO_HTTP_PORT    SPARQL HTTP port             (default 8890)
#   VIRTUOSO_ISQL_PORT    host isql port               (default 1111)
#   VIRTUOSO_PASSWORD     dba password                 (default dba)
#   VIRTUOSO_GRAPH        target named graph IRI       (default http://sparq.bench/graph)
#   VIRTUOSO_PULL_TIMEOUT image-pull hard cap, s       (default 600)
#   VIRTUOSO_READY_TIMEOUT server-readiness cap, s     (default 180)
#   VIRTUOSO_LOAD_TIMEOUT bulk-load hard cap, s        (default 900)
#   VIRTUOSO_QUERY_TIMEOUT per-HTTP-query cap, s       (default 60)
#   VIRTUOSO_MIN_FREE_GB  abort load if free disk <    (default 10)
#   VIRTUOSO_NAME         container name               (default virtuoso-srv-$$)
#   SAME_BOX_MEMORY_MAX   Docker memory limit, no swap (default unset)
#
# OUTPUT TSV FORMAT (matches the harness's <name>\t<rows>\t<best_us>, like sparq/oxigraph):
#   q01<TAB>1<TAB>4567.8          — rows + best wall micros over <iters> runs
#   q07<TAB>ERROR<TAB>virtuoso    — query failed (server error / timeout)
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/lib/same-box.sh
source "$SCRIPT_DIR/lib/same-box.sh"
sb_init virtuoso
sb_http_inputs 1 "$@"

VIRTUOSO_IMAGE="${VIRTUOSO_IMAGE:-docker.io/openlink/virtuoso-opensource-7:latest}"
VIRTUOSO_HTTP_PORT="${VIRTUOSO_HTTP_PORT:-8890}"
VIRTUOSO_ISQL_PORT="${VIRTUOSO_ISQL_PORT:-1111}"
VIRTUOSO_PASSWORD="${VIRTUOSO_PASSWORD:-dba}"
VIRTUOSO_GRAPH="${VIRTUOSO_GRAPH:-http://sparq.bench/graph}"
VIRTUOSO_PULL_TIMEOUT="${VIRTUOSO_PULL_TIMEOUT:-600}"
VIRTUOSO_READY_TIMEOUT="${VIRTUOSO_READY_TIMEOUT:-180}"
VIRTUOSO_LOAD_TIMEOUT="${VIRTUOSO_LOAD_TIMEOUT:-900}"
VIRTUOSO_QUERY_TIMEOUT="${VIRTUOSO_QUERY_TIMEOUT:-60}"
VIRTUOSO_MIN_FREE_GB="${VIRTUOSO_MIN_FREE_GB:-10}"
VIRTUOSO_NAME="${VIRTUOSO_NAME:-virtuoso-srv-$$}"

# daemon PREFLIGHT — fail fast with a CLEAR message (not a confusing pull-then-run
# cascade) when Docker is absent or the daemon is not reachable. This is the same preflight
# the QLever recipe gained; a bench box without a live daemon keeps virtuoso honest-n/a.
have docker || die "docker not installed (Virtuoso OSS is Docker-only here) — install Docker + start the daemon"
sb_docker_up || die "Docker daemon not reachable (start it: 'sudo systemctl start docker') — refusing to run"

sb_scratch virtuoso "$VIRTUOSO_MIN_FREE_GB"
CORPUS_DIR="$(cd "$(dirname "$CORPUS")" && pwd)"
CORPUS_FILE="$(basename "$CORPUS")"
ENDPOINT="http://localhost:${VIRTUOSO_HTTP_PORT}/sparql"

# ---- 0. pull the image (bounded) -------------------------------------------------------
if [ "${SAME_BOX_PREPULLED:-0}" != 1 ]; then
  log "pulling $VIRTUOSO_IMAGE (<= ${VIRTUOSO_PULL_TIMEOUT}s)"
  sb_timed "$VIRTUOSO_PULL_TIMEOUT" docker pull -q "$VIRTUOSO_IMAGE" >/dev/null \
    || log "pull failed/slow — continuing with any locally cached image"
fi

# ---- 1. START the server (mount the corpus dir read-only under /data) ------------------
# DirsAllowed must include /data for the isql bulk loader (ld_dir) to read the corpus.
log "starting Virtuoso container '$VIRTUOSO_NAME' (HTTP :$VIRTUOSO_HTTP_PORT, isql :$VIRTUOSO_ISQL_PORT)"
server_options=()
if [ -n "${SAME_BOX_MEMORY_MAX:-}" ]; then
  server_options+=("--memory=$SAME_BOX_MEMORY_MAX" "--memory-swap=$SAME_BOX_MEMORY_MAX")
fi
if [ -n "${VIRTUOSO_SERVER_TIMEOUT:-}" ]; then
  server_options+=(-e "VIRT_SPARQL_MaxQueryExecutionTime=$VIRTUOSO_SERVER_TIMEOUT"
                   -e VIRT_SPARQL_ResultSetMaxRows=0 -e VIRT_SPARQL_HTTPAnytimeStatus=206)
fi
sb_detach "$VIRTUOSO_PULL_TIMEOUT" rm --name "$VIRTUOSO_NAME" "${server_options[@]}" \
  -p "${VIRTUOSO_HTTP_PORT}:8890" -p "${VIRTUOSO_ISQL_PORT}:1111" \
  -e "DBA_PASSWORD=$VIRTUOSO_PASSWORD" \
  -e "VIRT_Parameters_DirsAllowed=., /data, /opt/virtuoso-opensource/vad, /database" \
  -v "$CORPUS_DIR":/data:ro "$VIRTUOSO_IMAGE" \
  || die "failed to start Virtuoso container"

# ---- 2. bounded readiness poll (isql answers once the server is up) --------------------
# Inside the container isql always listens on 1111; VIRTUOSO_ISQL_PORT is only the host-side mapping (#3361).
ISQL=(docker exec "$SB_CID" isql 1111 dba "$VIRTUOSO_PASSWORD")
sb_wait_ready "$VIRTUOSO_READY_TIMEOUT" 3 sb_container_alive "$SB_CID" - \
  sb_timed "${ISQL[@]}" exec="SELECT 1;"
log "server ready"

# ---- 3. BULK LOAD via the isql bulk loader (ld_dir + rdf_loader_run) -------------------
# ld_dir registers files matching a glob into the load queue; rdf_loader_run() drains it;
# checkpoint persists. Then verify the graph is non-empty before trusting any query.
log "bulk-load (<= ${VIRTUOSO_LOAD_TIMEOUT}s) $CORPUS_FILE into <$VIRTUOSO_GRAPH>"
LOAD_SQL="ld_dir('/data', '${CORPUS_FILE}', '${VIRTUOSO_GRAPH}'); rdf_loader_run(); checkpoint;"
sb_timed "$VIRTUOSO_LOAD_TIMEOUT" "${ISQL[@]}" exec="$LOAD_SQL" >&2 || {
  rc=$?
  [ "$rc" = 124 ] && die "bulk load hit the ${VIRTUOSO_LOAD_TIMEOUT}s timeout"
  die "bulk load failed (rc=$rc)"
}
sb_client "$ENDPOINT" "$VIRTUOSO_NAME"
# sanity: the graph must have triples (a silent empty load would make every query 0)
sb_timed "$VIRTUOSO_LOAD_TIMEOUT" "${ISQL[@]}" \
  exec="SPARQL SELECT COUNT(*) WHERE { GRAPH <${VIRTUOSO_GRAPH}> { ?s ?p ?o } };" \
  >"$TMP/count" 2>/dev/null || die "bulk load count failed"
# isql appends a row count and elapsed time after the scalar.
NTRIP=$(awk 'NF == 1 && $1 ~ /^[0-9]+$/ {print $1}' "$TMP/count")
log "loaded triples in <$VIRTUOSO_GRAPH>: ${NTRIP:-unknown}"
[[ $NTRIP =~ ^[1-9][0-9]*$ ]] || die "expected a positive triple count in <$VIRTUOSO_GRAPH>"

# A server row cap can truncate large results. Cross-check the reported counts
# against sparq before using any timings.
sb_http_queries virtuoso "$VIRTUOSO_QUERY_TIMEOUT"
