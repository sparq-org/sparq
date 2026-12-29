# Vendored: Solid specification tests, `web-access-control/`

A pinned, verbatim copy of the Web Access Control part of the Solid Community Group's test
suite. `crates/sparq-solid/tests/conformance_solid_specification_tests.rs` reads it.

| Field | Value |
|-------|-------|
| Upstream repo | <https://github.com/solid-contrib/specification-tests> |
| Upstream path | `web-access-control/` |
| Upstream commit | `fadd409fffcd2de136792b998bdf9f9bce0c5329` (2025-12-01) |
| Licence | MIT, W3C Solid Community Group ([`LICENSE`](./LICENSE)) |

Do not edit these files: re-vendor from upstream. The runner parses the feature files, so
a new table row, builder call or status value either runs or fails loudly.

## What is run

The suite drives a server over HTTP. `sparq-solid` decides access and speaks no HTTP, so the
runner builds the ACLs a scenario sets up, stores them in a `PodStore`, and asks for the modes
the WAC specification (section 5.3.1) requires for the request's method. An upstream status
of 401 or 403 is a refusal; any other status is a request that access control let through.

The suite has no ACP feature files. Upstream runs these same features against an ACP server
by having the harness write ACRs instead of ACLs. The runner does the same, following
`AccessDatasetWac.java` and `AccessDatasetAcp.java` in
<https://github.com/solid-contrib/conformance-test-harness> at
`0b748f283dbf1ff1f79e48d9a9610174587c91db` (2026-06-02).

## What is not run

Whole cases with no access-decision answer are listed in the runner's `INAPPLICABLE` table,
each with its reason and an exact count. They are never counted as passes.

Parts of the cases that do run are also outside an access decision and are not checked:

- 401 against 403. `PodStore` reports a refusal; which status it becomes depends on the
  request's authentication, which the HTTP layer holds.
- `WWW-Authenticate`, `Allow` and `Link` headers, and the exact text of `WAC-Allow`. The
  modes a `WAC-Allow` header must list are checked.
- 404, 405 and 415 as alternatives to a success, and the bodies of responses.

The specification texts were read from their source repositories because
`solidproject.org` was not reachable where this was written.
