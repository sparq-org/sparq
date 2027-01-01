#!/usr/bin/env bash
# sq-9qz6 — wasm dependency-graph guard.
#
# The browser/wasm bundles must stay lean and pure-Rust: the native-only heavy deps
# (parallelism + the compression codecs + the parallel parser crate) must NEVER
# enter a wasm32-target bundle dependency graph. This was only an invariant stated in
# comments; this script makes it an enforced CI gate so an accidental `use` or a
# default-feature change that pulls one of them in fails fast (bundle bloat / broken
# browser build) instead of silently regressing.
#
# Guards every shipped wasm bundle crate's DEFAULT (no-dev) wasm32 graph:
#   - sparq-wasm        (the lean triplestore + SPARQL bundle)
#   - sparq-reason-wasm (the tier-b "W-reason" forward-chaining inference bundle — sq-6qw3)
#   - sparq-rsp-wasm    (the tier-b "W-rsp" windowed RSP-QL stream bundle — sq-nzcb)
#   - sparq-text-wasm   (the tier-b "W-text" BM25 full-text bundle — sq-jbe6)
#   - sparq-forms-wasm  (the workbench form editor)
#   - sparq-fedplan-wasm (the federated query planner bundle behind the site's federation demo)
#   - sparq-fedclient-wasm (offline federation plans in the workbench)
#   - sparq-n3js-wasm (the lexer and parser behind packages/n3-compat)
#   - sparq-prov-wasm (workspace derivations and PROV-O records)
#   - sparq-geo-wasm (GeoSPARQL and geometry display)
#   - sparq-vectors-wasm (exact vector search)
#   - sparq-shacl-wasm  (the tier-b "W-shacl" SHACL validation bundle — sq-lfmf)
#   - sparq-dl-wasm     (the OWL 2 DL reasoner bundle behind the npm `checkOwlDl` — #7031)
#   - sparq-policy-wasm (the ODRL evaluator bundle behind the site's usage-control demo)
# sparq-zk-exact-wasm (the workbench's ZK proofs) is not listed: its proof system depends on
# rayon, which runs everything on the calling thread there.
# sparq-wasm is also scanned with the features of the npm package (js/package.json).
# Other opt-in features (sparq-reason-wasm's `explain`,
# sparq-shacl-wasm's `shacl-af`) are NOT scanned here: they are off by default so the
# default bundles stay lean, and the wasm32 build + clippy in CI prove the feature-on
# graphs still link. NOTE: `regex` is intentionally NOT forbidden — sparq-reason-wasm
# legitimately carries it (the N3 `string:matches` builtin) and sparq-shacl-wasm carries
# it (the `sh:pattern` constraint), and it is pure-Rust + wasm-portable; the forbidden set
# is the native-ONLY heavy deps. One of them is `aho-corasick`, which regex needs only for
# its feature `perf-literal`: that adds much code and only speeds up searches in long texts.
# sparq-rsp-wasm carries NO regex (sparq-rsp + its engine/core are no-default-features), so
# its graph is among the leanest — guarded by the same forbidden set.
# sparq-text-wasm's `unicode-segmentation` (UAX #29 tokenizer) is likewise pure-Rust +
# wasm-portable and NOT forbidden. sq-jbe6
#
# Run: scripts/wasm-deps-guard.sh   (exit 0 = clean, exit 1 = a forbidden crate is present)
set -euo pipefail

TARGET="wasm32-unknown-unknown"
# The shipped wasm bundle crates whose default wasm32 graph must stay lean.
BUNDLES=(
  sparq-wasm
  # Opt-in bundles
  sparq-dl-wasm
  sparq-fedclient-wasm
  sparq-fedplan-wasm
  sparq-forms-wasm
  sparq-geo-wasm
  sparq-n3js-wasm
  sparq-policy-wasm
  sparq-prov-wasm
  sparq-reason-wasm
  sparq-rsp-wasm
  sparq-shacl-wasm
  sparq-text-wasm
  sparq-vectors-wasm
)
# Crates that must be absent from the wasm32 graph (non-dev deps).
FORBIDDEN=(rayon flate2 zstd zstd-safe bzip2 sparq-parse mio tokio aho-corasick)

# The npm package: `sparq-wasm` and the features that `build:wasm` passes.
manifest="$(dirname "$0")/../js/package.json"
features="$(sed -nE 's/^ *"build:wasm": .* --features ([^ "]+).*/\1/p' "$manifest")"
if [ -z "$features" ]; then
  echo "::error::no --features in the build:wasm script of js/package.json"
  exit 1
fi
BUNDLES+=("sparq-wasm --features $features")

fail=0
for pkg in "${BUNDLES[@]}"; do
  read -ra args <<< "$pkg"
  # Fail LOUD, not silently (#6093): under `set -e` a failing `cargo tree` (unfetched
  # registry, offline runner, manifest/lockfile error) used to abort here with zero output.
  tree_err="$(mktemp)"
  if ! tree="$(cargo tree -p "${args[@]}" --target "$TARGET" -e no-dev 2>"$tree_err")"; then
    echo "::error::cargo tree failed for ${pkg} — the ${TARGET} dependency graph could not be computed (not a forbidden-crate finding)"
    head -20 "$tree_err" | sed 's/^/  cargo tree: /'
    rm -f "$tree_err"
    exit 1
  fi
  rm -f "$tree_err"
  for crate in "${FORBIDDEN[@]}"; do
    # Match a tree line whose package name is exactly $crate (followed by a space+version
    # or end-of-line), ignoring the leading tree-drawing glyphs.
    if grep -qE "[^[:alnum:]_-]${crate}( v[0-9]| |\$)" <<< "$tree"; then
      echo "::error::forbidden crate '${crate}' is in the ${pkg} ${TARGET} dependency graph"
      grep -m3 -E "[^[:alnum:]_-]${crate}( v[0-9]| |\$)" <<< "$tree"
      fail=1
    fi
  done
done

if [ "$fail" -ne 0 ]; then
  echo "wasm-deps-guard: FAILED — a native-only dep leaked into a wasm bundle graph (see above)."
  exit 1
fi
echo "wasm-deps-guard: OK — none of [${FORBIDDEN[*]}] are in the [${BUNDLES[*]}] ${TARGET} graphs."
