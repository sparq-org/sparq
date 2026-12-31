use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};

use sparq_lws_blob_fs::FsBlobStore;

const KEY: &str = "b1-0123456789abcdef0123456789abcdef";
const POOLED: &str = "$pool$b1-fedcba9876543210fedcba9876543210";

struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let root = std::env::temp_dir().join(format!(
                "lws-blob-fs-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&root) {
                Ok(()) => return Self(root),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("create test directory: {e}"),
            }
        }
    }

    fn open(&self) -> FsBlobStore {
        FsBlobStore::open(&self.0).unwrap()
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn invalid_keys_are_refused_by_every_operation_before_creating_paths() {
    let dir = Directory::new();
    let store = dir.open();
    let mut invalid = vec![
        String::new(),
        "../x".into(),
        dir.0.join("escape").to_str().unwrap().into(),
        "b1-../0123456789abcdef0123456789abc".into(),
        "b1-0123456789abcde/0123456789abcdef".into(),
        "b1-0123456789abcde\\0123456789abcdef".into(),
        "b1-0123456789abcdef0123456789abcde\0".into(),
        "b1-0123456789abcdef0123456789abcdeg".into(),
        "$pool$../x".into(),
        format!("$pool$$pool${KEY}"),
        KEY.to_uppercase(),
        KEY.replace('a', "A"),
        KEY.replace("b1-", "b2-"),
        KEY[..KEY.len() - 1].into(),
        format!("{KEY}0"),
        format!("{KEY}/child"),
        format!("{KEY}é"),
    ];
    invalid.extend(
        invalid
            .clone()
            .into_iter()
            .map(|key| format!("$pool${key}")),
    );
    for key in invalid {
        assert_eq!(
            store.put(&key, b"bad").unwrap_err().kind(),
            ErrorKind::InvalidInput,
            "{key:?}"
        );
        assert_eq!(
            store.get(&key).unwrap_err().kind(),
            ErrorKind::InvalidInput,
            "{key:?}"
        );
        assert_eq!(
            store.exists(&key).unwrap_err().kind(),
            ErrorKind::InvalidInput,
            "{key:?}"
        );
        assert_eq!(
            store.delete(&key).unwrap_err().kind(),
            ErrorKind::InvalidInput,
            "{key:?}"
        );
        assert_eq!(
            store.stat(&key).unwrap_err().kind(),
            ErrorKind::InvalidInput,
            "{key:?}"
        );
    }
    for name in ["objects", "pool", "tmp"] {
        assert_eq!(fs::read_dir(dir.0.join(name)).unwrap().count(), 0);
    }
    assert!(!dir.0.join("escape").exists());
}

#[test]
fn exists_rejects_a_directory_in_place_of_a_pooled_blob() {
    let dir = Directory::new();
    let store = dir.open();
    fs::create_dir_all(dir.0.join("pool/fe").join(POOLED)).unwrap();
    assert_eq!(
        store.exists(POOLED).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
}

#[test]
fn layout_reopen_and_delete() {
    let dir = Directory::new();
    let store = dir.open();
    assert!(!store.exists(KEY).unwrap());
    assert_eq!(store.get(KEY).unwrap_err().kind(), ErrorKind::NotFound);
    store.put(KEY, b"persistent\0bytes").unwrap();
    store.put(POOLED, b"pooled").unwrap();
    let object = dir.0.join("objects/01/23").join(KEY);
    let pooled = dir.0.join("pool/fe").join(POOLED);
    assert_eq!(fs::read(&object).unwrap(), b"persistent\0bytes");
    assert_eq!(fs::read(&pooled).unwrap(), b"pooled");
    assert!(store.exists(KEY).unwrap());
    drop(store);
    let store = dir.open();
    assert_eq!(store.get(KEY).unwrap(), b"persistent\0bytes");
    assert_eq!(store.get(POOLED).unwrap(), b"pooled");
    let listing = store.list().unwrap();
    assert!(listing.foreign.is_empty());
    let entries = listing.blobs;
    assert_eq!(entries.len(), 2);
    for (key, path) in [(KEY, object), (POOLED, pooled)] {
        let entry = entries.iter().find(|entry| entry.key == key).unwrap();
        assert_eq!(entry.generation, None);
        assert_eq!(
            entry.last_modified,
            Some(fs::metadata(path).unwrap().modified().unwrap())
        );
        assert_eq!(
            store.stat(key).unwrap().unwrap().last_modified,
            entry.last_modified
        );
    }
    store.delete(KEY).unwrap();
    store.delete(KEY).unwrap();
    store.delete(POOLED).unwrap();
    assert!(!store.exists(KEY).unwrap());
    assert!(store.stat(KEY).unwrap().is_none());
    drop(store);
    assert!(dir.open().list().unwrap().blobs.is_empty());
}

#[test]
fn existing_key_is_refused_without_changing_bytes_or_mtime() {
    let dir = Directory::new();
    let store = dir.open();
    for key in [KEY, POOLED] {
        store.put(key, b"original").unwrap();
        let modified = store.stat(key).unwrap().unwrap().last_modified;
        for bytes in [b"replacement".as_slice(), b"original"] {
            assert_eq!(
                store.put(key, bytes).unwrap_err().kind(),
                ErrorKind::AlreadyExists
            );
            assert_eq!(store.get(key).unwrap(), b"original");
            assert_eq!(store.stat(key).unwrap().unwrap().last_modified, modified);
        }
    }
    assert_eq!(fs::read_dir(dir.0.join("tmp")).unwrap().count(), 0);
}

#[test]
fn open_sweeps_temporary_leftovers_and_list_skips_them() {
    let dir = Directory::new();
    let store = dir.open();
    store.put(KEY, b"keep").unwrap();
    let temporary = dir.0.join("tmp");
    fs::write(temporary.join("abandoned"), b"partial").unwrap();
    fs::write(temporary.join(POOLED), b"unpublished").unwrap();
    fs::create_dir(temporary.join("leftover-directory")).unwrap();
    fs::write(temporary.join("leftover-directory/file"), b"partial").unwrap();
    assert_eq!(
        store
            .list()
            .unwrap()
            .blobs
            .iter()
            .map(|entry| entry.key.as_str())
            .collect::<Vec<_>>(),
        [KEY]
    );
    drop(store);
    let reopened = dir.open();
    assert_eq!(fs::read_dir(temporary).unwrap().count(), 0);
    assert_eq!(reopened.get(KEY).unwrap(), b"keep");
    assert!(!reopened.exists(POOLED).unwrap());
}

#[test]
fn concurrent_distinct_puts_share_fanout_without_losing_bytes() {
    let dir = Directory::new();
    let store = Arc::new(dir.open());
    let barrier = Arc::new(Barrier::new(16));
    std::thread::scope(|scope| {
        for i in 0..16 {
            let (store, barrier) = (store.clone(), barrier.clone());
            scope.spawn(move || {
                let key = format!("{}b1-{i:032x}", if i % 2 == 0 { "" } else { "$pool$" });
                barrier.wait();
                store.put(&key, &[i]).unwrap();
                assert_eq!(store.get(&key).unwrap(), [i]);
            });
        }
    });
    assert_eq!(store.list().unwrap().blobs.len(), 16);
    assert_eq!(fs::read_dir(dir.0.join("tmp")).unwrap().count(), 0);
}

#[test]
fn concurrent_same_key_has_one_winner_across_independent_handles() {
    let dir = Directory::new();
    let store = dir.open();
    let barrier = Barrier::new(12);
    let winners = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for i in 0..12 {
            let (store, barrier) = (store.clone(), &barrier);
            handles.push(scope.spawn(move || {
                barrier.wait();
                match store.put(KEY, &[i]) {
                    Ok(()) => Some(i),
                    Err(e) => {
                        assert_eq!(e.kind(), ErrorKind::AlreadyExists);
                        None
                    }
                }
            }));
        }
        handles
            .into_iter()
            .filter_map(|h| h.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(winners.len(), 1);
    assert_eq!(store.get(KEY).unwrap(), winners);
    assert_eq!(store.list().unwrap().blobs.len(), 1);
    assert_eq!(fs::read_dir(dir.0.join("tmp")).unwrap().count(), 0);
}

#[test]
fn nested_root_is_created_and_io_errors_propagate() {
    let dir = Directory::new();
    let root = dir.0.join("nested/root");
    let store = FsBlobStore::open(&root).unwrap();
    fs::write(root.join("objects/01"), b"blocks fanout").unwrap();
    assert!(store.put(KEY, b"body").is_err());
    assert_eq!(fs::read_dir(root.join("tmp")).unwrap().count(), 0);
    drop(store);
    assert!(FsBlobStore::open(root.join("objects/01")).is_err());
}

#[test]
fn misplaced_valid_keys_are_foreign_and_never_listed_as_blobs() {
    let dir = Directory::new();
    let store = dir.open();
    store.put(KEY, b"real").unwrap();
    store.put(POOLED, b"pooled").unwrap();
    let wrong_leaf = dir.0.join("objects/01/24");
    fs::create_dir(&wrong_leaf).unwrap();
    let mut foreign = vec![
        wrong_leaf.join(KEY),
        dir.0.join("objects/01/23").join(POOLED),
        dir.0.join("pool/fe").join(KEY),
        dir.0.join("objects").join(KEY),
    ];
    for path in &foreign {
        fs::write(path, b"misplaced").unwrap();
    }
    foreign.sort();
    let listing = store.list().unwrap();
    assert_eq!(listing.foreign, foreign);
    assert_eq!(
        listing
            .blobs
            .iter()
            .map(|blob| blob.key.as_str())
            .collect::<Vec<_>>(),
        [POOLED, KEY]
    );
}

#[test]
fn foreign_files_and_directories_do_not_hide_real_blobs() {
    let dir = Directory::new();
    let store = dir.open();
    store.put(KEY, b"real").unwrap();
    store.put(POOLED, b"pooled").unwrap();
    let mut foreign = Vec::new();
    for leaf in ["objects/01/23", "pool/fe"] {
        let stray_file = dir.0.join(leaf).join(".DS_Store");
        fs::write(&stray_file, b"foreign").unwrap();
        foreign.push(stray_file);
        // A valid key name still must not turn a directory into a blob.
        let stray_dir = dir.0.join(leaf).join("b1-0123456789abcdef0123456789abcdee");
        fs::create_dir(&stray_dir).unwrap();
        fs::write(stray_dir.join(KEY), b"not a blob").unwrap();
        foreign.push(stray_dir);
    }
    let stray_dir = dir.0.join("objects/foreign");
    fs::create_dir(&stray_dir).unwrap();
    foreign.push(stray_dir);
    let stray_file = dir.0.join("pool/.DS_Store");
    fs::write(&stray_file, b"foreign").unwrap();
    foreign.push(stray_file);
    foreign.sort();
    let listing = store.list().unwrap();
    assert_eq!(listing.foreign, foreign);
    assert_eq!(
        listing
            .blobs
            .iter()
            .map(|blob| blob.key.as_str())
            .collect::<Vec<_>>(),
        [POOLED, KEY]
    );
    assert_eq!(store.get(KEY).unwrap(), b"real");
    assert_eq!(store.get(POOLED).unwrap(), b"pooled");
}

#[test]
fn listing_still_propagates_filesystem_errors() {
    let dir = Directory::new();
    let store = dir.open();
    fs::remove_dir(dir.0.join("objects")).unwrap();
    assert_eq!(store.list().unwrap_err().kind(), ErrorKind::NotFound);
}

#[cfg(unix)]
#[test]
fn non_utf8_names_and_symlinks_are_foreign() {
    use std::os::unix::{ffi::OsStringExt, fs::symlink};

    let dir = Directory::new();
    let store = dir.open();
    store.put(KEY, b"real").unwrap();
    let leaf = dir.0.join("objects/01/23");
    let non_utf8 = leaf.join(std::ffi::OsString::from_vec(vec![0xff]));
    fs::write(&non_utf8, b"foreign").unwrap();
    let linked_file = leaf.join("b1-0123456789abcdef0123456789abcdee");
    symlink(leaf.join(KEY), &linked_file).unwrap();
    let linked_dir = dir.0.join("pool/01");
    symlink(&leaf, &linked_dir).unwrap();
    let listing = store.list().unwrap();
    let mut foreign = vec![non_utf8, linked_file, linked_dir];
    foreign.sort();
    assert_eq!(listing.foreign, foreign);
    assert_eq!(listing.blobs.len(), 1);
    assert_eq!(listing.blobs[0].key, KEY);
}

#[test]
fn envelope_keys_share_layout_validation_and_reopen() {
    let dir = Directory::new();
    for (key, relative) in [
        ("e1-0123456789abcdef0123456789abcdef", "objects/01/23"),
        ("$pool$e1-0123456789abcdef0123456789abcdef", "pool/01"),
    ] {
        dir.open().put(key, b"envelope bytes").unwrap();
        assert_eq!(
            fs::read(dir.0.join(relative).join(key)).unwrap(),
            b"envelope bytes"
        );
        let store = dir.open();
        assert_eq!(store.get(key).unwrap(), b"envelope bytes");
        assert!(store.exists(key).unwrap());
        assert_eq!(store.stat(key).unwrap().unwrap().key, key);
        let listing = store.list().unwrap();
        assert!(listing.foreign.is_empty());
        assert!(listing.blobs.iter().any(|entry| entry.key == key));
        store.delete(key).unwrap();
        assert!(!store.exists(key).unwrap());
    }
}

#[cfg(unix)]
#[test]
fn created_directories_are_owner_only_and_existing_ones_keep_their_mode() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Directory::new();
    let root = dir.0.join("data/blobs");
    fs::create_dir_all(root.join("pool")).unwrap();
    fs::set_permissions(root.join("pool"), fs::Permissions::from_mode(0o750)).unwrap();
    let store = FsBlobStore::open(&root).unwrap();
    store.put(KEY, b"body").unwrap();
    store.put(POOLED, b"body").unwrap();
    let mode = |path: &str| fs::metadata(root.join(path)).unwrap().permissions().mode() & 0o777;
    for path in ["objects", "objects/01", "objects/01/23", "pool/fe", "tmp"] {
        assert_eq!(mode(path), 0o700, "{path}");
    }
    assert_eq!(mode("pool"), 0o750);
    // Missing parents are created the same way.
    let nested = dir.0.join("new/blobs");
    FsBlobStore::open(&nested).unwrap();
    for path in [nested.parent().unwrap(), &nested] {
        let mode = fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "{}", path.display());
    }
}

#[test]
fn open_rejects_files_in_place_of_storage_directories() {
    for name in ["objects", "pool", "tmp"] {
        let dir = Directory::new();
        let path = dir.0.join(name);
        fs::write(&path, b"existing").unwrap();
        assert!(FsBlobStore::open(&dir.0).is_err(), "{name}");
        assert_eq!(fs::read(path).unwrap(), b"existing");
    }
}

#[test]
fn stat_rejects_a_directory_in_place_of_a_blob() {
    let dir = Directory::new();
    let store = dir.open();
    fs::create_dir_all(dir.0.join("objects/01/23").join(KEY)).unwrap();
    assert_eq!(store.stat(KEY).unwrap_err().kind(), ErrorKind::InvalidData);
}

#[cfg(unix)]
#[test]
fn foreign_symlinks_cannot_supply_blob_bytes_or_metadata() {
    let dir = Directory::new();
    let store = dir.open();
    store.put(KEY, b"original").unwrap();
    let leaf = dir.0.join("pool/fe");
    fs::create_dir(&leaf).unwrap();
    std::os::unix::fs::symlink(dir.0.join("objects/01/23").join(KEY), leaf.join(POOLED)).unwrap();
    assert_eq!(store.list().unwrap().foreign, [leaf.join(POOLED)]);
    assert_eq!(
        store.exists(POOLED).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(
        store.get(POOLED).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(
        store.stat(POOLED).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
}

#[test]
fn delete_propagates_unlink_errors() {
    let dir = Directory::new();
    let store = dir.open();
    let path = dir.0.join("pool/fe").join(POOLED);
    fs::create_dir_all(&path).unwrap();
    assert!(store.delete(POOLED).is_err());
    assert!(path.is_dir());
}

#[test]
fn listing_stops_at_unexpected_fanout_directories() {
    let dir = Directory::new();
    let store = dir.open();
    let mut unexpected = ["objects/abc", "objects/zz", "pool/fe/01"].map(|p| dir.0.join(p));
    for path in &unexpected {
        fs::create_dir_all(path).unwrap();
        fs::write(path.join("stray"), b"foreign").unwrap();
    }
    unexpected.sort();
    let listing = store.list().unwrap();
    assert_eq!(listing.foreign, unexpected);
    assert!(listing.blobs.is_empty());
}

#[test]
fn missing_temporary_directory_returns_an_error_without_retrying() {
    let dir = Directory::new();
    let store = dir.open();
    fs::remove_dir(dir.0.join("tmp")).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let writer = store.clone();
    let worker = std::thread::spawn(move || tx.send(writer.put(KEY, b"body")).unwrap());
    let result = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
    worker.join().unwrap();
    assert_eq!(result.unwrap_err().kind(), ErrorKind::NotFound);
    assert!(!store.exists(KEY).unwrap());
}

#[cfg(unix)]
#[test]
fn put_preserves_fanout_creation_errors() {
    use std::os::unix::fs::PermissionsExt;

    let dir = Directory::new();
    let store = dir.open();
    let objects = dir.0.join("objects");
    fs::set_permissions(&objects, fs::Permissions::from_mode(0o500)).unwrap();
    // A privileged caller may still be able to create the directory.
    let probe = objects.join("probe");
    let expected = fs::create_dir(&probe);
    let result = store.put(KEY, b"body");
    fs::set_permissions(&objects, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        result.err().map(|e| e.kind()),
        expected.err().map(|e| e.kind())
    );
    assert_eq!(store.exists(KEY).unwrap(), probe.is_dir());
}
