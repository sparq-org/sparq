use std::fs;

use sparq_lws_blob_fs::FsBlobStore;

#[test]
fn temporary_name_collision_preserves_the_existing_file_and_publishes() {
    // An isolated process gives the first temporary file a predictable name.
    let pid = std::process::id();
    let root = std::env::temp_dir().join(format!("lws-blob-collision-{pid}"));
    fs::create_dir(&root).unwrap();
    let store = FsBlobStore::open(&root).unwrap();
    let occupied = root.join("tmp").join(format!("{pid}-0"));
    fs::write(&occupied, b"existing").unwrap();

    let key = "b1-0123456789abcdef0123456789abcdef";
    let result = store.put(key, b"new");
    let published = store.get(key);
    let existing = fs::read(occupied);
    fs::remove_dir_all(root).unwrap();
    result.unwrap();
    assert_eq!(published.unwrap(), b"new");
    assert_eq!(existing.unwrap(), b"existing");
}
