<!-- sq-inzv: internal-stub README for a publish=false crate. -->
# sparq-parse

**Compressed serialization of query results** for [sparq](../../README.md):
chunk-at-a-time gzip / zstd encoding of serialized result chunks, built around
one format property — *multi-member gzip and multi-frame zstd are valid single
streams*. `CompressedSink` compresses each chunk as a gzip member or zstd frame
and emits them in order. `MultiGzDecoder`, `gzip -d` and the `zstd` CLI decode
concatenated streams. For browser `Content-Encoding: gzip` use `SingleMemberGzipSink`.
It compresses chunks in parallel within one member for decoders that stop at the first.

Hard constraint: this crate must **not** enter `sparq-wasm`'s dependency graph
(flate2 / zstd / rayon stay out of the browser bundle).

<!-- sq-98w7z.2; measured verdict + precedence live in rustdoc. -->
Gzip encoder backend is a build-time choice: `miniz_oxide` by default, opt-in
`zlib-rs` (measured: much faster at `-6`, trades ratio at `-1`) or `zlib-ng`.

> **Internal crate — not on crates.io** (`publish = false`). The design is gated
> on a measured baseline; it is consumed inside the workspace, not as a
> standalone public API. Use zstd 0.14 with `PreparedDict::decoder()`.

Design + baseline:
[`research/custom-parsers-D4-compressed-serialization.md`](../../research/custom-parsers-D4-compressed-serialization.md).
Contributing: [`AGENTS.md`](../../AGENTS.md).

## License

[MIT](../../LICENSE).
