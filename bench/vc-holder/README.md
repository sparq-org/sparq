# Standard benchmarks as per-holder credentials (LUBM, WatDiv)

The proof methods in [`proof-methods/`](../../proof-methods/README.md) answer a query over the
signed credentials that one holder keeps, not over a large dataset. This suite turns two
standard SPARQL benchmarks into that setting, so that every method can be run on queries
that were not written for it:

- **LUBM**: Yuanbo Guo, Zhengxiang Pan, Jeff Heflin, *LUBM: A Benchmark for OWL Knowledge
  Base Systems*, Journal of Web Semantics 3(2-3), 2005. Data from the pinned UBA generator
  ([`../lubm/`](../lubm/README.md)), LUBM(1), seed 0.
- **WatDiv**: Güneş Aluç, Olaf Hartig, M. Tamer Özsu, Khuzaima Daudjee, *Diversified Stress
  Testing of RDF Data Management Systems*, ISWC 2014. Data from the pinned v0.6 generator
  ([`../watdiv/`](../watdiv/README.md)), SF=1, seed 1.

LUBM brings person-centred records with an ontology (so entailment matters); WatDiv brings
the query shapes (linear, star, snowflake, complex) over users, purchases and offers. BSBM's
vendor offers and reviews would add a third credential of the receipt kind that WatDiv
already covers, so it is not used.

## Credentials

`credentialise.py` partitions a benchmark dataset into credentials, one per subject entity
and issuer, each carrying a W3C VC envelope (type, issuer, subject, `validFrom`):

| Benchmark | Credential | Issuer | Statements |
|---|---|---|---|
| LUBM | `StudentRecordCredential` | the department's registrar | the person's statements except degrees and assistantships; the department's type and university; each course's type and teacher; the advisor's type |
| LUBM | `EmploymentCredential` | the department's registrar | the person's statements except degrees; the department's type and university |
| LUBM | `{Undergraduate,Masters,Doctoral}DegreeCredential` | the degree university's registrar | the degree, `degreeFrom`, `hasAlumnus`, the university's type, `Person` |
| LUBM | `PublicationRecordCredential` | the university library | each publication the person authored, with its statements |
| LUBM | `AssistantshipCredential` | the graduate school | teaching or research assistant type and course |
| WatDiv | `UserProfileCredential` | the platform | the user's statements except purchases, and the country of the user's location |
| WatDiv | `PurchaseReceiptCredential` | a retailer that offers the product | the purchase, the retailer's offer and the product's catalogue entry (without reviews) |

LUBM issuers precompute entailment about what they certify: named superclasses
(`rdfs:subClassOf` closure), the defined classes `Student`, `Employee`, `Chair` and
`TeachingAssistant`, super-properties (`headOf ⊑ worksFor ⊑ memberOf`, `*DegreeFrom ⊑
degreeFrom`) and `hasAlumnus` (inverse of `degreeFrom`). So the entailed LUBM queries run
without a reasoner, over what the issuers signed. Issuer IRIs name the issuing office, never
an entity the credential describes, and within a wallet every credential has its own issuer.

A holder profile (LUBM: graduate student, department chair, assistant professor,
undergraduate; WatDiv: user) holds one or four credentials. The script picks, per profile, the
holder whose credentials answer the most of the profile's queries (ties: keeps the most of the
benchmark's constants, then the first IRI). It considers the first 400 undergraduate IRIs
in sorted order and requires distinct issuers. Each credential may have at most 64
statements (the circuit method's bound). `n1` is present when a single primary credential
answers the query. `n4` is present only for a four-credential wallet.

## Queries

`queries/<benchmark>/*.rq` are per-holder forms of the benchmark queries. The first line of each
names the holder profile, the credential type it reads (`primary`, or `none` when it joins
across credentials) and, for LUBM, the tier. `{{name=default}}` is a constant of the original
query: it is kept when the holder's credentials answer the query with it, else it is bound to
the first value (in term order) for which they do, as the WatDiv instantiation step does for
its templates. Every query is also run in its `ASK` form (same pattern), which is the form the
open-world methods admit.

Not rewritten, because they have no per-holder reading: LUBM Q11 (research groups of a
university: no person holds it); WatDiv F1 (tags and types of genres: vocabulary data), F2
(the product website's hit counter), F4 (website language, offers and other users' likes of a
product), S4 (the user as a product's artist: a statement by the product's publisher), C1 (other
products' actors and languages) and C2 (vote counts on third-party reviews).

## Run

`credentialise.py` requires `pyoxigraph`. It writes `fixture.json`, credential `.nt` files
and query `.rq` files. Run from the repository root with `OUT` pointing outside the tree.

```sh
OUT=$(mktemp -d)
python3 bench/vc-holder/credentialise.py lubm LUBM.nt UNIV-BENCH.nt "$OUT/lubm"
python3 bench/vc-holder/credentialise.py watdiv WATDIV.nt "$OUT/watdiv"
REPS=21 cargo run --locked --release --manifest-path proof-methods/Cargo.toml \
  -p sparq-zk-answers --example bench_holder -- "$OUT/lubm/fixture.json" "$OUT/watdiv/fixture.json"
python3 bench/vc-holder/baseline.py holder "$OUT"/*/fixture.json            # Oxigraph, same data
export CARGO_TARGET_DIR="$PWD/target"
cargo build --release -p sparq-zk-acir --example campaign
python3 bench/vc-holder/circuit.py "$OUT"/*/fixture.json --reps 5
python3 bench/vc-holder/baseline.py dataset lubm CLOSURE.nt bench/lubm/queries-*   # whole dataset
```

`bench_holder` (`REPS=0` for admission with one proof and verification) reports every method's admission and, when
timed, issuer, holder and verifier times and presentation bytes; the TEE method's in-enclave
evaluation natively (no attestation); zkVM admission (the guest relation executed natively, no
receipt); the circuit planner's admission; and sparq's engine on the same statements.
For `circuit.py`, use an absolute target directory, Python 3.11+, msgpack, pinned
`nargo` and `bb`, and the [Nargo and CRS caches](../../crates/sparq-zk-acir/README.md).
`baseline.py` needs `pyoxigraph`. Dataset mode also defaults to
`target/release/sparq-cli` (override with `--sparq-cli`) and Docker for QLever and Virtuoso. All print
`SPARQ-BENCH-RESULT <json>` lines. Generated data, fixtures and results stay outside the tree.
