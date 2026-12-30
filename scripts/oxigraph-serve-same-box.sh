#!/usr/bin/env bash
# sq-7d3dj.34 — dedicated same-box Oxigraph SERVER load->serve->query->teardown
# recipe: the prebuilt, sha256-pinned Oxigraph CLI in `serve` mode, so the HTTP panel has a
# clean Rust apples-to-apples column next to sparq-server (the CLI matrix already has the
# in-process Oxigraph column; this is its HTTP twin).
#
#   1. `oxigraph load  --location <tmp store> --file <corpus>`   (offline bulk load, timed)
#   2. `oxigraph serve --location <tmp store> --bind 127.0.0.1:PORT`  (SPARQL at /query)
#   3. query via the SHARED scripts/bench-adapters/http_sparql_adapter.py
#   4. EXIT trap kills the server + removes the store. Every wait hard-bounded.
#
# USAGE
#   scripts/oxigraph-serve-same-box.sh <corpus-file> <ttl|nt> <queries-dir> <iters> <out-tsv>
#   Rows: 3-col `<name>\t<rows>\t<best_us>`, or 6-col with HTTP_PROFILE=1
#   (`<name>\t<rows>\t<ka_best_us>\t<ka_ttfb_us>\t<fresh_best_us>\t<fresh_ttfb_us>`).
#   ALSO writes `<out-tsv>.load_s` = pure bulk-load seconds (the offline load step).
#
# TUNABLES (env; safe defaults):
#   OXIGRAPH_BIN            path to the oxigraph CLI  (default /usr/local/bin/oxigraph, else PATH)
#   OXIGRAPH_HTTP_PORT      HTTP port                 (default 7878)
#   OXIGRAPH_LOAD_TIMEOUT   bulk-load cap, s          (default 900)
#   OXIGRAPH_READY_TIMEOUT  readiness cap, s          (default 120)
#   OXIGRAPH_QUERY_TIMEOUT  per-query cap, s          (default 60)
#   HTTP_PROFILE            1 = 6-col TTFB/keep-alive/fresh profile rows (default 0)
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/lib/same-box.sh
source "$SCRIPT_DIR/lib/same-box.sh"
sb_init oxigraph-http
sb_http_inputs 0 "$@"

OXIGRAPH_BIN="${OXIGRAPH_BIN:-}"
OXIGRAPH_HTTP_PORT="${OXIGRAPH_HTTP_PORT:-7878}"
OXIGRAPH_LOAD_TIMEOUT="${OXIGRAPH_LOAD_TIMEOUT:-900}"
OXIGRAPH_READY_TIMEOUT="${OXIGRAPH_READY_TIMEOUT:-120}"
OXIGRAPH_QUERY_TIMEOUT="${OXIGRAPH_QUERY_TIMEOUT:-60}"

if [ -z "$OXIGRAPH_BIN" ]; then
  if [ -x /usr/local/bin/oxigraph ]; then OXIGRAPH_BIN=/usr/local/bin/oxigraph
  elif command -v oxigraph >/dev/null 2>&1; then OXIGRAPH_BIN="$(command -v oxigraph)"
  else die "oxigraph CLI not found — fetch the sha256-pinned release binary first (see scripts/gather-ec2-sparql.sh OXI_* pins)"; fi
fi

sb_scratch oxi-serve
STORE_DIR="$TMP"
ENDPOINT="http://127.0.0.1:${OXIGRAPH_HTTP_PORT}/query"

log "bulk-load (<= ${OXIGRAPH_LOAD_TIMEOUT}s) into $STORE_DIR"
T0=$(date +%s.%N)
sb_timed "$OXIGRAPH_LOAD_TIMEOUT" "$OXIGRAPH_BIN" load --location "$STORE_DIR" --file "$CORPUS" --format "$FORMAT" >&2 \
  || die "oxigraph load failed/timed out"
LOAD_S=$(awk "BEGIN{printf \"%.3f\", $(date +%s.%N) - $T0}")
printf '%s\n' "$LOAD_S" > "${OUT_TSV}.load_s"
log "loaded in ${LOAD_S}s; starting oxigraph serve on :$OXIGRAPH_HTTP_PORT (read-only store)"

serve_args=()
if [ -n "${OXIGRAPH_SERVER_TIMEOUT:-}" ]; then
  serve_args+=(--timeout-s "$OXIGRAPH_SERVER_TIMEOUT")
fi
"$OXIGRAPH_BIN" serve-read-only "${serve_args[@]}" --location "$STORE_DIR" --bind "127.0.0.1:${OXIGRAPH_HTTP_PORT}" >"$TMP/server.log" 2>&1 &
SRV_PID=$!

sb_defer sb_stop_pid "$SRV_PID"
sb_client "$ENDPOINT" "$SRV_PID"
sb_wait_ready "$OXIGRAPH_READY_TIMEOUT" 1 sb_pid_alive "$SRV_PID" "$TMP/server.log" sb_sparql_probe "$ENDPOINT"
log "server ready at $ENDPOINT"
sb_http_queries oxigraph "$OXIGRAPH_QUERY_TIMEOUT"
