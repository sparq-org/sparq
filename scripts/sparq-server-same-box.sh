#!/usr/bin/env bash
# sq-7d3dj.34 — dedicated same-box sparq-server load->serve->query->teardown
# recipe: sparq measured in the SAME HTTP regime as Fuseki/Virtuoso/QLever.
#
# WHY THIS SCRIPT EXISTS
#   The 2026-07-07 canonical competitor matrix measured sparq in CLI mode while the
#   competitors ran HTTP servers — an asymmetry the gap table (research/
#   perf-dominance-gap-2026-07.md D9) flagged as NOT-MEASURED. This recipe serves the
#   corpus with `sparq-server` (SPARQL 1.1 Protocol at /sparql) and queries it through
#   the SHARED scripts/bench-adapters/http_sparql_adapter.py — the same POST ->
#   SPARQL-JSON -> count unit the competitor recipes use — so a sparq HTTP number is
#   directly comparable to a competitor HTTP number.
#
#   Same contract as the sibling recipes (scripts/{fuseki,virtuoso,qlever}-same-box.sh):
#   bounded waits everywhere, an EXIT trap that always stops the server, non-zero exit =
#   "sparq-http failed" and the caller keeps the cell honest-n/a.
#
# USAGE
#   scripts/sparq-server-same-box.sh <corpus-file> <ttl|nt> <queries-dir> <iters> <out-tsv>
#
#   Writes <out-tsv> rows `<name>\t<rows>\t<best_us>` (3-col), or the 6-col profile rows
#   `<name>\t<rows>\t<ka_best_us>\t<ka_ttfb_us>\t<fresh_best_us>\t<fresh_ttfb_us>` when
#   HTTP_PROFILE=1 (keep-alive + fresh-connect + TTFB; see the adapter header).
#   ALSO writes `<out-tsv>.load_s` = seconds from server spawn to first successful HTTP
#   answer (load + index build + bind; the honest HTTP-mode "time to serving").
#
# TUNABLES (env; safe defaults):
#   SPARQ_SERVER_BIN      server binary       (default target/release/sparq-server)
#   SPARQ_HTTP_PORT       HTTP port           (default 3035)
#   SPARQ_READY_TIMEOUT   readiness cap, s    (default 300 — covers corpus load)
#   SPARQ_QUERY_TIMEOUT   per-query cap, s    (default 60)
#   SPARQ_SERVER_ARGS     extra server flags  (default "--query-timeout 120")
#   HTTP_PROFILE          1 = 6-col TTFB/keep-alive/fresh profile rows (default 0)
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/lib/same-box.sh
source "$SCRIPT_DIR/lib/same-box.sh"
sb_init sparq-http
sb_http_inputs 1 "$@"

SPARQ_SERVER_BIN="${SPARQ_SERVER_BIN:-target/release/sparq-server}"
SPARQ_HTTP_PORT="${SPARQ_HTTP_PORT:-3035}"
SPARQ_READY_TIMEOUT="${SPARQ_READY_TIMEOUT:-300}"
SPARQ_QUERY_TIMEOUT="${SPARQ_QUERY_TIMEOUT:-60}"
SPARQ_SERVER_ARGS="${SPARQ_SERVER_ARGS:---query-timeout 120}"

case "$FORMAT" in
  ttl) SFMT=turtle ;;
  nt)  SFMT=ntriples ;;
esac
[ -x "$SPARQ_SERVER_BIN" ] || die "sparq-server not built at '$SPARQ_SERVER_BIN' — run: cargo build -p sparq-server --release"

sb_scratch sparq-server
SRV_LOG="$TMP/server.log"
ENDPOINT="http://127.0.0.1:${SPARQ_HTTP_PORT}/sparql"

# ---- spawn the server over the corpus; time spawn -> first successful answer ----------
log "starting sparq-server on :$SPARQ_HTTP_PORT over $CORPUS ($SFMT); args: $SPARQ_SERVER_ARGS"
T_START=$(date +%s.%N)
# shellcheck disable=SC2086  # SPARQ_SERVER_ARGS is deliberately word-split (extra flags)
"$SPARQ_SERVER_BIN" --addr "127.0.0.1:${SPARQ_HTTP_PORT}" --format "$SFMT" $SPARQ_SERVER_ARGS "$CORPUS" >"$SRV_LOG" 2>&1 &
SRV_PID=$!

sb_defer sb_stop_pid "$SRV_PID"
sb_client "$ENDPOINT" "$SRV_PID"
sb_wait_ready "$SPARQ_READY_TIMEOUT" 0.5 sb_pid_alive "$SRV_PID" "$SRV_LOG" sb_sparql_probe "$ENDPOINT"
LOAD_S=$(awk "BEGIN{printf \"%.3f\", $(date +%s.%N) - $T_START}")
printf '%s\n' "$LOAD_S" > "${OUT_TSV}.load_s"
log "server ready at $ENDPOINT after ${LOAD_S}s (spawn -> first answer, incl. load)"

sb_http_queries sparq "$SPARQ_QUERY_TIMEOUT"
