#!/usr/bin/env bash
# bead sq-mraf — end-to-end proof of the build-BOUNDARY honesty assertion in
# site/scripts/build-papers.mjs.
#
# Run the real builder with a small Rust source, a live binding and a paper. Check that
# builds resolve fresh evidence, refuse an ambiguous source even after a successful build,
# and scan the tracked paper and evidence prose before publishing any artifact.
#
# HONEST SCOPE: this pins the COARSE phrase/number boundary only — a subtle semantic overclaim
# is NOT caught here (Stage-5 human review; skills/academic-paper/SKILL.md).
#
# Run:  bash scripts/tests/test_build_papers_honesty_boundary.sh   (exit 0 = all cases pass)
# Hermetic: a self-contained `git init` in a tmpdir; no network. Requires node + python3 + bash
# + git (all CI baseline). typst is NOT required (the boundary scan runs before compilation).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
BUILDER="${ROOT}/site/scripts/build-papers.mjs"
SCROLLERS="${ROOT}/site/scripts/scrollable-html.mjs"   # imported by the builder
PERF_GATE="${ROOT}/scripts/check-no-perf-numbers.py"
PRIV_GATE="${ROOT}/scripts/check-privacy-claims.sh"
SHARED="${ROOT}/scripts/honesty-phrases.json"
VERIFIER="${ROOT}/scripts/verify-paper-evidence.py"

for f in "$BUILDER" "$SCROLLERS" "$PERF_GATE" "$PRIV_GATE" "$SHARED" "$VERIFIER"; do
  [ -f "$f" ] || { echo "FATAL: required file not found: $f"; exit 2; }
done
command -v node >/dev/null 2>&1 || { echo "FATAL: node not found"; exit 2; }

pass=0
fail=0
note() { printf '  %s\n' "$1"; }
expect() {  # expect <want-code> <label> <got-code>
  if [ "$3" -eq "$1" ]; then pass=$((pass + 1)); note "PASS  [$2] exit=$3 (wanted $1)";
  else fail=$((fail + 1)); note "FAIL  [$2] exit=$3 (wanted $1)"; fi
}

TMP="$(mktemp -d)"
cleanup() { rm -rf "$TMP"; }
trap cleanup EXIT

# ---- build a throwaway "site" repo mirroring the real layout build-papers.mjs expects ----
REPO="${TMP}/repo"
mkdir -p "${REPO}/scripts/lib" "${REPO}/site/scripts" "${REPO}/site/papers/_lib" \
         "${REPO}/site/src/data"
cp "$BUILDER"    "${REPO}/site/scripts/build-papers.mjs"
cp "$SCROLLERS"  "${REPO}/site/scripts/scrollable-html.mjs"
cp "$PERF_GATE"  "${REPO}/scripts/check-no-perf-numbers.py"
cp "$PRIV_GATE"  "${REPO}/scripts/check-privacy-claims.sh"
cp "$SHARED"     "${REPO}/scripts/honesty-phrases.json"
cp "${ROOT}/scripts/lib/"{__init__,unsafe_register}.py "${REPO}/scripts/lib/"
cp "$VERIFIER"   "${REPO}/scripts/verify-paper-evidence.py"

# Minimal papers.ts the builder's regex registry parser understands (slug + source).
cat > "${REPO}/site/src/data/papers.ts" <<'TS'
export const papers = [{ slug: "demo", source: "demo.typ" }];
TS

# A minimal bench.typ stub so the paper imports resolve if a compile is attempted (it won't be
# reached in the should-FAIL cases; in the clean case typst is likely absent → placeholder).
cat > "${REPO}/site/papers/_lib/bench.typ" <<'TYP'
#let evidence = json(bytes(sys.inputs.data))
#let headline(key) = str(evidence.records.at(key).value)
#let ev(key) = str(evidence.records.at(key).value)
#let provenance(key) = []
TYP

write_clean_sources() {
  echo 'const FLOOR: f64 = 0.9;' > "${REPO}/data.rs"
  cat > "${REPO}/site/papers/demo.typ" <<'TYP'
#import "_lib/bench.typ": headline, ev, provenance
= Demo
The recall floor is #headline("x.foo") over 20000 vectors.
TYP
  cat > "${REPO}/site/src/data/paper-evidence.json" <<'JSON'
{ "records": { "x.foo": {
  "environment": "canonical", "source": "data.rs::FLOOR",
  "binding": { "kind": "rust-anchor", "file": "data.rs", "anchor": "FLOOR" },
  "note": "Asserted recall floor on a 20000-vector synthetic set; machine-independent." } } }
JSON
  cat > "${REPO}/scripts/paper-evidence-binding-allowlist.json" <<'JSON'
{ "seed_count": 0, "keys": [] }
JSON
}

# Run the builder inside the throwaway repo; echo its exit code.
run_builder() {
  (
    cd "$REPO"
    git add -- site/papers site/src/data data.rs
    set +e
    node site/scripts/build-papers.mjs > "$TMP/build.log" 2>&1
    echo $?
  )
}

git -C "$REPO" init -q
git -C "$REPO" config user.email t@t
git -C "$REPO" config user.name t

# ---- 1. clean sources: boundary scan PASSES (build returns 0 — placeholder or real) ----
write_clean_sources
code="$(run_builder)"
expect 0 "clean .typ + clean evidence note => build-boundary scan passes" "$code"

resolved="${REPO}/site/src/generated/paper-evidence.json"
check_evidence() {
  node -e 'const value = require(process.argv[1]).records["x.foo"].value;
           if (value !== Number(process.argv[2])) process.exit(1)' "$resolved" "$1"
}
check_evidence 0.9
echo 'const FLOOR: f64 = 0.8;' > "${REPO}/data.rs"
code="$(run_builder)"
expect 0 "a source-only change refreshes the value" "$code"
check_evidence 0.8
echo 'const FLOOR: f64 = 0.8;' >> "${REPO}/data.rs"
code="$(run_builder)"
expect 1 "ambiguous source fails even with a previous output" "$code"
grep -q "FLOOR.*ambiguous" "$TMP/build.log"

# ---- 2. planted '12× faster' in the .typ: boundary scan FAILS, NO artifact written ----
# Clear any artifacts a prior (clean) build wrote, so a leftover does not mask a regression:
# the boundary scan runs BEFORE the output dirs are (re)created, so a violating build must
# leave NO fresh artifact.
rm -rf "${REPO}/site/public/papers" "${REPO}/site/src/generated"
write_clean_sources
printf '\nOur engine is 12× faster than the baseline.\n' >> "${REPO}/site/papers/demo.typ"
code="$(run_builder)"
expect 1 "planted '12× faster' in .typ => build aborts (fail-closed)" "$code"
if [ -e "$resolved" ] || [ -e "${REPO}/site/public/papers/demo.pdf" ] || [ -e "${REPO}/site/src/generated/papers/demo.html" ]; then
  fail=$((fail + 1)); note "FAIL  [no artifact written on a violating build] artifact present"
else
  pass=$((pass + 1)); note "PASS  [no artifact written on a violating build]"
fi

# ---- 3. planted 'verifier is sound' in an evidence note: boundary scan FAILS ----
write_clean_sources
sed -i 's/Asserted recall floor/The verifier is sound/' "${REPO}/site/src/data/paper-evidence.json"
code="$(run_builder)"
expect 1 "planted 'verifier is sound' in an evidence note => build aborts" "$code"

echo ""
echo "test_build_papers_honesty_boundary: ${pass} passed, ${fail} failed."
[ "$fail" -eq 0 ] || exit 1
echo "test_build_papers_honesty_boundary: OK — the factory refuses to serve an un-scanned/violating paper."
