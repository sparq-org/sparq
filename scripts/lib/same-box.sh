# shellcheck shell=bash
# Source from a same-box runner using set -euo pipefail.

sb_init() {
  _sb_prefix=$1
  ADAPTER="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/bench-adapters/http_sparql_adapter.py"
  _sb_scratch=
  _sb_running=
  _sb_containers=0
  _sb_steps=()
  _sb_start=()
  trap '_sb_exit "$?"' EXIT
  trap 'exit 130' INT TERM
}

log()  { printf '[%s] %s\n' "$_sb_prefix" "$*" >&2; }
die()  { log "ERROR: $*"; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }
want() { [[ " $ONLY " == *" $1 "* ]]; }

# Save argv, including spaces and empty arguments, without evaluating shell text.
sb_defer() {
  _sb_start+=("${#_sb_steps[@]}")
  _sb_steps+=("$@")
}

# Pop just the failed startup, or stop all servers before the next workload.
sb_release() {
  local i=$((${#_sb_start[@]} - 1)) offset
  offset=${_sb_start[i]}
  "${_sb_steps[@]:offset}" || log "teardown failed: ${_sb_steps[offset]}"
  _sb_steps=("${_sb_steps[@]:0:offset}")
  unset '_sb_start[i]'
}

sb_teardown() {
  while ((${#_sb_start[@]})); do sb_release; done
}

_sb_exit() {
  trap '' INT TERM
  set +e
  if [[ -n $_sb_running ]]; then
    kill "$_sb_running" 2>/dev/null
    wait "$_sb_running" 2>/dev/null
  fi
  sb_teardown
  if [[ -n $_sb_scratch ]]; then rm -rf -- "$_sb_scratch"; fi
  exit "$1"
}

# Run in the background so a signal interrupts wait immediately, even during a
# slow query. GNU timeout forwards TERM to the command's whole process group.
sb_timed() {
  local rc=0
  timeout -k 2 "$@" <&0 &
  _sb_running=$!
  wait "$_sb_running" || rc=$?
  _sb_running=
  return "$rc"
}

sb_docker_up() { have docker && sb_timed 30 docker info >/dev/null 2>&1; }

# sb_scratch PREFIX [MIN_FREE_GB [PARENT]]. df -BG rounds up, so the default
# rejects a full volume. Disk-heavy bulk loads pass their configured floor.
sb_scratch() {
  local floor=${2:-1} base=${3:-${TMPDIR:-/tmp}} free_gb
  _sb_scratch=$(mktemp -d "$base/$1.XXXXXX") || die "cannot create scratch in $base"
  TMP=$_sb_scratch
  free_gb=$(df -BG --output=avail "$TMP" 2>/dev/null | tail -1 | tr -dc '0-9' || true)
  if [[ -z $free_gb ]]; then
    log "could not read free disk space; skipping df guard"
  else
    log "disk: ${free_gb} GB free (floor ${floor} GB)"
    [ "$free_gb" -ge "$floor" ] || die "free disk ${free_gb} GB < floor ${floor} GB"
  fi
}

# Keep complete conversions in the gather cache. A killed converter must not
# leave a partial file that the next run mistakes for a cache hit.
sb_cached_nt() {
  [ -f "$2" ] || {
    "$RIOT" --output=ntriples "$1" >"$TMP/converted.nt" 2>"$3" &&
      mv "$TMP/converted.nt" "$2"
  }
}

# Server runners -------------------------------------------------------------

sb_pid_alive() { kill -0 "$1" 2>/dev/null; }

sb_stop_pid() {
  local pid=$1 tries=$((${2:-5} * 10))
  if kill "$pid" 2>/dev/null; then
    while sb_pid_alive "$pid" && ((tries-- > 0)); do sleep 0.1; done
    if sb_pid_alive "$pid"; then kill -KILL "$pid" 2>/dev/null || :; fi
  fi
  wait "$pid" 2>/dev/null || :
}

sb_container_alive() {
  sb_timed "$2" docker inspect -f '{{.State.Running}}' "$1" >"$TMP/running" 2>/dev/null &&
    [[ $(<"$TMP/running") == true ]]
}

_sb_stop_container() {
  local file=$1
  shift
  if [[ -s $file ]]; then
    timeout -k 2 30 docker "$@" "$(<"$file")" >/dev/null 2>&1
  fi
}

# Docker writes the ID at creation, before a detached start returns. Register
# first so an interrupted start is covered and a name collision removes nothing.
sb_detach() {
  local cap=$1 action=$2 file="$TMP/server-$((_sb_containers++)).cid"
  shift 2
  case $action in
    stop) sb_defer _sb_stop_container "$file" stop ;;
    rm) sb_defer _sb_stop_container "$file" rm -f ;;
    *) die "unknown container cleanup: $action" ;;
  esac
  sb_timed "$cap" docker run -d --cidfile "$file" "$@" >/dev/null || return
  SB_CID=$(<"$file")
  [[ -n $SB_CID ]]
}

sb_sparql_probe() {
  sb_timed "$1" curl -fsS --max-time "$1" --data-urlencode 'query=SELECT * WHERE { ?s ?p ?o } LIMIT 1' \
    -H 'Accept: application/sparql-results+json' "$2"
}

# sb_client ENDPOINT ID: an optional driver, SAME_BOX_CLIENT, takes over the
# readiness probe and all requests. The server is torn down when it returns.
sb_client() {
  if [[ -n ${SAME_BOX_CLIENT:-} ]]; then
    "$SAME_BOX_CLIENT" "$@"
    exit 0
  fi
}

# sb_wait_ready SECONDS INTERVAL ALIVE ID LOG PROBE [ARGS...]
# ALIVE receives the PID/container ID and a time limit. PROBE receives the
# remaining cap before its arguments. LOG is a file or '-' for container logs.
# A poll count alone let a stuck probe hold up an entire gather.
sb_wait_ready() {
  local budget=$1 interval=$2 alive=$3 id=$4 logfile=$5 probe=$6
  shift 6
  local left end=$((SECONDS + budget)) attempts reason="server not ready within ${budget}s"
  if [[ $interval == 0.5 ]]; then
    attempts=$((budget * 2))
  else
    attempts=$((budget / interval))
  fi
  ((attempts >= 1)) || attempts=1
  while ((attempts-- > 0)); do
    left=$((end - SECONDS))
    ((left > 0)) || break
    ((left <= 5)) || left=5
    if ! "$alive" "$id" "$left"; then
      reason="server exited during startup"
      break
    fi
    left=$((end - SECONDS))
    ((left > 0)) || break
    ((left <= 5)) || left=5
    if "$probe" "$left" "$@" >/dev/null 2>&1; then
      # A stale listener on the port can answer after our own server died.
      if "$alive" "$id" 1; then return 0; fi
      reason="server exited during startup"
      break
    fi
    left=$((end - SECONDS))
    ((left > 0 && attempts > 0)) || break
    if [[ $interval != 0.5 ]] && ((interval > left)); then break; fi
    sleep "$interval"
  done
  log "$reason — last log:"
  if [[ $logfile == - ]]; then
    timeout -k 1 5 docker logs --tail 30 "$id" >&2 2>&1 || :
  elif [[ -n $logfile ]]; then
    tail -30 "$logfile" >&2 || :
  fi
  return 1
}

# Oxigraph historically accepts zero, which the adapter maps to one request.
sb_http_inputs() {
  local min_iters=$1
  shift
  CORPUS="${1:?usage: ${0##*/} <corpus> <ttl|nt> <queries-dir> <iters> <out-tsv>}"
  FORMAT="${2:?missing format (ttl|nt)}"
  QUERIES_DIR="${3:?missing queries dir}"
  ITERS="${4:?missing iters}"
  OUT_TSV="${5:?missing out-tsv}"
  case "$FORMAT" in ttl|nt) ;; *) die "format must be 'ttl' or 'nt' (got '$FORMAT')" ;; esac
  case "$ITERS" in ''|*[!0-9]*) die "iters must be a positive integer (got '$ITERS')" ;; esac
  [ "$ITERS" -ge "$min_iters" ] || die "iters must be >= $min_iters"
  [ -f "$CORPUS" ] || die "corpus file not found: $CORPUS"
  [ -d "$QUERIES_DIR" ] || die "queries dir not found: $QUERIES_DIR"
  have python3 || die "python3 required (http_sparql_adapter client)"
  [ -f "$ADAPTER" ] || die "shared adapter not found: $ADAPTER"
}

_sb_adapter() {
  local engine=$1 url=$2 runs=$3 cap=$4 mode=$5 q=$6
  # Keep the array nonempty under nounset on older Bash.
  local -a flags=(--engine "$engine" --iters "$runs")
  local scalar=0
  if [[ $q == "$TMP/q04_count.rq" ]]; then scalar=1; fi
  case "$mode" in
    profile) flags+=(--profile) ;;
    count) flags+=(--json) ;;
    decimal)
      # QLever times each prepared POST through JSON decoding. The adapter CLI
      # excludes decoding and rounds to whole microseconds. Use its parser directly.
      local total
      total=$(awk -v n="$runs" -v t="$cap" 'BEGIN {print n*t}')
      sb_timed "$total" python3 - "${ADAPTER%/*}" "$engine" "$url" "$q" "$runs" "$cap" "$scalar" <<'PY'
import sys, time, urllib.parse, urllib.request
directory, engine, url, path, runs, cap, scalar = sys.argv[1:]
sys.path.insert(0, directory)
from http_sparql_adapter import parse_sparql_json, scalar_count

with open(path, encoding="utf-8") as f:
    data = urllib.parse.urlencode({"query": f.read()}).encode()
best = float("inf")
count = None
for _ in range(int(runs)):
    req = urllib.request.Request(url, data, {"Accept": "application/sparql-results+json"})
    start = time.perf_counter()
    with urllib.request.urlopen(req, timeout=float(cap)) as response:
        parsed = parse_sparql_json(response.read())
        count = scalar_count(parsed, count) if scalar == "1" else parsed["count"]
    best = min(best, (time.perf_counter() - start) * 1e6)
print(f"{engine}\t{count}\t{best:.1f}")
PY
      return ;;
  esac
  if [[ $scalar == 1 ]]; then flags+=(--count-value); fi
  sb_timed "$cap" python3 "$ADAPTER" --endpoint "$url" --query-file "$q" \
    "${flags[@]}"
}

# sb_query ENGINE ENDPOINT ITERS CAP MODE NAME FILE
# A failed query (including timeout exit 124) must not abort the loop under
# pipefail, as happened on SP2Bench q04. Always write its ERROR row and continue.
sb_query() {
  local mode=$5 name=$6 row="" reason=$1
  if [[ $mode == count ]]; then reason=timeout-or-error; fi
  if _sb_adapter "${@:1:5}" "$7" >"$TMP/row" 2>"$TMP/adapter.err"; then
    if [[ $mode == count ]]; then
      # COUNT-wrapped queries compare the scalar, other queries compare rows.
      reason=sidecar-parse-error
      row=$(python3 - "$TMP/adapter.err" <<'PY'
import json, sys
d = json.loads(open(sys.argv[1]).read().strip().splitlines()[-1])
count = d["count_value"] if d.get("count_value") is not None else d["count"]
print("%s\t%s" % (count, d["query_us"]))
PY
      ) || row=
    else
      IFS= read -r row <"$TMP/row" || :
      row=${row#*$'\t'}
    fi
  fi
  if [[ -n $row && $row != ERROR$'\t'* ]]; then
    printf '%s\t%s\n' "$name" "$row"
  else
    printf '%s\tERROR\t%s\n' "$name" "$reason"
    return 1
  fi
}

sb_http_queries() {
  local mode=${3:-plain} ok=0 q name
  if [[ ${HTTP_PROFILE:-0} == 1 ]]; then mode=profile; fi
  shopt -s nullglob
  for q in "$QUERIES_DIR"/*.rq; do
    name=${q##*/}
    if [[ ${SP2B_Q04_COMPUTE:-0} == 1 && $name == q04.rq ]] &&
        cmp -s "$q" "${ADAPTER%/*}/../../bench/sp2b/queries/q04.rq"; then
      # Keep the prefixes outside the subquery and the original DISTINCT inside it.
      name=q04_count.rq
      awk '/^SELECT DISTINCT/ {print "SELECT (COUNT(*) AS ?n) WHERE { {"}
           {print}
           END {print "} }"}' "$q" > "$TMP/$name"
      q="$TMP/$name"
    fi
    if sb_query "$1" "$ENDPOINT" "$ITERS" "$2" "$mode" "${name%.rq}" "$q"; then ok=1; fi
  done > "$OUT_TSV"
  shopt -u nullglob
  log "wrote $OUT_TSV:"
  cat "$OUT_TSV" >&2 || :
  [[ $ok == 1 ]] || die "no query produced a non-ERROR row"
  log "done (>=1 query succeeded)"
}
