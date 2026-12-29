<!-- [OPUS-4.8] sq-toze — memsafety framework control table. Authored while Fable
     unavailable — re-review when Fable returns. Engineer↔auditor loop (epic sq-toze). -->

# Memory-safety attestation — control table

**Framework:** Memory-safety attestation (sparq's headline safety claim — a Rust
RDF/SPARQL data-engine consumed as a dependency in high-security settings).
**Scope:** the first-party `crates/` tree only. Threat-model boundary **B5**
(`research/threat-model.md`): *hostile on-disk index → mmap loader → `unsafe` pointer
reinterpret* is the load-bearing surface.
**Companion docs:** [`evidence.md`](./evidence.md) (per-claim file/CI verification),
[`gap-register.md`](./gap-register.md) (open gaps + beads),
[`unsafe-register.md`](./unsafe-register.md) (the per-site justification register),
[`audit-log.md`](./audit-log.md) (the engineer↔auditor rounds + final verdict).

## Status legend

- **PASS** — a technical control in the codebase/CI with verified, re-runnable evidence
  (file path + line / test name / CI job). The auditor re-ran or re-read the cited
  artifact.
- **AUDIT-READY** — control + documentation in place, but a *certificate* needs an
  accredited external body / formal verification we cannot substitute for.
- **OPEN-gap** — not met (or only partially); recorded in `gap-register.md` with a `bd`
  bead. **Not** papered over.
- **CI-enforced** — the control runs in a failing CI job; the cited commands determine
  its live result. This label does not assert that the current register passes.

<!-- [OPUS-4.8] reconciled with post-remediation re-audit (sq-gbp4); see ZK-verdict cross-ref sweep -->
> Honesty note. This framework does **not** touch the ZK/MPC estate's soundness — that is
> `cryptoreview`. The `sparq-zk-compose` advisory-lock `unsafe` (3 sites) is in scope here
> only as *memory*-safety (a `libc::flock` FFI), **not** as a cryptographic guarantee. The
> ZK verifier's published posture (`SECURITY.md`: remediated but NOT externally audited — no
> production guarantee until the external sign-off `sq-qhy4` completes) is untouched by any
> claim below.

## Controls

| # | Control | Status | Evidence (file / test / CI job) |
|---|---|---|---|
| MS-1 | **Unsafe surface is confined.** Crates with a source `forbid(unsafe_code)` can also have counted sites under other features or in separate test and example targets. Some crates have neither. `sparq-lws-wasm` uses `deny` to allow its bounded `#[global_allocator]`. | **PASS** | [MS-1 evidence](./evidence.md#ms-1--confined-unsafe-surface) gives the commands to count crates and explains the overlap. The compiler rejects `unsafe` where `forbid` applies. MS-3 ratchets the remaining sites. |
| MS-2 | **Every first-party `unsafe` site has one register row** recording its kind, invariant and bounds/tests. Site coverage is mechanical; the safety argument and its correspondence to the site remain reviewed. | **CI-enforced** (site names) | `python3 scripts/unsafe-gate.py --verify-register` compares every Site cell (file, enclosing item and operation) in `compliance/memsafety/unsafe-register.md` to the exact census from `--list`. It reports all stale cells, missing rows and duplicate rows, including crate-relative paths and feature-suffixed cells. `--self-test` tests those failures and requires the real register to pass. |
| MS-3 | **Unsafe-count and site RATCHET** — count increases require a reviewed snapshot re-seed; every live site must have exactly one current register row. | **CI-enforced** (merge-blocking on matching PR paths) | `python3 scripts/unsafe-gate.py --check` bounds per-crate counts against `bench/unsafe-snapshot.json`; `--verify-register` rejects added, removed, moved and changed sites even with unchanged counts. Both commands and `--self-test` run without `continue-on-error` as a step of the single `ci-fast` job on PRs changing `crates/**/*.rs`, the register, snapshot, checker or its workflows, and in `ci-main.yml`'s `lint` job after every merge. The `unsafe-register (count ratchet)` job in `.github/workflows/ci.yml` also runs nightly + dispatch. |
| MS-4 | **cargo-geiger visibility** — third-party + first-party `unsafe` is surfaced in the CI summary. | **PASS** (informational by design) | `geiger` job `unsafe report (cargo-geiger, informational)` in `ci.yml` — `continue-on-error: true`, name contains "informational" ⇒ NON-gating. The *gating* control is MS-3 (the deterministic ratchet); geiger is visibility only. Honestly labelled: cargo-geiger is **not** the gate. |
| MS-5 | **Per-site `// SAFETY:` justification in source** — the safety argument lives next to the code, **mechanically enforced**. | **PASS** | Every `unsafe` block/impl carries a `// SAFETY:` argument immediately preceding it. `#![warn(clippy::undocumented_unsafe_blocks)]` is set at crate root on unsafe-bearing libraries (including `sparq-engine`) and locally on unsafe-bearing test/example crates, so the GATING `clippy --all-targets -D warnings` lane (MS-10) **mechanically rejects** any undocumented `unsafe` — verified clippy-clean on the live tree. This **CLOSES** former gap MS-G2 (sq-8wbn, [OPUS-4.8]); enforcement is now lint + register + review, not review alone. |
| MS-6 | **Miri UB lane** over the pure-Rust unsafe reachable without mmap — aliasing / provenance / data-race detection on the parallel scatter writes, POD↔bytes reinterprets, `from_utf8_unchecked` over in-memory buffers, `MaybeUninit`+`set_len`. | **PASS** (nightly safety-net) | `.github/workflows/miri.yml` — `cargo miri test -p sparq-core` under `-Zmiri-tree-borrows`, nightly + `workflow_dispatch`. **Honestly scoped:** Miri *structurally cannot* run the mmap-backed sites (file-backed mappings) — that is MS-7, not Miri. Off the per-PR critical path by design (nightly), so it is a standing safety net, not a merge gate. |
| MS-7 | **Deterministic corruption oracle** for the B5 mmap sites Miri cannot reach — a hostile/corrupt on-disk index must reject or stay in-bounds, never UB. | **PASS** | `crates/sparq-core/tests/mmap_corruption_oracle.rs` (`corruption_sweep`, `mmap_loader_survives_corruption_raw/_compressed`, `open_rejects_corrupt_index`), run under `--features mmap,dict-spill`. Verified the file exists + names the B5 surface. |
| MS-8 | **Coverage-guided fuzzing of the mmap loader** — libFuzzer drives hostile bytes into every on-disk byte-parser (counts/lengths/magic/offset tables/manifest). | **PASS** | `fuzz/fuzz_targets/graph_open.rs` (`sparq_core::Graph::open` over a corrupt store dir; threat-model `T-MMAP-FUZZ`). Plus `load_reader_parallel.rs`, `parse_rdf_str.rs`, `parse_sparql.rs`, `validate_shacl.rs`. CI: `.github/workflows/fuzz.yml` (PR smoke + nightly; `cargo fuzz list` auto-enumerates targets). |
| MS-9 | **AddressSanitizer over the hostile-input path** — ASan runs both (a) *inside* the fuzz lane (cargo-fuzz builds with `-Zsanitizer=address` on the gnu target, so the mmap loader's reads run under ASan during fuzzing) and (b) as a **standalone lane over the DETERMINISTIC corruption corpus** (sq-hybl). | **PASS** | (a) `fuzz.yml` uses nightly + `-Zsanitizer` (libFuzzer sancov); the musl target is rejected by ASan, the gnu target is sanitizer-compatible. (b) `.github/workflows/asan.yml` runs `mmap_corruption_oracle` (`--features mmap,dict-spill`) + the `sparq-vectors` `store`/`diskann` open-validation corpus under `RUSTFLAGS="-Zsanitizer=address" cargo +nightly test -Zbuild-std --target x86_64-unknown-linux-gnu` (ASan-instrumented std). Nightly schedule + dispatch only, non-blocking (like miri/fuzz-nightly). This CLOSES the former MS-G3 caveat (deterministic corpus is no longer ASan-blind). |
| MS-10 | **`clippy -D warnings` gate** — the lint-clean workspace bars classes of memory/aliasing footguns clippy detects. | **PASS** | `ci.yml` `cargo clippy --workspace --all-targets -- -D warnings` (GATING) + a `wasm32` clippy gate. Verified the `-D warnings` invocation is present and not `continue-on-error`. |
| MS-11 | **Dependency memory-safety** — third-party `unsafe` (memmap2, libc, rayon, hdt, …) is governed by the supply-chain lane, not silently trusted. | **PASS** (defers per-dep proof to supply-chain) | `cargo deny check advisories bans sources licenses` — **all gating** (`.github/workflows/supply-chain.yml`; GX-1 advisories un-degraded, `continue-on-error` removed). Daily `dependency-monitoring.yml` watchdog. The *register* explicitly scopes third-party `unsafe` OUT to this lane (no laundering of dep unsafe into a first-party claim). |
| MS-12 | **Edition-2024 `unsafe` hygiene** — the register records both test-only environment calls and their single-threaded-test invariant. | **PASS** | See the `sparq-core` rows for `std::env::set_var` and `std::env::remove_var` in [`unsafe-register.md`](./unsafe-register.md). Both sites count toward the ratchet. |
| MS-13 | **No unregistered `unsafe` in the parser / planner / executor / reasoner / SHACL layers** — the only executor exception is the cancellation pointer boundary, never an untrusted-text parser. | **PASS** | `sparq-parse`, `sparq-reason`, `sparq-shacl`, and vendored `spargebra` remain safe-only. `sparq-engine` has four narrowly registered `CancelPtr` sites: an `Arc`-backed `AtomicBool`, lifetime-bound guard, scoped rayon joins, and atomic-load-only access. Untrusted query/data text cannot influence the pointer or its lifetime. See `unsafe-register.md` §`sparq-engine` and the three cancellation tests. [GPT-5.6] sq-kq9ia. |

## External / out-of-agent-scope items (label, do not claim)

- **Formal verification of the unsafe core** (e.g. Kani / Prusti / a separation-logic
  proof of the mmap validators) is now **partly** in place: a Kani bounded-proof of the
  `.spqv` (vectors) on-disk-format validator exists (`#[cfg(kani)]` harnesses in
  `crates/sparq-vectors/src/store.rs` + the nightly, non-blocking `kani` lane,
  `.github/workflows/kani.yml`; sq-hkud, [OPUS-4.8]). The dict mmap validator awaits an
  `&[u8]`-seam refactor before it can be proved (follow-up bead). For the rest, the
  assurance is Miri + oracle + fuzz + ASan + the per-site argument — strong, and now backed
  by a bounded *proof* on the vectors validator. An external formal-methods review remains
  the certificate-grade step. Tracked: gap MS-G4 (feasibility verdict in `gap-register.md`).
- **An accredited third-party memory-safety audit** of the B5 surface is external by
  definition; the register + coverage matrix is the evidence pack such an auditor would
  consume.

## Coverage matrix (which mechanism bounds which class of site)

The rows describe coverage mechanisms. Run the commands in [`evidence.md`](./evidence.md)
MS-2 for the per-crate counts and site locations.

| Site class | Site inventory | Miri (MS-6) | Oracle (MS-7) | Fuzz+ASan (MS-8/9) | Per-site arg (MS-2/5) |
|---|---|:--:|:--:|:--:|:--:|
| Pure-Rust in-memory (scatter writes, POD↔bytes, `from_utf8_unchecked` over our buffers, `set_len`) | `sparq-core` register | ✅ runs | n/a | partial (reached via parse path) | ✅ |
| mmap-backed B5 (every `Mmap::map`/`MmapMut`, slice-reinterpret off a live map, `madvise`) | `sparq-core` / `sparq-vectors` register | ❌ structurally cannot | ✅ | ✅ (`graph_open`) | ✅ |
| dict-spill scatter + FFI (`sysconf`/`statvfs`, hash-routed `*mut u64`) | 7 | ❌ (`dict-spill`⇒`mmap`) | ✅ | ✅ | ✅ |
| Prefetch hints / asm (`_mm_prefetch`, `prfm`, ptr `add` for hint) | 4 | ✅ (hint-only, cannot fault) | n/a | n/a | ✅ |
| Bench/CLI/zk-compose FFI (`getrusage`, `flock`, dump-perm mmap) | 6 | n/a (non-core) | n/a | n/a | ✅ |
| Windows `publish_rename` FFI (`MoveFileExW`) | 1 | n/a (OS FFI) | n/a | n/a | ✅ |
| Counting global allocators (example/test-only, plus shipping `sparq-lws-wasm`) | `sparq-engine` / `sparq-reason` / `sparq-solid` / `sparq-mpc` / `sparq-lws-core` / `sparq-lws-wasm` register | n/a (`System` allocator) | n/a | n/a | ✅ |

The matrix is the honest answer to "is every unsafe site covered by *something*": yes —
every site has at least the per-site argument (MS-2), and every B5 mmap site that Miri
cannot reach is covered by the oracle **and** the fuzz+ASan lane — and, since sq-hybl, the
oracle itself (the deterministic corruption corpus) is **re-run under standalone ASan**
(`asan.yml`), so the corpus is no longer ASan-blind.
