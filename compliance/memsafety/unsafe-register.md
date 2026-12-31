<!-- [OPUS-4.8] sq-toze.6 / cert gap GX-5 (epic sq-toze). Authored while Fable
     unavailable — re-review when Fable returns. -->

# `unsafe` Rust justification register

**Certification gap GX-5** (production-hardening / memsafety framework + ASVS).
Modelled on the `unsafe-rust-attestation` pattern and the prod-solid-server
compliance discipline: every `unsafe` site in the workspace's first-party crates is
enumerated here with the invariant it relies on, why that invariant holds, and how it
is tested or bounded. `python3 scripts/unsafe-gate.py --check` requires one row per live
site and one live site per row. The rows set the per-crate ceilings and the total
(see [§ Ratchet](#ratchet--how-this-stays-honest)).
Sites are named by file, enclosing item and operation, so an edit elsewhere in a file
does not touch this register. Stale names, missing rows and duplicate rows fail even when
counts stay unchanged.
Review still checks that each row's description and safety argument match the named site.

> This register covers **first-party `unsafe` only** (the `crates/` tree). Third-party
> `unsafe` (e.g. inside `memmap2`, `libc`, `rayon`, the `hdt` dependency) is out of
> scope here and is governed by the supply-chain lane (`cargo-deny`, SBOM/VEX, PR #210)
> and the upstream crates' own audits.

## Scope & threat model

The load-bearing boundary is **B5** in [`research/threat-model.md`](../../research/threat-model.md):
a *hostile on-disk index file → mmap loader → `unsafe` pointer reinterpret*. The
register distinguishes two trust classes of `unsafe`:

- **Trusted-input `unsafe`** — the pointer/slice/byte reinterprets whose backing was
  produced by this process (a `Vec`/slice we just built, or a file we wrote and own for
  the call's lifetime). Soundness rests on type/POD + alignment + length invariants
  that hold by construction.
- **Untrusted-input `unsafe`** (the B5 surface) — the mmap loaders that map a `.spq` /
  `dict-*.bin` / `.spqv` / DiskANN file that may be **hostile or corrupt**. These are
  **validated at open** before any unchecked access: `Dict::open_mmap → MappedDict::validate`
  (sq-znld), `VectorStore::open_validated`, and the DiskANN `open` validator bound every
  offset/length, and the hot read path uses bounds-/UTF-8-**checked** accessors
  (`rd_str_checked`) — the `from_utf8_unchecked` fast paths are reachable **only** for
  records this process built or already validated.

### How each site is bounded (test / lint coverage)

| Mechanism | Covers |
|---|---|
| `miri` lane (`.github/workflows/miri.yml`, sq-fo28) | pure-Rust unsafe in `sparq-core` reachable without `mmap`/`dict-spill`: the parallel scatter writes, POD↔bytes reinterprets, `from_utf8_unchecked` over in-memory buffers, `MaybeUninit`+`set_len`. Runs nightly under Tree-Borrows for aliasing/provenance/data-race UB. |
| `mmap_corruption_oracle` test (`crates/sparq-core/tests/`, run under `--features mmap,dict-spill`) + `fuzz` lane's mmap-loader target | the **B5** mmap sites Miri structurally cannot run (file-backed mappings): hostile/corrupt index → loader must reject or stay in-bounds, never UB. |
| `#![forbid(unsafe_code)]` across the safe-only crates (sq-emay) | proves the unsafe surface is confined; a new `unsafe` in those crates fails to compile. |
| `scripts/unsafe-gate.py --check` (GX-5) | Matches registered and live sites. Stale names, missing rows and duplicate rows fail the check even when counts stay unchanged. |
| `vectors-aarch64` lane (`.github/workflows/vectors-aarch64.yml`, #5028) [SONNET-4.6] | the **aarch64/NEON** `#[target_feature]` sites in `sparq-vectors`' `simd.rs`. Their guard (`simd::tests`) calls the *dispatcher*, so it is arch-generic and verifies whichever kernel the HOST selects — and every other lane that runs these tests is `ubuntu-latest` (x86_64). Before this lane the NEON kernels were compile-checked but never EXECUTED in CI, so their numeric-agreement argument rested on a test that had not run on the arch it was about. The lane runs the crate's suite on `ubuntu-24.04-arm` and fails closed if the host is not aarch64+`asimd` or if `mod simd` was not compiled into the run. |
| `// SAFETY:` argument on every site, **enforced by `clippy::undocumented_unsafe_blocks`** | the per-site argument lives next to the code. The lint is set at crate root on unsafe-bearing library crates (including `sparq-engine`) and locally on unsafe-bearing test/example crates, so the existing `clippy --all-targets -D warnings` gate **mechanically** rejects any `unsafe` block/impl that lacks a literal `// SAFETY:` comment. Review checks the argument against the registered site. See MS-G2 (sq-8wbn) in [`gap-register.md`](./gap-register.md). |

## Register

Run `python3 scripts/unsafe-gate.py --list` for live locations and `--check` for
register and live counts by crate and in total. Three allocator cases merit special
attention. **`sparq-lws-core`** (sq-gg0qq.2) ships a `forbid(unsafe_code)` library and
binary. Its counting allocators are confined to examples and tests.
**`sparq-lws-wasm`** (sq-wubkf) ships a bounded `#[global_allocator]` for wasm32
linear memory. Its root uses `deny(unsafe_code)` with one `#[allow(unsafe_code)]` module.
**`sparq-wasm-alloc`** is the allocator of the `sparq-wasm`, `sparq-dl-wasm` and
`sparq-reason-wasm` bundles, which keep `forbid(unsafe_code)`.

Recurring invariant shorthands used below:
- **POD-bytes** — `[u32;3]` / `u32` / `u64` / `f64` are plain-old-data with no invalid
  bit patterns; reinterpreting `&[T] ↔ &[u8]` only reads/writes valid bytes; `size_of_val`
  bounds the length exactly.
- **page-align** — an mmap base is page-aligned (≥ any of the 4/8-byte scalar alignments),
  and the file is a whole number of fixed-width records, so `from_raw_parts(base.cast::<T>(), len/size_of::<T>())` is aligned and in-bounds.
- **own-for-lifetime** — the mapped/opened file is owned by the structure for the
  borrow's duration and is not mutated by us; external concurrent mutation is explicitly
  out of contract (documented stance, same as the rest of the mmap surface).

### `sparq-core` — the unsafe core: mmap loaders, zero-copy dict, parallel build, N-Triples span decode

| Site | Kind | Invariant relied on | Why sound / how bounded |
|---|---|---|---|
| `src/lib.rs NumData::as_slice from_raw_parts` | slice reinterpret (read) | page-align; numeric cache body is whole f64 | The body starts after the aligned `NUMERICS_MAGIC` header; `n = body.len()/8`. Open checks the header and total size == `NUMERICS_MAGIC.len() + dict.len()*8` before the slice is exposed. |
| `src/lib.rs TempData::lookup as_ptr` | ptr read | page-align; instant section is `n` f64 at offset 0 | `i < n` checked at the call; f64 at `base+i`. |
| `src/lib.rs TempData::fork from_raw_parts` | slice reinterpret (read) | page-align; instants are `n` f64 at offset 0 | `n = mapped_len`; materialises the cells. |
| `src/lib.rs write_temporals from_raw_parts` | slice reinterpret (write) | POD-bytes | reinterpret the f64 column as bytes to write `temporals-v3.bin`. |
| `src/lib.rs Graph::build_external_opts_in from_raw_parts` | slice reinterpret (read) | page-align; perm0 is whole `[u32;3]` rows | `n` from `map_perm`; map outlives the loop. Written by us above. |
| `src/lib.rs Graph::build_external_spill_in from_raw_parts` | slice reinterpret (read) | page-align; perm0 is whole `[u32;3]` rows | same invariants as the perm0 read above (external-build path). |
| `src/lib.rs publish_rename MoveFileExW` | FFI call (Win32 `MoveFileExW`) | both arguments are NUL-terminated UTF-16 buffers, checked for interior NULs before termination, that outlive the call; the call only reads them | one synchronous call per attempt with no retained pointers; the return value is checked and a zero return reads `std::io::Error::last_os_error()`. At most 9 attempts for sharing violations/access denied. |
| `src/lib.rs write_numerics from_raw_parts` | slice reinterpret (write) | POD-bytes | reinterpret the f64 numerics cache as bytes to write `numerics-v3.bin`. |
| `src/lib.rs stream_write_numerics from_raw_parts` | slice reinterpret (write) | POD-bytes | (sq-7ph8) `stream_write_numerics` flush: reinterprets a reusable `Vec<f64>` BLOCK as bytes for `write_all`. (a) `buf` is a live `Vec<f64>` of `buf.len()` elems; `size_of_val(&buf[..]) = len*8` covers the initialised contiguous region exactly. (b) target `u8` has align 1; the f64 source is over-aligned — no misalignment. (c) bytes are only READ (passed to `write_all`), never written through the alias. (d) the `&[u8]` is consumed inside the closure before `buf.clear()`; no provenance/lifetime escape past the source borrow. (e) NATIVE-endian reinterpret, identical to `write_numerics` it replaces and symmetric with the native-endian READ at `NumData::as_slice`: write-native + read-native round-trips on the same arch (the established cache contract; the cache is rebuilt, never shipped cross-arch). Test `streamed_caches_byte_identical_to_dense` asserts byte-identity to the dense write. **GX-5**. |
| `src/lib.rs stream_write_temporals from_raw_parts` | slice reinterpret (write) | POD-bytes | (sq-7ph8) `stream_write_temporals` flush_f: reinterprets a reusable `Vec<f64>` instant BLOCK as bytes for `write_all`. Same invariants (a)–(e) as `stream_write_numerics` above: full-length `len*8` byte view of a live `Vec<f64>`, `u8` align 1, read-only, no escape, native-endian — symmetric with the native-endian temporal read (`temporals-v3.bin` first `n` f64; `TempData::lookup` / `TempData::fork`) and byte-identical to `write_temporals`. The trailing flag-byte column is written from a `Vec<u8>` (no unsafe). **GX-5**. |
| `src/lib.rs prefetch_read _mm_prefetch` | `_mm_prefetch` (x86_64) | hint-only | prefetch is defined for any address; the hint is dropped on a bad one — cannot fault. |
| `src/lib.rs prefetch_read asm!` | `prfm` asm (aarch64) | hint-only | `prfm pldl1keep` is a hint; `nostack, preserves_flags`; cannot fault or write memory/regs. |
| `src/lib.rs remap_extend add` | ptr `add` (prefetch arg) | `id-1 < remap.len()` for every dict id | only computes an address for the hint-only `prefetch_read`; never dereferenced here. |
| `src/lib.rs build_external_ntriples_parallel add` | ptr `add` (prefetch arg) | `id-1 < remap.len()` | same as the prefetch pointer computation above (other build path). |
| `src/lib.rs remap_perm_file map_mut` | `MmapMut::map_mut` | own-for-lifetime; freshly-written perm file | read-write map of a perm file of whole `[u32;3]` rows we just wrote. |
| `src/lib.rs remap_perm_file from_raw_parts_mut` | mut slice reinterpret | page-align; POD-bytes | `len/4` u32; exclusively owned (the `MmapMut`); rayon writes are disjoint by index. |
| `src/lib.rs compress_perm_file_in_place from_raw_parts` | slice reinterpret (read) | page-align; whole `[u32;3]` rows; map outlives the slice | `compress_perm_file_in_place` (sq-vkz7). `extsort::map_perm` returns `(Mmap, n)` with `n = len/12`, so the `n` `[u32;3]` rows are fully in-bounds and the base is ≥ 4-byte u32-aligned (page-aligned mmap). The raw SPO perm was written by this build (whole rows, sorted+deduped) and is read-only here — the `Mmap` (`map`) is held for the whole row-streaming loop and is not mutated through any other alias for the slice's lifetime; it is `drop`ped only *after* the slice's last use, before the file is renamed. `n==0` (empty perm) returns early without forming the slice. |
| `src/lib.rs tests::build_external_quads_bounded_open_writers set_var` | `std::env::set_var` | single-threaded test that removes the variable before normal return | The `build_external_quads_bounded_open_writers` test sets `SPARQ_QUADS_SPILL_MAX_OPEN` to exercise the bounded writer pool. No other thread reads the env in the test. Edition-2024 made `set_var` `unsafe`. |
| `src/lib.rs tests::build_external_quads_bounded_open_writers remove_var` | `std::env::remove_var` | same single-threaded test, variable removed before normal return | The test removes the variable after the build call without saving or restoring any prior value. Edition-2024 made `remove_var` `unsafe`. |
| `src/staged_sync.rs sync_file_range sync_file_range` | FFI call (Linux `sync_file_range`) | the descriptor is open for the whole call | it is borrowed from a live `File` for the call; the other arguments are integers and the kernel is given no pointer, so the call can touch no memory of the process. The return value is checked, and a nonzero one reads `std::io::Error::last_os_error()`. |
| `src/store.rs PermData::as_slice from_raw_parts` | slice reinterpret (read) | page-align; whole `[u32;3]` triples | `n = len/12`; mmap base ≥ 4-byte u32 align. |
| `src/store.rs TripleStore::save_with from_raw_parts` | slice reinterpret (write) | POD-bytes | reinterpret contiguous `[u32;3]` rows as bytes for `crate::write_fresh`. |
| `src/backing.rs Backing::from_file new` | `MmapOptions::map` | own-for-lifetime | Shared read-only map site for dictionary, cache and permutation files above the internal threshold; existing directory pins retain ownership. Small files are decoded into owned typed vectors. |
| `src/dict/arena.rs TermArena::read from_utf8_unchecked` | `from_utf8_unchecked` | the slot is from the arena it is read with (every caller takes it there), its bytes were copied from a `&str` by `TermArena::push`, and `concat` moves whole chunks and renumbers them | TRUSTED path only — the untrusted mmap path uses `rd_str_checked` and is validated at open (sq-znld). |
| `src/dict.rs MappedDict::slice_u64 from_raw_parts` | slice reinterpret (read) | page-align; LE u64 array | `len/8`; mmap base ≥ 8. **B5** (validated at open). |
| `src/dict.rs MappedDict::hashids from_raw_parts` | slice reinterpret (read) | page-align; LE u32 array | `len/4`; mmap base ≥ 4. **B5** (validated at open). |
| `src/dict.rs write_pod_slice from_raw_parts` | slice reinterpret (write) | POD-bytes (`T: Copy`, u32/u64) | `write_pod_slice` reinterprets the POD array as bytes for `fs::write`. |
| `src/dict.rs ShardedDict::intern_partials::SlotPtr impl:Send` | `unsafe impl Send for SlotPtr` | `SlotPtr` (`*mut Id`) only ever touches its own disjoint slot | the parallel scatter routes each `(shard,id)` slot to exactly one shard — no aliasing, no reads until the scope ends. |
| `src/dict.rs ShardedDict::intern_partials::SlotPtr impl:Sync` | `unsafe impl Sync for SlotPtr` | same as the `Send` impl above | shared read of `Copy` raw-pointer handles; the writes they perform are disjoint. |
| `src/dict.rs ShardedDict::intern_partials add` | ptr `write` (scatter) | `i < len`; slot owned by this shard | bounded by `assert!`/`debug_assert!` on `lid<stride` & `i<len`; covered by `miri`. |
| `src/dict/arena.rs TermArena::concat set_len` | `Vec::set_len` | all `total` slots initialised exactly once | the capacity is at least `total`; the shard slices partition `[0,total)` and each fills its slice fully, as an assertion gives every shard a job; covered by `miri`. |
| `src/dictspill.rs detected_ram_bytes sysconf` | `sysconf` FFI | pure query | `_SC_PHYS_PAGES`/`_SC_PAGE_SIZE`; negative ⇒ "unsupported", handled. |
| `src/dictspill.rs free_disk_bytes zeroed` | `statvfs` FFI | zeroed out-param + NUL-terminated path; checked return | `statvfs` is a plain C struct (sound to zero-init); path from a validated `CString`; return checked. |
| `src/dictspill.rs parse_term::rd from_utf8_unchecked` | `from_utf8_unchecked` | bytes written from a `&str` in `serialize_termparts` | round-trips our own serialisation — never untrusted input. |
| `src/dictspill.rs parse_term::rest from_utf8_unchecked` | `from_utf8_unchecked` | same as the `from_utf8_unchecked` row above (the `rest` tail) | our own serialisation. |
| `src/dictspill.rs SpillInterner::intern_batch::SlotPtr impl:Send` | `unsafe impl Send for SlotPtr` | `*mut u64` only touches its own hash-routed slot | disjoint writes, no reads until the parallel scope ends. |
| `src/dictspill.rs SpillInterner::intern_batch::SlotPtr impl:Sync` | `unsafe impl Sync for SlotPtr` | same as the `Send` impl above | `Copy` handle shared; writes disjoint. |
| `src/dictspill.rs SpillInterner::intern_batch add` | ptr `write` (scatter) | `i < len`; slot hash-routed to this shard | `debug_assert!(i<len)`; disjoint by hash routing. (`dict-spill` feature ⇒ outside the `miri` lane; covered by the deterministic corruption oracle + fuzz.) |
| `src/nt.rs str_of from_utf8_unchecked` | `from_utf8_unchecked` | **`CHUNK-UTF8`** — the chunk buffer was proved valid UTF-8 by `validate_chunk_utf8` at the entry point, and the span ends are ASCII delimiters, hence character boundaries | The `nt` module has exactly TWO entry points (`parse_chunk`, `parse_quads_chunk`) and both validate the whole chunk on their first line, before any byte is scanned; every span this module cuts is bounded by a byte the scanner matched against an ASCII constant (`<` `>` `"` `\` `_` `:` `.` `@`, whitespace, `is_ascii_alphanumeric()`), and UTF-8 is self-synchronising, so those indices are character boundaries. Bounded by: `debug_assert!` re-check of the full precondition on EVERY call in debug/test builds; the `miri` lane (this module is default-features, no mmap — squarely in scope); `parse_chunk_rejects_invalid_utf8` / `parse_quads_chunk_rejects_invalid_utf8` pin the entry-point validation, `multibyte_spans_at_every_delimiter_round_trip` / `escaped_and_multibyte_literal_span_round_trips` / `language_tag_terminated_by_multibyte_errors_cleanly` pin the boundary argument at each delimiter. NOT a **B5** site: the input is an in-memory chunk that is fully validated in-process before any unchecked access, so hostile input yields a clean `Err` with a byte offset, never UB. See the full `CHUNK-UTF8` argument in the source doc-comment. (sq-7d3dj.21) [OPUS-5] |
| `src/extsort.rs as_bytes from_raw_parts` | slice reinterpret (write) | POD-bytes | `as_bytes` over `[Id;3]` for writing a run. |
| `src/extsort.rs drop_behind unchecked_advise_range` | `unchecked_advise_range` | read-only map, range already consumed | `DontNeed`/`FreeReusable` only drops the resident copy of clean file pages; never read again. |
| `src/extsort.rs kway_merge_to map` | `Mmap::map` | own-for-lifetime | run files written by us, not mutated during the merge. |
| `src/extsort.rs kway_merge_to from_raw_parts` | slice reinterpret (read) | page-align; whole `[u32;3]` triples | `n = len/12` per run. |
| `src/extsort.rs map_perm map` | `Mmap::map` | own-for-lifetime | `map_perm` read-only map of a perm file we own for the call. |
| `src/compress.rs tests::stream_writer_byte_identical_to_encode_write_to map` | `Mmap::map` | own-for-lifetime (TEST) | TEST-only (`#[test] stream_writer_byte_identical_to_encode_write_to`, sq-vkz7): read-only map of a perm file the test just created and owns; `File`/`Mmap` live for the map's whole scope and nothing else mutates the file during the test, so the subsequent `CompressedPerm::from_mmap` read stays in-bounds over a stable region. |
| `src/compress.rs tests::v2_reader_ships_with_mmap_roundtrips map` | `Mmap::map` | own-for-lifetime (TEST) | TEST-only (`#[test] v2_reader_ships_with_mmap_roundtrips`, sq-7d3dj.32.2.7): read-only map of a temp perm file the test itself just created and owns; `File`/`Mmap` live for the map's whole scope and nothing else mutates it during the test, so the `from_mmap` read stays in-bounds over a stable region. |
| `src/compress.rs tests::write_to_v2_roundtrips_through_from_mmap map` | `Mmap::map` | own-for-lifetime (TEST) | TEST-only (`#[test] write_to_v2_roundtrips_through_from_mmap`, sq-7d3dj.32.2.7): read-only map of a temp perm file the test itself just created and owns; `File`/`Mmap` live for the map's whole scope and nothing else mutates it during the test, so the `from_mmap` read stays in-bounds over a stable region. |
| `src/compress.rs tests::v1_file_decodes_byte_identically_forever map` | `Mmap::map` | own-for-lifetime (TEST) | TEST-only (`#[test] v1_file_decodes_byte_identically_forever`, sq-7d3dj.32.2.7): read-only map of a temp perm file the test itself just created and owns; `File`/`Mmap` live for the map's whole scope and nothing else mutates it during the test, so the `from_mmap` read stays in-bounds over a stable region. |
| `src/compress.rs tests::corrupt_magic_is_loud_error_never_misdecode map` | `Mmap::map` | own-for-lifetime (TEST) | TEST-only (`#[test] corrupt_magic_is_loud_error_never_misdecode`, sq-7d3dj.32.2.7): read-only map of a temp perm file the test itself just created and owns; `File`/`Mmap` live for the map's whole scope and nothing else mutates it during the test, so the loud-error `from_mmap` read stays in-bounds over a stable region. |
| `src/compress.rs tests::corrupt_magic_is_loud_error_never_misdecode map #2` | `Mmap::map` | own-for-lifetime (TEST) | TEST-only (`#[test] corrupt_magic_is_loud_error_never_misdecode`, sq-7d3dj.32.2.7): read-only map of a second temp perm file the same test created and owns; `File`/`Mmap` live for the map's whole scope and nothing else mutates it during the test, so the `from_mmap` read stays in-bounds over a stable region. |

### `sparq-vectors` — aligned vector blobs + the ONE shared mmap backing for `.spqv`/`.spqg` + the SIMD ANN kernel

`VectorStore::open` and `DiskAnnIndex::open` share a map site through the
`store::open_backing` helper and the `Bytes` backing enum (sq-98c, sq-vopxw).
On `wasm32` (memmap2 target-gated out) `open_backing` takes the owned
`AlignedBytes` branch instead, which contains no `unsafe` of its own. Every site below was
re-derived from `scripts/unsafe-gate.py --list`. [OPUS-5]

| Site | Kind | Invariant relied on | Why sound / how bounded |
|---|---|---|---|
| `src/store.rs AlignedBytes::as_bytes_mut from_raw_parts_mut` | mut slice reinterpret | `words` is u32-aligned, holds ≥ `len` bytes; region exclusively owned | `AlignedBytes::as_bytes_mut`: both constructors (`from_slice`, and `read_store` in `store/authenticated.rs`) allocate `len.div_ceil(4)` zeroed u32s, so `len` bytes are in bounds and initialised; `&mut self` makes the borrow exclusive; every byte pattern is a valid u32. |
| `src/store.rs AlignedBytes::as_bytes from_raw_parts` | slice reinterpret (read) | u32-aligned, ≥ `len` initialised bytes | `AlignedBytes::as_bytes` reads those same words, zeroed when allocated; base ≥ 4-byte aligned by construction (review 1874). |
| `src/store.rs open_backing map` | `Mmap::map` (`open_backing`) | own-for-lifetime | the SINGLE read-backing map site, shared by `VectorStore::open` (`.spqv`) and `DiskAnnIndex::open` (`.spqg`); `open_validated` bounds every offset afterwards. Native-only — wasm32 takes the owned-bytes branch. **B5**. |
| `src/store.rs VectorStore::finalize from_raw_parts` | slice reinterpret (write) | f32 has no invalid bit patterns; `align(f32) ≥ align(u8)` | `finalize`: the f32 data section → LE bytes for `write_all`; big-endian hosts are rejected by the WRITER (`create`/`create_inner`). The READER accepts them: `open_validated` validates the complete little-endian structure first and only then byte-swaps the dense f32 words into owned aligned storage (sq-i7w), so no `unsafe` site gains a new precondition. |
| `src/store.rs VectorStore::slot_vector from_raw_parts` | slice reinterpret (read) | `start` is a multiple of 4 ⇒ f32-aligned; range validated in `open` | `slot_vector`: the backing is u32-aligned for BOTH branches — page-aligned map, or `AlignedBytes` (review 1874 fixed a UB align bug here); `debug_assert_eq!` checks it; f32 accepts any bit pattern. **B5**. |
| `src/store.rs StreamingWriter::put from_raw_parts` | slice reinterpret (write) | f32 no invalid patterns; align ok | the streaming builder's `put`: f32→LE bytes for `write_all` after `validate_vector`. |
| `src/diskann.rs write_graph from_raw_parts` | slice reinterpret (read) | f32 no invalid patterns; align ok | build path: f32→LE bytes copied into the fixed-width record; LE target asserted; borrows `b.vectors`. |
| `src/diskann.rs DiskAnnIndex::node_vector from_raw_parts` | slice reinterpret (read) | `start` a multiple of 4 ⇒ f32-aligned; range validated in `open_validated` | `node_vector`: `debug_assert_eq!` checks alignment; both backings are ≥ 4-byte aligned; f32 accepts any bit pattern; borrows the backing. **B5**. |
| `src/simd.rs ordered ordered_simd` | ordered SIMD dispatch | the compiled kernel's ISA is available | `active_kernel()` checks AVX2 and FMA on x86_64 or NEON on aarch64. All other targets only compile the scalar arm. The test mask can only disable SIMD. |
| `src/simd.rs ordered_simd fn` | `ordered_simd` (AVX2) | AVX2 is present and each load or store covers eight f32s | The wrapper checks the ISA. `as_chunks` supplies complete eight-element arrays for unaligned loads. Each unaligned store writes one array in `Sums`. The tail uses safe slices. `simd::tests` compares both metrics with the scalar kernel on offset inputs. |
| `src/simd.rs ordered_simd fn #2` | `ordered_simd` (NEON) | NEON is present and each load or store covers four f32s | The wrapper checks the ISA. Each eight-element chunk and output array is accessed at offsets zero and four with a four-lane operation. Safe slices handle the tail. The aarch64 workflow runs the same bitwise tests. |
| `src/simd.rs l2_sq_dist l2_sq_neon` (`approx-ann`) | `#[target_feature(enable="neon")]` call | the `neon` ISA extension is present at runtime | entered ONLY when `active_kernel()` answers `Neon`, which it does ONLY inside `if is_aarch64_feature_detected!("neon")`; `l2_sq_neon` reads exactly `a.len()==b.len()` lanes. sq-lfo84 |
| `src/simd.rs l2_sq_dist l2_sq_avx2` (`approx-ann`) | `#[target_feature(enable="avx2,fma")]` call | both `avx2` and `fma` are present at runtime | entered ONLY when `active_kernel()` answers `Avx2`, which it does ONLY inside `if is_x86_feature_detected!("avx2") && …("fma")`; `l2_sq_avx2` reads exactly `a.len()` lanes via unaligned loads. sq-lfo84 |
| `src/simd.rs l2_sq_neon fn` (`approx-ann`) | `unsafe fn l2_sq_neon` (NEON L2² kernel) | caller confirmed `neon`; `a.len()==b.len()` | 16-wide FMA body + 4-wide drain + scalar tail (`get_unchecked` only for `i<len`), so every `vld1q_f32` load is in-bounds. Verified vs an f64 reference for dim 0..=257 (`simd::tests`), **executed on a real aarch64 host** by the `vectors-aarch64` lane (#5028) — before that lane this kernel was compile-checked only, since every test lane was x86_64. sq-lfo84 #5028 |
| `src/simd.rs l2_sq_avx2 fn` (`approx-ann`) | `unsafe fn l2_sq_avx2` (AVX2+FMA L2² kernel) | caller confirmed `avx2`+`fma`; `a.len()==b.len()` | 16-wide FMA body + 8-wide drain + scalar tail (`get_unchecked` only for `i<len`); `_mm256_loadu_ps` is unaligned so no alignment precondition. Numeric output verified by `simd::tests` on the x86_64 CI runner — `ci.yml`'s nextest matrix is `ubuntu-latest` (the aarch64 work box sq-lfo84 was authored on cannot execute AVX2). Those guards are arch-GENERIC and the scalar fallback satisfies them, so that evidence was previously compatible with the kernel never having run; `simd::tests::avx2_kernel_is_the_one_the_dispatcher_actually_ran` now asserts `active_kernel() == Avx2` and **fails closed under `CI`**, so a runner without AVX2+FMA reds the lane instead of silently supplying scalar-path evidence. sq-lfo84 #5065 |

### `sparq-cli` — the `dump-perm` debug command and load completion

| Site | Kind | Invariant relied on | Why sound / how bounded |
|---|---|---|---|
| `src/main.rs cmd_probe_compress map` | `Mmap::map` | own-for-lifetime | read-only map of a perm file held open for the call. |
| `src/main.rs cmd_probe_compress from_raw_parts` | slice reinterpret (read) | page-align; whole `[u32;3]` rows | `n = len/12`; `n==0` handled. CLI utility over a file the operator named. |
| `src/main.rs - extern` (`mimalloc`) | C declaration of `mi_collect` | `void mi_collect(bool force)` in `mimalloc.h` | The same feature links the global allocator. The call takes a boolean by value, accepts no pointers and leaves live allocations valid. |

### `sparq-zk-compose` — cross-process advisory file locks

| Site | Kind | Invariant relied on | Why sound / how bounded |
|---|---|---|---|
| `src/verifier.rs FileSeenNonces::record_fresh flock` | `libc::flock(LOCK_EX)` | `fd` is a valid open fd owned by `file` for the call | the `MutexGuard` keeps `file` (hence `fd`) alive; an error fails closed (`return false`). |
| `src/verifier.rs FileSeenNonces::record_fresh flock #2` | `libc::flock(LOCK_UN)` | same valid, locked fd | unlock helper run on every return path so the advisory lock is never leaked (a leak would deadlock the next caller). |
| `src/driver.rs NargoCacheLock::acquire flock` | `libc::flock(LOCK_EX)` | the private `NargoCacheLock` exclusively owns the valid open file descriptor across the call | no pointer arguments or descriptor ownership transfer; errors reject, and scope-owned `File` closure releases the lock on return/unwind. Four-process exclusion and real concurrent compilation regressions exercise OS behavior; Miri does not model this external OS lock. |

### `sparq-bench` — peak-RSS measurement; non-shipping bench binary

| Site | Kind | Invariant relied on | Why sound / how bounded |
|---|---|---|---|
| `src/main.rs peak_rss_bytes zeroed` | `getrusage` FFI | `rusage` is a plain C struct (sound to zero-init); `getrusage(RUSAGE_SELF, &mut ru)` writes only into the valid out-param | return checked before any field read. Bench-only binary, not shipped. |

### `sparq-py` — opt-in PyO3 binding; the Arrow C-Data-Interface stream-capsule bridge

(sq-lt1ml, gh-910.) The whole crate is `#![forbid(unsafe_code)]` **except**
`src/arrow_export.rs`, which is `#![allow(unsafe_code)]` with module docs and a `// SAFETY:`
comment on every site. These sites implement the canonical **Arrow C Data Interface**
producer pattern — exporting one already-materialised `RecordBatch` as an
`FFI_ArrowArrayStream` behind a `PyCapsule` named `arrow_array_stream` so `pyarrow.table(obj)`
ingests it directly (no re-serialise). The pattern is line-for-line the upstream
`pyo3::types::PyCapsule::new_with_pointer_and_destructor` **documented example** (pyo3 0.29:
`Box::into_raw` → `NonNull` → `'static` CStr name → an `unsafe extern "C"` destructor that does
`PyCapsule_GetPointer` + null-guard + `Box::from_raw`). Not a B5 (untrusted-input) surface: the
pointer is produced *and* reclaimed by this process; nothing from disk or the consumer is
dereferenced unchecked. The leak-free/double-free-free claim was verified against
`arrow-array`'s `FFI_ArrowArrayStream::Drop`, which runs `self.release` only while it is `Some`
and nulls it after — so whether or not pyarrow consumed (and thus released) the stream, our
capsule destructor's drop is idempotent.

| Site | Kind | Invariant relied on | Why sound / how bounded |
|---|---|---|---|
| `src/arrow_export.rs batch_into_stream_capsule new_with_pointer_and_destructor` | `PyCapsule::new_with_pointer_and_destructor` (pyo3) | `ptr` is a freshly `Box::into_raw`'d, non-null, aligned `*mut FFI_ArrowArrayStream`; name is `'static`; destructor reclaims it | satisfies pyo3's documented `# Safety`: pointer valid for its use; data cleaned up by the destructor; destructor thread-safe (it only does `PyCapsule_GetPointer` + `Box::from_raw`). `NonNull::new(Box::into_raw(..)).expect(..)` guards null; called with the GIL held (`py: Python<'_>`). This is the only way to get the capsule's pointer to be the *value* pointer the C Data Interface mandates (`new_with_value` stores an internal box wrapper, not the value). |
| `src/arrow_export.rs release_stream_capsule fn` | `unsafe extern "C" fn release_stream_capsule` | invoked only by CPython on the capsule it was registered on | the capsule's C destructor. Declared `unsafe extern "C"` per the `PyCapsule_Destructor` ABI; pyo3 aborts (does not unwind) if it panics. Its body's two inner sites (123, 125) are individually justified. Runs with the GIL held. |
| `src/arrow_export.rs release_stream_capsule PyCapsule_GetPointer` | `ffi::PyCapsule_GetPointer` (CPython FFI) | `capsule` is the live capsule CPython passes; name matches the `'static` CStr it was created under | returns the leaked `*mut FFI_ArrowArrayStream` (or null on a name mismatch — guarded by the `!ptr.is_null()` check below). Raw CPython call, GIL held inside the destructor. |
| `src/arrow_export.rs release_stream_capsule from_raw` | `Box::from_raw` (reclaim) | `ptr` is exactly the pointer leaked at :107 via `Box::into_raw`, of the same type, same allocator | reconstitutes and drops the `Box<FFI_ArrowArrayStream>` exactly once per capsule (null-guarded, so never on a name mismatch). `FFI_ArrowArrayStream::Drop` is idempotent on an already-released stream (`release` is set `None` after the first call), so no double free / no leak whether or not pyarrow consumed it. |

### `sparq-engine` — cancellation pointer + test-only byte-counting allocator

(sq-kq9ia.) Four shipped sites form one narrow cooperative-cancellation boundary. The
thread-local/rayon `Limits` snapshot must remain `Copy`, so it carries `CancelPtr`, a
`NonNull<AtomicBool>` borrowed from the `Arc<AtomicBool>` in `QueryBudget`. The returned
`Guard<'a>` carries `PhantomData<&'a QueryBudget>`, preventing the owning budget or its
last `Arc` from being dropped while the pointer is installed; `Guard::drop` clears
`ACTIVE` to `OFF` before the borrow can end. A second `PhantomData<Rc<()>>` makes the guard
non-`Send`, so it can only clear the thread-local state on the installing thread. Rayon
parallel iterators are scoped and join before that guard drops. The pointer is dereferenced
only for `AtomicBool::load(Relaxed)`:
the flag gates control flow and publishes no data, so no synchronisation edge is needed.
The direct 0-vs-1 test exercises both poll paths and the sticky `"cancelled"` reason; the
cross-thread test exercises visibility, and the same-thread second-query test witnesses
pointer cleanup. [GPT-5.6]

| Site | Kind | Invariant relied on | Why sound / how bounded |
|---|---|---|---|
| `src/exec/budget.rs CancelPtr impl:Send` | `unsafe impl Send for CancelPtr` | `AtomicBool: Sync`; allocation remains live | moving the shared pointer to a worker is sound because `Guard<'a>` borrows the owning `QueryBudget` through every scoped rayon join and the pointer is only atomically loaded. |
| `src/exec/budget.rs CancelPtr impl:Sync` | `unsafe impl Sync for CancelPtr` | `AtomicBool: Sync`; all shared access is atomic | no mutation or non-atomic access occurs through the pointer; the lifetime-bound guard keeps the allocation live. |
| `src/exec/budget.rs Limits::why as_ref` | `NonNull::as_ref` in `Limits::why` (called by `Limits::worker_check`) | live, aligned `AtomicBool` from `Arc::as_ref` | `NonNull::from` preserves the reference's alignment/provenance; the snapshot cannot outlive the guard's scoped rayon work. Direct false/true assertions cover this poll. |
| `src/exec/budget.rs exhausted as_ref` | `NonNull::as_ref` in `budget::exhausted` | live, aligned `AtomicBool` from `Arc::as_ref` | the installing thread holds `Guard<'a>` until the query returns, then clears the pointer before the borrowed budget may drop. Direct and cross-thread cancellation tests cover this poll. |

(sq-my8wd.4.) The allocator sites live entirely in one integration test,
`tests/federation_features/service_stream_bounded.rs`, which pins the DoS-relevant invariant of streaming
SERVICE consumption: a large/duplicate-heavy remote SPARQL result must be consumed in
memory **O(body)**, not O(parsed DOM + a term-level relation copy) — the old
collect-everything path amplified a remote result into a multiple of its wire size. The
test proves this with a **thread-local byte-counting allocator**, and a `#[global_allocator]`
unavoidably requires `unsafe` (the `GlobalAlloc` trait is `unsafe` by definition; there is
no safe substitute for a deterministic per-thread allocation counter). **Not** a B5
(untrusted-input) surface: every method is a
verbatim forward to the process `System` allocator with the identical arguments, so
`System` discharges all of `GlobalAlloc`'s obligations; the wrapper only reads
`Layout::size()`/`new_size` and mutates a thread-local `Cell<isize>` — no pointer `System`
returns is ever dereferenced, retained, or aliased. Bounded by **review + the trivial
forward-to-`System` argument** and enforced by the file-local
`#![warn(clippy::undocumented_unsafe_blocks)]` (every site carries a `// SAFETY:` comment);
Miri does not cover it (Miri supplies its own allocator and does not model a
`#[global_allocator]` that calls `System`), but the test itself runs on the standard
`cargo test -p sparq-engine --features service` lane.

| Site | Kind | Invariant relied on | Why sound / how bounded |
|---|---|---|---|
| `tests/federation_features/service_stream_bounded.rs Counting impl:GlobalAlloc` | `unsafe impl GlobalAlloc for Counting` | forward-to-`System` | every method delegates verbatim to `System` with the same args, so `System` upholds the trait contract; the wrapper adds only size reads + a thread-local counter. TEST-only. |
| `tests/federation_features/service_stream_bounded.rs Counting::alloc fn` | `unsafe fn alloc` | caller's `layout` contract forwarded | `System.alloc(layout)` unchanged; only the returned pointer's nullness is inspected before recording `layout.size()`. |
| `tests/federation_features/service_stream_bounded.rs Counting::dealloc fn` | `unsafe fn dealloc` | `ptr` came from this allocator with this `layout` | `System.dealloc(ptr, layout)` unchanged; holds because every `alloc`/`realloc` also forwarded to `System`. |
| `tests/federation_features/service_stream_bounded.rs Counting::realloc fn` | `unsafe fn realloc` | caller's `ptr`/`layout`/`new_size` contract forwarded | `System.realloc(ptr, layout, new_size)` unchanged; only the returned pointer's nullness is inspected before recording the delta. |

### `sparq-reason` — test-only byte-counting allocators

The library is `#![forbid(unsafe_code)]` and ships **zero** `unsafe`. The sites are in
**integration tests**. `tests/n3_builtin_alloc.rs` (GH #6771 / #6833) installs a
counting `#[global_allocator]` to check that the N3 text engine sizes a derived term before
it builds it: a refused term must not show in the run's peak live bytes.
`tests/n3_input_fact_memory.rs` (GH #7173) installs the same shape of allocator to check that
`ClosureLimits::max_facts` bounds what a REFUSED closure *holds*, not only its verdict: the
peak live bytes of a run refused under a thousand-fact allowance must be the allowance's
order of magnitude, not the two-million-fact input's. A
`#[global_allocator]` unavoidably requires `unsafe` (the `GlobalAlloc` trait is `unsafe` by
definition). **Not** a B5 (untrusted-input) surface: every method is a verbatim forward to
the process `System` allocator with the identical arguments, so `System` discharges all of
`GlobalAlloc`'s obligations; the wrapper only reads `Layout::size()` / `new_size`, checks the
returned pointer for null, and updates `Relaxed` live / peak byte counters (plus a total in
`n3_builtin_alloc.rs`). No
pointer `System` returns is dereferenced, retained or aliased. Bounded by review and the
forward-to-`System` argument, enforced by the file-local
`#![warn(clippy::undocumented_unsafe_blocks)]` in both files (every site carries a
`// SAFETY:` comment).

| Site | Kind | Invariant relied on | Why sound / how bounded |
|---|---|---|---|
| `tests/n3_builtin_alloc.rs Counting impl:GlobalAlloc` | `unsafe impl GlobalAlloc for Counting` | forward-to-`System` | every method delegates verbatim to `System` with the same args; the wrapper adds only `Relaxed` byte counters. TEST-only; the lib stays `forbid(unsafe_code)`. |
| `tests/n3_builtin_alloc.rs Counting::alloc fn` | `unsafe fn alloc` | caller's `layout` contract forwarded | the method body is the inner call at :37. |
| `tests/n3_builtin_alloc.rs Counting::alloc alloc` | `System.alloc(layout)` | caller's `layout` contract forwarded | `layout` unchanged; the returned pointer is only null-checked before `layout.size()` is counted. |
| `tests/n3_builtin_alloc.rs Counting::dealloc fn` | `unsafe fn dealloc` | `ptr` came from this allocator with this `layout` | the method body is the inner call at :48. |
| `tests/n3_builtin_alloc.rs Counting::dealloc dealloc` | `System.dealloc(ptr, layout)` | `ptr` came from this allocator with this `layout` | unchanged arguments; holds because every `alloc` / `realloc` also forwarded to `System`. |
| `tests/n3_builtin_alloc.rs Counting::realloc fn` | `unsafe fn realloc` | caller's `ptr` / `layout` / `new_size` contract forwarded | the method body is the inner call at :54. |
| `tests/n3_builtin_alloc.rs Counting::realloc realloc` | `System.realloc(ptr, layout, new_size)` | caller's `ptr` / `layout` / `new_size` contract forwarded | unchanged arguments; the returned pointer is only null-checked before the counters move. |
| `tests/n3_input_fact_memory.rs Counting impl:GlobalAlloc` | `unsafe impl GlobalAlloc for Counting` | forward-to-`System` | every method delegates verbatim to `System` with the same args; the wrapper adds only `Relaxed` live / peak byte counters. TEST-only; the lib stays `forbid(unsafe_code)`. |
| `tests/n3_input_fact_memory.rs Counting::alloc fn` | `unsafe fn alloc` | caller's `layout` contract forwarded | the method body is the inner call at :41. |
| `tests/n3_input_fact_memory.rs Counting::alloc alloc` | `System.alloc(layout)` | caller's `layout` contract forwarded | `layout` unchanged; the returned pointer is only null-checked before `layout.size()` is counted. |
| `tests/n3_input_fact_memory.rs Counting::dealloc fn` | `unsafe fn dealloc` | `ptr` came from this allocator with this `layout` | the method body is the inner call at :52. |
| `tests/n3_input_fact_memory.rs Counting::dealloc dealloc` | `System.dealloc(ptr, layout)` | `ptr` came from this allocator with this `layout` | unchanged arguments; holds because every `alloc` / `realloc` also forwarded to `System`. |
| `tests/n3_input_fact_memory.rs Counting::realloc fn` | `unsafe fn realloc` | caller's `ptr` / `layout` / `new_size` contract forwarded | the method body is the inner call at :57. |
| `tests/n3_input_fact_memory.rs Counting::realloc realloc` | `System.realloc(ptr, layout, new_size)` | caller's `ptr` / `layout` / `new_size` contract forwarded | unchanged arguments; the returned pointer is only null-checked before the counters move. |

### `sparq-solid` — test-only byte-counting allocator

The library is `#![forbid(unsafe_code)]` and ships **zero** `unsafe`. The sites are in
the **integration test** `tests/auth_resource_enumeration_memory.rs` (GH #7175), which
installs a counting `#[global_allocator]` to check that the resource enumeration of an
authorization materialization is bounded in MEMORY and not only in its verdict: the peak
live bytes of a materialization refused under `AuthBudget::max_resource_iri_bytes` /
`max_resource_path_depth` must be the budget's order of magnitude, not the submitted name's.
A `#[global_allocator]` unavoidably requires `unsafe` (the `GlobalAlloc` trait is `unsafe`
by definition). **Not** a B5 (untrusted-input) surface: every method is a verbatim forward
to the process `System` allocator with the identical arguments, so `System` discharges all
of `GlobalAlloc`'s obligations; the wrapper only reads `Layout::size()` / `new_size`, checks
the returned pointer for null, and updates `Relaxed` live / peak byte counters. No pointer
`System` returns is dereferenced, retained or aliased. Bounded by review and the
forward-to-`System` argument, enforced by the file-local
`#![warn(clippy::undocumented_unsafe_blocks)]` (every site carries a `// SAFETY:` comment).

| Site | Kind | Invariant relied on | Why sound / how bounded |
|---|---|---|---|
| `tests/auth_resource_enumeration_memory.rs Counting impl:GlobalAlloc` | `unsafe impl GlobalAlloc for Counting` | forward-to-`System` | every method delegates verbatim to `System` with the same args; the wrapper adds only `Relaxed` live / peak byte counters. TEST-only; the lib stays `forbid(unsafe_code)`. |
| `tests/auth_resource_enumeration_memory.rs Counting::alloc fn` | `unsafe fn alloc` | caller's `layout` contract forwarded | the method body is the `System.alloc(layout)` call below. |
| `tests/auth_resource_enumeration_memory.rs Counting::alloc alloc` | `System.alloc(layout)` | caller's `layout` contract forwarded | `layout` unchanged; the returned pointer is only null-checked before `layout.size()` is counted. |
| `tests/auth_resource_enumeration_memory.rs Counting::dealloc fn` | `unsafe fn dealloc` | `ptr` came from this allocator with this `layout` | the method body is the `System.dealloc(ptr, layout)` call below. |
| `tests/auth_resource_enumeration_memory.rs Counting::dealloc dealloc` | `System.dealloc(ptr, layout)` | `ptr` came from this allocator with this `layout` | unchanged arguments; holds because every `alloc` / `realloc` also forwarded to `System`. |
| `tests/auth_resource_enumeration_memory.rs Counting::realloc fn` | `unsafe fn realloc` | caller's `ptr` / `layout` / `new_size` contract forwarded | the method body is the `System.realloc(ptr, layout, new_size)` call below. |
| `tests/auth_resource_enumeration_memory.rs Counting::realloc realloc` | `System.realloc(ptr, layout, new_size)` | caller's `ptr` / `layout` / `new_size` contract forwarded | unchanged arguments; the returned pointer is only null-checked before the counters move. |

### `sparq-mpc` — test-only counting global allocator

The library remains `#![forbid(unsafe_code)]`. The allocator sites are confined to
`tests/federated_binding_allocation.rs`, a separate integration test binary that
measures capacity and proof-length refusals and observes an explicit reconstruction
as a positive control. Each allocation operation forwards identical arguments to
`System`; the wrapper only checks pointer nullness and updates atomic live/peak byte
counters. It never retains or dereferences a pointer. The file-local
`clippy::undocumented_unsafe_blocks` lint requires a `// SAFETY:` comment for each
block and implementation. Miri does not model this `System` global allocator;
the forwarding argument and the allocation guard test cover this test-only seam.

| Site | Kind | Invariant relied on | Why sound / how bounded |
|---|---|---|---|
| `tests/federated_binding_allocation.rs Counting impl:GlobalAlloc` | `unsafe impl GlobalAlloc for Counting` | forward-to-`System` | Identical arguments and returned pointers; only atomic counters are added. |
| `tests/federated_binding_allocation.rs Counting::alloc fn` | `unsafe fn alloc` | caller's layout contract forwarded | The inner call at :36 uses the unchanged layout. |
| `tests/federated_binding_allocation.rs Counting::alloc alloc` | `System.alloc(layout)` | valid allocation layout | The returned pointer is only null-checked before counting the requested bytes. |
| `tests/federated_binding_allocation.rs Counting::dealloc fn` | `unsafe fn dealloc` | matching pointer and layout from this allocator | All allocations also use `System`; the arguments are forwarded unchanged. |
| `tests/federated_binding_allocation.rs Counting::dealloc dealloc` | `System.dealloc(ptr, layout)` | caller's deallocation contract | No pointer access or layout modification is added. |
| `tests/federated_binding_allocation.rs Counting::realloc fn` | `unsafe fn realloc` | caller's pointer/layout/new-size contract | The inner call at :53 forwards all three arguments unchanged. |
| `tests/federated_binding_allocation.rs Counting::realloc realloc` | `System.realloc(ptr, layout, new_size)` | caller's reallocation contract | A null result preserves the old live-byte count; success updates only the size delta. |

### `sparq-lws-core` — example- and test-only counting global allocators

(sq-gg0qq.2 — crate imported whole from jeswr/solid-server-rs.) The **library and the
server binary** are `#![forbid(unsafe_code)]` and ship **zero** `unsafe`. These sites
live entirely in two **example** benchmark harnesses and one **integration test** (never the
shipped server): the linkset parse-amplification test `tests/linkset_parse_amplification.rs`
(measures peak live bytes while a PATCH body is read, the bound `LINKSET_PATCH_BODY` rests on), the
deterministic allocation-count microbench `examples/read_response_alloc_microbench.rs`
(counts `GlobalAlloc::alloc`/`realloc` ops on the GET/HEAD read-response header path) and
the shared harness module `examples/support/mod.rs` (`#[path]`-included by the
`bench_harness` + `adversarial_bench` examples; counts allocation ops + bytes). A
`#[global_allocator]` unavoidably requires `unsafe` (the `GlobalAlloc` trait is `unsafe`
by definition; there is no safe substitute for a deterministic allocation counter) — the
same class as `sparq-engine`'s test allocator above. **Not** a B5 (untrusted-input)
surface: every method is a verbatim forward to the process `System` allocator with the
identical arguments, so `System` discharges all of `GlobalAlloc`'s obligations; the
wrappers only read `Layout::size()`/`new_size`/an armed flag and bump `Relaxed` atomics —
no pointer `System` returns is ever dereferenced, retained, or aliased. Bounded by
**review + the trivial forward-to-`System` argument**, enforced by the file-local
`#![warn(clippy::undocumented_unsafe_blocks)]` in all three files (each `unsafe impl` carries a
`// SAFETY:` comment). Miri does not model a `#[global_allocator]` that calls `System`;
the examples run on the standard toolchain.

| Site | Kind | Invariant relied on | Why sound / how bounded |
|---|---|---|---|
| `examples/read_response_alloc_microbench.rs CountingAlloc impl:GlobalAlloc` | `unsafe impl GlobalAlloc for CountingAlloc` | forward-to-`System` | every method delegates verbatim to `System` with the same args; the wrapper adds only an ARMED-flag read + a `Relaxed` counter bump. EXAMPLE-only; lib + bin stay `forbid(unsafe_code)`. |
| `examples/read_response_alloc_microbench.rs CountingAlloc::alloc fn` | `unsafe fn alloc` | caller's `layout` contract forwarded | `System.alloc(layout)` unchanged; only the armed counter is touched before the forward. |
| `examples/read_response_alloc_microbench.rs CountingAlloc::dealloc fn` | `unsafe fn dealloc` | `ptr` came from this allocator with this `layout` | `System.dealloc(ptr, layout)` unchanged; holds because every `alloc`/`realloc` also forwarded to `System`. |
| `examples/read_response_alloc_microbench.rs CountingAlloc::realloc fn` | `unsafe fn realloc` | caller's `ptr`/`layout`/`new_size` contract forwarded | `System.realloc(ptr, layout, new_size)` unchanged; only the armed counter is touched before the forward. |
| `examples/support/mod.rs CountingAllocator impl:GlobalAlloc` | `unsafe impl GlobalAlloc for CountingAllocator` | forward-to-`System` | every method delegates verbatim to `System` with the same args; the wrapper adds only `Relaxed` op/byte counters. EXAMPLE-only harness module; lib + bin stay `forbid(unsafe_code)`. |
| `examples/support/mod.rs CountingAllocator::alloc fn` | `unsafe fn alloc` | caller's `layout` contract forwarded | `System.alloc(layout)` unchanged; `layout.size()` is only read into the byte counter. |
| `examples/support/mod.rs CountingAllocator::dealloc fn` | `unsafe fn dealloc` | `ptr` came from this allocator with this `layout` | `System.dealloc(ptr, layout)` unchanged; holds because every `alloc`/`realloc` also forwarded to `System`. |
| `examples/support/mod.rs CountingAllocator::realloc fn` | `unsafe fn realloc` | caller's `ptr`/`layout`/`new_size` contract forwarded | `System.realloc(ptr, layout, new_size)` unchanged; `new_size` is only read into the byte counter. |
| `tests/linkset_parse_amplification.rs Counting impl:GlobalAlloc` | `unsafe impl GlobalAlloc for Counting` | forward-to-`System` | every method delegates verbatim to `System` with the same args; the wrapper adds only `SeqCst` live/peak byte counters. TEST-only; lib + bin stay `forbid(unsafe_code)`. |
| `tests/linkset_parse_amplification.rs Counting::alloc fn` | `unsafe fn alloc` | caller's `layout` contract forwarded | `System.alloc(layout)` unchanged; `layout.size()` is only read into the counters. |
| `tests/linkset_parse_amplification.rs Counting::dealloc fn` | `unsafe fn dealloc` | `ptr` came from this allocator with this `layout` | `System.dealloc(ptr, layout)` unchanged; holds because every `alloc`/`realloc` also forwarded to `System`. |
| `tests/linkset_parse_amplification.rs Counting::realloc fn` | `unsafe fn realloc` | caller's `ptr`/`layout`/`new_size` contract forwarded | `System.realloc(ptr, layout, new_size)` unchanged; the returned pointer is only null-checked to keep the counter right. |

### `sparq-lws-wasm` — the SHIPPING bounded `#[global_allocator]`

(sq-wubkf.) On `wasm32` the
whole Solid pod lives in one linear memory; when growth fails, the allocation-error handler aborts,
which under the release profile's `panic=abort` lowers to an `unreachable` trap that poisons the
instance and answers the request with nothing. `memory::BoundedAlloc` keeps a running live-byte
total so `handleRequest` can refuse a request whose projected peak crosses a configured ceiling
with a clean HTTP 507 *before* the router runs. A `#[global_allocator]` unavoidably requires
`unsafe` (the `GlobalAlloc` trait is `unsafe` by definition, and there is no safe substitute for a
process-wide live-byte counter), so this crate alone relaxes its root from `forbid(unsafe_code)` to
`deny(unsafe_code)` plus a single `#[allow(unsafe_code)] pub mod memory;` — every other module in
the crate still fails to compile on `unsafe`.

**Not** a B5 (untrusted-input) surface, and the same forward-to-`System` class as the
`sparq-engine` / `sparq-lws-core` counting allocators above: every method delegates verbatim to
`System` with the identical arguments, so `System` discharges all of `GlobalAlloc`'s obligations.
The wrapper only reads `Layout::size()`/`new_size` and bumps `Relaxed` atomics; no pointer `System`
returns is ever dereferenced, retained, or aliased, and it **never refuses an allocation** (a null
return from `GlobalAlloc::alloc` routes into `handle_alloc_error` → abort, i.e. exactly the trap
this module removes — the bound is enforced at the request boundary instead, the only layer where a
refusal can be an HTTP status). `alloc_zeroed` is deliberately left as the trait default, which
routes through `BoundedAlloc::alloc` and is therefore accounted without a fourth forwarding method.
Bounded by **review + the trivial forward-to-`System` argument**, the crate-root
`clippy::undocumented_unsafe_blocks` (the `unsafe impl` carries a `// SAFETY:` comment), and the
host-side unit tests in `src/memory.rs` that cover the accounting and ceiling arithmetic on the
standard toolchain. Miri does not model a `#[global_allocator]` that calls `System`.

| Site | Kind | Invariant relied on | Why sound / how bounded |
|---|---|---|---|
| `src/memory.rs BoundedAlloc impl:GlobalAlloc` | `unsafe impl GlobalAlloc for BoundedAlloc` | forward-to-`System` | every method delegates verbatim to `System` with the same args; the wrapper adds only `Relaxed` live/peak counter updates and never alters the returned pointer or the requested layout. |
| `src/memory.rs BoundedAlloc::alloc fn` | `unsafe fn alloc` | caller's `layout` contract forwarded | `System.alloc(layout)` unchanged; only the returned pointer's nullness is inspected before recording `layout.size()`, so a failed allocation is not counted as live. |
| `src/memory.rs BoundedAlloc::dealloc fn` | `unsafe fn dealloc` | `ptr` came from this allocator with this `layout` | `System.dealloc(ptr, layout)` unchanged; holds because every `alloc`/`realloc` also forwarded to `System`. The counter decrement is balanced by construction — the allocator is installed before the first allocation, so no pointer predates it. |
| `src/memory.rs BoundedAlloc::realloc fn` | `unsafe fn realloc` | caller's `ptr`/`layout`/`new_size` contract forwarded | `System.realloc(ptr, layout, new_size)` unchanged; only the returned pointer's nullness is inspected before recording the `layout.size()` → `new_size` delta, so a failed realloc leaves the old size counted (which it still is). |

### `sparq-wasm-alloc` — the shipping `#[global_allocator]` of the browser and Node bundles

The standard allocator asks a WebAssembly host for one page at a time, and Node answers many of
these growths with a full garbage collection. `global::Stepped` is `System`, except that each
growth takes a quarter of the present memory more. It does so by allocating a block of that size
and freeing it at once, so that `System` keeps the pages for later requests. `GlobalAlloc` is an
`unsafe` trait, so there is no safe way to do this. The code is a crate of its own, and the bundles
that link it stay `forbid(unsafe_code)`.

**Not** a B5 (untrusted-input) surface. Bounded by review, by `clippy::undocumented_unsafe_blocks`
at the crate root, and by the Node tests of the three bundles, which all run on this allocator.

| Site | Kind | Invariant relied on | Why sound / how bounded |
|---|---|---|---|
| `src/lib.rs global::reserve alloc` | `System.alloc` and `System.dealloc` of a block of its own | size is not zero; same `layout` for both | `step` is at least 1 MiB, and `Layout::from_size_align` has checked it. The block is freed before anything else sees it, never written to, and a null pointer is not freed. |
| `src/lib.rs global::Stepped impl:GlobalAlloc` | `unsafe impl GlobalAlloc for Stepped` | forward-to-`System` | every method hands its arguments unchanged to `System` and returns its pointer unchanged. `grown` runs after the call and touches only a page counter and the block of `reserve`. |
| `src/lib.rs global::Stepped::alloc fn` | `unsafe fn alloc` | caller's `layout` contract forwarded | `System.alloc(layout)` unchanged. |
| `src/lib.rs global::Stepped::dealloc fn` | `unsafe fn dealloc` | `ptr` came from this allocator with this `layout` | `System.dealloc(block, layout)` unchanged; holds because every `alloc`/`realloc` also forwarded to `System`. |
| `src/lib.rs global::Stepped::realloc fn` | `unsafe fn realloc` | caller's `ptr`/`layout`/`new_size` contract forwarded | `System.realloc(block, layout, size)` unchanged. |

## NEEDS-REVIEW

**None.** The requirement for a `// SAFETY:` comment above each `unsafe`
block or implementation is enforced by
`clippy::undocumented_unsafe_blocks` (MS-G2 closed, sq-8wbn, [OPUS-4.8]) — set
at crate root on unsafe-bearing libraries (including `sparq-lws-wasm`, sq-wubkf)
and file-local on the `sparq-engine`, `sparq-reason`, `sparq-solid` and `sparq-mpc`
integration tests and the `sparq-lws-core` example files that carry counting
allocators. If a site lacks a safety argument, mark it `NEEDS-REVIEW` here and open
a bead (`bd create`). Review the justification alongside the `// SAFETY:` comment.

## Ratchet — how this stays honest

`scripts/unsafe-gate.py` compares the first-party source scan with the rows in this
register. Add the row and the inline `// SAFETY:` comment in the same change.
There is no separate count to update.

```sh
python3 scripts/unsafe-gate.py --check           # match sites and show counts
python3 scripts/unsafe-gate.py --verify-register # same match without the count table
python3 scripts/unsafe-gate.py --self-test       # fixtures and the live register
python3 scripts/unsafe-gate.py --list            # locations and Site cells
```

The required `ci-fast` job runs `--self-test` and `--check` on changes to Rust files
under `crates/`, this register, the checker and its helpers, or the fast and main
workflows. The `ci-main.yml` lint job repeats them after merges. The `unsafe-register`
job in `ci.yml` runs nightly and on dispatch. The cargo-geiger report is informational.

The site check uses the exact census printed by `--list`. Give each site its own row
in a `Site` table. Leave a blank line after any preceding prose. Follow the header
immediately with a delimiter row that has the same number of columns.
Tables inside HTML comments or code blocks do not count.
The first cell contains one backticked site name, copied from `--list`, and may include
a feature suffix, as in `` `src/simd.rs l2_sq_avx2 fn` (`approx-ann`) ``. Crate-relative
paths resolve under the enclosing crate heading. Paths starting with `crates/` resolve from
the repository root.

A site name has three parts: the file, the enclosing item (`-` if there is none), and the
operation. For a block, the operation is the first function or macro it calls, or `block`
if it calls none. For the rest it is `fn`, `trait`, `extern`, `fn-pointer` or
`impl:<Trait>`. When two sites in one file have the same name, the later one ends in `#2`,
then `#3`, in source order.

The check compares names only. It cannot see an edit that keeps the names in a file the same:
one site replaced by another with the same first call in the same item, or two sites with one
name that swap places, also between two items with one name (such as `from` in two
`impl From<..> for X`). Review the rows of sites with one name together.

The check reports all mismatches in one run. Moving a site to another item, renaming that
item or changing the first call requires updating the Site cell, and removing a site
requires removing its row. Inserting or moving unrelated code requires no register change.
