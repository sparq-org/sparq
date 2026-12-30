//! Encodes records field by field, from the draft and not with the crate's own types, so that
//! a fixture can have one that nobody should send.

use crate::seal::named;
use crate::{maybe, number, text};
use serde_json::Value;
use sparq_e2ee_ng::cbor::{enc_array, enc_bytes, enc_map, enc_text, enc_uint};
use sparq_e2ee_ng::sign::SecretSigningKey;
use std::collections::BTreeMap;

/// The encoded value of each field.
pub type Fields = BTreeMap<u64, Vec<u8>>;

/// The encoding of a value that a fixture spells out. `special` knows the maps that stand
/// for octets.
pub fn value(about: &Value, special: &dyn Fn(&Value) -> Option<Vec<u8>>) -> Vec<u8> {
    match about {
        Value::Number(_) => enc_uint(number(about)),
        Value::String(text) => enc_text(text),
        Value::Array(items) => enc_array(
            &items
                .iter()
                .map(|item| value(item, special))
                .collect::<Vec<_>>(),
        ),
        Value::Object(entries) => special(about).unwrap_or_else(|| {
            if let Some(count) = maybe(&about["octets"], number) {
                return enc_bytes(&vec![7; count as usize]);
            }
            let entries = entries.iter();
            let field = |k: &String| k.parse().unwrap_or_else(|_| panic!("no field {k}"));
            enc_map(
                entries
                    .map(|(k, v)| (field(k), value(v, special)))
                    .collect(),
            )
        }),
        other => panic!("{other} is no value"),
    }
}

/// Replace fields. `null` removes one.
pub fn replace(fields: &mut Fields, by: &Value, special: &dyn Fn(&Value) -> Option<Vec<u8>>) {
    for (field, about) in by.as_object().into_iter().flatten() {
        let field = field.parse().expect("the number of a field");
        match about {
            Value::Null => fields.remove(&field),
            about => fields.insert(field, value(about, special)),
        };
    }
}

/// Sign all fields but the `secret` ones, and add the signature as field `at`. Returns what
/// was signed.
pub fn sign(fields: &mut Fields, at: u64, secret: &[u64], signer: &SecretSigningKey) -> Vec<u8> {
    let signed = fields
        .iter()
        .filter(|(field, _)| **field != at && !secret.contains(field));
    let signed = enc_map(
        signed
            .map(|(field, value)| (*field, value.clone()))
            .collect(),
    );
    fields.insert(at, enc_bytes(&signer.sign(&signed)));
    signed
}

/// The encoding of a map, with the flaw that `about` names in `encoding`, and with what it
/// says in `ignored` under the key -1.
pub fn encode(fields: &Fields, about: &Value) -> Vec<u8> {
    let mut entries: Vec<Vec<u8>> = fields
        .iter()
        .map(|(key, value)| [enc_uint(*key), value.clone()].concat())
        .collect();
    let mut count = entries.len() as u8;
    if !about["ignored"].is_null() {
        entries.push([vec![0x20], ignored(&about["ignored"])].concat());
        count += 1;
    }
    let mut head = vec![0xa0 | count];
    let mut end = Vec::new();
    // The version is field 1 of every record, and 0.
    let mut version = |octets: &[u8]| entries[0] = [&[0x01], octets].concat();
    match maybe(&about["encoding"], text) {
        None => {}
        Some("an integer in 2 octets") => version(&[0x18, 0]),
        Some("an integer in 3 octets") => version(&[0x19, 0, 0]),
        Some("an integer in 5 octets") => version(&[0x1a, 0, 0, 0, 0]),
        Some("an integer in 9 octets") => version(&[0x1b, 0, 0, 0, 0, 0, 0, 0, 0]),
        Some("keys out of order") => entries.swap(3, 4),
        Some("a key twice") => {
            entries.insert(4, entries[3].clone());
            head[0] += 1;
        }
        Some("an unknown key") => {
            entries.push(vec![0x17, 0]);
            head[0] += 1;
        }
        Some("an indefinite length") => {
            head[0] = 0xbf;
            end.push(0xff);
        }
        Some("a trailing octet") => end.push(0x00),
        Some("the last octet is missing") => {
            entries.last_mut().unwrap().pop();
        }
        Some(other) => panic!("unknown encoding {other}"),
    }
    [head, entries.concat(), end].concat()
}

/// A value that a receiver has to ignore, or has to refuse in spite of that.
fn ignored(about: &Value) -> Vec<u8> {
    let head = |major: u8, count: u64| {
        let mut head = enc_uint(count);
        head[0] |= major << 5;
        head
    };
    if let Some(count) = maybe(&about["map of"], number) {
        let entries = (0..count).flat_map(|key| [enc_uint(key), enc_uint(0)].concat());
        return [head(5, count), entries.collect()].concat();
    }
    if let Some(count) = maybe(&about["array of"], number) {
        return [head(4, count), vec![0; count as usize]].concat();
    }
    if let Some(levels) = maybe(&about["levels"], number) {
        return [vec![0x81; levels as usize], vec![0]].concat();
    }
    match text(about) {
        // {-3: [-7, "note"]}
        "a nested value" => [vec![0xa1, 0x22, 0x82, 0x26], enc_text("note")].concat(),
        "a text that is not UTF-8" => vec![0x61, 0xff],
        // {"": -7}
        "a text as a key" => vec![0xa1, 0x60, 0x26],
        "keys out of order" => vec![0xa2, 0x01, 0x00, 0x00, 0x00],
        "a key twice" => vec![0xa2, 0x00, 0x00, 0x00, 0x00],
        "an integer in 2 octets" => vec![0x18, 0x00],
        "an indefinite length" => vec![0x9f, 0xff],
        other => panic!("unknown value {other}"),
    }
}

/// That many identifiers that stand for nothing, ascending.
pub fn made_up(count: u64) -> Vec<[u8; 32]> {
    let ids = (0..count).map(|n| named("made-up identifier", &n.to_string()));
    let mut ids: Vec<_> = ids.collect();
    ids.sort_unstable();
    ids
}
