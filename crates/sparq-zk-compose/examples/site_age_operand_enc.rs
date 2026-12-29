//! Rewrites the operand encodings that the website's age proof uses:
//!
//! ```text
//! cargo run -p sparq-zk-compose --example site_age_operand_enc
//! ```
//!
//! The file maps an age to the encoding of `"<age>"^^xsd:integer`. To add an age, add it
//! as a key with an empty value and run this. `tests/site_age_enc_drift.rs` checks the file.

use sparq_zk_compose::build::encode_int_literal;
use std::{collections::BTreeMap, path::PathBuf};

fn main() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../site/src/data/zk-age-operand-enc.generated.json");
    let text = std::fs::read_to_string(&path).expect("read the site's age encodings");
    let mut ages: BTreeMap<u64, String> =
        serde_json::from_str(&text).expect("an object from age to encoding");
    for (age, enc) in &mut ages {
        *enc = encode_int_literal(*age).0;
    }
    let text = serde_json::to_string_pretty(&ages).expect("a map of strings") + "\n";
    std::fs::write(&path, text).expect("write the site's age encodings");
}
