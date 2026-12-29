# Query circuit assurance

These three research-grade, externally unaudited experiments come from the
paper freeze at `f512aa70d`. The adapters run the **current checkout**. The
fixture selection and seeds describe the original experiments. Counts of
successful executions and agreement must come from the run being reported.

## Local smoke runs

Run from the repository root with the pinned Rust toolchain, Python 3.11 or
newer and Nargo 1.0.0-beta.21. Use a Python environment with assertions
enabled. Cargo and Nargo need their dependencies available on the first run.
Only the W3C and generated experiments need Python packages.

```sh
export CARGO_BUILD_JOBS=2
B=bench/zk-paper/assurance
D=$(mktemp -d)
nargo --version
python3 -B -m unittest discover -s "$B"
python3 -B "$B/run.py" checks --smoke

python3 -m pip install rdflib==7.6.0 pyoxigraph==0.5.13
python3 -B "$B/run.py" generated --smoke
bash scripts/fetch-conformance.sh
python3 -B "$B/run.py" w3c --smoke
```

Each command builds its Rust examples as needed. Programs, library edits and
witnesses live in a temporary directory. Add `--out DIR` to retain local JSONL
records in a new or empty directory. Keep it outside the repository. The full
runs below use the fresh directory `$D` created above. A failed command can
leave a partial report. Count cases only after checking the inventory, exit
status and any refusals or disputes.

For successful query executions the harness requires a fresh compressed
witness from `nargo execute`. It compares the entire ABI input prefix against
the submitted TOML and checks that the result is public. The two answer
experiments decode the released cells, check physical order and padding, and
compare ASK truth or unordered SELECT bags by column name. Duplicate rows,
unbound cells, lexical forms and one consistent blank-node renaming matter.
The experiment trusts the importer, term encoder, compiler and execution
tools. Witness generation establishes that a particular assignment ran.
These commands produce no proofs or receipts and establish neither universal
correctness nor cryptographic assurance.

## W3C answers, corpus and authenticated controls

```sh
python3 -B "$B/run.py" w3c --out "$D/w3c"
python3 -B "$B/run.py" w3c --corpus --out "$D/corpus"
python3 -B "$B/run.py" w3c --payments --out "$D/payments"
```

The first command checks the SPARQL 1.1 query manifest at rdf-tests
`f25dbc092c654d792974848e81bb519d7328f0e8`. Use `--rdf-tests DIR` to point
to an existing clean checkout. The conformance walker and RDFLib must agree
on fixture identities and paths. [classify.py](w3c/classify.py) fixes bounds
and membership by manifest position before evaluation. The inventory covers
328 entries including syntax tests. The 53 selected evaluations use one
default graph, ASK or unordered SELECT and bounded intermediates. Exclusions
have reasons and are outside the denominator for answer agreement. Smoke
executes entries 140, 141 and 164 after checking the full inventory.

The importer keeps the file BASE and RDF graph set semantics. Both the
conformance comparator and a separate XML/JSON reader check the published
answer. Agreement supports those particular supplied-cell evaluations.
It says nothing about excluded cases or credential authentication.

`--corpus` separately replays the repository's evaluator fixtures with one
credential slot, 16 quads and four rows. It checks successful releases against
the native engine and any fixture answer. It records named method refusals
separately, including on rejection fixtures. This exploratory replay has a
different scope from the query coverage ratchet.

`--payments` uses the authenticated circuit, two scoped payment queries,
synthetic issuer credentials and hidden signatures. It checks 11 answers per
query and an issuer admission refusal per query. To also compare with the
paper's V6 guest, supply a directory of trusted observations with `--guest`.
To create those observations, set `ARCHIVE` to the directory containing the
original `guest.bin` and `guest-pin.json`. The exporter checks both file
digests. It needs the freeze commit locally, Git, tar, the guest Rust toolchain
under `RISC0_HOME` and `RISC0_SERVER_PATH` pointing to r0vm 3.0.6,
the version of the archived host.

```sh
python3 -B "$B/run.py" observe --image "$ARCHIVE/guest.bin" \
  --pin "$ARCHIVE/guest-pin.json" --out "$D/guest"
python3 -B "$B/run.py" w3c --payments --guest "$D/guest" --out "$D/paired"
```

The exporter instruments a temporary Git archive of the historical host
because the checkout no longer carries that V6 runner. It executes the pinned
image. Two guest-only shared-record controls stay outside the paired count.
The comparison checks parsed queries, credential document boundaries, issuer
sets, policy and released answers. Guest observations are trusted inputs and
the suites use different signatures, keys and commitments. Agreement concerns
only the selected logical presentations.

## Generated cases

```sh
python3 -B "$B/run.py" generated --out "$D/generated"
python3 -B "$B/run.py" generated --smoke --jena "$JENA_HOME"
```

The optional `--jena` flag also works on the full run. It adds ARQ using a
JDK and an unpacked Apache Jena 5.5.0 distribution at `JENA_HOME`.

[cases.py](generated/cases.py) uses seed 20261212 and a small independent
bag model to admit bounded inputs and stratify them before any engine runs.
Of 10,000 primary pairs, the first 7,200 use twelve reusable families. Only
those families participate in the preselected 500. The remaining inputs
combine three scans. The separate extension uses the next seed, 1,200 pairs
and 60 selections for partially bound and disjoint domains. The Python tests
pin all four generated JSONL digests without storing the case files.

The host pass compares each supplied-cell answer with Oxigraph and RDFLib.
The selected cases additionally run through Noir. The smoke set has a repeated
variable ASK, a projection, a duplicate-producing join, a named join capacity
refusal and private scan controls. The full campaign adds quad, scan and join
boundaries, small paired gadget tests and separate discrepancy replays and
reductions. Model predictions guide sampling and can differ from SPARQL
semantics, particularly for filters inside OPTIONAL.

The full run reports disagreements, model differences and unexpected refusals
with a nonzero exit, including findings outside the sample. Review the host,
sample and witness records separately. A reference disagreement alone does
not determine which implementation is correct. Post hoc replays are outside
the preselected sample. These bounded graphs and queries do not represent an
error rate for general SPARQL.

## Plan wiring and execution controls

```sh
python3 -B "$B/run.py" checks --wiring
nargo test --program-dir zk/noir-query/core ops_core_tests::scan_ground_ask_requires_a_live_empty_mapping
python3 -B "$B/run.py" checks --out "$D/checks"
```

The hosted ZK query profile runs the first check and includes the ground ASK
test in its scan filter. The wiring check needs only Cargo and Python. Its
closed grammar derives imports, ABI order and visibility, table maps and
expected calls from 14 exported plans, including four authenticated examples.
It requires rejection of 19 deliberate wiring edits, including changes to
the comparison family, read index and operand order. Its scope is the selected
scans, joins, projections, VALUES, comparisons and absence checks. The checker
trusts the plan export and gadget implementations.

Smoke also exercises two changed releases, a private payload change, an
unused index and a changed public result. It compares the ground ASK
controls under two edits of a temporary library copy. The circuit makes no
assertion about the request digest. Proof verification refuses a changed one,
as `every_public_word_is_bound_by_the_proof` in
`crates/sparq-zk-acir/tests/direct.rs` checks for every public input.

The full run checks 21 recomputed releases and 97 private perturbations,
including permitted changes to unused indices. It deletes and conditionally
weakens each of nine scan and join assertions. Each edit must preserve the
honest input. A control distinguishes the edit when its previously rejected
assignment executes. Two different vectors exercise the same scan site, so
the 20 comparisons cover 18 unique edits. A tool failure never counts as an
expected assertion. These observations are specific to the chosen vectors.

For a separate compiler comparison, use Node 24, bb 5.0.0-nightly.20260324
and a local CRS directory at `CRS`.

```sh
bb --version
npm ci --ignore-scripts --prefix zk/noir-query/compiler-agreement
python3 -B "$B/run.py" checks --agreement "$CRS" --out "$D/agreement"
```

This compares native and WebAssembly bytecode, ABI and verification key for
one ASK fixture. It makes no claim about other programs or compiler versions.
