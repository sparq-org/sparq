#!/usr/bin/env bash
# Regenerate the checked-in rdf-shuttle-generated parsers (sq-tonhr.6).
#
# Node lives ONLY here (and in any CI drift lane that calls this) — never in
# `cargo build` or the test suite. The generated .rs artifacts, the vendored
# grammar, and the provenance pins are committed together; pure-Rust tests keep them
# from drifting apart (sparq-shaclc: tests/provenance_drift.rs, sparq-reason:
# tests/n3_shuttle.rs).
#
# The grammars are the source: crates/sparq-shaclc/grammar/ (SHACL Compact Syntax) and
# crates/sparq-reason/grammar/ (N3, feature `n3-shuttle`). rdf-shuttle supplies the
# generator, with crates/sparq-shaclc/grammar/gen-rs.patch applied until the change is
# upstream. Edit a grammar there, then run this script.
#
# usage: scripts/regen-shuttle-parsers.sh [rdf-shuttle repository, path or URL]
#   (default: https://github.com/jeswr/rdf-shuttle.git; always works on a fresh clone)
set -euo pipefail
cd "$(dirname "$0")/.."

SHUTTLE=$(mktemp -d)
trap 'rm -rf "$SHUTTLE"' EXIT
git clone --quiet "${1:-https://github.com/jeswr/rdf-shuttle.git}" "$SHUTTLE"

# Normal regeneration uses the revision recorded with the shipped parsers.
if [[ -z "${1:-}" ]]; then
    revision=$(sed -n 's/^pub const RDF_SHUTTLE_COMMIT: .* = "\([0-9a-f]*\)";/\1/p' crates/sparq-shaclc/src/provenance.rs)
    [[ $revision =~ ^[0-9a-f]{40}$ ]]
    git -C "$SHUTTLE" checkout --quiet --detach "$revision"
fi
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

# N3 reports at the current token. Only SHACL uses previous-token diagnostics.
git -C "$SHUTTLE" apply --reverse --include=packages/gen-rs/src/clausec.js \
    --include=packages/gen-rs/src/generate.js --include=packages/gen-rs/src/lexer-gen.js \
    "$PWD/$CRATE/grammar/gen-rs.patch"
N3=crates/sparq-reason
node "$GEN" "$N3/grammar/n3.shuttle" -o "$N3/src/n3/generated/raw.rs"
N3_HASH=$(sha256sum "$N3/grammar/n3.shuttle" | cut -d' ' -f1)

cat > "$N3/src/n3/generated/provenance.rs" <<EOF
//! Where the generated parser comes from. Written by \`scripts/regen-shuttle-parsers.sh\`,
//! DO NOT EDIT.

/// The \`jeswr/rdf-shuttle\` commit whose \`gen-rs\` generated the parser, with
/// \`crates/sparq-shaclc/grammar/gen-rs.patch\` applied.
pub const RDF_SHUTTLE_COMMIT: &str = "$COMMIT";

/// SHA-256 of \`grammar/n3.shuttle\` at that time.
pub const GRAMMAR_SHA256: &str = "$N3_HASH";
EOF

echo "regenerated from rdf-shuttle $COMMIT (grammar sha256 $HASH and $N3_HASH)"
echo "now run: cargo test -p sparq-shaclc && cargo test -p sparq-reason --features n3-shuttle"
echo "and cargo clippy for both with --all-targets -- -D warnings"
