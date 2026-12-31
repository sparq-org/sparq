<!-- [OPUS-4.8] sq-2te / sq-v7be — upstream-contribution status for KonradHoeffner/hdt. -->
# Upstream contributions to `KonradHoeffner/hdt`

This crate WRAPS [`hdt`](https://github.com/KonradHoeffner/hdt) (MIT). This file
tracks the upstream gaps the sparq-hdt work has queued against it and
their CURRENT status against `hdt` master / 0.7.x.

> **Status (sq-v7be, verified 2026-06-19 against `KonradHoeffner/hdt` master):**
> - **Builder gap — OBVIATED (no upstream change needed from us).** See item 1.
> - **Decode-only entry point — STILL OPEN on the released line ([FABLE-5] sq-fkj,
>   re-verified 2026-07-18 against the published `hdt` 0.7.3 source, the version
>   sparq now pins): no release through 0.7.3 ships one. Upstream DRAFT PR
>   [`KonradHoeffner/hdt#124`](https://github.com/KonradHoeffner/hdt/pull/124)
>   remains the tracked path, awaiting @jeswr's own review (`needs:user`).** See
>   item 2. `hdt` 0.8.0 (checked 2026-12-31, issue #3516) has none either.
> - **`read_nt` stores literal lexical forms N-Triples-ESCAPED (spec says raw) —
>   DOCUMENTED LIMITATION (sq-qalqs).** See item 3.
> - **Checksums with a slow table — NOT YET PROPOSED.** See item 4.
> - **Files that hdt-java and hdt-cpp refuse — NOT YET PROPOSED.** See item 5.

---

## Item 1 — in-memory section builders without `sophia` — OBVIATED

**Original ask (sq-ashy):** make the in-memory section builders usable without
pulling the `sophia` adapter dependency tree, so sparq could WRITE a `.hdt` from
its own in-memory dict + triples with no N-Triples text round-trip.

**Why it is obviated.** On current `hdt` master the section builders sparq needs
are already `pub` and **not** gated behind `sophia`:

- `DictSectPFC::compress_iter(terms, num_terms, block_size) -> DictSectPFC` — gate-free.
- `Sequence::new_from_u32(&[u32]) -> Sequence` — gate-free.

Upstream also split the N-Triples ingest path (`lasso` / `oxttl`) out into its own
`nt` feature, so the `sophia` term adapter is no longer dragged in just to reach
the builders.

`sparq-hdt/src/encode.rs` builds the dictionary sections and the two sequences with them, and
writes the two bitmaps itself: `TriplesBitmap::from_triples` also builds the wavelet matrix
and the object index, which a file does not contain, and 0.8.0 no longer has it. So no
upstream change is required for the write path; this item is closed (tracked under landed
bead `sq-ashy`).

> **Dependency status ([GPT-5] sq-2l1).** sparq now uses `hdt` 0.7 and enables its
> narrower `nt` feature for N-Triples fixture generation. The upstream `sophia`
> adapter is no longer part of sparq-hdt's read or write dependency graph. This
> became portable on stable aarch64 when `hdt` moved to `qwt` 0.4, whose prefetch
> path uses stable inline assembly.

---

## Item 2 — decode-only / streaming-triples entry point — OPEN UPSTREAM DRAFT PR

**Status:** open **draft** PR
[`KonradHoeffner/hdt#124`](https://github.com/KonradHoeffner/hdt/pull/124)
(`feat: decode-only Hdt::triples_streaming (skip query-index build on bulk reads)`),
authored by `@jeswr`. It is **jeswr-review-gated** — not yet marked ready for
maintainer review — so it is not merged. Tracking bead: `sq-fkj`.

> **PR hygiene + review-gate mechanism ([OPUS-5] sq-uu7c, 2026-07-27).** #124 is
> reconciled to the N3.js upstream-contribution practice in `AGENTS.md`
> (*Upstream contributions — how to open the PR*): DRAFT, 🤖 agent self-id, a
> "NOT yet ready for maintainer review" note, a "Why" section, and a single
> self-contained change (one feature, 2 files) — so **no split is needed**.
> Branch: `feat/decode-only-triples-streaming` on @jeswr's `hdt` fork.
>
> **Reviewer assignment is not available on this PR, by design of GitHub.** Both
> `gh pr edit 124 --add-reviewer jeswr` and `--add-assignee jeswr` fail
> (`RequestReviewsByLogin` / `ReplaceActorsForAssignable`): @jeswr is the PR
> author, and an author cannot be their own requested reviewer; the agent account
> also lacks triage on the external repo. Per `AGENTS.md` step 3, the **body
> `@jeswr` review-mention is the working fallback** and is already in place —
> that is the mechanism of record for this PR.
>
> **Open action — @jeswr only (`needs:user`).** Review #124 and, when satisfied,
> mark it ready for maintainer review yourself. Agents must never flip a draft
> upstream PR to ready.
>
> **Unrelated upstream build breakage (not ours to fix).** `hdt` master was
> observed failing to build because `hdt` 0.7.1 resolves to `qwt` 0.3.5, which is
> **yanked** on crates.io. This does not affect sparq: `Cargo.lock` pins `hdt`
> 0.7.3 → `qwt` 0.4.0. It is the upstream maintainer's concern, and it is
> orthogonal to this doc-only PR.
>
> **Re-verified against the released line ([FABLE-5] sq-fkj, 2026-07-18).** With
> sparq now pinning `hdt` 0.7 (the sq-2l1 bump), the gap was re-checked against the
> published **0.7.3** crate source: no decode-only entry point has shipped in any
> release through 0.7.3. `Hdt::read` still reaches `TriplesBitmap::read_sect` →
> `TriplesBitmap::new`, which eagerly builds the query-only index structures below.
> The 0.6 `sucds`→`qwt` swap changed the backing library (`WaveletMatrix<Rank9Sel>`
> → `QWT512`, `Rank9Sel` bitmaps → `RSNarrow`), not the eager build itself. Item
> stays open pending the upstream PR; the local cost is already avoided because
> sparq's direct decoder (below) is the default load path.
>
> **Checked again for `hdt` 0.8.0 (2026-12-31, issue #3516).** It has no decode-only entry
> point, and needs a newer Rust than this workspace, so sparq stays on 0.7.

**What it adds.** `Hdt::read` eagerly calls `TriplesBitmap::new`, which builds —
purely to serve triple-pattern / object / predicate QUERIES — a wavelet matrix
over `sequence_y` (`QWT512` on 0.7.x), a full sort of per-object entries
(`build_op_index_from_entries`), and an OP-index (a compact position sequence + an
`RSNarrow` rank/select bitmap). A consumer doing a one-shot bulk load (read
every triple once, in SPO order, into its own store) never issues those queries, so
all of that is built and immediately dropped — a large, cache-hostile cost on
ingest. The PR adds a decode-only entry point that reads the dictionary +
`bitmap_y` / `bitmap_z` / `sequence_y` / `sequence_z` and yields triples in SPO
order WITHOUT constructing the `TriplesBitmap` query structures, e.g.

```rust
impl Hdt {
    /// Decode-only: stream every triple in SPO order without building the
    /// wavelet matrix / OP-index used for pattern queries.
    pub fn triples_streaming<R: BufRead>(reader: R)
        -> Result<impl Iterator<Item = Result<[usize; 3]>>>;
}
```

**Reference implementation.** `sparq-hdt/src/decode.rs` already does exactly this —
it is the DEFAULT load path (`decode::graph_from_reader`, driven by the public
`load_reader` in `lib.rs`): it reads the same on-disk bytes, walks the bitmaps with
a plain bit read, and skips the rank/select build. It is differentially tested
against the full `Hdt::read` path (retained only as the oracle,
`load_reader_via_upstream` in `lib.rs`) on real and generated archives. If the
upstream PR lands we can delete our vendored decoder and call the upstream entry
point instead.

---

## Item 3 — `read_nt` escapes literal lexical forms in the dictionary — DOCUMENTED LIMITATION

<!-- [SONNET-4.6] sq-qalqs -->

**Finding (sq-qalqs, verified against `hdt` 0.4.0).** The HDT spec — and the
hdt-cpp / hdt-java reference implementations, and sparq's own `save` encoder
(`encode.rs::push_hdt_term`) — store a literal's lexical form **RAW** in the
dictionary (the sections are length-delimited, so no escaping is needed). Upstream
`FourSectDict::read_nt` (0.4, `sophia` feature) instead stores the sophia/rio
**N-Triples-escaped term rendering** (`q.object.to_string()` after only stripping
IRI angle brackets), so a literal containing `"` or `\` lands in the dictionary
with literal `\"` / `\\` byte sequences. Any spec-conformant reader — sparq's
direct decoder, sparq's upstream-backed oracle path, and hdt-cpp alike — then
decodes a lexical form escaped one time more than the N-Triples source, i.e.
`Hdt::read_nt -> Hdt::write -> sparq_hdt::load` disagrees with `Graph::load_str`
on such literals. (Upstream's own `hdt_graph::auto_term` reader does not unescape
either, so the escaped bytes round-trip verbatim *within* the upstream crate —
the non-conformance is confined to the `read_nt` **writer**.)

**Impact on sparq: test fixtures only.** `read_nt` is used solely as the
dev-dependency fixture builder (`tests/roundtrip.rs::nt_to_hdt_bytes` and
friends); the production write path (`save`) encodes the raw lexical form
directly from sparq's dict and round-trips escaped literals exactly
(`tests/write_roundtrip.rs::save_round_trips_escaped_literals_exactly`).
Fixture N-Triples containing `\"` / `\\` (or other N-Triples escapes, e.g.
`\n`, `\t`) will NOT match a `Graph::load_str` ground truth — keep escape-worthy
literals out of `read_nt`-built differential fixtures, or route them through
`save`. Same family as `read_nt`'s verbatim (non-lowercased) language tags noted
in `tests/roundtrip.rs::hdt_load_matches_ntriples_load`.

**Regression oracle:** `tests/roundtrip.rs::escaped_literal_pins_upstream_writer_as_the_mangler`
pins the stored dictionary bytes and the exact double-escaped round-trip rendering;
if a future `hdt` bump fixes `read_nt`, that test goes red — then delete this item
and tighten the oracle into an exact round-trip equality. Not yet reported upstream.

---

## Item 4 — checksums with a slow table — NOT YET PROPOSED

**Finding (issue #3517, measured with `hdt` 0.7.3).** Loading checks a CRC32-C over nearly
the whole file. `hdt` computes it with `crc::Crc::<u32>::new`, which works through one byte
at a time. The same crate offers `crc::Crc::<u32, crc::Table<16>>`, which takes 16 bytes at a
time and gives the same checksum. With that type in `DictSectPFC::verify_and_construct` and
`Sequence::read`, a load takes about as long as one without any checksums. Both are still
that way in 0.8.0, and so are the writers.

**Decision.** There is no `load_unchecked` in this crate. It would save about as much as the
faster table does, and a damaged file would load as wrong data without an error. What is
left to do is the change in `hdt`.

---

## Item 5 — hdt-java and hdt-cpp refuse the files that `Hdt::write` makes — NOT YET PROPOSED

**Finding (`hdt` 0.7.3 against hdt-java 3.0.10 and hdt-cpp 1.3.3, 2026-12-31).** Two lengths are
wrong:

- `bitmap_y` gets the length of its last word, a multiple of 64, where it should get the number of
  subject and predicate pairs. hdt-java compares that with the length of `sequence_y` and stops
  with "Adjacency list bitmap and array should have the same size".
- An empty section of the dictionary, for example without a term that is a subject and an object,
  gets an empty list of blocks. The list should have one entry, the end of the last block.
  hdt-cpp stops with "Trying to get an element bigger than the array".

`encode.rs` had both, because it wrote the same bytes as `Hdt::write`. It now writes those of
hdt-java. The files that `hdt` 0.8.0 writes are refused with the same two messages.
