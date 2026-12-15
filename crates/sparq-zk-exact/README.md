# sparq-zk-exact

Experimental, externally unaudited, unpublished Rust crate. Opt in by depending
on this crate. The engine and its default build do not depend on it.

## 🚀 Quickstart

`urn:sparq:vcq:method:exact-g16:v1` admits the default-graph ASK below, with
variable names and cutoff supplied by the query. Exactly one whole selected
credential and one or two listed issuer keys are required. The result can be
true or false. Empty date columns return false, equality qualifies and any
qualifying date suffices. An age flag has no bearing on the result.

```sparql
PREFIX schema: <https://schema.org/>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
ASK { ?driver schema:birthDate ?dob . FILTER(?dob <= "2009-05-23"^^xsd:date) }
```

`Plan::lower` recognizes the algebra. One typed operation fuses the complete
column scan, inclusive comparison and ASK. The same Rust constraint program
produces the R1CS and assignments for parallel arkworks Groth16 on BN254.
The public input folds the request digest, domain, challenge, window, bounds,
method entry including verifier key digest, configuration, authorization
tuples, cutoff, answer and fresh commitment. The three proof points are
compressed and checked on receipt. Other queries, agreed inputs and additional
checks are outside this bearer profile. Requested credential checks beyond
listed issuer policy return `UnsupportedChecks`.

## ✨ Issuer assumptions

Use `sparq_merkle_suite::columns::issue` with private fresh random salt,
a verification method IRI and a Baby Jubjub key. The issuer must explicitly
issue `schnorr-poseidon2-columns-v1` and assert exhaustive partitioning.
The input is bounded N-Quads with one default graph, one VC root, a unique
issuer IRI and at least one credential subject. The bound is 64 statements.
In canonical order each slot has zero or a reversible positive four-digit
year, timezone-free xsd:date encoded as YYYYMMDD. Seven words pack high
first into a field, with zero suffix padding. General date objects are refused.
The signed Poseidon2 message includes the issuer and method, key, salt, count,
packed column digest and a header binding the graph, dictionary, residual
partition, root and fixed assertion configuration. Import recomputes these.
The proof checks calendar and slot validity, authorization and the Schnorr
signature privately. Correct projection from the graph remains an issuer
assertion. This method gives no account-wide coverage.

## Setup and trust

The verifier or its trusted registry runs `Setup::generate`, pins
`setup.verifier()` locally and sends `setup.encode()` to the holder.
Trust is designated to the key owner. Soundness assumes honest setup and
secrecy or destruction of its toxic waste. A proof cannot convince third
parties who distrust the key generator. Local test keys are test-only.

The holder must use `Approved::import` or `Setup::validate` before proving.
Following the CRS verification approach of [Fuchsbauer](https://iacr.org/archive/pkc2018/10770155/10770155.pdf)
and [Abdolmaleki et al.](https://eprint.iacr.org/2017/599), the holder
checks subgroup membership, nondegeneracy, matching exponents, auxiliary
powers, quotient bases and all query vectors against the locally interpolated
constraint matrices. Batch checks use independent random field weights after
receipt. This adaptation requires independent review. Reuse the validated
template across cutoffs and issuer sets. The holder self-verifies each proof.

Commitment bases use SHA-256 of ASCII `sparq/exact-g16/commit/v1`, a byte
index (0 for blinding, 1 high, 2 low) and a big-endian u32 counter from zero.
Accept a canonical big-endian y, choose the smaller x, clear the cofactor
and skip identity. Commit to the two 128-bit limbs of the tagged dataset
hash with an independent uniform subgroup scalar. The disclosure target is
only the request, answer, result kind and fact of presentation. This assumes
fresh randomness, independent bases and correct implementation. Timing,
transport identifiers and inferences across questions require separate controls.

## 📚 Exchange

`service::StoredRequest::create` takes a request template and generates a
challenge, pin and digest. Keep the original bytes. The holder uses
`StoredRequest::read` with locally resolved issuer tuples and the validated
key, then `present` with its clock and consent callback. The verifier uses
`verify` on the stored request with the expected domain and a shared
`AcceptOnce` store. The Unix `DirectoryStore` requires a private durable
directory supporting flock and directory sync and an authoritative monotone
clock. Store uncertainty rejects. Evidence checks alone cannot authorize use.

The experimental December 2026 draft carrier implements a closed mapping
for the admitted fields with bounded RDFC-1.0 and SHA-256, canonical JSON
re-encoding, multibase and inclusive whole-second windows. Draft context
files are incomplete. This is an experimental profile without a registration
or conformance claim. The separate answers comparison keeps its local
half-open clock convention. Run `proof-methods/bench-routing.sh` for the
`exact-g16` row with separate setup, holder key validation and draft timings.
Run `cargo test --release -p sparq-zk-exact -- --include-ignored` for full
local proof coverage.

## License

MIT
