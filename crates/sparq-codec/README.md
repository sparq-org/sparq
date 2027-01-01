# sparq-codec

Opens and writes possibly compressed files for [sparq](https://github.com/sparq-org/sparq):
gzip, bzip2 and zstd, streamed. `sparq-cli` and `sparq-hdt` both read and write through it.

## 🚀 Quickstart

```rust
use sparq_codec::{open, Codec, Writer};
use std::io::{Read, Write};

fn main() -> std::io::Result<()> {
    let path = std::env::temp_dir().join(format!("sparq-codec-{}.nt.zst", std::process::id()));

    // Writing: the output file's extension picks the codec.
    let file = std::fs::File::create(&path)?;
    let mut out = Writer::new(file, Codec::from_path(&path))?;
    out.write_all(b"<urn:s> <urn:p> <urn:o> .\n")?;
    out.finish()?; // writes the trailer

    // Reading: the content picks the codec.
    let mut text = String::new();
    open(&path)?.read_to_string(&mut text)?;
    assert_eq!(text, "<urn:s> <urn:p> <urn:o> .\n");
    std::fs::remove_file(path)
}
```

## ✨ Features

- **Reading detects by content.** `open(path)` and `Reader::new(stream)` look at the first
  bytes, so a misnamed file still loads. Short reads are handled, and the bytes looked at are
  handed on, so pipes work.
- **A cut-off compressed file is an error.** When a file is empty or too short for its magic
  number, `open` goes by the name: an empty `.gz` is truncated, not an empty document.
- **Concatenated streams** (multi-member gzip, bzip2 streams, zstd frames including skippable
  ones) read as one.
- **Large zstd windows.** `open` accepts frames written with `zstd --long`, up to 2 GiB.
  So does `from_open_file`, which reads an open file, such as standard input, from its position.
  `Reader::new` keeps the library's 128 MiB limit, for streams of unknown origin.
- **Writing goes by name.** `Codec::from_path` maps `.gz`, `.bz2`, `.zst` and `.zstd`, in any
  letter case. `Writer::finish` reports a failed trailer.
- **`zlib-ng`** *(feature, off by default, native only)*: gzip through the zlib-ng C library.
  The default backend is pure Rust.

The decompressed bytes are never all held at once, so a decoder can run alongside sparq's
parallel parser. The crate is `#![forbid(unsafe_code)]`.

## 📚 Learn more

- Loading RDF: [`skills/data-formats/SKILL.md`](https://github.com/sparq-org/sparq/blob/main/skills/data-formats/SKILL.md)
- HDT archives: [`sparq-hdt`](https://crates.io/crates/sparq-hdt)
- Throughput per codec: `cargo run --release -p sparq-codec --example bench_codec`

## License

MIT © the sparq authors.
