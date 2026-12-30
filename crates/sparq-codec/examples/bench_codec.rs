//! Decode throughput of each codec through `sparq_codec::Reader`, against the plain path.
//!
//! `cargo run --release -p sparq-codec --example bench_codec [--features zlib-ng]`

use sparq_codec::{Codec, Reader, Writer};
use std::io::Write;
use std::time::Instant;

const LINES: usize = 1_000_000;
const RUNS: usize = 5;

fn main() -> std::io::Result<()> {
    let mut text = Vec::new();
    for i in 0..LINES {
        writeln!(
            text,
            "<http://ex/s{i}> <http://ex/p{}> \"value {i}\" .",
            i % 50
        )?;
    }
    println!("codec\tcompressed_bytes\tbest_s\tdecoded_MB_per_s");
    for codec in [
        None,
        Some(Codec::Gzip),
        Some(Codec::Bzip2),
        Some(Codec::Zstd),
    ] {
        let mut w = Writer::new(Vec::new(), codec)?;
        w.write_all(&text)?;
        let packed = w.finish()?;
        let mut best = f64::INFINITY;
        for _ in 0..RUNS {
            let start = Instant::now();
            let n = std::io::copy(&mut Reader::new(&packed[..])?, &mut std::io::sink())?;
            best = best.min(start.elapsed().as_secs_f64());
            assert_eq!(n, text.len() as u64);
        }
        let name = codec.map_or("plain".into(), |c| format!("{c:?}").to_lowercase());
        let rate = text.len() as f64 / 1e6 / best;
        println!("{name}\t{}\t{best:.4}\t{rate:.0}", packed.len());
    }
    Ok(())
}
