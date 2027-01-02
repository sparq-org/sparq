# Rebuilding tracked outputs

Run from a clean checkout with Python 3.11 or later.

```sh
python3 scripts/generated.py write
python3 scripts/generated.py check
git diff --stat
```

Both commands accept target names, for example `python3 scripts/generated.py write wasm`.
Review the output changes and commit the corresponding files under `ci/generated/` together.
Generation stops at the first error. Earlier successful targets can have changes in the working tree.
Use `python3 scripts/generated.py check --base origin/main` to select by the committed branch diff.
Use plain `check` to include local work even when no commits have changed.

## What runs

| Target | Tracked output | Source and generator |
| --- | --- | --- |
| `wasm` | `packages/sparq-client/src/generated/sparq_wasm.d.ts` | Web bundle via `scripts/wasm_bundle.py`, then client sync and byte comparison |
| `catalogue` | `js/zk-query/assets/catalogue.json` and its `*.vk.hex` keys | Query host, examples in the catalogue, local and tagged Noir sources, tool and CRS pins, `build-circuits.mjs --write-pins` |
| `parsers` | SHACL and N3 raw Rust parsers and provenance | Vendored grammars, recorded upstream revision and local patch via `scripts/regen-shuttle-parsers.sh` |
| `forms` | Form fixture `*.golden.json` | Fixture Turtle and the forms golden test with `UPDATE_GOLDENS=1` |
| `scoreboard` | `bench/conformance-scoreboard.generated.json` | Suite registry and floors via the scoreboard binary |
| `ages` | `site/src/data/zk-age-operand-enc.generated.json` | Existing age keys via the `site_age_operand_enc` example |
| `shapes` | `site/specs/_generated/vcq-shapes.json` | Shapes, vocabulary and contexts via `gen-vcq-shape-tables.py` |
| `requirements` | `site/public/ns/vcq/requirements.json` | Specification requirement indexes via `gen-vcq-requirements.py` |
| `constraints` | Constraint count JSON and Markdown under `bench/zk-compose` | Existing count snapshots via `constraint_pack.py` |
| `site-catalog` | `site/src/data/zk-sparql-catalog.generated.json` | Byte copy of `bench/zk-compose/sparql_feature_catalog.json` |
| `labels` | `bench/dashboard/metric-labels.json` | Query and shape names and TSV inputs via `gen-metric-labels.py` |
| `features` | `scripts/tests/feature-matrix-legnames.golden.txt` | Feature fragments via `assemble-feature-matrix.py --names` |
| `agents-findings`, `trust-graph-findings` | Corresponding Turtle under `crates/sparq-kb/ingest` | YAML-LD authoring files via `yamlld_compile.py` |
| `tree` | `crates/sparq-kb/tests/golden/tree-fixture.ttl` | Synthetic repository in `test_ingest_pkg.py` |

For a full rebuild install PyYAML and rdflib, Node and npm, the repository Rust toolchain
with the wasm32-unknown-unknown target, wasm-pack as pinned in the wasm-bundle action,
and wasm-bindgen matching Cargo.lock. Use the default Cargo target directory for the web build.
Set `SPARQ_NARGO` and `SPARQ_BB` to the [pinned native tools](../js/zk-query/README.md).
The native build normally downloads dependencies and pinned CRS material. To supply
the [two exact CRS files](../js/zk-query/README.md#maintainer-checks) locally, run
`SPARQ_QUERY_CRS_DIR=/path/to/crs python3 scripts/generated.py write`. Missing or
mismatched files stop the build. This option does not enable offline mode. The parser generator
clones rdf-shuttle. Its default uses the recorded revision and applies the previous-token
diagnostic change only to SHACL. An explicit upstream checkout still selects its own revision.

Both catalogue commands need Git. For each tagged library, the source bundler reads a clean
checkout in `~/nargo/github.com/<owner>/<repository>/<tag>`, then looks in
`<temporary directory>/sparq-query-source-cache/<owner>/<repository>/<tag>`.
On a cache miss it clones the specified tag from GitHub. The bundle pin includes the
resolved revisions. Cargo and npm offline settings alone cannot prevent Git or the CRS
downloader from accessing the network. The wrapper rejects network-dependent writes
before the first target when passed `--offline`, `CARGO_NET_OFFLINE=true` or
`npm_config_offline=true`, even with warm caches. Use `check --offline` on a disconnected
machine. Invoking the underlying scripts directly does not enforce this wrapper policy.

## CI and local verification

The ci-fast step uses the same verified merge diff as the side checks, including a refreshed
merge on reruns. A rename counts as removal and addition. An uncertain diff or a queue run
checks everything. The target table in [generated.py](../scripts/generated.py) selects
inputs, generators, configuration and outputs together. Changes to the selector run all checks.

Lightweight generators run directly or compare bytes. For costly targets the command records
the recipe and SHA-256 digests of named inputs and outputs after successful regeneration.
The Rust selection follows the existing bundle dependency walk, including workspace patches.
Cargo manifests are hashed as parsed TOML, excluding only the top-level `lints` and
`workspace.lints` tables. Local Noir dependencies follow Nargo manifests. Changes to shared manifests and the lockfile
can therefore require several rebuilds even if the output bytes stay the same. The receipts
detect drift, but cannot prove who built an artifact. Review source and receipt changes together.
The existing full bundle and native verification jobs remain necessary.

Initial generation or recovery from a missing or invalid receipt requires a full native
`write catalogue`. For unchanged catalogue assets with a valid receipt, `python3 scripts/generated.py write catalogue --replay-plans`
rebuilds the host, snapshots the libraries, regenerates every plan and compares its build-input
pin and key digest. It cannot update keys or check the native program bytes. Use the full
`write catalogue` command for native changes. Ignored program files are rebuilt by the native
builder. If #8493 lands first, its builder logging change invalidates the catalogue input
digest. Replay the plans after integrating that change and expect only
`ci/generated/catalogue.json` to change if the pins are unchanged. New plan examples must be supplied to that builder before they can be replayed.

Run `python3 -m unittest scripts.tests.test_generated` for selection and drift tests.

## Boundaries

- The inference report embeds the source commit. The served-conformance report also records
  the run time. The site benchmark snapshot reads the benchmark-data branch and a clock.
  These are historical reports. Rebuilding from today's checkout cannot recover their bytes.
- The embedded `pkg-instances.ttl` and stale-edge sidecar capture a backlog and selected skill
  descriptions. Running `ingest_pkg.py` with the current skill front matter changes the
  historical descriptions. Refreshing the embedded graph requires a separate content review.
- Independently reviewed test oracles stay under their own regeneration contracts. These
  include the fixed-time OpenAlex replay in `literature_pipeline.rs`, archived server and
  Solid ledgers, visual baselines, external conformance fixtures and circuit test vectors.
  A blanket rebuild must not silently replace expected behavior with observed behavior.
- Lockfiles, vendored upstream data, release material, paper evidence, measured ratchets
  and ignored build products are outside this inventory. The catalogue and age map are
  mixed inputs and outputs, so keep their example records and age keys when regenerating.
