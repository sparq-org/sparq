<!-- sq-inzv: README brought to template. -->
# sparq-server

<p>
  <a href="https://crates.io/crates/sparq-server"><img src="https://img.shields.io/crates/v/sparq-server.svg" alt="crates.io"></a>
  <a href="https://docs.rs/sparq-server"><img src="https://docs.rs/sparq-server/badge.svg" alt="docs.rs"></a>
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT"></a>
</p>

A **W3C-conformant HTTP server** exposing the [sparq](../../README.md) query engine: the
**SPARQL 1.1 Protocol** (`query` + `update` at `/sparql`) and the **Graph Store HTTP Protocol**
over a `Graph`. **In-memory by default** (updates lost on restart) or **durable** with
`--persist <DIR>`. Adds content negotiation, EXPLAIN, `/metrics`, WebSocket/SSE subscriptions, and
generation-pinned snapshot reads. Reads and writes never share a lock, so queries never wait on the writer.

## 🚀 Quickstart

```sh
# serve a Turtle file on 127.0.0.1:3030 (loopback — the safe default)
cargo run -p sparq-server -- --format turtle data.ttl

# query it
curl -G http://127.0.0.1:3030/sparql --data-urlencode 'query=SELECT * WHERE { ?s ?p ?o } LIMIT 5'
```

**Read "Security posture" before exposing the port** — by default there is **no auth**, loopback only.

## ✨ Features

- **SPARQL 1.1 Protocol** — `query` (GET / POST / HEAD / the query-only HTTP `QUERY` method, for
  Oxigraph interop) and `update` (`application/sparql-update` → `204`, atomic) + dataset overrides. Updates accept `PREFIX` and `BASE` after an operation's `;`. Overrides preserve each operation's base for `IRI()` and `URI()`, absolute IRIs and empty templates.
- **Named graphs + Graph Store Protocol** — a full RDF dataset (`GRAPH` patterns, cross-graph
  joins, `FROM`/`FROM NAMED`, graph-scoped updates through the same writer) plus GSP `GET`/`HEAD`
  read and `PUT`/`POST`/`DELETE`/`PATCH` write (indirect `?graph=`/`?default` or direct request-URI).
  A `PATCH` applies an **atomic, graph-scoped in-place modify**: an always-on
  `application/sparql-update` body (executed atomically through the same writer, with its WHERE
  dataset scoped to the addressed graph), and — behind the OPT-IN `n3-patch` feature + `--n3-patch` flag —
  a `text/n3` [Solid N3 Patch](https://solidproject.org/TR/protocol#n3-patch): one `solid:where` solution and every delete present, else `409`.
- **Content negotiation** — q-value aware; SELECT/ASK in JSON/XML/CSV/TSV, CONSTRUCT/DESCRIBE and
  GSP read in N-Triples / prefix-Turtle / RDF-XML / **JSON-LD** (`application/ld+json` — the
  `jsonld` feature accepts and emits it by default). Small joins can run inline within row and byte limits. JSON results can stream during the final hash, merge or index probe join.
  Single-chunk responses retain `Content-Length`. An unsatisfiable `Accept` gets **406**. An absent header or `*/*`
  keeps the default. Plus **EXPLAIN / EXPLAIN ANALYZE**, Prometheus **`/metrics`**, **WebSocket + SSE**, and a **`Sparq-Generation`** header + **`?generation=N`** snapshot pin (default build, bounded to the ring's concurrency-retention window; aged-out → `410`). `--slow-query-ms N` (off by default) keeps the slowest queries and updates with their plans at the write-gated `GET /admin/slow-queries`; text is redacted unless `--log-full-requests`.
- **Durable persistence** — `--persist <DIR>` makes the on-disk index the source of truth (off by
  default, in-memory). See "Durable persistence".
- **Authentication** — optional `--auth-token <TOKEN>` Bearer write gate (constant-time; mirrors
  QLever's `-a`), plus an optional `--auth-token-read` gate for reads (also gates `/metrics` and the
  subscription streams). Off by default. See "Security posture".
- **Hardening flags** — query/UPDATE-WHERE timeouts, body cap, concurrency load-shed, slow-loris
  read timeouts, a pause limit for clients that hold old store generations, row/byte memory caps, gzip zip-bomb ratio cap, and the SERVICE egress allowlist,
  each with a `SPARQ_*` env override (honest per-cap semantics in the SKILL's "Server hardening").
- **Opt-in features** (a build without a feature carries zero code for it) — `time-travel`
  (EXTENDS `?generation=N` retention past the default concurrency window), `geo` (`geof:` functions), `service` (SERVICE federation, **default-deny** SSRF guard), `federation-descriptors` (VoID + Service Description discovery),
  `load-http` (`LOAD <http://…>` in updates, with the same guard and the list `--load-allow`),
  `facets` (`POST /facets` grouped counts, runtime-off until `--facets`; sq-lsp7k.5.2; `facets-numeric` adds numeric ranges), `complete` (`GET /complete` IRI and label completion over the default graph or `graph=<iri>` with `lang`, `fuzzy` and `distinct`, enabled by `--complete`, refused under `--solid-authz`; sq-lsp7k.9.3; `complete-rank` adds `rank=importance`, PageRank order), `tpf`/`brtpf` (Triple Pattern Fragments / bind-restricted LDF source), `shacl` (`POST /shacl/validate` plus runtime-off `--shacl-guard --shacl-shapes FILE`, rejecting invalid write post-states with `422`; sq-lsp7k.2.4),
  `terse` (`POST /terse/transpile` — the verifiable LLM-ergonomic `K:<name>`→canonical-SPARQL transpiler), `terse-vectors` (`V("phrase")` there: an entity by its label or by a vector that the client sends), `templates` (`/templates` — server-stored named parameterized query/UPDATE templates with typed fail-closed JSON binding; UPDATE invocations write-gated through the same sequenced-writer path, sq-lsp7k.10), `solid-authz` (Solid WAC/ACP `POST /authz/decide`+`/wac-allow`+`/query`, a fail-closed HTTP shell over [`sparq-solid`](../sparq-solid) — stateless over a body dataset by default, or `"source":"server"` to authorise over the server's OWN loaded store with the auth view cached per ring generation, sq-snopa.8), `odrl-authz` (the ODRL lane on all three `/authz/*` endpoints — dataset-carried ODRL policies gate the query AND the advisory decide/wac-allow surfaces via the `sparq-solid` bridge, fail-closed, read-scoped advertisement), `n3-patch` (Solid `text/n3` N3-Patch on GSP `PATCH`),
  `backup` (no-stop-the-world `/admin/backup` snapshot + PITR delta `/admin/backup/delta` +
  `/admin/restore` — single-flight: a second concurrent restore is an explicit `409`; on `--persist`,
  `?persist=true`/`--restore-persist` writes the restore through to disk crash-safely so it survives a restart), `change-stream` (durable CDC — commits recorded to a segmented fsync'd log + the Neptune-`GetRecords`-shaped `GET /streams` poll + a gap record after a restart or restore, and by `POST /admin/change-stream/rebase`, `--change-stream DIR`),
  `audit-log`/`access-audit`, `query-registry` (`GET /queries` list + `DELETE /queries/{id}` cooperative cancel — both admin/auth-gated, fingerprint-only, no raw text; all query paths including EXPLAIN ANALYZE registered, plus SPARQL UPDATEs on the sequenced writer as `kind: "update"` — killing one rejects it whole and releases the writer; sq-qsm5z + sq-t1isr + sq-m9prn), `zlib-ng`, `http2`, and `http3` (encrypted QUIC/UDP; see below). The crates.io package omits the features that reach unpublished crates (`geo`, `federation-descriptors`, `facets`, `facets-numeric`, `complete`, `complete-rank`, `terse`, `terse-vectors`, `solid-authz`, `solid-authz-trust`, `odrl-authz`, `http3`); build from git for those.
- **HTTP/2 transport** (sq-oprna.6) — `--features http2` switches TCP to HTTP/1.1+h2c; add `--tls-cert cert.pem --tls-key key.pem` for TLS 1.3 with ALPN `h2,http/1.1`. Omitting both PEM flags preserves cleartext; WebSocket upgrades keep using HTTP/1.1; the slow-loris header deadline remains active.
- **HTTP/3 transport** (sq-oprna.3/.4) — `--features http3` + `--http3 --tls-cert cert.pem --tls-key key.pem` adds encrypted QUIC/UDP on the same router and advertises its live port with `Alt-Svc`; combine `http2,http3` to use the PEM pair for both TLS TCP and QUIC. Detail in the SKILL.
- **Default-on JSON-LD** (sq-oy1f.4) — `jsonld` is in the **default** set: `application/ld+json`
  joins q-value RDF conneg both directions (`--no-default-features --features server` → 406 read / 415 write). A `profile` selects expanded, flattened, compacted or framed output; contexts and frames come only from `--jsonld-document IRI PATH`.
- **Default-on engine optimisations** — `algebra-rewrite` (sq-7d3dj.30.13; the result-equivalent pre-execution rewrite of #1735 — `FILTER(?v = <iri>)` constant folding + `!bound` anti-join) and `dp-planner` (sq-7d3dj.30.15; sq-7d3dj.30.5's cost-optimal bushy DPccp join-order planner, applied to connected BGPs of 3+ patterns within the subgraph budget) are both in the default set, so the shipped binary runs the same plans the CLI/canonical benchmarks measure — sq-7d3dj.30.5 had lit the planner in `sparq-cli` alone, leaving the HTTP binary on greedy GOO and its numbers not comparable to the CLI-measured ones. Both are result-equivalent (`dp-planner` changes join ORDER only, never the answer). Drop both via `--no-default-features --features server,jsonld`. The same set includes `value-join`. A `FILTER(?a = ?b)` across disconnected groups can use a hash join, including under ASK and LIMIT. The original FILTER rechecks candidates. Both `--max-query-rows` and `--max-query-bytes` apply to the inputs, the hash index and all pairs considered by each join, including rejected pairs. If they exceed a cap, eligible queries retry once with the original plan. ANALYZE respects the query deadline and marks counts that reach the cap.

## Security posture (essentials — full detail in the SKILL)

By default: **no auth, loopback-only.** Hardening is opt-in but honest where it matters.

- **Auth × bind matrix.** A non-loopback bind is refused unless `--allow-remote` is set, and a write-token counts as "auth present" for that decision **only when reads are also gated** (`--auth-token-read`) — a write-token alone still leaves reads open on a remote bind. The 401 is byte-identical for a missing vs a wrong token. The Bearer gate is one shared secret with no per-user identity — for real authz front it with a gateway or [`sparq-solid`](../sparq-solid), over TLS.
- **Error responses do not leak internals** — every error is a generic `{"error":"…"}` class (never the caller's input, an RDF fragment, a path, or a token); detail to the log, class to the body (regression-guarded by `tests/hardening.rs`). An unmatched route is a categorised `404 {"error":"not found"}` (the message never echoes the requested path).
- **Stable retry contract** — **transient** (`429`/`503`): retry; **permanent** (`4xx`): fix the request — a `413` row/byte cap is a permanent honest refusal, **not** a silent truncation (a JSON SELECT with `partial=true` returns the rows so far, marked as partial, with a token for the rest); **defect** (`500`): surface, don't hot-retry. Versioned table in the `status_contract` crate doc.
- **SERVICE federation** is OFF in the default build; with `--features service` it is **default-DENY-all** (egress allowlist enforced before any socket, on the resolved IP — DNS-rebinding-safe). `LOAD` over HTTP is the same with `--features load-http` and its own list. DoS guards on by default (query timeout, body cap, concurrency shed, 20× gzip-ratio cap, panic→`500`); **no rate limit** — add one in the gateway.
- **Request-log redaction (ON by default with `--verbose`)** — a `GET /sparql?query=…` URL can
  carry PII, so the query string becomes a length + non-reversible fingerprint
  (`--log-full-requests` opts out); so is an error's detail drawn from the request or the data, wherever warnings are logged (operator detail is logged in full). **Honest boundary:** this is log-CONTENT redaction, **not**
  anonymity (method/path/status/size/timing are still recorded), and **not** the ZK/MPC privacy
  story (what a *remote party* learns from a *computation*) — purely operator-log hygiene. <!-- privacy-claims-allow: negated/historical mention — explicitly states this is NOT the ZK/MPC privacy story -->
- Hardening headers (`nosniff`, CSP, `DENY`, `no-referrer`) are always on; **CORS is OFF by
  default** (opt-in exact first-party allowlist, never `*`); opt-in **access-audit** trails record
  identities + resources (`--access-audit-graphs`: the graphs each query reads), with query content fingerprinted.

## Concurrency contract — N readers, 1 sequenced writer

> **N concurrent lock-free readers against 1 sequenced writer.** Reads never block; all writes are
> *serialised* through one group-committing writer. There is **no distributed lock, replication, or
> consensus**, and the engine is **not sharded per logical dataset** — horizontal scale is an
> *external* deployment concern.

Readers pin the current immutable generation; writers commit batches as new generations
([`sparq-serve`](../sparq-serve/README.md)). **Adaptive group-commit** (on by default; `--no-adaptive-commit`
to disable): a serial interactive client commits in engine-time (µs) instead of paying a fixed group-commit
window, while concurrent load still batches — same FIFO/atomicity/durability, lower latency. **This single writer IS the write ceiling, by design** — an in-engine distributed/sharded writer is an **explicit Phase-2 non-goal** ([`research/`](../../research/adr-horizontal-scaling.md), gh-52 / PSS ADR-0012).

## Durable persistence (`--persist DIR`)

`--persist <DIR>` makes the on-disk index the durable source of truth (QLever's `--persist-updates`):
every update is WAL-fsync'd **before the `204` ack** (restart replays the WAL, no rebuild); a rejected update is never persisted, a durable-write failure refuses with a **retryable `503`** (fail-closed), and WAL compaction (`POST /admin/compact` / `sparq-cli compact`) purges deleted bytes for erasure-completeness but **cannot** reach off-box copies (snapshots/backups) — see the SKILL.

**Restore into a live durable store** (`backup` feature): a `POST /admin/restore?persist=true` (or `--restore FILE --restore-persist` on start) REPLACES the durable store's contents with a backup artifact, written through to `DIR` so it survives a restart. The swap runs on the single writer thread, crash-safely (a two-rename directory swap healed deterministically on the next open), and is **fail-closed**: a corrupt artifact is rejected with the live store untouched. If the swap succeeds but a restored named graph cannot be opened, the restore is a `503`: `DIR` holds the restored data, reads keep the data from before it, and writes are refused until a restore succeeds or a restart. Without `?persist=true`, a `--persist` server refuses the restore (`409`) — an in-memory-only restore would be silently lost on restart.

## 📚 Learn more

- **How-to** — [`skills/http-server/SKILL.md`](../../skills/http-server/SKILL.md) (every endpoint,
  status code, the full auth × bind matrix, each hardening cap's honest semantics, CORS, audit
  sinks, TPF/brTPF, SHACL, federation discovery, the container image) and
  [`SUBSCRIPTIONS.md`](SUBSCRIPTIONS.md) (the subscription protocol). Query VERSION metadata survives protocol dataset rewrites. UPDATE remains REC 2013 only, including with a USING override; service-description version labels do not assert full 1.2 conformance. See the [EBV dialect contract](../../skills/sparql-query/ebv-dialects.md).
- **Wire contract** — [`docs/http-wire-contract.md`](../../docs/http-wire-contract.md): the versioned v1
  HTTP surface + wire-semver policy, pinned by `tests/wire_contract.rs` (ratification pending, gh-1416). **API reference** — [docs.rs/sparq-server](https://docs.rs/sparq-server).
- **Design** — [`research/concurrent-serving.md`](../../research/concurrent-serving.md)
  (generation-ring + sequenced-writer) and
  [`research/adr-horizontal-scaling.md`](../../research/adr-horizontal-scaling.md) (the non-goal).
- **Performance** — not baked into docs; see the
  [benchmarks dashboard](https://sparq.jeswr.org/dev/bench).
- **Contribute** — [`AGENTS.md`](../../AGENTS.md), [`CONTRIBUTING.md`](../../CONTRIBUTING.md).

## License

[MIT](../../LICENSE).
