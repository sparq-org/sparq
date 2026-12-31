//! Sealing and opening one stored blob, by size, and wrapping a pod's data key with the
//! local key provider. Prints `metric_us` lines, the least of twenty runs each.
//!
//! Run: `cargo run -p sparq-lws-crypt --release --example bench_crypt`

use sparq_lws_crypt::{open, seal, Dek, KeyContext, KeyProvider, LocalKeyProvider, SecretKey};
use std::io::Write;
use std::time::Instant;

fn time<T>(name: &str, run: impl Fn() -> T) -> T {
    let mut best = f64::MAX;
    let mut result = run();
    for _ in 0..20 {
        let start = Instant::now();
        let output = run();
        best = best.min(start.elapsed().as_secs_f64() * 1e6);
        result = output; // drops the one before, outside the timed part
    }
    println!("{name}_us {best:.1}");
    result
}

fn main() {
    let dek = Dek::new(SecretKey::from_bytes([1; 32]), [2; 16], 0).unwrap();
    for (name, bytes) in [("1k", 1 << 10), ("64k", 1 << 16), ("4m", 1 << 22)] {
        let body = vec![0x5a; bytes];
        let sealed = time(&format!("seal_{name}"), || seal(&dek, "blob", &body).unwrap());
        let opened = time(&format!("open_{name}"), || open(&dek, "blob", &sealed).unwrap());
        assert!(opened == body);
        assert!(open(&dek, "another", &sealed).is_err());
    }

    // The file has the mode that the provider asks for.
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(&[3; 32]).unwrap();
    let provider = LocalKeyProvider::from_file(file.path()).unwrap();
    let context = KeyContext {
        pod: "https://pods.example/alice/".into(),
        scheme: "b1".into(),
    };
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let (key, wrapped) = time("generate_data_key", || {
        runtime.block_on(provider.generate_data_key(&context)).unwrap()
    });
    let unwrapped = time("unwrap_data_key", || {
        runtime.block_on(provider.unwrap(&wrapped, &context)).unwrap()
    });
    assert!(unwrapped.as_bytes() == key.as_bytes());
}
