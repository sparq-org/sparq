# Shared by ci-bench.sh and bench/bytes-per-triple.sh. Call with pipefail enabled.

bench_memstat_field() {
  awk -F'\t' -v key="$2" '
    $1 == key { count++; value = $2 }
    END {
      if (count != 1 || value == "") {
        print "missing or duplicate memstat field: " key > "/dev/stderr"
        exit 1
      }
      print value
    }' "$1"
}

# Sum file lengths. Directory entries and allocated blocks depend on the filesystem.
bench_index_bytes() {
  find "$1" -type f -printf '%s\n' | awk '
    { total += $1 }
    END {
      if (total <= 0) { print "empty index" > "/dev/stderr"; exit 1 }
      printf "%.0f\n", total
    }'
}

bench_time_hwm_bytes() {
  awk '/Maximum resident set size \(kbytes\):/ { count++; kib = $NF }
    END {
      if (count != 1 || kib !~ /^[0-9]+$/ || kib <= 0) {
        print "missing or invalid peak RSS from time" > "/dev/stderr"
        exit 1
      }
      printf "%.0f\n", kib * 1024
    }' "$1"
}

# Measure only the external builder, excluding the shell and earlier benchmarks.
bench_build_peak_bytes() {
  local report=$1
  shift
  if [ -x /usr/bin/time ]; then
    LC_ALL=C /usr/bin/time -v -o "$report" "$@" >/dev/null || return 1
    bench_time_hwm_bytes "$report"
  else
    # Minimal Linux images can read the same kernel counter in a fresh parent.
    python3 - "$@" <<'PY'
import resource, subprocess, sys

if not sys.platform.startswith("linux"):
    sys.exit("cannot read build peak RSS without GNU time on this platform")
subprocess.run(sys.argv[1:], check=True, stdout=subprocess.DEVNULL)
kib = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
if kib <= 0:
    sys.exit("missing build peak RSS")
print(kib * 1024)
PY
  fi
}
