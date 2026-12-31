#![cfg(feature = "status-list-flate2")]

use std::io::Write;

use flate2::{write::GzEncoder, Compression};
use sparq_core::baseenc::base64url_encode;
use sparq_trust::{decode_encoded_list, status_list::Flate2GzipDecoder, StatusBitstring};

fn member(byte: u8) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&[byte]).unwrap();
    encoder.finish().unwrap()
}

fn decode(bytes: &[u8]) -> Option<StatusBitstring> {
    let encoded = format!("u{}", base64url_encode(bytes));
    decode_encoded_list(&encoded, &Flate2GzipDecoder, 100)
}

#[test]
fn status_list_spans_gzip_members() {
    let data = [member(0x80), member(0x40)].concat();
    assert_eq!(
        decode(&data),
        Some(StatusBitstring::from_bits(vec![0x80, 0x40], 100))
    );
}

#[test]
fn a_truncated_second_member_fails_the_whole_decode() {
    let mut data = [member(0x80), member(0x40)].concat();
    data.pop();
    assert_eq!(decode(&data), None);
}
