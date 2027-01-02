# bench/zk-compose

Benchmarks for the ZK proof-composition layer (`crates/sparq-zk-compose` +
the `zk/compose/` Noir circuit family).

Historical measurements record Opus 4.8 (Fable 5 unavailable). Newer result
records identify GPT-6 and their exact measurement provenance separately.

## What is measured

**Gate counts** (`bb gates -s ultra_honk`, ground truth per the noir-optimisation skill) for
every compiled circuit of `zk/compose`, as `circuit_size`. Nothing here measures time.

The circuits for single triple patterns, joins, paths and filters, and the timings of their
proofs, moved to
[sparq-zk-compose-archive](https://github.com/sparq-org/sparq-zk-compose-archive).

## Files

| file                              | contents |
|-----------------------------------|----------|
| `gate_counts_latest.json`         | per-member ultra_honk gate counts |
| [result_capacity_gates.json](result_capacity_gates.json) | [GPT-6] exact measured result capacities, toolchain output and source hashes |
| [result_v1_compatibility.json](result_v1_compatibility.json) | [GPT-6] baseline/current v1 ACIR, ABI and key comparisons, with baseline key bytes |
| [result_public_gates.json](result_public_gates.json) | [OPUS-5.5] static evidence for the two version-4 public-pattern members (`result_v4_k{1,2}_n16_p3_r4_f0_d10`): `bb gates` circuit size, ACIR/ABI/artifact/gate-log hashes, Noir source hashes and tool provenance from one non-canonical work-box run. No runtime, proving-time, saving, soundness or external-audit claim; the artifacts are retained separately and only their hashes are committed |
| `constraint_counts.json`          | sq-gum8.5 constraint-count evaluation pack (machine-readable) |
| `CONSTRAINT_COUNTS.md`            | sq-gum8.5 constraint-count evaluation pack (reviewer-facing tables) |
| [gate_files.py](scripts/gate_files.py) | the one command after a circuit change: rebuilds every file with gate counts, here and on the website, and checks them |
| `scripts/gate_counts.sh`          | count the gates of every member (needs `nargo` and `bb`) |
| `scripts/constraint_pack.py`      | builds and verifies the constraint-count evaluation pack |
| [verify_result_evidence.py](scripts/verify_result_evidence.py) | [GPT-6] default evidence consistency checks and independent fixed-foundation rebuild |
| [remeasure_result_evidence.py](scripts/remeasure_result_evidence.py) | re-measure the result evidence members in two clean-archive runs and rewrite the four `result_*` evidence files after a `zk/compose` source change (usage in its docstring) |

## After an intentional circuit change

```sh
# counts the gates (needs nargo and bb), takes them into the snapshot, rebuilds the files
python3 bench/zk-compose/scripts/gate_files.py --measure

# without the toolchain: rebuild the files from the snapshot, or check them
python3 bench/zk-compose/scripts/gate_files.py
python3 bench/zk-compose/scripts/gate_files.py --check
```

The counts are kept in one place, `crates/sparq-zk-compose/tests/gate_count_snapshot.json`.
Every other file with a gate count is built from it, and `gate_files.py` lists them all. The
`result_*` evidence files are the exception: they record their own measurement (next section).
A new circuit first needs a row in the snapshot, with any number.
The test `every_file_with_gate_counts_is_current` of `sparq-zk-compose` fails when a file is
out of date, and also when a new data file here or in `site/src/data` names the snapshot and
the command doesn't build it.

## Re-measure result evidence

Keep the four destination evidence files and `gate_counts_latest.json` clean
against `HEAD`, in both the working tree and the index. Follow the two clean-archive `measure` runs and the
`apply` command in
[`remeasure_result_evidence.py`](scripts/remeasure_result_evidence.py)'s docstring.
Pass `--baseline-commit <pre-change-commit>` to `apply` to name the commit whose
evidence is the pre-change baseline (it defaults to `HEAD`). `apply` reads those
files from that commit with `git show`, never from the working tree. It refuses
a baseline whose `prepared_by` differs from the destination file's, and a baseline
that differs from the destination in any field `apply` does not re-measure or
rewrite, since that field would otherwise be silently replaced.

`apply` refuses staged or unstaged destination edits, checking each separately,
and fails closed if Git cannot check against `HEAD`. On replacement failure, it
attempts every restore independently and cleans up temporary output files. If a restore fails, it exits
non-zero and lists the affected files with `git checkout -- <file>` recovery
commands to run from the repository root.

The tooling regression tests use temporary fixtures and require only Python's
standard library and Git; they do not run measurements:

```sh
python3 -m unittest discover -s bench/zk-compose/scripts -p 'test_remeasure_result_evidence.py'
python3 -m py_compile bench/zk-compose/scripts/remeasure_result_evidence.py
```

## sq-gum8.5: the constraint-count evaluation pack

`constraint_counts.json` + `CONSTRAINT_COUNTS.md` are the **submission-support** evaluation
artefact for the live zkSPARQL ISWC 2026 submission (`zksparql.org`; design record
`research/paper-selection.md` §3.1 and §5-P1). They exist because the one thing this estate
can report **canonically** is a deterministic integer — a compiled circuit size — and a
reviewer asks about it in a shape the raw snapshot does not have: per family, per family
parameter, with the scaling and the invariances made explicit.

The pack reorganises the regression-gated gate counts into:

1. **Per-family member tables**, with each member's family parameters parsed out of its name.
   A **result layer** holds the successful-result families (`result_v1` to `result_v5`). They
   support released SELECT DISTINCT rows only, not complete SPARQL feature coverage or result
   completeness. `result_v4` classifies only the measured version-4 profile, K1/K2 with N16,
   P3, R4, F0 and D10, so an unmeasured version-4 bucket fails the generator. An **inference
   layer** holds the derivation, N3 and `owl:sameAs` circuits, and a **credential layer** the
   holder and unlinkable-claim circuits.
2. **Single-parameter scaling pairs** — every pair inside a family differing in exactly one
   *numeric* parameter, with the gate delta and ratio. No curve is fitted and nothing is
   extrapolated: only the pairs the compiled family actually contains are reported.
3. **Invariances** — axes along which the count provably does not move in this snapshot.
4. A **related-work block** recording, per cited system, that **no** figure of it is
   transcribed — and why a cross-system constraint ratio would not be a measurement.

**Honesty is load-bearing** (the same rules the spec draft's §16.2 states):

- A `circuit_size` is a **size**, not a **time**. The pack carries **no** wall-clock figure by
  design.
- A gate count says nothing about **what** a circuit proves. The role of each family does.
- The estate is internally re-audited but **NOT externally audited** (`sq-qhy4`).
  The pack asserts **no** soundness, privacy, or zero-knowledge property.
- **No third-party figure is reproduced.** Constraint counts are incomparable across proof
  systems and arithmetizations, so no cross-system ratio is computed.

### Regenerate and verify

```sh
bench/zk-compose/scripts/constraint_pack.py --write   # rewrite both artefacts
bench/zk-compose/scripts/constraint_pack.py --check   # committed copies still current?
bench/zk-compose/scripts/constraint_pack.py --format markdown   # to stdout
```

It reads the regression-gated snapshot
(`crates/sparq-zk-compose/tests/gate_count_snapshot.json`) and needs **no** `nargo`/`bb`, so
it is deterministic and a re-run is byte-identical — that byte-identity is the acceptance
criterion of the bead, and `--check` is what enforces it. `--check` additionally re-verifies
the *committed* JSON against the snapshot (every member size, every scaling delta, every
invariance), so a hand edit cannot introduce a number the
generator would never emit.

Two guards make the pack non-vacuous:

- `classify()` **fails** on a snapshot member matching no described family — a new circuit
  family cannot silently drop out of the evaluation; describe it in `FAMILIES` first.
- `--check` fails if any related-work entry ever claims transcribed figures, or if the metric
  block is ever flipped to wall-clock / canonical.

`--check` is **not** a manual courtesy: the `docs-quality quick-gates` job
(`.github/workflows/docs-quality.yml`) runs it as a **GATING** check on every PR — a re-baselined
snapshot, a hand-edited artefact, or an unclassified new
snapshot member turns that job red.

## Reproduce

```sh
# gate counts (compiles the workspace) and every file built from them
python3 bench/zk-compose/scripts/gate_files.py --measure
```

Toolchain: nargo 1.0.0-beta.21, bb 5.0.0-nightly.20260324.
