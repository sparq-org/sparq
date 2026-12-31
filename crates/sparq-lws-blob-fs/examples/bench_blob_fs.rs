//! Writing, reading, listing and deleting blobs in a directory. Prints `metric_us` lines
//! per blob, the least of three passes over all of them. `put` and `delete` sync the
//! disk, so they measure the one under the directory as much as this crate.
//!
//! Run: `cargo run -p sparq-lws-blob-fs --release --example bench_blob_fs -- <new directory> [blobs]`

use sparq_lws_blob_fs::FsBlobStore;
use std::time::Instant;

const BYTES: usize = 4096;

fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let root = std::path::PathBuf::from(args.next().expect("usage: <new directory> [blobs]"));
    std::fs::create_dir(&root)?;
    let blobs: usize = args.next().map_or(256, |n| n.parse().expect("the number of blobs"));
    let store = FsBlobStore::open(&root)?;

    let mut best = [f64::MAX; 4];
    for pass in 0..3 {
        // A key is never used twice, not even after its blob is deleted. The first two
        // digits choose the directory.
        let keys: Vec<String> =
            (0..blobs).map(|i| format!("b1-{:02x}{pass:06x}{i:024x}", i % 256)).collect();
        let body = |i: usize| vec![i as u8; BYTES];
        let mut record = |metric: usize, start: Instant| {
            best[metric] = best[metric].min(start.elapsed().as_secs_f64() * 1e6 / blobs as f64);
        };

        let start = Instant::now();
        for (i, key) in keys.iter().enumerate() {
            store.put(key, &body(i))?;
        }
        record(0, start);
        let start = Instant::now();
        for (i, key) in keys.iter().enumerate() {
            assert!(store.get(key)? == body(i));
        }
        record(1, start);
        let start = Instant::now();
        assert_eq!(store.list()?.blobs.len(), blobs);
        record(2, start);
        let start = Instant::now();
        for key in &keys {
            store.delete(key)?;
        }
        record(3, start);
    }
    for (name, us) in ["put", "get", "list", "delete"].iter().zip(best) {
        println!("{name}_us {us:.1}");
    }
    std::fs::remove_dir_all(root)
}
