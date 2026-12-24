//! GENERATED provenance pins — written by `scripts/regen-shuttle-parsers.sh`.
//! DO NOT EDIT by hand: regenerate alongside the artifacts in `src/raw/`.

/// The `jeswr/rdf-shuttle` commit whose `gen-rs` backend generated the
/// artifacts in `src/raw/` from the grammar in `grammar/`, with
/// `grammar/gen-rs.patch` applied.
pub const RDF_SHUTTLE_COMMIT: &str = "89bbe6d2ee38b4ec3379f39f0c8bd25894f8efac";

/// SHA-256 of `grammar/shaclc12ext.shuttle` at generation time.
/// `tests/provenance_drift.rs` recomputes this from the file, so a
/// grammar edit without regeneration turns the suite red.
pub const GRAMMAR_SHA256: &str = "57c9bfca2e4cd2f9103085de668d783c031ef3767d21b84c6c510102dcc7a7a8";

/// The gen-rs CLI invocations that produced the two artifacts.
pub const REGEN_COMMANDS: &[&str] = &[
    "shuttle-gen-rs grammar/shaclc12ext.shuttle -o shaclc12.rs --profile rdf12",
    "shuttle-gen-rs grammar/shaclc12ext.shuttle -o shaclc12ext.rs --profile rdf12,ext",
];
