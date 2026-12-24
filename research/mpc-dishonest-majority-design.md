# A dishonest-majority backend for sparq-mpc

**Status:** design record, 2026-12-24. Nothing in it is built. Issue
[#3320](https://github.com/sparq-org/sparq/issues/3320), bead `sq-j5ok`.

**Decision:** do not build the backend now. Two small steps are useful before it (§7, steps 0 and
1). §8 gives the reasons and says what would change the decision.

Line numbers refer to `crates/sparq-mpc/src/` at the commit that adds this file.

## 1. Terms

- **Dishonest majority:** the protocol stays secure when up to `n − 1` of the `n` compute parties
  are corrupt. **Honest majority:** fewer than half are corrupt. The crate has only the second.
- **Malicious:** a corrupt party may send anything. **Semi-honest:** it follows the protocol but
  studies what it sees.
- **Security with abort:** a cheat stops the run. Nobody is promised an answer. With a dishonest
  majority no protocol can promise one for every function (Cleve, STOC'86), and the types already
  refuse the claim: `OutputGuarantee::fairness` and `guaranteed_output`, `backend.rs:266`, `:276`.
- **Triple:** shares of random `a`, `b` and of `c = a·b`. One triple pays for one multiplication.
- **MAC:** a tag `α·x` on a shared value `x`, under a key `α` that no party knows.
- **Offline phase (preprocessing):** makes triples before the inputs are known. The **online
  phase** uses them up.
- `p = 2^61 − 1`, the field of the crate (`field.rs:34`). `F_p` is that field, and `F_{p²}` is its
  extension with `p²` elements.

## 2. Share type

SPDZ [1] shares every value additively and tags it with a MAC. For party `i`:

```rust
/// One party's share of x. Over all parties: Σ value = x and Σ mac[k] = α_k · x.
struct AdditiveAuthShare<const MACS: usize> {
    value: Fp,
    mac: [Fp; MACS],
}
/// One party's share of the MAC keys, fixed for the whole session: Σ alpha[k] = α_k.
struct MacKeyShare<const MACS: usize> {
    alpha: [Fp; MACS],
}
```

`MpcBackend::Share` holds one secret for *all* parties (`ShareVec`, `shamir.rs:1718`), because one
process plays every party. In the simulation the associated type is therefore
`Vec<AdditiveAuthShare<MACS>>`. A networked party holds a single element of it.

Differences from the authenticated Shamir share that exists (`AuthenticatedShare`,
`authenticated.rs:288`):

- There is no evaluation point `x` and no degree. All `n` shares are needed to open a value, so one
  silent party stops the run.
- The sum of the shares is the secret whatever a party sends, so a wrong share is never
  *inconsistent*. Only the MAC detects it. Reed–Solomon checks do not apply.
- Adding a public constant changes the value share of one fixed party and the MAC share of all.

## 3. What fits the crate and what does not

### 3.1 The trait

| `MpcBackend` item | Fit |
|---|---|
| `type Share` (`backend.rs:754`) | Fits, as in §2. |
| `info`, `operator_security` (`:761`, `:770`) | Fit. The descriptor must be built directly: `shamir_degree_recon` falls back to semi-honest for `n ≤ 2t` (`:395`). |
| `share_private_input`, `share_private_inputs` (`:782`, `:815`) | The signature fits. The body needs one random mask from the offline phase for each input, so the backend needs mutable state behind `&self`. |
| `run_secure` (`:830`) | Fits. It is specified as a sum, which stays local. It has no multiplication, so it would never use a triple. |
| `reconstruct_disclosed` (`:839`) | Fits. The MAC check runs inside, and a failed check is an error. |

The trait therefore covers only the aggregate. Callers of these five methods need no change for a new
backend. The operators below do, because they take concrete Shamir types. (The module documentation
of `backend.rs` said that no caller is touched. It is corrected.)

### 3.2 The operators

| Entry point | What it assumes |
|---|---|
| `mul_shares_raw`, `degree_reduce_through`, `open_product` (`shamir.rs:1662`, `:2083`, `:2051`) | Products double the degree, and `n ≥ 2t + 1`. Replaced by a triple and two openings. |
| `reconstruct_degree`, `reconstruct_robust`, `reconstruct_strict` (`shamir.rs:1706`, `robust.rs:144`, `:269`) | Redundant shares. An additive sharing has none. No counterpart. |
| `DistributedRandomness` (`randomness.rs:164`) | Returns `Vec<Share>` with points `x`. `threshold()` is a degree (`:177`). `shared_zero_2t` (`:257`) is an honest-majority zero sharing and is not needed here, because products are never opened. |
| `PrssRandomness` (`prss.rs:1052`) | Seeds are held by all parties outside a set of size `t`. For `t = n − 1` each seed has one holder and is no longer replicated. |
| `MacSession::auth_mul`, `authenticate_existing` (`shamir.rs:949`, `:1113`) | Two degree reductions for each product. Replaced by an authenticated triple. |
| `MacSession::mac_check_and_open` (`shamir.rs:1210`) | Same purpose, other protocol; see below. |
| `HiddenValueJoin::new` (`join.rs:458`), `secure_greater_than` and the rest of `compare` (`compare.rs:1206`, `:1270`, `:1331`, `:1509`) | A `ShamirBackend`, a `ShamirDealer` or `DistributedRandomness`. The arithmetic needs only add, multiply, open, random value and random bit, so it can be ported. |
| `auth_compare`, `auth_join`, `auth_disclose` | The same, through `MacSession`. |
| `oblivious::shuffle` (`oblivious.rs:821`) | A dealer that knows the permutation. Needs a new protocol. |
| `run_federated` (`pipeline.rs:243`) | `&ShamirBackend`, not a generic backend. |
| `Coordinator`, `run_party`, `Message` (`transport.rs:952`, `:725`, `:89`) | One coordinator deals all shares, and messages carry the point `x`. A dealer that sees everything removes the point of this trust model. Needs a mesh of parties. |
| `CommCounter` (`metrics.rs:155`) | Deals, multiplications and opens can be reused. `record_authenticated_mults` (`:348`) and `record_mac_check` (`:368`) count degree reductions and cannot. |

Unaffected: `DisclosedKeyJoin`, holder-local evaluation, term encoding, input commitments and
signatures (`signed_outcome`), and the digests in `federated_binding`.

**The MAC check cannot be copied.** `coin.rs` argues that the coin may be tossed without
commitments to the shares, because `t + 1` honest shares already fix every value. With additive
shares and one honest party nothing fixes them: a party that has seen the coin can still change its
share. The SPDZ order is needed instead. Open the values, toss the coin, let each party commit to its
share of the check value, and only then reveal those shares. Output values are opened after a
check that covers everything they depend on, and are then checked themselves.

## 4. The 61-bit field

**MAC error.** To pass with a wrong value a party must guess `α`, which succeeds with probability
`1/p`. The batched check adds the chance `1/p` that random coefficients cancel the errors. The sum
is `2/p`, about `2^-60` for each check. (This is our own calculation. The checked Shamir path states
`3/p`, `shamir.rs:1165-1194`, because it has one more step.) The bound adds up over the checks of a
session. It is a chance per online attempt, not work that an attacker can do offline.

This is above the 40 bits that MP-SPDZ uses by default [9], and below the 64 bits at which
Overdrive's table lists MASCOT [3]. Two ways to raise it without a new field:

- **Two independent keys** (`MACS = 2`), as in the MP-SPDZ variant of MASCOT with several MACs [9].
  The error drops to about `2^-120`, if the two checks use independent coefficients.
- **One key in `F_{p²}`.** Same tag size. The coefficients must come from `F_{p²}` as well.

In both cases the test that a triple is correct (the "sacrifice") must be strengthened in the same
way. Otherwise it stays the weakest step, at about `1/p`.

**Offline phase over this field.** `p − 1 = 2 · 3² · 5² · 7 · 11 · 13 · 31 · 41 · 61 · 151 · 331 ·
1321`. Only one factor is 2. This has consequences:

| Method | Consequence |
|---|---|
| Oblivious transfer (MASCOT) | None found. The abstract claims general finite fields [2]. |
| Homomorphic encryption (Overdrive, SPDZ) | BGV encryption packs `N` values into one ciphertext if `p ≡ 1 (mod 2N)`, with `N` a power of two [10]. Here `p ≡ −1 (mod 2N)` for every such `N` up to `2^60`. The ring then splits into `N/2` parts that are copies of `F_{p²}`, not `N` copies of `F_p`. Simple packing of `F_p` values loses half the room. The `F_{p²}` key above would suit these slots. |
| Ring-LPN generators (§5) | The construction over `F_p` states the same condition, `p ≡ 1 (mod 2N)` [6]. It does not apply as it stands. It would have to work over `F_{p²}`, or over a ring whose order divides `p − 1`. Neither was examined. |

The splitting into `F_{p²}` slots is our own derivation from the order of `p` modulo `2N`, not a
quotation. A second field such as `2^64 − 2^32 + 1` meets the condition for `N` up to `2^31`, but
would need its own `Fp`, term encoding and comparison code.

**What the original papers assume.** SPDZ states security for circuits over any field `F_{p^k}` [1].
The exact field-size conditions in the theorems of [1], [2] and [3] are **not verified** here
(§9). Read them before choosing `MACS`.

## 5. Offline phase: three families

| | MASCOT [2] | Overdrive [3] | Correlation generators [5, 6, 7] |
|---|---|---|---|
| Idea | Multiply bit by bit with oblivious transfer (OT) | Multiply under lattice encryption. LowGear: each pair of parties. HighGear: one shared key | Exchange short seeds, then expand them locally into many triples |
| Parties | Any number | LowGear for few, HighGear for many | Most work is for two. [7] covers many, for large prime fields |
| Setup | A few base OTs per pair | LowGear: every party makes its own key pair. HighGear and SPDZ: a shared decryption key | A protocol that hands out the seeds |
| Assumption | Base OT, then hash functions and ciphers | Lattice problems (BGV) | Variants of learning parity with noise (LPN) |
| Our field | Works | Half the packing (§4) | Does not fit directly (§4) |

Published figures, for scale only. They come from other machines and must not be compared with
anything in this repository. All are for two parties. The Overdrive abstract reports triple
generation 6 times as fast as MASCOT on a LAN and 20 times on a WAN [3]. Its table lists 180 kbit
of communication for a MASCOT triple, in a 128-bit field at 64-bit statistical security, on a
1 Gbit/s LAN (read from a search extract, not from the PDF).

**A newer direction.** Three papers of 2026 try to avoid fully authenticated triples: Li and Song,
2026/283; Boyle, Gilboa and Hamilis, 2026/257, who use plain triples from correlation generators and
authenticate the result; and Hasler, 2026/3136, who uses half-authenticated ones. Only abstracts and
extracts were read. If the idea holds, `mac` in §2 and the item counts in §6 would change.

**Known pitfalls.** An implementer must handle these, because established implementations did not:

- Running MAC checks concurrently can leak the MAC key. Two of three frameworks examined were
  vulnerable (2025/789).
- A corrupt party that uses different MAC keys in different batches, threads or runs can learn
  secrets (2026/2533).
- The proof of a widely used malicious OT extension was wrong. The repair is in 2022/192.
- The published key generation for HighGear had an attack. The revised version estimates that the
  fix roughly halves performance (2019/1300).

**Choice, if it is built:** OT first. It fits the field, needs no shared key, and the hard parts are
symmetric cryptography. Homomorphic encryption second, for wide-area networks. Correlation
generators only after the field question is settled. MACs and the online phase are the same for the
first two.

### 5.1 Quantum computers and trusted setup

| Component | Against a quantum attacker | Trusted setup |
|---|---|---|
| Online phase, MAC check | No computational assumption, given correct triples and secure channels. Commitments and the coin use hashes. | None |
| Base OT | Depends on the choice. The usual Diffie–Hellman ones fall. Lattice ones exist, but one well-known family was shown not to be simulation-secure against quantum attackers (2026/2280). | None, or a common reference string, depending on the protocol |
| OT extension | Symmetric. The semi-honest IKNP version is proved post-quantum secure (2020/411). For the malicious versions: not verified. | None |
| LowGear | Lattice encryption, believed to resist. Its zero-knowledge proofs in the quantum random-oracle model: not verified. | No shared key. Each party's public key must be authentic |
| HighGear, SPDZ | As LowGear | **Yes, in the original form:** they assume a functionality that hands out shares of one decryption key [3, 4, 8]. 2019/1300 replaces it by a protocol, with the correction above |
| Correlation generators | LPN variants, believed to resist. The splittable ring version is called relatively new and without strong foundations in 2306.03488 (arXiv) | Seed distribution needs a protocol. With a trusted dealer it is a trusted setup |
| Channels, signatures | Ed25519 (`signed_outcome`) falls. Key exchange depends on the transport. | Roster of keys |

A dealer that hands out triples, as the simulation has today, is a trusted setup. It must be
reported as one.

## 6. What `BackendInfo` still lacks

The issue asked for a preprocessing cost. That has landed: `requires_preprocessing:
PreprocessingCost` (`backend.rs:614`, `:695`), with a budget in the requirement (`:1012`). Missing:

```rust
pub struct BackendInfo {
    // ... existing fields ...
    /// Who makes the correlated randomness.
    pub preprocessing_source: PreprocessingSource,
    pub setup: SetupAssumption,
    /// The assumption behind each component.
    pub assumptions: ComponentAssumptions,
    /// k such that one check misses a cheat with probability at most 2^-k. None: no active check.
    pub soundness_bits: Option<u32>,
}
pub enum PreprocessingSource {
    None,
    TrustedDealerSimulation,
    ObliviousTransfer,
    PairwiseHomomorphic,        // LowGear
    SharedKeyHomomorphic,       // HighGear, SPDZ
    CorrelationGenerator,
}
pub enum SetupAssumption {
    None,
    AuthenticPublicKeys,
    CommonReferenceString,
    SharedKeyByProtocol,
    TrustedParty,               // a dealer, or an assumed key-generation functionality
}
pub struct ComponentAssumptions {
    pub online: Assumption,
    pub preprocessing: Assumption,
    pub channels: Assumption,
}
pub enum Assumption {
    InformationTheoretic,
    Symmetric,
    Lattice,
    Lpn,
    BrokenByQuantum,            // factoring, discrete logarithms
    NotStated,                  // never satisfies a floor
}
```

`SecurityRequirement` needs the matching floors: `min_soundness_bits: Option<u32>`,
`forbid_trusted_party: bool`, `require_post_quantum: bool`. As with unknown costs today, an unstated
value must lead to a refusal. The Shamir backend would report `TrustedDealerSimulation` and
`TrustedParty`. `PreprocessingCost` also needs `items_per_private_input: u64`, because every input
uses a mask.

Two mismatches in the existing types matter more than the new fields:

1. **The named request cannot be met by plain SPDZ.**
   `SecurityRequirement::dishonest_majority_malicious()` (`backend.rs:1115`) asks for *identifiable*
   abort and for attribution of the cheater. SPDZ gives neither. A correct SPDZ backend would be
   refused. Add a second constructor, `dishonest_majority_malicious_with_abort()`, with the floor
   `Abort(Selective)`, and keep the stricter one. The floor stays because a caller may rely on
   attribution. The documentation of the constructor now says this, and shows how to state the weaker
   request field by field.
2. **The old enum gives a wrong name.** `malicious_security()` maps every detecting backend without
   correction to `HonestMajorityAbort` (`backend.rs:479-499`), also with a dishonest majority. Add
   `DishonestMajorityAbort`. This breaks callers that match on every variant.

## 7. Plan

Each step can be merged on its own. No step may advertise more than its tests and review support.

| Step | Work | Acceptance tests |
|---|---|---|
| 0 | A trait for shared arithmetic: input, add, scale, multiply, open, random value, random bit. Port `compare` and the equality test to it, with Shamir and `MacSession` as first users. | All present tests pass unchanged. The same comparison test runs on both users. The Shamir path opens the same number of values as before. |
| 1 | The fields and the two fixes of §6. | A backend with an unstated assumption is refused by every new floor. A stub that aborts selectively under a dishonest majority satisfies the new constructor and is refused by the strict one. The Shamir backend is refused when a trusted party is forbidden. |
| 2 | Online phase with additive shares and a **simulated dealer** of triples. Reports `TrustedParty`, and is not offered as malicious security. | Results equal plaintext evaluation for `n = 2..5`. A change of any share of a value, a tag or a triple aborts, also when `n − 1` parties change shares together. A party that changes its check share after the coin is caught by the commitment. A triple is never used twice. Running out of triples is an error. In a small test field the measured miss rate agrees with the bound of §4. |
| 3 | One process for each party, a mesh of authenticated channels, broadcast by echo. No process sees another's shares. | Each process's memory type holds only its own shares. A party that sends different values to two peers causes an abort. A silent party causes a timeout, not a hang. |
| 4 | OT offline phase. Prefer an existing reviewed library or a separate process to new OT code. | Triples pass the sacrifice. A wrong correlation from either side aborts. The MAC key stays the same across batches, and concurrent checks do not share state (the attacks of 2025/789 and 2026/2533, as tests). |
| 5 | External cryptographic review. After it, `Malicious` may be reported. | The review itself. |
| 6 | Shuffle and joins without a dealer; homomorphic offline phase. | As step 2, for each operator. |

Until step 5 the registry keeps refusing the request, as it does now
(`select_fails_closed_on_dishonest_majority_malicious_over_shipped_set`, `backend.rs:2037`).

## 8. Verdict

**Not now.** Reasons, strongest first:

1. **There is nothing to protect yet.** The parties run in one process with a trusted dealer. The
   only gain of a dishonest-majority protocol is that it removes trusted parties. Step 3 is a
   precondition, and the honest-majority path needs it as well.
2. **No operator would run on it.** The trait covers a sum. Joins, comparisons and paths are tied to
   Shamir. Step 0 comes first in any case.
3. **Most of the work is the offline phase.** It is new, delicate cryptography in an area where
   mature projects had serious bugs (§5), and the crate has had no external review.
4. **The field is awkward** for two of the three offline families (§4).
5. **The literature is moving.** The design might change within a year (§5).

Against this: the need is real. Two holders who do not trust each other have no honest majority. The
crate's answer today is a third party that only computes and must not collude with either
(`pipeline.rs`, "Preconditions"). Whoever cannot find such a party needs this backend.

**Is there precedent?** For SQL, yes. Senate [11] evaluates SQL queries with malicious security
against `m − 1` of `m` parties, with garbled circuits rather than SPDZ. So malicious query
evaluation is not limited to an honest majority. For SPARQL we found no such system in one search,
which is weak evidence.

**Build it when** (a) a user has a case where no non-colluding compute party exists, (b) step 3 has
landed for the honest-majority path, and (c) someone will pay for the review. Steps 0 and 1 are
worth doing sooner. If (a) comes first, compare with running an existing SPDZ implementation as a
separate process. That option was not examined here.

## 9. Sources and what was not verified

ePrint was not reachable while this was written. Unless noted, a source was checked through search
results that quote its ePrint or publisher page: title, authors, number and abstract, not the full
text. Numbers without a bracket in the text are ePrint numbers.

1. Damgård, Pastro, Smart, Zakarias, *Multiparty Computation from Somewhat Homomorphic Encryption*
   (SPDZ), CRYPTO 2012, ePrint 2011/535.
2. Keller, Orsini, Scholl, *MASCOT*, CCS 2016, ePrint 2016/505.
3. Keller, Pastro, Rotaru, *Overdrive: Making SPDZ Great Again*, EUROCRYPT 2018, ePrint 2017/1230.
4. Rotaru, Smart, Tanguy, Vercauteren, Wood, *Actively Secure Setup for SPDZ*, J. Cryptology 2022,
   ePrint 2019/1300, with a correction published in 2026.
5. Boyle, Couteau, Gilboa, Ishai, Kohl, Scholl, *Efficient Pseudorandom Correlation Generators:
   Silent OT Extension and More*, CRYPTO 2019, ePrint 2019/448.
6. The same authors, *Efficient Pseudorandom Correlation Generators from Ring-LPN*, CRYPTO 2020,
   ePrint 2022/1035. The condition on `p` is quoted in an extract of the paper.
7. Abram, Scholl, *Low-Communication Multiparty Triple Generation for SPDZ from Ring-LPN*,
   PKC 2022, ePrint 2022/315.
8. Orsini, Smart, Vercauteren, *Overdrive2k*, ePrint 2019/153. An extract says that it assumes a key
   generation functionality "just as in Overdrive, SPDZ and SCALE".
9. MP-SPDZ documentation, through search extracts. The several-MAC variant is also described in
   arXiv 2512.11699, appendix B.1, which was read.
10. Garg and others, *Scalable Mixed-Mode MPC*, ePrint 2023/1700, through a search extract.
11. Poddar and others, *Senate*, USENIX Security 2021, ePrint 2020/1350. The threat model was
    checked in the arXiv version, 2010.13752.

Also cited: 2020/411 (Büscher and others, ACNS 2020), 2022/192 (Roy, CRYPTO 2022), 2025/789
(Kyster and others, IEEE S&P 2025), 2026/257, 2026/283, 2026/2280 (Bartusek, Januzelli), 2026/2533
(Keller, Navot, Tyagi), 2026/3136, and arXiv 2306.03488, which was read in part.

**Not verified:** the field-size conditions in the theorems of [1–3]; the post-quantum status of
malicious OT extension and of the zero-knowledge proofs in Overdrive; the claims of the three 2026
papers beyond their abstracts; whether a generator for `F_{p²}` fits our prime. Cleve's theorem is
cited from general knowledge and was not looked up. No figure in this record is a measurement of
sparq.
