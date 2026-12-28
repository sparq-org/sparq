# Direct ACIR for authenticated query plans

**Experimental, research grade and externally unaudited.** This record describes the opt-in
`sparq-zk-acir` crate and the conditions under which its claims apply. The crate serves
benchmarks and cross-checks. It is not a registered configuration of the circuit method
`urn:sparq:vcq:method:noir-query:v2`, because it cannot prove every input that the
method admits. This record is neither a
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
inputs. Linear expressions combine coefficients by wire before serialization.
One identity allows bb to carry long sums across adjacent arithmetic rows.
Boolean checks, gated equality and inverse-based zero tests are explicit. Comparisons
use bounded differences with a borrow bit. A field split constrains both limbs, their
recomposition and the strict modulus bound before ordering or byte conversion.
Poseidon2 and SHA compression use the corresponding black boxes. For larger destination
tables with enough candidates a single routing index reads the reverse source and
each column from ROM. Other shapes use direct conditional equality. The selection
depends only on table shape.

For routing and signature lookups, every memory index is bounded in-circuit.
A singleton requires index zero. Larger tables use the bit width of the last
valid index. When the length is not a power of two, the distance to the last
entry must also fit in that width.

## Authentication and assembly

The active prefix of each credential slot is bounded by its public limit. The circuit
opens every active quad with its suite domains, strictly orders quad hashes, derives
leaf salts, and selects the padded Merkle root for the actual count. Subject and
predicate resource digests match the Noir digest-opening ABI. Witness preparation
checks those IRIs against the plan's resource byte limit before hashing them. Object frames use
a prefix of bounded bytes, a unique end position, typed suffixes and the suite's
chunk alignment. Long-object profiles derive one-hot chunk and offset selectors
from the same end marker. Subtracting the one-hot end markers from one gives
the unique active prefix. Each byte is range checked once and zero outside
that prefix. Suffix insertion, alignment and the final chunk reuse the same
chunk flags and offset sums.
Inactive rows make no contribution. There is no independent hint
for an inactive message, graph, result or authorization claim. Leading active slots
determine the exact SHA input length, padding and block count.

The credential message includes the signed configuration limbs, metadata, root,
salt and count. The metadata opening binds the method and canonical Multikey bytes
to the issuer point and checks the optional creation time. Direct preparation
accepts absent creation metadata or an `xsd:dateTime` in whole-second UTC form
when no time policy applies. Other signed creation datatypes then return
`Unsupported` within the opening limits. The signed issuer, verification method,
suite key and assertion purpose determine the trusted leaf.
Ordered sibling paths use the public depth with zero high bits and padding.
Synthetic graph names are scoped by request digest and slot. Only the reserved graph
contributes verified issuer assertions. Default scans omit this graph.

The suite signs on Baby Jubjub. The embedded-curve MSM and addition black boxes
operate on Grumpkin, so using them would change the signature relation. The direct
emitter uses complete Edwards addition in the circuit field. An on-curve preimage
under cofactor multiplication proves subgroup membership, and the identity key is
excluded. The response and its complement to the scalar modulus minus one are
both below `2^252`. Their sum cannot wrap in the field, proving the strict scalar
bound. A radix-eight joint multiplication reads `[i]G - [j]PK` from coordinate
ROMs. The generator multiples are constants. Complete additions constrain the
remaining entries. The low bit of the high hash limb moves to the low limb,
with bounded digit recomposition fixing that bit and preserving every hash bit.
For doubling, the curve equation gives denominators `u = x² + y²` and `2 - u`.
Cross multiplication checks both coordinates using the same complete denominators.
The resulting difference of subgroup points also puts the required nonce in the
subgroup. The full canonical hash exponent has the same action on a
subgroup point as its reduction modulo the subgroup order. In revealed mode the
existing verifier checks the signatures and the circuit binds the revealed messages
and keys. A hidden signature is checked in the circuit.

For the supported envelope profile, all active credentials share one required holder
key when holder binding is requested. Its signed RDF chain fixes the key, and the
signature covers the request digest. Status requires exactly one signed revocation
entry per active credential, the exact string index `"0"`, an absent size property,
one bit and a depth-32 path. For a padded zero within the Noir index limit,
preparation checks the original signed decimal string and snapshot evidence
before returning `Unsupported`. A clear bit and the supplied siblings derive the
root. The list and purpose encodings, length, depth and root determine the
accepted snapshot leaf.
Status evidence selects the signed `credentialStatus` row and uses canonical field
encodings for the root and both sibling paths. When status is disabled, both
backends require empty status evidence lists. A signed suspension purpose with
matching evidence returns `Unsupported`. Setting `statusSize` on the selected entry
to the integer `1` returns `Unsupported("ACIR explicit statusSize")`. Other sizes
fail validation.
Malformed or nonzero signed indices return `Invalid("ACIR status index")`.

Validity requires both signed endpoints. Inclusive containment implies their order.
For an otherwise valid open interval, the prover names the missing `validFrom` or
`validUntil` using the same signed cells as the circuit. If neither is present,
a valid creation time leads to a refusal naming `validFrom` first.
Freshness requires a checked creation time. Empty presentations require empty
holder evidence. Omitted consumers require their disabled public words.
The prover returns `Unsupported` for an explicit holder issuer list or status
`allowMissing` in the reconstructed policy even when every supplied credential
has matching evidence. The circuit requires both flags to be false.

## Exact evaluation

All tables have a live prefix, a required order and zero padding. For a bag, every
live candidate must select exactly one live destination and every live destination
must receive exactly one candidate. Thus multiplicities, including duplicates after
projection, are fixed. For a scan, candidates with identical RDF identities may
share a destination. Strict destination order prevents splitting them, first
occupancy fixes payloads, and a destination cannot exist without a hit.

In the indexed version each candidate reads a single destination. Inactive
candidates have index zero. Inactive destinations have an impossible source
index. A live bag candidate must read its own position back. For sets, every
live candidate must match the destination identity and read a source no later
than itself. A hit means a live candidate reads its own position. Each
destination can contribute at most one hit, so equality with the live destination
count gives every live destination exactly one hit. That hit supplies the
complete payload. For sets this forces the earliest matching source. A default
graph negated property set filters every excluded predicate before routing
endpoint pairs. Each direction deduplicates separately and UNION preserves
multiplicity across directions.

Joins enumerate all compatible pairs. Conditional presence, anti-joins and semi-joins
range over the entire other input. Internal DISTINCT removes adjacent equals in
canonical order and preserves the comparison keys for subsequent reads.
Terminal DISTINCT routes every projected row with its comparison keys cleared
through the same set relation as a scan. Each binding must be represented and
every destination must have a source. The statement contains the proved columns
from `Trace::witness_result`. The shared verifier checks the expanded RDF answer,
including expressions, uniqueness and order, using [the disclosure plan](zk-minimal-disclosure.md).
Slice applies public offsets and limits to the canonical private table. An EXISTS
capture over the unit mapping can only use the first mapping.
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
Numeric extrema break ties in term order. SAMPLE takes the least bound identity
under the same canonical ordering, regardless of other columns. SUM and AVG
bound each partial sum and reparse the canonical output. Nonempty AVG checks
that the scaled decimal quotient times the count equals the scaled sum.
The signed magnitude and count bounds keep this product below the field
modulus. A zero count returns integer zero. A mix of unbound and numeric
operands yields an unbound average. ASK is the first result liveness bit.
SELECT checks every public row and the exact length after clearing comparison keys.

## Limits and evidence

The source profile accepts default-graph IRI resources, IRI objects, and a subset
of integer, decimal, date, whole-second UTC dateTime, Boolean and plain string
literals. Blank source terms and released graph labels, general property paths,
captures of bound outer variables and general arithmetic are outside this profile.
ASK, a projection of other terms and an empty SELECT can all use the same
credential graph pattern. A live SELECT cell containing the credential graph
label returns `Unsupported("ACIR credential graph label release")`. The circuit
excludes these cells.

During witness preparation, the emitter returns named refusals before invoking the
prover. An ill-typed literal, an unrepresentable key or a local dateTime affects
the entire credential because every signed object is opened. Further limits apply
when parsing values. Numeric reads accept up to 32 lexical bytes and up to
18 fractional digits, including trailing zeros. A dateTime read requires whole
seconds and a final `Z`. Ordering needs a complete string key, while equality
can use RDF identity even for a prefix key. Effective boolean value requires a
boolean operand. The profile supports COUNT and SAMPLE. SUM, AVG, MIN and MAX
require numeric bound operands. A selected operand or partial sum whose absolute
scaled value reaches the 112-bit limit returns `Capacity`. Unsupported literal
classes in enabled comparisons return `Unsupported`. AVG refuses quotients
outside the exact decimal profile. Default graph negated property sets are
supported in either direction.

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
reconstruction and challenge consumption. Admission releases the RDF answer using
credential terms and the fixture's result vocabulary. It checks the full answer
with `Answer::encode_for_plan` and compares the reconstructed statement with the
trace statement. The campaign records these checks and reconstruction in
`answer_verify_s`, excluding holder-side release. Each proof job checks the
verifier-derived key and public bytes and times bb verification separately in
`verify_s` before appending a record. The first repetition
also runs four common negative controls per implementation. The result control
changes the public answer and recomputes its binding with all operator tables
unchanged. It requires rejection at the answer comparison. For the cases
marked in the inventory, the driver additionally changes the operator output
and checks which assertion rejects it. It substitutes another decimal for AVG,
tests SAMPLE with distinct candidates and removes a required endpoint from
each nonempty negated path direction. The campaign checks named
admissions against the manifest and catalogue plan hashes against the Node assets.
Admission means host preparation only. The issuer-scoped controls use a fixed
trust roster, including a second issuer. The payment cases are synthetic
adaptations with fixed public buckets.

Each path prepares its own fixture. A refusal on one path leaves the other eligible.
The driver records a runtime failure separately, continues with the other jobs
and exits unsuccessfully. Repeating the command retries failed attempts and skips
completed repetitions and named refusals for the same campaign build.
Each invocation holds an exclusive lock on its output directory through the
final report. Each checkpoint replaces the previous JSONL file atomically.
If a resume or `--report` finds the directory busy, retry after the active
invocation exits.

Run `nargo check --program-dir zk/noir-query/core` first to populate a cold
dependency cache. The driver hashes its own source, the release example, pinned
tools, proving target, generated fixtures, catalogue plan pins, coverage expectations
and transitive Noir manifests and sources into `build_sha256`. The `git` field records
HEAD at invocation. You can resume across commits when the build stays the same.
Summaries list the group's `invocation_commits`. A changed build,
incompatible machine or tool metadata, or older data without a build identity
requires a fresh output directory. The driver checks compatibility before
resuming and checks the build and accumulated evidence before appending a row.

Use `--report` to rebuild `inventory.json` and the timing summaries from the output
directory. An empty backend entry means no attempt has been recorded. The inventory
checks that the plan and reconstructed statement match across paths and
repetitions. It checks the key digest for each backend and plan, and the opcode
counts and circuit size for each case and backend. A paired comparison requires
at least five distinct verified repetitions, the four common controls and any
required operator controls on both paths. Complete evidence also requires
gate attribution on both paths.

Use `--attribute` with a narrow `--cases` filter to include bb's per-opcode gate
accounting. The script assigns Noir costs to the nearest mapped library frame and
direct costs to emitter sections. Shared hash and ABI costs can move between
categories. To keep attribution separate from timing, run `--gates-only --attribute` in the
same output directory. Its records go to `gates.jsonl` and never count as proofs.
Use `--path acir` or `--path noir` to schedule one side of a pair at a time.

## Below ACIR

The [UltraCircuitBuilder experiment](../proof-methods/ultra-range/README.md)
measures isolated opcode families against the pinned builder. It also proves
the same public packing relation with ACIR, the native dyadic range helper and
a small range tag on each existing packing wire. Tagging reuses a wire already
in the trace. The experiment checks the verifier key across witnesses and
rejects an invalid byte even when the packed value is unchanged.

Keep this implementation separate. The packing experiment isolates a cost
that can change padding for a byte-heavy circuit. A query mixes range checks
with hashes, memory operations and authentication. A query-level benefit
would depend on its actual padding boundary and which witnesses already have
a trace occurrence. The evidence does not justify maintaining a second query
builder and verification key pipeline. The pinned embedded curve gates also
cannot implement the suite's Edwards relation.
