//! Keyed authentication of `.spqv` files (issue #4421): what `open_authenticated` refuses, and
//! that tagging changes nothing for a plain open.
#![cfg(feature = "authenticated")]

use sparq_core::Graph;
use sparq_vectors::{StreamingWriter, VectorStore};
use std::path::{Path, PathBuf};

const KEY: [u8; 32] = [7; 32];
const OTHER_KEY: [u8; 32] = [8; 32];

/// A directory of its own for each test, removed when dropped.
struct Dir(PathBuf);

impl Dir {
    fn new(test: &str) -> Dir {
        let dir =
            std::env::temp_dir().join(format!("sparq-vectors-auth-{}-{test}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn graph() -> Graph {
    Graph::load_str("<urn:a> <urn:p> <urn:b> .", "turtle").unwrap()
}

fn tag_path(store: &Path) -> PathBuf {
    let mut path = store.as_os_str().to_os_string();
    path.push(".tag");
    path.into()
}

fn build(path: &Path, vectors: &[(u32, [f32; 2])]) -> VectorStore {
    let mut store = VectorStore::create(path, 2)
        .unwrap()
        .with_fingerprint(&graph());
    for (id, vector) in vectors {
        store.put(*id, vector).unwrap();
    }
    store.finalize().unwrap();
    store
}

const VECTORS: [(u32, [f32; 2]); 2] = [(9, [1.0, 0.0]), (4, [0.5, -2.0])];

fn refused<T>(opened: Result<T, String>, why: &str, case: &str) {
    match opened {
        Ok(_) => panic!("{case}: opened"),
        Err(e) => assert!(e.contains(why), "{case}: {e}"),
    }
}

#[test]
fn a_tagged_store_opens_with_its_key() {
    let dir = Dir::new("roundtrip");
    let path = dir.path("s.spqv");
    let store = build(&path, &VECTORS);
    let before = std::fs::read(&path).unwrap();
    let tag = store.write_authentication_tag(&KEY).unwrap();

    assert_eq!(std::fs::read(tag_path(&path)).unwrap(), tag);
    // The store itself is as any build wrote and reads it.
    assert_eq!(std::fs::read(&path).unwrap(), before);

    for opened in [
        VectorStore::open_authenticated(&path, &KEY).unwrap(),
        VectorStore::open_from_bytes_authenticated(before, &tag, &KEY).unwrap(),
        VectorStore::open(&path).unwrap(),
    ] {
        assert_eq!(
            opened.iter().collect::<Vec<_>>(),
            store.iter().collect::<Vec<_>>()
        );
        assert_eq!(opened.get(4), Some(&[0.5, -2.0][..]));
        opened.check_graph(&graph()).unwrap();
    }
    // An authenticated handle can be tagged again, as when the key changes.
    let opened = VectorStore::open_authenticated(&path, &KEY).unwrap();
    opened.write_authentication_tag(&OTHER_KEY).unwrap();
    VectorStore::open_authenticated(&path, &OTHER_KEY).unwrap();
    refused(
        VectorStore::open_authenticated(&path, &KEY),
        "authentication failed",
        "the replaced key",
    );
}

/// The attack of the issue: a well-formed store naming the graph it was never built from.
#[test]
fn a_forged_store_passes_the_plain_open_only() {
    let dir = Dir::new("forged");
    let path = dir.path("s.spqv");
    build(&path, &VECTORS)
        .write_authentication_tag(&KEY)
        .unwrap();
    build(&path, &[(9, [-1.0, 0.0])]);

    let forged = VectorStore::open(&path).unwrap();
    forged.check_graph(&graph()).unwrap();
    refused(
        VectorStore::open_authenticated(&path, &KEY),
        "authentication failed",
        "the old tag",
    );
    forged.write_authentication_tag(&OTHER_KEY).unwrap();
    refused(
        VectorStore::open_authenticated(&path, &KEY),
        "authentication failed",
        "a tag under another key",
    );
}

#[test]
fn every_changed_byte_and_every_other_length_is_refused() {
    let dir = Dir::new("altered");
    let path = dir.path("s.spqv");
    let tag = build(&path, &VECTORS)
        .write_authentication_tag(&KEY)
        .unwrap();
    let good = std::fs::read(&path).unwrap();
    let check = |bytes: &[u8], case: &str| {
        std::fs::write(&path, bytes).unwrap();
        refused(
            VectorStore::open_authenticated(&path, &KEY),
            "authentication failed",
            case,
        );
        refused(
            VectorStore::open_from_bytes_authenticated(bytes.to_vec(), &tag, &KEY),
            "authentication failed",
            case,
        );
    };
    for i in 0..good.len() {
        let mut bytes = good.clone();
        bytes[i] ^= 1;
        check(&bytes, &format!("byte {i}"));
        check(&good[..i], &format!("cut to {i}"));
    }
    for extra in [&[0][..], &[0; 4], &tag] {
        check(&[&good, extra].concat(), "trailing data");
    }
    std::fs::write(&path, &good).unwrap();
    VectorStore::open_authenticated(&path, &KEY).unwrap();
}

/// A length no memory can hold is an error like any other.
#[test]
#[cfg(target_os = "linux")]
fn a_file_too_large_for_memory_is_refused() {
    // Under this setting the kernel grants any allocation, and the test would fill memory.
    if std::fs::read_to_string("/proc/sys/vm/overcommit_memory").is_ok_and(|v| v.trim() == "1") {
        return;
    }
    let dir = Dir::new("sparse");
    let path = dir.path("s.spqv");
    build(&path, &VECTORS)
        .write_authentication_tag(&KEY)
        .unwrap();
    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(8 << 40).unwrap();
    refused(
        VectorStore::open_authenticated(&path, &KEY),
        "out of memory",
        "8 TiB",
    );
}

#[test]
fn a_missing_or_malformed_tag_is_refused() {
    let dir = Dir::new("tag");
    let path = dir.path("s.spqv");
    let store = build(&path, &VECTORS);
    refused(
        VectorStore::open_authenticated(&path, &KEY),
        "authentication tag",
        "no tag",
    );
    let tag = store.write_authentication_tag(&KEY).unwrap();
    let long = [&tag[..], &[0]].concat();
    for bad in [&[][..], &tag[..31], &long] {
        std::fs::write(tag_path(&path), bad).unwrap();
        refused(
            VectorStore::open_authenticated(&path, &KEY),
            "not 32 bytes long",
            &format!("a tag of {} bytes", bad.len()),
        );
    }
    for i in 0..tag.len() {
        let mut bad = tag;
        bad[i] ^= 0x80;
        std::fs::write(tag_path(&path), bad).unwrap();
        refused(
            VectorStore::open_authenticated(&path, &KEY),
            "authentication failed",
            &format!("tag byte {i}"),
        );
    }
}

/// What was checked is what is served, whatever happens to the file afterwards.
#[test]
fn a_later_change_to_the_file_does_not_reach_an_open_store() {
    let dir = Dir::new("later");
    let path = dir.path("s.spqv");
    build(&path, &VECTORS)
        .write_authentication_tag(&KEY)
        .unwrap();
    let store = VectorStore::open_authenticated(&path, &KEY).unwrap();
    // In place, so a mapping of the file would see it.
    use std::io::{Seek, SeekFrom, Write};
    let mut file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.seek(SeekFrom::Start(56)).unwrap();
    file.write_all(&9.0f32.to_le_bytes()).unwrap();
    file.sync_all().unwrap();
    assert_eq!(
        VectorStore::open(&path).unwrap().get(9),
        Some(&[9.0, 0.0][..])
    );
    assert_eq!(store.get(9), Some(&[1.0, 0.0][..]));
}

#[test]
fn a_streamed_store_takes_the_same_tag() {
    let dir = Dir::new("streamed");
    let in_ram = build(&dir.path("a.spqv"), &VECTORS);
    let path = dir.path("b.spqv");
    let mut writer = StreamingWriter::create_with_fingerprint(&path, 2, &graph()).unwrap();
    for (id, vector) in VECTORS {
        writer.put(id, &vector).unwrap();
    }
    let streamed = writer.finalize().unwrap();
    assert_eq!(
        streamed.write_authentication_tag(&KEY).unwrap(),
        in_ram.write_authentication_tag(&KEY).unwrap()
    );
    VectorStore::open_authenticated(&path, &KEY).unwrap();
}

/// Tags are stored beside files, so what one is computed over must not change unnoticed.
#[test]
fn the_tag_is_the_documented_digest_of_the_file() {
    let dir = Dir::new("pinned");
    let path = dir.path("s.spqv");
    let tag = build(&path, &VECTORS)
        .write_authentication_tag(&KEY)
        .unwrap();
    let mac_key = blake3::derive_key("sparq-vectors 2026-12-24 .spqv whole-file tag v1", &KEY);
    let file = std::fs::read(&path).unwrap();
    assert_eq!(blake3::keyed_hash(&mac_key, &file), tag);
}

#[test]
fn only_a_finalized_file_can_be_tagged() {
    let dir = Dir::new("phase");
    let path = dir.path("s.spqv");
    let mut store = VectorStore::create(&path, 2).unwrap();
    store.put(1, &[1.0, 0.0]).unwrap();
    refused(store.write_authentication_tag(&KEY), "finalize", "building");
    store.finalize().unwrap();
    let bytes = std::fs::read(&path).unwrap();
    refused(
        VectorStore::open_from_bytes(bytes)
            .unwrap()
            .write_authentication_tag(&KEY),
        "no path",
        "from bytes",
    );
    #[cfg(feature = "delta")]
    {
        store.add(2, &[0.0, 1.0]).unwrap();
        refused(store.write_authentication_tag(&KEY), "delta", "delta");
    }
    assert!(!tag_path(&path).exists());
}
