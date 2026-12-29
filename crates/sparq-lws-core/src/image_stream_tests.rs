use super::*;
use std::collections::BTreeMap;

fn sample() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    fs::create_dir_all(at("index/named/0")).unwrap();
    fs::create_dir_all(at("index/named/10")).unwrap();
    fs::create_dir_all(at("index/empty")).unwrap();
    for (name, bytes) in [
        ("position", &b"0123.7"[..]),
        ("format.json", b"{}"),
        ("blob-keys.txt", b""),
        ("blob-keys.sha256", b"abc"),
        ("index/.marker", b"root-image x"),
        ("index/data.bin", &[7; 300]),
        ("index/named/0/data.bin", b"zero"),
        ("index/named/10/data.bin", b"ten"),
        // Beside the snapshot's own parts, so not sent.
        ("index.lock", b""),
    ] {
        fs::write(at(name), bytes).unwrap();
    }
    dir
}

fn stream(image: &Path, offset: u64) -> Vec<u8> {
    let mut all = Vec::new();
    send(image, offset, |piece| {
        assert!(!piece.is_empty());
        all.extend(piece);
        Ok(())
    })
    .unwrap();
    all
}

fn files(root: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
    let mut found = BTreeMap::new();
    walk(root, &mut |name, path, file| {
        found.insert(name.to_owned(), file.map(|_| fs::read(path).unwrap()));
        Ok(())
    })
    .unwrap();
    found
}

fn unpack(pieces: &[&[u8]]) -> io::Result<(tempfile::TempDir, bool)> {
    let dir = tempfile::tempdir().unwrap();
    let mut unpack = Unpack::new(dir.path().to_owned());
    for piece in pieces {
        unpack.push(piece)?;
    }
    Ok((dir, unpack.complete()))
}

#[test]
fn a_download_can_go_on_at_every_byte() {
    let image = sample();
    let all = stream(image.path(), 0);
    assert_eq!(length(image.path()).unwrap(), all.len() as u64);
    for cut in 0..=all.len() {
        let rest = stream(image.path(), cut as u64);
        assert!(rest == all[cut..], "offset {cut}");
        let dir = tempfile::tempdir().unwrap();
        let mut unpack = Unpack::new(dir.path().to_owned());
        unpack.push(&all[..cut]).unwrap();
        assert_eq!(unpack.offset(), cut as u64);
        assert_eq!(unpack.complete(), cut == all.len(), "offset {cut}");
        unpack.push(&rest).unwrap();
        assert!(unpack.complete());
        if cut % 50 == 0 {
            assert_eq!(files(dir.path()), files(image.path()));
            assert!(!dir.path().join("index.lock").exists());
        }
    }
    let bytes: Vec<_> = all.chunks(1).collect();
    let (dir, complete) = unpack(&bytes).unwrap();
    assert!(complete);
    assert_eq!(files(dir.path()), files(image.path()));
}

#[test]
fn a_large_file_is_sent_in_pieces() {
    let image = sample();
    let large: Vec<u8> = (0..PIECE * 3 + 17).map(|i| (i % 251) as u8).collect();
    fs::write(image.path().join("index/large"), &large).unwrap();
    let mut pieces = Vec::new();
    send(image.path(), 0, |piece| {
        pieces.push(piece);
        Ok(())
    })
    .unwrap();
    assert!(pieces.len() > 3 && pieces.iter().all(|p| p.len() <= 2 * PIECE));
    let pieces: Vec<_> = pieces.iter().map(Vec::as_slice).collect();
    let (dir, complete) = unpack(&pieces).unwrap();
    assert!(complete);
    assert_eq!(fs::read(dir.path().join("index/large")).unwrap(), large);
    // A sink that has gone away ends the reading.
    let mut calls = 0;
    let stopped = send(image.path(), 0, |_| {
        calls += 1;
        Err(io::ErrorKind::BrokenPipe.into())
    });
    assert_eq!(stopped.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    assert_eq!(calls, 1);
}

#[test]
fn no_changed_byte_goes_unnoticed() {
    let image = sample();
    let all = stream(image.path(), 0);
    let whole = files(image.path());
    for at in 0..all.len() {
        let mut bad = all.clone();
        bad[at] ^= 1;
        // A changed name can be another allowed one. Then the snapshot differs from the
        // original, which opening it finds.
        if let Ok((dir, true)) = unpack(&[&bad]) {
            let found = files_or_none(dir.path());
            assert_ne!(found.as_ref(), Some(&whole), "byte {at}");
        }
    }
    let mut longer = all.clone();
    longer.push(0);
    assert!(unpack(&[&longer]).is_err());
}

fn files_or_none(root: &Path) -> Option<BTreeMap<String, Option<Vec<u8>>>> {
    walk(root, &mut |_, _, _| Ok(())).ok()?;
    Some(files(root))
}

#[test]
fn names_stay_inside_the_snapshot() {
    let entry = |kind: u8, name: &str| {
        let mut bytes = MAGIC.to_vec();
        for (kind, name) in [(DIRECTORY, INDEX), (kind, name)] {
            bytes.push(kind);
            bytes.extend((name.len() as u16).to_le_bytes());
            bytes.extend(name.as_bytes());
        }
        if kind == FILE {
            bytes.extend(0u64.to_le_bytes());
            bytes.extend(Sha256::digest(b""));
        }
        unpack(&[&bytes]).map(|(_, complete)| assert!(!complete))
    };
    for name in ["index/a", "index/.sparq-store", "index/a..b", "position"] {
        entry(FILE, name).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
    entry(DIRECTORY, "index/named").unwrap();
    for name in [
        "",
        "/",
        "/etc/passwd",
        "..",
        "../index",
        "index/..",
        "index/../../x",
        "index/.",
        "index//a",
        "index/",
        "index\\..\\x",
        "index/a:b",
        "index/a\0",
        "index",
        "index.lock",
        "position/x",
        "other",
        "index/missing/a",
    ] {
        assert!(entry(FILE, name).is_err(), "{name:?}");
    }
    assert!(entry(DIRECTORY, "position").is_err());
    assert!(entry(7, "index/a").is_err());
    // The same name twice, and an end that comes too early.
    let mut twice = MAGIC.to_vec();
    twice.extend([DIRECTORY, 5, 0]);
    twice.extend(b"index");
    let once = twice.clone();
    twice.extend_from_slice(&once[MAGIC.len()..]);
    assert!(unpack(&[&twice]).is_err());
    let mut short = once;
    short.extend([END, 0, 0]);
    short.extend(2u64.to_le_bytes());
    assert!(unpack(&[&short]).is_err());
}

#[cfg(unix)]
#[test]
fn a_link_is_not_followed() {
    let image = sample();
    std::os::unix::fs::symlink("/etc", image.path().join("index/link")).unwrap();
    assert!(length(image.path()).is_err());
    assert!(send(image.path(), 0, |_| Ok(())).is_err());
}
