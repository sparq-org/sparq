#!/usr/bin/env bash
# One licence, one age ASK. Only marker-prefixed JSON goes to stdout.
set -uo pipefail
root=$(cd "$(dirname "$0")/.." && pwd) || exit 1
cargo run --locked --release --manifest-path "$root/proof-methods/Cargo.toml" \
  -p sparq-zk-answers --example measure_issuance | grep --line-buffered '^SPARQ-BENCH-RESULT '
if [[ $? != 0 ]]; then
  echo 'SPARQ-BENCH-DONE {"status":"error"}'
  exit 1
fi
echo 'SPARQ-BENCH-DONE {"status":"ok"}'
