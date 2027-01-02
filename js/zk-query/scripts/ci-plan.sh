#!/usr/bin/env bash
# This hint only decides whether to start extra compilers. The live job
# rechecks all inputs, version pins and results regardless of the hint.
set -euo pipefail
fingerprint=$(git rev-parse HEAD:js/zk-query HEAD:js/zk-shared HEAD:zk/noir-query \
    HEAD:zk/sparql-evaluator/fixtures HEAD:crates/sparq-zk-query \
    HEAD:crates/sparq-zk-query-wasm HEAD:Cargo.lock | sha256sum | cut -d' ' -f1)
echo "QUERY_PLAN_ID=$fingerprint" >> "$GITHUB_ENV"
if [[ -f "$RUNNER_TEMP/query-package-agreement/plan-$fingerprint" ]]; then
  echo 'warm=true' >> "$GITHUB_OUTPUT"
else
  echo 'warm=false' >> "$GITHUB_OUTPUT"
fi
