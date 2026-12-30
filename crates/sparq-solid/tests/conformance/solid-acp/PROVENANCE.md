# Transcribed: Access Control Policy cases

Upstream publishes no ACP conformance suite. These two files hold the ACP cases that do
exist. `crates/sparq-solid/tests/conformance_solid_acp.rs` runs them.

## `unit-tests.json`

The unit tests of the reference implementation of the ACP access grant algorithm. The test
files were executed with a recorder in place of the algorithm, and every `expect` was
written out as its policies, context and granted modes. Nothing was selected by hand.

| Field | Value |
|-------|-------|
| Upstream repo | <https://github.com/solid/access-control-policy> |
| Upstream commit | `fde37da145f4c3097d3948bb28c03a97a223d749` (2025-09-30) |
| Licence | MIT, W3C Solid Community Group ([`LICENSE-access-control-policy`](./LICENSE-access-control-policy)) |

## `spec-examples.json`

The examples of the Access Control Policy Editor's Draft, sections 1.4 to 6.5.1, transcribed
by hand. `says` quotes or paraphrases the sentence that gives an example its expected
result. The draft leaves names or attributes open in some examples; `filledIn` says what the
transcription put there.

| Field | Value |
|-------|-------|
| Upstream repo | <https://github.com/solid/authorization-panel> |
| Upstream path | `proposals/acp-specification/index.html` |
| Upstream commit | `82bf812f4219befce1da401ba8f304fa1322edc2` (2026-02-04) |
| Licence | MIT ([`LICENSE-authorization-panel.md`](./LICENSE-authorization-panel.md)) |

Cases that cannot be put to `PodStore` are listed in the runner's `INAPPLICABLE` table, each
with its reason and an exact count.
