// What replicas of a SPARQL-CRDT dataset take from each other: envelopes, summaries and
// snapshots. #2625.
//
// Anything is refused without a panic. What is accepted has one encoding. Replicas that
// accepted the same envelopes hold the same dataset: in every order, after a restart, and
// when half of them came as a snapshot.
//
// The first byte says what the rest is, so that all of it stays readable text:
//   e  envelopes, one on each line
//   h  a summary
//   s  the payload of a snapshot, without its checksum
#![no_main]

use libfuzzer_sys::fuzz_target;
use sha2::{Digest, Sha256};
use sparq_crdt::{Admission, DatasetId, DeltaEnvelope, Limits, Replica, ReplicaId, Snapshot};
use sparq_crdt::{CausalSummary, SyncHello};

/// The dataset and the epoch of the fixtures in `crates/sparq-crdt/tests/fixtures`.
fn admission() -> Admission {
    Admission::new(DatasetId::new("https://ex.test/datasets/team").unwrap(), 3)
}

/// Little enough that a short input reaches each limit.
fn limits() -> Limits {
    Limits {
        max_envelope_bytes: 2 << 10,
        max_snapshot_bytes: 8 << 10,
        max_hello_bytes: 1 << 10,
        max_adds: 4,
        max_removes: 4,
        max_dots_per_remove: 3,
        max_quad_bytes: 256,
        max_clock_entries: 4,
        max_cloud_dots: 6,
        max_store_entries: 6,
        max_dots_per_quad: 3,
    }
}

/// The file of a snapshot, with the checksum that its payload needs.
fn snapshot_file(payload: &[u8]) -> Vec<u8> {
    let kind = [3];
    let length = u32::try_from(payload.len()).unwrap().to_be_bytes();
    let digest = Sha256::new()
        .chain_update(kind)
        .chain_update(length)
        .chain_update(payload)
        .finalize();
    [b"SPQCSNP1", &kind[..], &length, &digest, payload].concat()
}

fn replica(dir: &tempfile::TempDir, name: &str) -> Replica {
    let dir = dir.path().join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let id = ReplicaId::new(name).unwrap();
    Replica::open(&dir, id, admission(), limits()).unwrap()
}

/// A replica with `envelopes`, and whether it took all of them.
fn after<'a>(
    dir: &tempfile::TempDir,
    name: &str,
    envelopes: impl Iterator<Item = &'a [u8]>,
) -> (Replica, bool) {
    let mut replica = replica(dir, name);
    let mut all = true;
    for bytes in envelopes {
        let before = (replica.state().clone(), replica.frontier().clone());
        if replica.receive(bytes).is_err() {
            all = false;
            assert_eq!(
                before,
                (replica.state().clone(), replica.frontier().clone())
            );
        }
    }
    (replica, all)
}

fn converge(envelopes: &[&[u8]]) {
    let dir = tempfile::tempdir().unwrap();
    let (mut forward, all) = after(&dir, "forward", envelopes.iter().copied());
    let snapshot = forward.snapshot().unwrap();
    let encoded = snapshot.encode();
    // A replica never holds more than fits into a snapshot that others take.
    let decoded = Snapshot::decode(&encoded, &admission(), &limits()).unwrap();
    assert_eq!(decoded.encode(), encoded);

    drop(forward);
    forward = replica(&dir, "forward");
    assert_eq!(forward.snapshot().unwrap().encode(), encoded);
    forward.checkpoint(&CausalSummary::new()).unwrap();
    drop(forward);
    forward = replica(&dir, "forward");
    assert_eq!(forward.snapshot().unwrap().encode(), encoded);

    if !all {
        return;
    }
    let (backward, all) = after(&dir, "backward", envelopes.iter().rev().copied());
    if all {
        assert_eq!(backward.state(), forward.state());
        assert_eq!(backward.frontier(), forward.frontier());
    }
    let (first, second) = envelopes.split_at(envelopes.len() / 2);
    let (mut first, _) = after(&dir, "first", first.iter().copied());
    let (second, all) = after(&dir, "second", second.iter().copied());
    if all && first.join_snapshot(&second.snapshot().unwrap()).is_ok() {
        assert_eq!(first.state(), forward.state());
        assert_eq!(first.frontier(), forward.frontier());
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((kind, bytes)) = data.split_first() else {
        return;
    };
    match kind {
        b's' => {
            let file = snapshot_file(bytes);
            if let Ok(snapshot) = Snapshot::decode(&file, &admission(), &limits()) {
                assert_eq!(snapshot.encode(), file);
                let dir = tempfile::tempdir().unwrap();
                let mut replica = replica(&dir, "joined");
                if replica.join_snapshot(&snapshot).is_ok() {
                    assert_eq!(replica.state().store(), snapshot.store());
                }
            }
        }
        b'h' => {
            if let Ok(hello) = SyncHello::decode(bytes, &admission(), &limits()) {
                assert_eq!(hello.encode(), bytes);
            }
        }
        _ => {
            let lines = bytes.split(|b| *b == b'\n').take(8);
            let envelopes: Vec<&[u8]> = lines
                .filter(|line| {
                    let decoded = DeltaEnvelope::decode(line, &admission(), &limits());
                    decoded.is_ok_and(|envelope| {
                        assert_eq!(envelope.encode(), *line);
                        true
                    })
                })
                .collect();
            if !envelopes.is_empty() {
                converge(&envelopes);
            }
        }
    }
});
