# Direct ACIR for authenticated query plans

**Experimental, research grade and externally unaudited.** This record describes the opt-in
`sparq-zk-acir` crate and the conditions under which its claims apply. It is neither a
cryptographic review nor a claim of complete SPARQL support.

## Backend and statement

The local verifier chooses a compiler and derives a verification key from the canonical
plan before accepting a presentation. Each compiler owns an isolated key cache.
The key distinguishes implementations of the same plan. The plan hash commits to
operator structure, slot and row buckets, opening profiles and envelope features.
Parameter values, exact public limits and all private values travel on wires. A constant
pool contains only protocol or shape constants. The same code emits a plan with dummy
values for key derivation and with actual inputs for proving. Fixture checks compare
the resulting bytecode. The request, supplied verification key, holder policy,
freshness, release vocabulary, answer encoding and single-use challenge stay in
`sparq-zk-query`. A backend is trusted local code and is never selected by proof data.

The direct public parameter vector is the flattened authenticated layout in declaration
order. It contains the request digest, dataset commitment, mode and bounds, term and
index parameters, result, policy, slot bounds, disclosures and final binding.
The authenticated verifier independently reconstructs the entire vector, including
constant encodings, policy roots, canonical padding, result metadata and the binding.
The circuit requires a positive credential bound within the plan capacity. It checks
the kind, bound flag and scope of each term parameter. Unused term and index slots
must be zero, including the placeholder entries for empty arrays.
The circuit recomputes the Poseidon2 fold over all preceding words. A verifier must
use the high-level driver. Low-level `emit` accepts witness inputs for tests and
measurements and cannot establish that a request was authorized.

## Arithmetic and serialization

The writer targets the pinned MessagePack ACIR and witness-stack encoding. The program
has one function, public parameters first, and no unconstrained functions. Both binary
objects have a version byte and gzip framing. The program is base64 encoded in JSON.
A live square fixture compares the uncompressed bytes with nargo. A second live test
checks a valid proof with an independently generated key. It then changes one public
claim and its matching witness word at a time. The test requires bb to reject each
case across arithmetic, range, permutation, compression and ROM operations. The paired driver
also checks the public byte vector and freshly generated key against the prover output.
The direct path runs bb with the query method's ZK UltraHonk target `noir-recursive`.

The circuit builder evaluates each arithmetic identity and range check as it emits it.
Permutation and SHA compression outputs are computed directly on the constrained
inputs. Linear expressions reserve a wire for the result and fit the arithmetic gate.
Boolean checks, gated equality and inverse-based zero tests are explicit. Comparisons
use bounded differences with a borrow bit. A field split constrains both limbs, their
recomposition and the strict modulus bound before ordering or byte conversion.
Poseidon2 and SHA compression use the corresponding black boxes. For larger destination
tables a single constrained routing index feeds column ROMs. Small tables use direct
conditional equality. The selection is fixed by table shape. Gate comparisons in the
external experiment cover the switch on the payment join and issuer-scoped ASK.

## Authentication and assembly

The active prefix of each credential slot is bounded by its public limit. The circuit
opens every active quad with its suite domains, strictly orders quad hashes, derives
leaf salts, and selects the padded Merkle root for the actual count. Subject and
predicate resource digests match the Noir digest-opening ABI. Object frames use
a prefix of bounded bytes, a unique end position, typed suffixes and the suite's
chunk alignment. Long-object profiles derive one-hot chunk and offset selectors
from the same end marker. The offset positions the suffix locally and the chunk
moves it into place. This shares suffix work across all chunks with the same offset.
Inactive rows make no contribution. There is no independent hint
for an inactive message, graph, result or authorization claim. Leading active slots
determine the exact SHA input length, padding and block count.

The credential message includes the signed configuration limbs, metadata, root,
salt and count. The metadata opening binds the method and canonical Multikey bytes
to the issuer point and checks the optional creation time. The signed issuer and
verification method, suite key and assertion purpose determine the trusted leaf.
Ordered sibling paths use the public depth with zero high bits and padding.
Synthetic graph names are scoped by request digest and slot. Only the reserved graph
contributes verified issuer assertions. Default scans omit this graph.

The suite signs on Baby Jubjub. The embedded-curve MSM and addition black boxes
operate on Grumpkin, so using them would change the signature relation. The direct
emitter uses complete Edwards addition in the circuit field. An on-curve preimage
under cofactor multiplication proves subgroup membership, and the identity key is
excluded. The response is canonical below the scalar modulus. A joint double-and-add
computes the difference of the two scalar multiples, which also puts the required
nonce in the subgroup. The full canonical hash exponent has the same action on a
subgroup point as its reduction modulo the subgroup order. In disclosed mode the
existing verifier checks the signatures and the circuit binds the disclosed messages
and keys. A hidden signature is checked in the circuit.

For the supported envelope profile, all active credentials share one required holder
key when holder binding is requested. Its signed RDF chain fixes the key, and the
signature covers the request digest. Status requires exactly one signed revocation
entry per active credential, index zero, an absent size property, one bit and a
depth-32 path. A clear bit and the supplied siblings derive the root. The list and
purpose encodings, length, depth and root determine the accepted snapshot leaf.
Validity requires both signed endpoints. The native prover names the missing
`validFrom` or `validUntil` property on an active credential. It reads the bound
flag selected from the same signed quads used for the required-property check.
Inclusive containment implies their order.
Freshness requires a checked creation time. Omitted consumers require their disabled
public words. The native prover returns `Unsupported` for a holder issuer list or
status `allowMissing` in the reconstructed policy. This decision depends on the
request even when every supplied credential has matching evidence. The generated
circuit continues to require both flags to be false.

## Exact evaluation

All tables have a live prefix, a required order and zero padding. For a bag, every
live candidate must select exactly one live destination and every live destination
must receive exactly one candidate. Thus multiplicities, including duplicates after
projection, are fixed. For a scan, candidates with identical RDF identities may
share a destination. Strict destination order prevents splitting them, first
occupancy fixes payloads, and a destination cannot exist without a hit.
Joins enumerate all compatible pairs. Conditional presence, anti-joins and semi-joins
range over the entire other input. DISTINCT removes only adjacent equals in canonical
order. Slice applies public offsets and limits to that order. An EXISTS capture over the unit mapping can only use the first mapping.
The remaining copies of its graph scans, joins and filters have constant empty tables.
The universal issuer-scoped template uses this specialization. There is no selection
of a subset on overflow. The host reports a capacity refusal before proving, and
overfull routing has no solution.

Each value read reopens the literal frame by identity, parses its lexical bytes
and constrains the entire cell. A native hint map supplies bytes only. Checked
reads may be shared for identical wires and liveness. The request verifier supplies
canonical constant keys. FILTER and Boolean BIND distinguish false from error.
Grouping takes the first row of each key identity, checks every member, and still
emits the global group on empty input. DISTINCT counts compare prior members.
Numeric extrema break ties in term order. SUM bounds each partial sum and reparses
the canonical integer or decimal spelling. ASK is the first result liveness bit.
SELECT checks every public row and the exact length after clearing comparison keys.

## Limits and evidence

The source profile accepts default-graph IRI resources, IRI objects, and a subset
of integer, decimal, date, whole-second UTC dateTime, Boolean and plain string
literals. Blank source terms and released graph labels, general property paths,
captures of bound outer variables and general arithmetic are outside this profile.
The prover checks graph labels at SELECT release. ASK, a projection of other
terms and an empty SELECT can all use the same credential graph pattern.
Releasing a credential graph label requires a canonical result-local label,
which this emitter does not assign. The circuit still excludes such cells.

During witness preparation, the emitter returns named refusals before invoking the
prover. An ill-typed literal, an unrepresentable key or a local dateTime affects
the entire credential because every signed object is opened. Further limits apply
when parsing values. Numeric reads accept up to 32 lexical bytes and up to
18 fractional digits, including trailing zeros. A dateTime read requires whole
seconds and a final `Z`. Ordering needs a complete string key, while equality
can use RDF identity even for a prefix key. Effective boolean value requires a
boolean operand. Aggregates are limited to COUNT, SUM, MIN and MAX. For the last
three, any bound operand must be numeric.

These checks report `Unsupported` for excluded forms and `Capacity` for exceeded
numeric or key limits. They leave the corresponding constraints in the program
derived from the plan. A refusal is a failure to prove and never an empty answer.

The [fixture inventory](../crates/sparq-zk-acir/coverage.json) distinguishes host
admission from live verification. The measurement driver signs synthetic sources,
including authentication triples for adapted corpus cases. An adapted case does
not replace the Noir conformance oracle. The paired experiment writes raw process
measurements, per-case summaries and refusal reasons outside the repository.
Development runs share a cloud container. Performance conclusions require repeated
paired observations under comparable load. No unmeasured plan inherits a timing claim.


## Reproducing a comparison

Build the release example as described in the [crate README](../crates/sparq-zk-acir/README.md).
The default Python campaign measures both implementations. The example uses public
synthetic requests and test keys. A separate live test exercises stored request
reconstruction and challenge consumption. Each proof job checks the verifier-derived
key and public bytes and verifies before appending a record. The first repetition
also runs four negative controls per implementation. The campaign checks named
admissions against the manifest and catalogue plan hashes against the Node assets.
Each path prepares its own fixture. A refusal on one path leaves the other eligible.
The driver records a runtime failure separately, continues with the other jobs
and exits unsuccessfully. Repeating the command retries failed attempts and skips
completed repetitions and named refusals for the same campaign build.
Each invocation holds an exclusive lock on its output directory through the
final report. If a resume or `--report` finds the directory busy, retry after
the active invocation exits.

Run `nargo check --program-dir zk/noir-query/core` first to populate a cold
dependency cache. The driver hashes the release example, pinned tools, proving
target, generated fixtures, catalogue plan pins, coverage expectations and the
transitive Noir manifests and sources into `build_sha256`. The `git` field records
HEAD at invocation. A commit that leaves the build unchanged can therefore span
a campaign. Summaries list the group's `invocation_commits`. A changed build,
incompatible machine or tool metadata, or older data without a build identity
requires a fresh output directory. The driver checks compatibility before
resuming and checks the build and accumulated evidence before appending a row.

Use `--report` to rebuild `inventory.json` and the timing summaries from the output
directory. An empty backend entry means no attempt has been recorded. The inventory
checks that the plan and reconstructed statement match across paths. A paired
comparison requires the requested minimum of five distinct verified repetitions
and all four negative controls on both paths. Complete evidence additionally
requires gate attribution on both paths.

Use `--attribute` with a narrow `--cases` filter to include bb's per-opcode gate
accounting. The script assigns Noir costs to the nearest mapped library frame and
direct costs to emitter sections. Shared hash and ABI costs can move between
categories. To keep attribution separate from timing, run `--gates-only --attribute` in the
same output directory. Its records go to `gates.jsonl` and never count as proofs.
Use `--path acir` or `--path noir` to schedule one side of a pair at a time.
