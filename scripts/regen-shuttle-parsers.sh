#!/usr/bin/env bash
# Regenerate the checked-in rdf-shuttle-generated parsers (sq-tonhr.6).
#
# Node lives ONLY here (and in any CI drift lane that calls this) — never in
# `cargo build` or the test suite. The generated .rs artifacts, the vendored
# grammar, and the provenance pins are committed together; the pure-Rust
# tests/provenance_drift.rs test keeps them from drifting apart.
#
# The grammar in crates/sparq-shaclc/grammar/ is the source; rdf-shuttle supplies
# the generator, with grammar/gen-rs.patch applied until the change is upstream.
# Edit the grammar there, then run this script.
#
# usage: scripts/regen-shuttle-parsers.sh [rdf-shuttle repository, path or URL]
#   (default: https://github.com/jeswr/rdf-shuttle.git; always works on a fresh clone)
set -euo pipefail
cd "$(dirname "$0")/.."

SHUTTLE=$(mktemp -d)
trap 'rm -rf "$SHUTTLE"' EXIT
git clone --quiet "${1:-https://github.com/jeswr/rdf-shuttle.git}" "$SHUTTLE"

COMMIT=$(git -C "$SHUTTLE" rev-parse HEAD)
CRATE=crates/sparq-shaclc
GRAMMAR="$CRATE/grammar/shaclc12ext.shuttle"
GEN="$SHUTTLE/packages/gen-rs/src/cli.js"

git -C "$SHUTTLE" apply "$PWD/$CRATE/grammar/gen-rs.patch"

node "$GEN" "$GRAMMAR" -o "$CRATE/src/raw/shaclc12.rs" --profile rdf12
node "$GEN" "$GRAMMAR" -o "$CRATE/src/raw/shaclc12ext.rs" --profile rdf12,ext

HASH=$(sha256sum "$GRAMMAR" | cut -d' ' -f1)

cat > "$CRATE/src/provenance.rs" <<EOF
//! GENERATED provenance pins — written by \`scripts/regen-shuttle-parsers.sh\`.
//! DO NOT EDIT by hand: regenerate alongside the artifacts in \`src/raw/\`.

/// The \`jeswr/rdf-shuttle\` commit whose \`gen-rs\` backend generated the
/// artifacts in \`src/raw/\` from the grammar in \`grammar/\`, with
/// \`grammar/gen-rs.patch\` applied.
pub const RDF_SHUTTLE_COMMIT: &str = "$COMMIT";

/// SHA-256 of \`grammar/shaclc12ext.shuttle\` at generation time.
/// \`tests/provenance_drift.rs\` recomputes this from the file, so a
/// grammar edit without regeneration turns the suite red.
pub const GRAMMAR_SHA256: &str = "$HASH";

/// The gen-rs CLI invocations that produced the two artifacts.
pub const REGEN_COMMANDS: &[&str] = &[
    "shuttle-gen-rs grammar/shaclc12ext.shuttle -o shaclc12.rs --profile rdf12",
    "shuttle-gen-rs grammar/shaclc12ext.shuttle -o shaclc12ext.rs --profile rdf12,ext",
];
EOF

echo "regenerated from rdf-shuttle $COMMIT (grammar sha256 $HASH)"
echo "now run: cargo test -p sparq-shaclc && cargo clippy -p sparq-shaclc --all-targets -- -D warnings"
