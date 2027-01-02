# ZK verification and costs

> **Partly archived code.** The manifest verifier and its circuits, which this document builds on,
> left sparq on 2 January 2027. They are not sound and must not be used for real proofs. The code is in
> [sparq-zk-compose-archive](https://github.com/sparq-org/sparq-zk-compose-archive).

What the sparq ZK circuit family actually verifies, and where the proving time and
gates go. This is a plain-language companion to the circuit relations in
`zk/compose/compose_core/src/*.nr`, the orchestration crate
`crates/sparq-zk-compose`, and the committed gate-count snapshot
`crates/sparq-zk-compose/tests/gate_count_snapshot.json`.

> **Standing caveats (load-bearing, not waivable).** The composition verifier is
> **NOT-yet-sound** (`sq-qhy4` / `sq-9hrn`; remediation epic `sq-1s2`). The whole
> estate is **research-grade, single-model self-audited, and NOT externally
> audited**. The separate MPC layer is **semi-honest**. A passing — or fast —
> proof is **not** a soundness or privacy guarantee under an adversarial prover.
> Every "proves" statement below is *as designed / as landed*, not an audited
> guarantee. Do not treat a "verified" result as production-trustworthy.

## What the ZK proofs verify

The family is a set of per-property Noir circuits over **committed** RDF graphs.
Each circuit binds its statement to a public commitment and proves one SPARQL-shaped
primitive. The orchestration crate's `ProofManifest` can carry several sub-proofs
(scan + filter + join + issuer + revocation + holder PoP) and `verify_manifest`
re-checks the structural binding edges between them, then runs `bb verify` on each
sub-proof.

### Live vs designed — what is proven *today*

Only **one** statement is proven live, in your browser tab, on the deployed demo:
the **age-gate filter** (`filter_int_d2`). Everything else is compiled,
gate-counted and exercised by native tests, but is **not** run in-browser, and the
six-member car-hire flagship has **never been assembled and verified as one unit**
(composition is exercised pairwise, not end-to-end).

| Member (family) | Primitive | Public inputs | Hidden (private) | Status |
| --- | --- | --- | --- | --- |
| `filter_int` (`d1..d4`) | range / comparison over a hidden non-negative integer | `challenge, operand_enc, op, bound, expected` | the value's decimal digits | **LIVE** (`d2`); `d1/d3/d4` wired (compiled, real prove/verify tests) |
| `filter_signed_int` (`d2`, `d4`) | sign-aware range / comparison over a hidden **signed** `xsd:integer` | `challenge, operand_enc, op, bound_neg, bound, expected` | the value's sign flag + magnitude digits | WIRED (compiled, manifest-composable; extends `filter_int` to negatives) |
| `filter_decimal` (`i3_f2`) | fixed-point comparison over a hidden `xsd:decimal` (3 int + 2 frac digits) | `challenge, operand_enc, op, bound_neg, bound_scaled, expected` | sign flag + integer-part + fraction digits | WIRED (compiled, manifest-composable; host pre-scales the bound to `FD=2`) |
| `filter_f64` (raw + `d1..d4`) | comparison over IEEE-754 doubles | `challenge, operand_enc, op, b_bits, expected` | the value's decimal digits | WIRED (composable `d1..d4`); raw `filter_f64` is a non-composable building block |
| `scan` (`k{1,2}_n{16,64}_r{4,8}`, 8 members) | set-membership **+ completeness** (BGP scan over K committed graphs) | `challenge, commitments[K], pattern, disclosed rows[R], row_count, attribution[K]` | per-graph counts + term encodings | WIRED (all 8 compiled, prove/verify/tamper tests) |
| `join_eq` (`na{16,64}_nb{16,64}`, 4 members) | equality-join (hidden cross-credential JOIN, single-prover) | `challenge, commit_a, commit_b, join_commitment, slot_a, slot_b` | both graphs' enc/counts, the two joined rows, the join value, a blinder | WIRED (4 compiled; the joined entity never appears in a public input) |
| `hidden_issuer` (`d4`) | signature-verification + set-membership | `challenge, m, key_set_root` | issuer `pk`, signature `(R,s)`, reduced challenge, membership index+path | WIRED/DESIGNED (gadget + binding complete; inherits the open soundness audit; **additive only**) |
| `holder_pok` | proof-of-possession / proof-of-knowledge | `challenge, holder_pk_digest` | `hsk`, `hpk_x`, `hpk_y` | WIRED/DESIGNED (compiled; in-circuit hidden-key tier B2 deferred — landed binding is the clear-key B1 tier) |
| `holder_set` (`d4`) | hidden-holder set-membership PoK (B2 tier) | `challenge, holder_set_root` | `hsk`, `hpk_x`, `hpk_y`, `index`, `siblings` | WIRED/DESIGNED (compiled; the holder-key digest is **not** public here — hides *which* holder; verifier binds only the set root) |
| `revoke_unset` (`d10`) | non-membership / hidden-index status | `challenge, root, index_commitment` | `index`, `bit(=0)`, blinding, Merkle siblings | WIRED/DESIGNED (compiled; clear-index path still leaks the index unless the committed-index path is used) |

The table above describes the per-property operators this record was written for. It is
not the list of members: the snapshot is (see [Per-member gate counts](#per-member-gate-counts)).
Every compiled member has a gate-count baseline there. The family-completeness gate
(`every_derivable_id_has_a_compiled_member`) enforces no silent unprovability, and
`snapshot_covers_every_member` (tests/gate_count.rs) enforces a baseline for every
compiled `zk/compose/` member, so a new member cannot ship without a gate-count
row.

### What the live demo proves today (exactly one statement)

The deployed car-hire page proves **only** the age-gate `FILTER` via the
`filter_int_d2` circuit (relation `filter_int::filter_int_check`, `op = OP_GE (3)`,
`bound = 25`). It is a genuine in-browser UltraHonk proof
(`@aztec/bb.js` + `@noir-lang/noir_js`, WASM, `verifierTarget:'evm'` keccak flavour,
`disableZk:false` so it stays zero-knowledge), generated **and** self-verified in the
tab against the ACIR shipped at `site/public/zk/filter_int_d2.json`.

- **Public inputs** (confirmed against the ACIR ABI): `challenge` (Field),
  `operand_enc` (Field), `op = 3` (u32), `bound = 25` (u64), `expected` (bool).
- **Private witness:** `digits[2]` — the two ASCII decimal digits of the exact age.
- **Statement proven:** *"I know a 2-digit canonical `xsd:integer` whose canonical
  N-Triples token `"<digits>"^^xsd:integer` blake3-hashes (low-31-bytes BE) to a
  value `hs` with `h2(LITERAL, hs) == operand_enc`, AND `value >= 25 == expected`"* —
  without disclosing the age.
- An under-age claim (e.g. 24 trying to prove `>= 25` true) is **unsatisfiable**:
  `noir.execute` throws and no proof is produced. That unforgeability of the verdict
  is the soundness the demo shows live.

**Honest scope of the live demo:** it does **not** verify any signature, scan,
join, revocation or holder-key — those are not run in-browser. The `operand_enc`
values are **pre-computed native fixtures** (ages 24 / 25 / 30 / 42 hard-coded), so
the demo does not itself bind `operand_enc` to a committed graph via a live scan
proof; `challenge` is fixed to `0x1`. The proof is age-hiding, but the chosen circuit
member `D = 2` leaks `ceil(log10(value))` — i.e. that the age is 2 digits. The
car-hire component labels the other five rows "composed" (not "live") and treats
wiring them into the browser as a follow-up.

## Where the time and gates go

Gate counts are the **deterministic** `circuit_size` of `bb gates -s ultra_honk`. The
snapshot file names the `bb` and `nargo` versions and the regression tolerance, which
absorbs the small difference between platforms. The bench mirror
`bench/zk-compose/gate_counts_latest.json` is regenerated from the same snapshot
member list and a CI test (tests/gate_count.rs) fails if the two ever disagree, so
the catalog and the regression gate cannot drift **once the gate runs**.

> **Drift caveat (learned the hard way, sq-7pifo).** That consistency guarantee is
> only as good as the lane that executes it. `gate_count_regression` is
> deliberately not `#[ignore]`d, but the default CI lanes have no `nargo`/`bb` (so
> it self-skipped) and the zk-toolchain lane ran `-- --ignored` (so it was skipped
> there too) — it therefore ran in **no** CI lane and the baselines went silently
> stale: the `sq-l15mi` torsion-key soundness fix (#1962) grew `hidden_issuer_d4`
> **16946 → 24452 (+44.29%)** and nothing tripped, as did the `sq-25mgo`
> saturating-exponent fix for `filter_f64` (3113 → 3634) and `filter_value_dl_f64`
> (4157 → 4502). The zk-toolchain lane now runs the non-ignored `gate_count` +
> `sparql_catalog` binaries with the toolchain present, so an intentional circuit
> change must re-baseline in the same PR. The counts in this caveat are history, not
> the current ones.
>
> **All timings below are INDICATIVE / NON-CANONICAL** (native `bb prove` or Node
> `generateProof` on a shared EC2 work box), not a benchmark of record. Per project
> policy, EC2 measurements are not baked into docs or tests. Gate counts are the only
> deterministic figures.

### Per-member gate counts

The counts are not copied here. The checked-in snapshot
[`gate_count_snapshot.json`](../crates/sparq-zk-compose/tests/gate_count_snapshot.json)
holds the current count of every compiled member, and `cargo test -p sparq-zk-compose
--test gate_count` fails when a member is missing from it or its circuit has grown past
the tolerance. To list the members, largest first:

```sh
jq -r '.members | to_entries | sort_by(-.value)[] | "\(.value)\t\(.key)"' \
  crates/sparq-zk-compose/tests/gate_count_snapshot.json
```

What drives the count of the operators this record covers:

| Member | What drives the count |
| --- | --- |
| `scan_k*_n*_r*` | Commitment recomputation: one hash for each triple the graph has room for. Completeness is one check for each triple, which names the row that holds it, so rows are cheap. `scan_k2_n64_r8` is the largest V1 scan |
| `hidden_issuer_d*` | In-circuit signature verification: one run of doublings that `s*G` and `e*pk` share, with a small table for each. The prime order of `pk` is shown by naming an eighth of it, which costs three doublings |
| `join_eq_na*_nb*` | Recomputing both commitments, so `na16_nb64` and `na64_nb16` are equal. A row of the join is found among the leaves by its hash |
| `filter_int_d*`, `filter_f64_d*`, `filter_signed_int_d*`, `filter_decimal_i3_f2` | The BLAKE3 hash of the canonical token, which fits one 64-byte block. A digit or a sign adds a few gates |
| `filter_f64` (raw) | No string hash and no binding to a committed term. A building block, not composable |
| `filter_value_dl_*` | Two Poseidon2 permutations instead of the token hash, and one range check for the comparison. The smallest members with `filter_f64`, which binds nothing. The price is trust: the issuer must commit to a value that matches the literal's text |
| `holder_pok`, `holder_set_d*` | One multiplication of the base point, from constant tables without a doubling; the set members add a Merkle fold |
| `path_reach_d*_k*_n*` | One commitment recomputation for each committed graph, plus one hash for each step, which is looked for among the leaves |
| `revoke_unset_d10` | A depth-10 Merkle path only |

The `result_v*` members prove a whole query result in one circuit and are the largest in
the snapshot. This record does not analyze them.

Scaling: scan members scale ~linearly in `k*n`, and `r` hardly matters. Before 2026-12-31
completeness compared every triple with every row, which made it a product of `k*n` and `r`.
The token-bound filter members differ by a few gates only, because the cost driver is the
single-block BLAKE3 hash of the canonical N-Triples token, whatever the operand's sign,
fractional part, or digit count. These filters are therefore **nearly flat in `D`** (the
digit count mostly changes what leaks) and across the integer → signed → decimal
extension. Until 2026-12-31 they used the `blake3` blackbox of `bb`, whose tables cost more
than the hash; `compose_core/src/short_literal.nr` writes the compression as constraints.
The signature member is dominated by elliptic-curve scalar
multiplication, not hashing.

### Hotspots

These are the hotspots among the per-property operators in the table above.

1. **Hashing decides**: a scan, a join and a path compute the Poseidon2 commitment of each
   graph again, and the filters below hash the text of a number with BLAKE3.
2. **In-circuit signature verification is no longer a hotspot** (`hidden_issuer_d*`).
   The curve arithmetic is still written in explicit Field constraints (the
   `embedded_curve_*` blackboxes are Grumpkin — the wrong curve). It used to take four
   ~251-bit twisted-Edwards scalar multiplications, one after the other: `s*G` and `e*pk`
   for the Schnorr verification equation, and `[L]*P` for `pk` and for `R`, which the
   `sq-l15mi` torsion-key soundness fix (#1962) added to close a no-secret forgery via a
   cofactor-8 torsion key. `compose_core/src/signature.nr` refuses the same keys and
   signatures with one run of doublings. The guard on `pk` is a point whose eightfold is
   `pk`, and `R` needs none of its own, because the equation makes it a sum of two points
   of prime order. `result_v*` members keep the older form (`issuer.nr::schnorr_verify`),
   because their programs are pinned byte for byte.
3. **Filter token-binding**: one BLAKE3 compression over the canonical
   `"<digits>"^^xsd:integer` token is the cost driver — so `D` hardly moves gates (it
   leaks `ceil(log10(value))`).

### Proving time (indicative, Node / native, non-canonical)

Prove time tracks gate count. These times are older than the smaller scan, join, path and
signature circuits of 2026-12-31. From the full-family cost curve (`bench/zk-compose/family_cost_curve.json`, darwin/aarch64,
t8): `scan_k2_n64_r8 ~1.828 s`, `scan_k2_n16_r8 ~1.061 s`,
`filter_int_d{1,2,4} ~1.05–1.07 s`, `filter_f64 (raw) ~0.777 s` (fastest),
`scan_k1_n16_r4 ~0.902 s`.

**Proof size, vk size, and verify time are CONSTANT across the whole family**
(UltraHonk succinctness): **14656 B** proof (noir-recursive / poseidon2 flavour),
**3680 B** vk, **~12 ms** verify on aarch64. The evm / keccak flavour, which the browser
uses and which is still zero-knowledge, is not padded to a fixed size: it takes 384 bytes
more each time the circuit gets twice as large (**7616 B** for `filter_int_d2`). (An older 2-member timing file reported a ~0.95 s scan verify on
darwin/8-thread; that looks like a cold-vk artefact and is superseded by the ~12 ms
uniform verify in the cost curve.)

### Browser single-thread overhead (~4×, the COI / multithreading lever)

The in-browser prover (`site/src/lib/zk-prover.ts`, proving the shipped ACIR
`site/public/zk/filter_int_d2.json`) is **forced single-threaded** on the deployed
GitHub Pages demo — roughly a **~4× overhead** versus the multithreaded path.

- **Root cause** (source-confirmed, `zk-prover.ts` `maxThreads()` ~line 183): bb.js
  worker-thread fan-out is gated on `SharedArrayBuffer`, which requires cross-origin
  isolation (COOP `same-origin` + COEP `require-corp` / `credentialless`).
  `maxThreads()` returns `1` unless `window.crossOriginIsolated` is `true`, and GitHub
  Pages cannot set those response headers, so the deployed demo is permanently
  single-threaded.
- **Magnitude** (indicative, Node, non-canonical, this EC2 box, from
  `research/zk-browser-perf-assessment.md`, same `filter_int_d2` circuit + witness,
  warm `generateProof`):

  | Threads | Prove | Verify |
  | ---: | ---: | ---: |
  | 1 | ~1285–1295 ms | ~174 ms |
  | 2 | ~766 ms | |
  | 4 | ~474 ms | |
  | 8 | ~306–358 ms | ~63 ms |

  Measured speedup t1 → t8 ≈ **4.2×**. Proof bytes are **identical (14656 B)** at
  every thread count — threads change only speed, never the proof. A corroborating
  native `bb prove` run on this box (wall-clock, includes process startup + CRS/SRS
  load, so it overstates pure proving) gave t1 ~1314–1340 ms, consistent with the
  Node t1.

So a user on the deployed Pages demo pays roughly the full single-threaded cost
(~1.3 s-equivalent native, **slower in real-browser WASM** — not separately measured),
i.e. ~4× slower than the multithreaded path they would get with cross-origin
isolation (e.g. via a COI service worker). **This is a perf / config axis only — it
does not change what is proven or the zero-knowledge (age-hiding) property.**

## Sources

- Circuit relations: `zk/compose/compose_core/src/{scan,filter_int,filter_float,join,issuer,holder,revoke,hashes,lib}.nr`
- Member public-input shapes: `zk/compose/<member>/src/main.nr`
- Live circuit ACIR ABI: `site/public/zk/filter_int_d2.json`
- Browser prover: `site/src/lib/zk-prover.ts`; demo: `site/src/components/zk-car-hire.tsx`; fixture: `site/src/data/zk-car-hire.ts`
- Orchestration: `crates/sparq-zk-compose/{README.md,src/*.rs}`; tests: `crates/sparq-zk-compose/tests/*.rs`
- Gate snapshot (authoritative, `sq-pzet`/`sq-mj2z` baseline): `crates/sparq-zk-compose/tests/gate_count_snapshot.json` (mirror: `bench/zk-compose/gate_counts_latest.json`)
- Cost curve (indicative): `bench/zk-compose/family_cost_curve.json`; browser perf: `research/zk-browser-perf-assessment.md`
- Per-member machine-readable cost + semantics table: `site/src/data/zk-circuit-costs.json`
- Soundness status: `research/zk-soundness-audit.md` (`sq-qhy4`/`sq-9hrn`/`sq-1s2`); `zk/compose/STATUS.md` (its hard-coded gate-count block has been replaced by a pointer to the snapshot)
