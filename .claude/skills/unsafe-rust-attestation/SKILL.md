---
name: unsafe-rust-attestation
description: How sparq attests memory safety — the forbid(unsafe_code) posture across most crates, the concentrated sparq-core unsafe surface (mmap / dict-spill / SIMD, threat-model boundary B5), the nightly Miri lane, cargo-geiger, and the per-site unsafe-justification register (gap GX-5) — and how to document plus verify every unsafe block for the memory-safety attestation framework. Use when working the memsafety certification worktree, enumerating or justifying an unsafe site, running the unsafe register check, reasoning about what Miri can and cannot reach, or attesting the Miri/fuzz/oracle coverage matrix. Grounded in sparq's real research/threat-model.md + crates/sparq-core + .github/workflows/miri.yml.
---

# Unsafe-Rust attestation (sparq)

sparq's headline safety claim is memory safety. This skill is how to *attest* it
honestly for the `memsafety` certification worktree — the `forbid(unsafe_code)`
posture, the concentrated `sparq-core` unsafe surface (threat-model boundary
**B5**), and the verification estate (Miri + fuzz + the deterministic oracle).

> NON-CANONICAL timing. No measured numbers belong in this file.

## The posture: forbid where you can, concentrate + justify where you can't

- **`#![forbid(unsafe_code)]`** is declared in the large majority of workspace
  crates (sparq-serve, sparq-reason, sparq-zk, sparq-nlq, sparq-shacl, and most
  others — `grep -rl "forbid(unsafe_code)" crates/`). `forbid` (not `deny`) means
  the lint can't even be locally `#[allow]`-ed away — a hard compile error if any
  `unsafe` is introduced. **This is the strongest attestable claim and it's free.**
- **Use `python3 scripts/unsafe-gate.py --check` for the unsafe surface.** It
  reports registered and live sites per crate, including feature-gated code,
  tests and examples. A crate can forbid unsafe in its library while using it
  in a separate target. See [MS-1](../../../compliance/memsafety/evidence.md#ms-1--confined-unsafe-surface)
  for the separate attribute count.
- Review the `sparq-core` mmap loaders at boundary B5 and the other crates'
  invariants in the [register](../../../compliance/memsafety/unsafe-register.md).
  Use the gate's live output when quoting counts.

## The B5 unsafe surface (`research/threat-model.md` §B5)

B5 = **hostile on-disk index file → mmap loader → unsafe code** — an
*untrusted-input → unsafe-code* boundary, the most dangerous class in the system.
`python3 scripts/unsafe-gate.py --list` enumerates live sites. The B5 review covers these files.

| File | Nature of the unsafe |
|---|---|
| `lib.rs` | `Graph::open` loader: mmap of permutation + dict + numerics/temporals caches; POD↔bytes reinterprets |
| `dict.rs` | zero-copy dictionary: `MappedDict::stored` (attacker-controlled `u64` offset), `rd_str` → `from_utf8_unchecked` over the mmap'd blob |
| `store.rs` | `TripleStore::open` raw-perm reinterpret (`from_raw_parts` over mmap bytes) |
| `dictspill.rs` | `#[cfg(feature = "dict-spill")]` ingest spill: libc `sysconf`/`statvfs` FFI, `from_utf8_unchecked` on own records, parallel scatter `ptr.add().write` |
| `extsort.rs` | external-sort buffer reinterprets |

**The sharpest edges (track these — they have beads):**
- **T-MMAP-UB (sq-znld):** `rd_str` calls `from_utf8_unchecked` on the mmap'd blob
  with **no UTF-8 check** → immediate UB on a hostile/corrupt store. Fix: checked
  `from_utf8` + bounds-check every offset (`dict-offs.bin` length `== len*8`,
  every offset `< dict-terms.bin.len()`) at open time.
- **T-MMAP-DoS (sq-ed2i):** `CompressedPerm::from_mmap` header arithmetic has no
  overflow guard + unchecked per-block offsets/varints → panic / OOB-read. Fix:
  `checked_mul`/`checked_add` + bounds-check directory offsets and every varint.
- **T-MMAP-FUZZ (sq-ky2a):** the loader isn't fuzzed against corrupt/truncated
  files. Fix: a fuzz target asserting *error-not-UB* under `--features dict-spill`.

The dict-spill unsafe is **NOT** the B5 attack surface (it operates on
internally-produced spill files, not hostile index files) — say so explicitly so
the attestation doesn't overstate the threat there.

## The verification estate — what reaches each site

| Verifier | Wired in | Reaches | Does NOT reach |
|---|---|---|---|
| **Miri** (UB) | `.github/workflows/miri.yml`, nightly | pure-Rust unsafe with default features (`parallel`): the `par_iter_mut` scatter writes in `dict.rs`, POD↔bytes reinterprets, `from_utf8_unchecked` over in-memory buffers, `MaybeUninit`+`set_len` remap | the **mmap-backed** sites — Miri rejects file-backed mappings ("Miri does not support file-backed memory mappings"), so `mmap`/`dict-spill` features are **off** in this lane |
| **mmap_corruption_oracle** (deterministic) | `ci.yml` under `--features mmap,dict-spill` | the mmap B5 sites Miri can't reach | non-determinism (it's a fixed oracle, not a fuzzer) |
| **fuzz** lane (cargo-fuzz) | `fuzz.yml`, PR smoke + nightly | hostile-input panics/OOM on the loader | UB detection (panics ≠ UB) |
| **cargo-geiger** | `ci.yml` `geiger` job, **informational** | counts unsafe sites (sparq-core, via `--manifest-path`; can't run the virtual root) | the first-party register check runs separately (GX-5) |

**Miri flags (load-bearing — `miri.yml`):** `-Zmiri-tree-borrows` (rayon's
`crossbeam-epoch` violates Stacked Borrows; Tree Borrows is the correct model and
still catches real UB in sparq-core), `-Zmiri-ignore-leaks` (rayon daemon threads
outlive `main`), `-Zmiri-disable-isolation` (incidental clock/temp access). It's
**nightly-only** (Miri ships only on nightly; pinned by date) with **no PR
trigger**, so it creates no PR check-run —
the same "nightly safety net, not a per-PR tax" posture as fuzz/zk-toolchain.

The intended future addition is an **ASan lane** (`-Zsanitizer=address`, non-musl
target) to reach the mmap sites dynamically — deferred (noted in the sq-fo28 PR).

## First-party unsafe register (GX-5)

For each site under `crates/`, copy its Site cell from `python3 scripts/unsafe-gate.py
--list` into `compliance/memsafety/unsafe-register.md` under the corresponding crate.
Record its invariant, why it holds and how it is checked. Pair it with a `// SAFETY:`
comment in source. Update the cell for a renamed or moved site and remove the row
for a deleted site.

`--check` matches each site by file, enclosing item and operation. It rejects missing,
stale and duplicate rows even at the same count. The register supplies the per-crate
ceilings and total. The separate cargo-geiger report is informational.

## How to use this

1. **Cite, don't re-derive.** The posture + verification estate above is live —
   reference `miri.yml`, the threat-model §B5, the `geiger` job in `ci.yml`.
2. Run the register self-test and check the live tree. Review each safety argument.
3. **Honesty contract.** Don't claim Miri covers the mmap sites (it structurally
   can't) — attest the *split* coverage (Miri for pure-Rust UB, oracle+fuzz for
   mmap) honestly. Don't claim "no unsafe" — claim "unsafe concentrated, enumerated,
   justified, verified". The known UB gaps (sq-znld) are real until fixed — never
   paper over them in a control table.

## Local commands
```
grep -rln "forbid(unsafe_code)" crates/          # the forbid-unsafe crate set
python3 scripts/unsafe-gate.py --list
python3 scripts/unsafe-gate.py --self-test
python3 scripts/unsafe-gate.py --check
cargo +nightly miri test -p sparq-core           # the UB lane (no mmap features)
cargo test -p sparq-core --features mmap,dict-spill mmap_corruption_oracle
cargo geiger --manifest-path crates/sparq-core/Cargo.toml   # unsafe report
```

<!-- Authored for bead sq-toze.1 (epic sq-toze, cert framework). Grounded in
research/threat-model.md §B5, crates/sparq-core/src, .github/workflows/miri.yml + ci.yml geiger.
 -->
