# Recorded: web-access-control-tests, `test/surface/`

`cases.json` is a recording of the older jest suite for WAC servers.
`crates/sparq-solid/tests/conformance_solid_specification_tests.rs` runs it beside the
Karate features in `../solid-specification-tests/`, which do not vary the modes of a
container and of its member independently.

| Field | Value |
|-------|-------|
| Upstream repo | <https://github.com/solid-contrib/web-access-control-tests> |
| Upstream path | `test/surface/` |
| Upstream commit | `3f2fe62ee966cf028171f28d4179d179acb3a6bb` (2022-06-30) |
| Licence | MIT, Solid ([`LICENSE`](./LICENSE)) |

## How it was recorded

The test files build their ACLs and requests in code, so they were executed, with a recorder
in place of the server, and each test's resources, ACLs, request and expected status were
written out. Nothing was selected or edited by hand. `id` is the file and the test's title.

`fetch-pod-root-acl.test.ts` is left out: it asks a live server where its storage root is.

What is checked and what is not is as for the Karate features: see
[`../solid-specification-tests/PROVENANCE.md`](../solid-specification-tests/PROVENANCE.md).
Tests marked `it.skip` upstream are kept in the file and counted as inapplicable.
