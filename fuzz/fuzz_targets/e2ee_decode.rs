// What encrypted sync decodes from strangers: frames of a broker and of its clients, files on
// a pod, sealed blocks, and what is inside of them once they are open. A broker or a pod can
// send any bytes, and so can a member. #2625.
//
// Anything is refused without a panic. What is accepted has one encoding, apart from fields
// that a later version may add.
#![no_main]

use libfuzzer_sys::fuzz_target;
use sparq_e2ee_ng::broker_protocol::{
    AdmissionGrant, Bundle, EpochAdvance, PublishEvent, Request, Response, Retirement, WireLimits,
};
use sparq_e2ee_ng::capability::{Capability, PublicGrant};
use sparq_e2ee_ng::cbor::Limits;
use sparq_e2ee_ng::envelope::{BlockEnvelope, Commit};
use sparq_e2ee_ng::epoch::EpochTransition;
use sparq_e2ee_ng::repo::Snapshot;
use sparq_e2ee_ng::sign::SecretSigningKey;
use sparq_e2ee_ng::wrap::WrappedSecret;
use sparq_e2ee_sync::Invitation;

/// Decode, and compare with what the value is encoded as. That can only be shorter, by the
/// fields of a later version, which are skipped.
fn check<T, E: std::fmt::Debug>(
    bytes: &[u8],
    decode: impl Fn(&[u8]) -> Result<T, E>,
    encode: impl Fn(&T) -> Vec<u8>,
) {
    if let Ok(value) = decode(bytes) {
        let own = encode(&value);
        if own.len() >= bytes.len() {
            assert_eq!(own, bytes, "accepted another encoding");
        }
        let again = decode(&own).expect("its own encoding");
        assert_eq!(encode(&again), own);
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((kind, bytes)) = data.split_first() else {
        return;
    };
    let frames = WireLimits::default().parser_limits();
    let inside = Limits::default();
    match kind % 15 {
        0 => check(
            bytes,
            |b| Request::decode(b, frames),
            |(id, r)| r.encode(*id),
        ),
        1 => check(
            bytes,
            |b| Response::decode(b, frames),
            |(id, r)| r.encode(*id),
        ),
        2 => check(bytes, Bundle::decode, |b| b.encode().unwrap()),
        3 => check(bytes, Retirement::decode, Retirement::encode),
        4 => check(
            bytes,
            |b| AdmissionGrant::decode(b, frames),
            AdmissionGrant::encode,
        ),
        5 => check(
            bytes,
            |b| PublishEvent::decode(b, frames),
            PublishEvent::encode,
        ),
        6 => check(
            bytes,
            |b| EpochAdvance::decode(b, frames),
            EpochAdvance::encode,
        ),
        7 => check(
            bytes,
            |b| BlockEnvelope::decode(b, frames),
            BlockEnvelope::encode,
        ),
        8 => check(bytes, |b| Commit::decode(b, inside), Commit::encode),
        9 => check(
            bytes,
            |b| PublicGrant::decode(b, inside),
            PublicGrant::encode,
        ),
        10 => check(
            bytes,
            |b| EpochTransition::decode(b, inside),
            EpochTransition::encode,
        ),
        11 => check(
            bytes,
            |b| WrappedSecret::decode(b, inside),
            WrappedSecret::encode,
        ),
        12 => check(bytes, Snapshot::decode, Snapshot::encode),
        13 => {
            let admin = SecretSigningKey::from_seed([1; 32]).public();
            check(
                bytes,
                |b| Capability::decode_secret(b, &admin, inside),
                |c| c.encode_secret().to_vec(),
            );
        }
        _ => check(bytes, Invitation::decode, |i| i.encode().to_vec()),
    }
});
