//! The website proves `age >= 25` in the browser against the committed `filter_int_d2`
//! circuit. The public input `operand_enc` binds the age to `"<age>"^^xsd:integer`. The
//! browser has no Rust, so the site ships that value for a few ages in one JSON file, which
//! `site/src/lib/zk-prover.ts` and `site/scripts/capture-zk-manifest.mjs` read.
//!
//! If the encoding changes and the file doesn't, the circuit refuses every proof in the
//! browser. This test fails first.

use sparq_zk_compose::build::encode_int_literal;
use std::{collections::BTreeMap, path::PathBuf};

#[test]
fn site_age_operand_enc_matches_native_encoder() {
    // One literal path in one statement: scripts/ci_audit_inputs.py reads it to check that
    // ci/path-ownership.toml runs this test when the file changes.
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../site/src/data/zk-age-operand-enc.generated.json");
    let text = std::fs::read_to_string(&path).expect("read the site's age encodings");
    let ages: BTreeMap<u64, String> =
        serde_json::from_str(&text).expect("an object from age to encoding");
    assert!(!ages.is_empty(), "the site ships no age encodings");
    for (age, enc) in &ages {
        assert_eq!(
            *enc,
            encode_int_literal(*age).0,
            "the encoding of age {age} is out of date. Run \
             `cargo run -p sparq-zk-compose --example site_age_operand_enc`, then \
             `node scripts/capture-zk-manifest.mjs` in site/"
        );
    }
}
