---
name: http-server
description: Run or point an agent at a sparq SPARQL 1.1 Protocol HTTP endpoint (sparq-server) — /sparql query+update over GET/POST (plus the query-only HTTP QUERY method, w3c/sparql-protocol#40, for Oxigraph interop), content negotiation (SELECT JSON/XML/CSV/TSV, ASK JSON/XML; CONSTRUCT/DESCRIBE + Graph Store N-Triples/prefix-Turtle/RDF-XML/JSON-LD — JSON-LD via the default-on jsonld feature), Graph Store read AND write (PUT/POST/DELETE/PATCH on graph resources, RDF/XML + default-on JSON-LD bodies accepted, atomic SPARQL-Update + opt-in Solid N3-Patch on PATCH), EXPLAIN, Prometheus /metrics, WebSocket + SSE subscriptions, opt-in grouped facet counts and prefix completion, and generation-pinned snapshot reads (a Sparq-Generation header + ?generation=N pin in the DEFAULT build, bounded to the ring's concurrency-retention window; opt-in time-travel widens it). Use when starting the server, querying/updating a running endpoint, choosing Accept/Content-Type, or embedding the axum router.
---

# sparq-http-server

`sparq-server` is a W3C-conformant HTTP server (axum/tokio) that exposes the sparq
query engine over a `sparq_core::Graph` — in-memory by default, or **durable on disk**
with `--persist DIR` (updates WAL-fsync'd, survive a restart with no rebuild; see the
"Durability" gotcha). It implements the **SPARQL 1.1 Protocol** (`query` + `update` at
`/sparql`) and the **Graph Store HTTP Protocol** (read + write), with `Accept`-driven
content negotiation, hardening guards, Prometheus `/metrics`, WebSocket + SSE subscriptions,
and opt-in grouped facet counts, IRI/label completion, time-travel, and GeoSPARQL.

Build with the default-off `response-compression` feature to negotiate gzip or zstd for outbound
result bodies from `Accept-Encoding`. Compression is transport-transparent and streaming; SSE
subscription responses and bodies that already have a `Content-Encoding` are left uncompressed:

```sh
cargo run -p sparq-server --features response-compression
curl --compressed -G http://127.0.0.1:3030/sparql \
  --data-urlencode 'query=SELECT * WHERE { ?s ?p ?o }'
```

Query VERSION metadata survives protocol dataset overrides and prepared
execution. The query engine resolves its [scoped EBV rules](../sparql-query/ebv-dialects.md);
this is not a full SPARQL 1.2 protocol or language conformance claim.

## Quickstart

Run one server at a time from the workspace root (the `server` feature is on by default).
Send requests from another terminal.
Use your own Turtle (`data.ttl`) or N-Triples (`data.nt`) file. For example, save
`<http://ex/alice> <http://ex/knows> <http://ex/bob> .` in either file.

```sh
# serve a Turtle file on the default address 127.0.0.1:3030 (loopback — safe default)
cargo run -p sparq-server -- --format turtle data.ttl
# no data file => empty default graph (still answers queries, just no rows)
cargo run -p sparq-server
# custom bind addr / format (turtle | ntriples | nquads | trig, and jsonld | rdfxml through the
# default-on features of those names). Named graphs in the file stay named graphs; one without
# triples is not kept.
# A NON-loopback bind (e.g. 0.0.0.0) is REFUSED unless --allow-remote / SPARQ_ALLOW_REMOTE=1 (no auth — see below).
cargo run -p sparq-server -- --addr 0.0.0.0:8080 --allow-remote --format ntriples data.nt
```

Opt-in HTTP/2 switches the TCP listener from its default HTTP/1.1-only builder to the
hyper-util h1+h2 auto builder. With no certificate flags it accepts HTTP/1.1 and cleartext h2c;
supply a certificate chain in `cert.pem` and its private key in `key.pem` for TLS 1.3 with ALPN `h2,http/1.1`:

```sh
cargo run -p sparq-server --features http2 -- data.ttl \
  --tls-cert ./cert.pem --tls-key ./key.pem
```

The PEM flags are a pair: supplying only one fails startup. Omitting both preserves plain HTTP.
The HTTP/1 slow-loris header deadline, body idle deadline, peer `ConnectInfo`, graceful drain, and
WebSocket upgrade remain on the same bespoke serve path; HTTP/2 uses the same router and request
middleware. sq-oprna.6

Opt-in HTTP/3 adds an encrypted QUIC/UDP listener beside the TCP
listener. The two listeners dispatch through the same router; the UDP address defaults to
`--addr` and can be overridden independently:

```sh
cargo run -p sparq-server --features http3 -- data.ttl \
  --http3 --http3-addr 127.0.0.1:3443 \
  --tls-cert ./cert.pem --tls-key ./key.pem
```

Both PEM paths are required when `--http3` is set, and malformed or mismatched material
fails startup. QUIC is mandatorily encrypted. With `http3` alone the TCP listener remains plain
HTTP for proxy/backward compatibility; with `--features http2,http3` the same PEM pair also
secures TCP and negotiates h2/h1 through ALPN. The pre-1.0 h3 stack is contained behind the
default-off feature. `/subscriptions` WebSockets remain HTTP/1.1-only; clients must fall back because
HTTP/3 extended CONNECT is not implemented. Once the UDP endpoint has bound, every TCP
response advertises its live port as `Alt-Svc: h3=":<port>"; ma=86400`; no header is emitted when
`--http3` is absent or startup cannot bind the QUIC listener. sq-oprna.4

> **Security: optional Bearer-token write gate; loopback by default.** With no token
> configured, every endpoint is unauthenticated (the back-compat default). Set
> `--auth-token <TOKEN>` (env `SPARQ_AUTH_TOKEN`) to require `Authorization: Bearer <TOKEN>`
> on every **write** (a SPARQL Update on `/sparql` — `application/sparql-update`, or a
> `query`/`update` body that parses as an update — and the GSP `PUT`/`POST`/`DELETE`/`PATCH`
> methods); otherwise `401` with `WWW-Authenticate: Bearer` (constant-time compared; mirrors
> QLever's `-a <token>`). Add `--auth-token-read` (env `SPARQ_AUTH_TOKEN_READ=1`) to ALSO
> gate reads. The subscription transports — the `/subscriptions` WebSocket and the
> `/subscriptions/sse` SSE stream (both a *read* surface) — are gated by `--auth-token-read`
> too (bead `sq-cxk5`, closing the prior read-auth bypass): the SSE GET takes the
> `Authorization: Bearer` header; the WS upgrade accepts that header OR (for browsers, which
> cannot set headers on a WS handshake) a `Sec-WebSocket-Protocol: bearer.<token>` subprotocol.
> The Prometheus `GET /metrics` endpoint is gated by `--auth-token-read` as well (bead
> `sq-9jrx`): its gauges leak the live triple count and active-subscription count, so it is a
> read; `/health` stays ungated for liveness probes.
> With no read gate, both are open (back-compatible). The server binds **loopback by default** and **refuses a non-loopback
> bind** (e.g. `0.0.0.0`) unless you set `--allow-remote` (env `SPARQ_ALLOW_REMOTE=1`) OR the
> whole surface is authenticated (`--auth-token` AND `--auth-token-read`) — a write-token
> alone still leaves reads open. Deliver the token over TLS (terminate it at a proxy). For
> real per-user authz, front it with a reverse proxy / API gateway (or `sparq-solid`). SPARQL
> `SERVICE` federation is OFF
> in the default build (the `service` cargo feature is off); a `SERVICE` clause then
> errors at execution. Build with `--features service` to enable it — and even then the
> server is **default-DENY-all SERVICE**: a `SERVICE <iri>` reaches **nothing** unless its
> host is on the egress allowlist (`--service-allow` / `--service-allow-file` /
> `SPARQ_SERVICE_ALLOW`; bead `sq-4w18`). This is an SSRF guard: a `SERVICE` clause turns
> attacker-controlled query text into an outbound request from the server host (worst case
> the `169.254.169.254` cloud-metadata IP). The allowlist is enforced before any socket is
> opened, on the *resolved* IP (DNS-rebinding-safe). See "SERVICE federation (egress
> allowlist)" below.
>
> **Security response headers (always on, ASVS V14.4 / ASVS-G1; beads `sq-cmvh`, `sq-2bhm`).**
> Every response — success, streamed, error and auth-gated (`401`) alike — carries a hardening
> header set, stamped by a `map_response` layer in `harden()`:
> `X-Content-Type-Options: nosniff`,
> `Content-Security-Policy: default-src 'none'; frame-ancestors 'none'`,
> `X-Frame-Options: DENY`, and `Referrer-Policy: no-referrer`. These suit a SPARQL *data* API
> (no HTML is rendered): the tightest CSP says the body loads/runs nothing, and `frame-ancestors`
> + `X-Frame-Options: DENY` say it is never meant to be framed. Each header is only added when
> absent, so a custom handler can override one. **Deliberately omitted:** `Strict-Transport-
> Security` (the origin serves plain HTTP — HSTS belongs on the fronting TLS proxy);
> `X-XSS-Protection` (deprecated, superseded by CSP); `Cross-Origin-*` / `Permissions-Policy`
> (browser-app document policies, meaningless for a data API). **CORS is OFF by default** (no
> `Access-Control-*` header — a cross-origin browser read is blocked, the safe posture) but is an
> opt-in **first-party origin allowlist** (`sq-o7o0`; see "CORS" below). No *blanket*
> `Cache-Control: no-store` is forced: results are uncached by
> default (no `ETag`/`Cache-Control: public` is ever set), so there is nothing to tighten, and a
> blanket value would wrongly override `/health` / `/metrics` — but the sensitive auth-refusal
> (`401` from `unauthorized()`) **does** carry `Cache-Control: no-store` so a shared cache never
> retains it (`sq-2bhm`).
>
> **Error bodies carry a generic class, never internals (ASVS V7 / ASVS-G3; beads `sq-cz89`,
> `sq-j9zs`, `sq-kfel`).** Query and update errors use the `{"error":"<msg>"}` envelope
> where `<msg>` is a STABLE generic category (malformed-query / auth / not-found / server-error) —
> never the caller's input, a loaded-RDF fragment, a server filesystem path, a secret, or a
> `Debug` of an internal type. Other answers, such as SHACL reports, are described at their
> endpoints. The detail goes to the server log under `target: "sparq_server"` (gated behind
> `--verbose` / `RUST_LOG`), where text from the request is a placeholder by default (see
> "Request-log redaction"). Regression-guarded by `tests/hardening.rs` (`no_echo_*` +
> `FORBIDDEN_INTERNALS`) and `tests/tpf.rs`.

Point a client at it (the endpoint is `/sparql`):

```sh
# GET, query as URL param (URL-encoded); default result media is SPARQL-JSON
curl -G http://127.0.0.1:3030/sparql --data-urlencode 'query=SELECT * WHERE { ?s ?p ?o } LIMIT 5'

# POST direct: body IS the query
curl http://127.0.0.1:3030/sparql -H 'Content-Type: application/sparql-query' \
     --data 'ASK { ?s ?p ?o }'

# HTTP QUERY method (sq-b3df9, w3c/sparql-protocol#40) — query-only, interoperates with
# Oxigraph: body IS the query under Content-Type application/sparql-query; graph params
# (default-graph-uri / named-graph-uri) ride the URL query string. Same downstream query
# execution + Accept negotiation as POST; an update= form or application/sparql-update body
# is rejected (400 / 415).
curl -X QUERY http://127.0.0.1:3030/sparql -H 'Content-Type: application/sparql-query' \
     -H 'Accept: application/sparql-results+json' --data 'SELECT * WHERE { ?s ?p ?o } LIMIT 5'

# POST url-encoded form, negotiate CSV
curl http://127.0.0.1:3030/sparql -H 'Accept: text/csv' \
     --data-urlencode 'query=SELECT * WHERE { ?s ?p ?o }'

# SPARQL Update -> 204 No Content (atomic; failure -> 400, no partial effect)
curl -i http://127.0.0.1:3030/sparql -H 'Content-Type: application/sparql-update' \
     --data 'INSERT DATA { <http://ex/a> <http://ex/p> <http://ex/b> }'
```

Embed the router in your own tokio app (library use):

```rust
use sparq_core::Graph;
use sparq_server::{router, AppState};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let graph = Graph::load_str(include_str!("data.ttl"), "turtle")?;
    let app = router(AppState::new(graph));          // axum::Router
    let listener = tokio::net::TcpListener::bind("127.0.0.1:3030").await?;
    axum::serve(listener, app).await?;
    Ok(())
}
```

## Key APIs

Library surface re-exported from `sparq_server` (behind the default `server` feature):

- `fn router(state: AppState) -> axum::Router` — builds the hardened endpoint router
  (`/sparql`, `/sparql/graph`, `/graphs/*path`, `/subscriptions`, `/subscriptions/sse`,
  `/health`, `/metrics`, plus feature-gated routes such as `/facets` and `/complete`). sq-bxog:
  `/subscriptions/sse` is the SSE transport. sq-lsp7k.5.2: `/facets` needs the
  `facets` build feature and the runtime `ServerConfig::facets` flag. sq-lsp7k.9.3:
  `/complete` similarly needs the `complete` feature and `ServerConfig::complete`.
- `AppState::new(graph: Graph) -> AppState` — default `ServerConfig`.
- `AppState::with_config(graph: Graph, config: ServerConfig) -> AppState`.
- `AppState::current(&self) -> PinnedGen` — lock-free pin of the current immutable
  generation snapshot (`PinnedGen = Arc<sparq_serve::Generation<Graph>>`; call
  `.snapshot() -> &Graph`, `.number() -> u64`, `.published_at()`, `.epochs()`).
- `AppState::apply_update(&self, sparql: &str) -> Result<u64, String>` — submit a SPARQL
  Update through the sequenced writer; **blocks** until the containing generation is
  published; returns that generation number (read-your-writes token). Call off the async
  workers (`spawn_blocking`). With **adaptive group-commit** (default; `adaptive_commit`),
  a serial interactive client commits in engine-time (µs) — the writer drains only the
  already-queued backlog and commits, instead of paying a fixed group-commit window;
  concurrent load still batches. FIFO order, per-update atomicity and durability are
  unchanged (`sq-p7kk5`).
- `AppState::at(&self, number: u64) -> Option<PinnedGen>` — pin a retained generation
  (**`time-travel` feature only**; the HTTP `?generation=N` pin does NOT need this — it
  resolves against the ring's concurrency-retention window directly, so it works in the
  default build via `sq-ci2d6`).
- `struct ServerConfig { query_timeout: Option<Duration>, update_where_timeout: Option<Duration>,
  adaptive_commit: bool,
  max_body_bytes: usize,
  max_concurrent: usize, max_stale_streams: usize, stale_stream_timeout: Option<Duration>, header_read_timeout: Option<Duration>, body_read_timeout: Option<Duration>, max_results: Option<usize>, max_query_rows: Option<usize>,
  max_query_bytes: Option<usize>,
  max_decompress_ratio: usize, max_subscriptions: usize, max_subscriptions_per_conn: usize,
  verbose: bool, redact_logs: bool, allow_remote: bool, auth_token: Option<String>, auth_token_read: bool,
  service_allow: ServiceAllowlist, /* + load_allow and load_max_bytes under load-http, + time_travel_* / facets / complete under their features, + audit_log under audit-log feature */ }` with
  `ServerConfig::default()` and `ServerConfig::from_env()`.
  (`update_where_timeout` = separate, typically-SHORTER writer-side WHERE deadline for SPARQL
  UPDATE that bounds writer-queue **head-of-line blocking** from a slow update — `None` =
  use `query_timeout`, `sq-nulp`;
  `adaptive_commit` = **adaptive group-commit** (default `true`): a serial interactive client
  commits in engine-time (µs) rather than paying a fixed group-commit window; concurrent load
  still batches. Pure latency change — FIFO/atomicity/durability unchanged. `false` = always
  windowed. `--no-adaptive-commit` / `SPARQ_ADAPTIVE_COMMIT=0` — `sq-p7kk5`;
  `max_query_rows` = coarse memory cap; `max_query_bytes` =
  byte-accounted memory cap that also prices row WIDTH + computed-literal size — `sq-s5is`;
  `max_decompress_ratio` = zip-bomb guard — `sq-ebii`;
  `header_read_timeout` = **slow-loris guard**: max time a connection may take to send its
  complete request-header block, enforced at hyper's HTTP/1 connection layer by
  `sparq_server::serve` — `None` disables; default 15s — `sq-2gqr`;
  `body_read_timeout` = **slow-body guard** (the complement to `header_read_timeout`): an idle
  deadline between consecutive request-**body** reads, applied by `sparq_server::serve` via a
  `tower_http` `RequestBodyTimeoutLayer`/`TimeoutBody` (the timer resets after each chunk, so an
  honest large upload is not penalised — only a stall is) — closes the slow-**body** dribble a
  complete-header client could otherwise use; `None` disables; default 30s — `sq-lodb`.)
  `auth_token` (set: gates the write surface with a Bearer token, constant-time compared;
  `None`: no write auth) and `auth_token_read` (gate reads too) are honoured by the library
  `router` itself — embedders get the gate for free (`sq-zcby`).
- `fn bind_posture(addr: &SocketAddr, allow_remote: bool, auth: AuthPosture) -> BindPosture`
  — the bind gate the binary applies: `Loopback` (proceed), `RemoteAllowed { warning }`
  (proceed + log), or `RemoteRefused { message }` (refuse). `AuthPosture::{None, WriteOnly,
  ReadAndWrite}` (via `AuthPosture::from_config(&config)`) folds the token + read-gate into
  the decision: a non-loopback bind is allowed when `--allow-remote` is set OR the surface is
  fully authenticated (`ReadAndWrite`); a write-token alone (`WriteOnly`) still requires
  `--allow-remote` because reads stay open. This is a *bind-time* posture gate; per-request
  auth is the `auth_token` fields above (enforced by `router`/`harden`-wrapped handlers).
- `fn harden(routes: axum::Router, config: &ServerConfig) -> axum::Router` — wrap any
  router in the production middleware (panic→500, concurrency-limit→429, body-limit→413,
  JSON error bodies, optional trace).
- `async fn serve(listener: tokio::net::TcpListener, app: axum::Router, header_read_timeout:
  Option<Duration>, body_read_timeout: Option<Duration>, shutdown: impl Future<Output=()>) ->
  std::io::Result<()>` — the accept + graceful-drain loop the binary runs **instead of
  `axum::serve`** (`sq-2gqr` / `sq-lodb`). It is a faithful port of axum's own loop (per-connection
  task, watch-channel drain, `with_upgrades()` so the `/subscriptions` WebSocket still works) with
  two additions: (1) it installs a `hyper_util` TokioTimer and hyper's HTTP/1
  `header_read_timeout` (the slow-loris HEADER guard); (2) it optionally wraps the request body in a
  `tower_http` `RequestBodyTimeoutLayer` keyed on `body_read_timeout` (the slow-BODY guard — applied
  via `tower::util::option_layer`, so `None` is a true no-op `Identity` layer). **Why:** `axum::serve`
  never installs a timer, so hyper's header-read deadline is inert there and a slow-loris client
  holds a connection (and a `concurrency_limit` slot) open indefinitely; and even with that fixed, a
  complete-header client can still dribble the BODY to hold the slot — `body_read_timeout` closes
  that complementary hole. Pass `None` on either to opt back out of that guard. With the
  default-off `http2` feature this same function uses hyper-util's h1+h2 auto builder (h2c on a
  plain listener) and retains the timer on the builder's HTTP/1 configuration.
- `async fn serve_tls(listener: tokio::net::TcpListener, app: axum::Router, tls_config:
  Arc<rustls::ServerConfig>, header_read_timeout: Option<Duration>, body_read_timeout:
  Option<Duration>, shutdown: impl Future<Output=()>) -> std::io::Result<()>` (**`http2` feature
  only**) — TLS counterpart to `serve`; the binary supplies a TLS-1.3 config advertising
  `h2,http/1.1` via ALPN. It shares the auto-builder connection body, middleware, timeout hooks,
  peer `ConnectInfo`, and graceful drain with the cleartext feature-on path. sq-oprna.6
- Re-exports for cache layers/tests: `PinnedGen`, `GLOBAL_POD: &str`
  (`"urn:sparq:pod:global"`), and `sparq_serve::{Epoch, PodEpochs, PodId}`.
- **Response-bytes result cache** (opt-in, `sparq-serve`'s `result-cache` feature,
  OFF by default — sq-jluc). A serving-layer cache from a request
  *identity* to the pre-serialized response body, distinct from `sparq-engine`'s
  in-engine algebra-keyed `result-cache`. Public surface (feature-gated):
  `sparq_serve::{ResultCache, CacheConfig, ScopeKey, ReadFootprint, LeaseOutcome,
  CacheStats}`. **Key = canonical-query × visibility-scope × per-pod epoch-vector**
  (`ResultCache::lease`/`get`): the **scope** is the identity of the accessible
  graph set (`ScopeKey::of_graphs(AuthIndex::accessible(session, mode))`), **never**
  the WebID — bytes cached for one access scope can never be served to another (an
  access-control correctness invariant, *not* a privacy guarantee). Invalidation is
  per-pod epoch bumps (`ReadFootprint::Pods`) or the global generation
  (`ReadFootprint::Unbounded`); single-flight leases dedup a stampede; a byte-budget
  LRU + admission bound keeps it from caching oversize/streaming bodies. Wiring it
  into the axum endpoint and the canonical perf-validation are follow-ups (the perf
  targets need a canonical host).
- Serializer/negotiation helpers (always compiled, no `server` feature): module
  `sparq_server::negotiate` — `fn negotiate(accept: Option<&str>) -> Format` (lenient, always
  yields a format), `fn negotiate_or_406(accept: Option<&str>) -> Result<Format, NotAcceptable>`
  (Oxigraph-parity strict — the query path uses this; a present-but-unsatisfiable `Accept` is
  `Err(NotAcceptable)` → 406), `fn negotiate_graph(accept: Option<&str>) -> GraphFormat` and its
  strict sibling `fn negotiate_graph_or_406(...) -> Result<GraphFormat, NotAcceptable>`; module
  `sparq_server::exec` — `fn prepare(&str) -> Result<Prepared, PrepareError>` and
  `fn prepare_with_dataset(&str, &DatasetOverride) -> Result<Prepared, PrepareError>` (applies the
  SPARQL-Protocol `default-graph-uri`/`named-graph-uri` override, sq-z33x),
  `fn apply_update_dataset(&str, &UsingOverride) -> Result<String, UpdateDatasetError>` (the
  update-side `using-*` override), `enum QueryForm { Select, Ask, Construct, Describe }`; module
  `sparq_server::results`.

### In-process embedding seam — `sparq_serve::embed` (sq-xa15c, #1248)

When the consumer is **another Rust process** (e.g. `solid-server-rs`) and wants to
drop the HTTP hop entirely, embed the engine in-process via the `sparq_serve::embed`
facade instead of running `sparq-server` and talking to it over HTTP. It is the
documented **embedding seam**: thin wrappers over the engine entry points plus a
re-export of the runtime-agnostic concurrency wrapper. No axum/tokio, no HTTP.

- Data path (over one `&Graph` / `&mut Graph`): `embed::query_json(&Graph, sparql)
  -> Result<String, _>` (SPARQL-JSON), `embed::query(&Graph, sparql) ->
  Result<QueryResult, _>`, `embed::ask(&Graph, sparql) -> Result<bool, _>`,
  `embed::update_in_place(&mut Graph, sparql)` (+ `..._atomic` for all-or-nothing on
  one graph), `embed::apply_delta_nquads(&mut Graph, inserts, deletes)` (quad-level,
  per-graph; blank nodes by label), and the probes `embed::exists(&Graph) -> bool`,
  `embed::named_graph_exists(&Graph, &Term) -> bool`, `embed::metadata(&Graph) ->
  Metadata { triples, named_graphs }`. `query_json_with_budget` takes a `QueryBudget`.
- Concurrency wrapper (re-exported from the crate root): `GenerationRing` /
  `Generation` / `GraphApplier` / `Writer` (+ `RingConfig`, `WriterConfig`, `PodId`,
  `TimeTravelConfig`) — the SAME `fork → update → publish` + generation-pinning model
  `sparq-server` wraps behind its endpoint. A reader `ring.current()` pins an
  immutable snapshot; the writer publishes new generations without blocking readers.
- **Stability — API tier-1 (proposed-stable):** the proposed semver-stable embedding
  surface in the [API stability & deprecation policy](../../docs/api-stability.md), but
  **NOT yet frozen** — the formal freeze is the maintainer's to ratify on #1248 / #1346
  (pre-`1.0` minor releases MAY still change it). Pin to `sparq_serve::embed` rather
  than reaching into `sparq-core` / `sparq-engine` directly so the freeze, when
  ratified, has one well-defined shape.

## Common recipes

**1. Query forms and result negotiation.** Default result media is SPARQL-JSON. Set
`Accept` to choose (q-value aware, defaults to JSON for SELECT/ASK, N-Triples for
CONSTRUCT/DESCRIBE). <!-- sq-406acc --> An **absent / empty / `*/*` `Accept` gets
that default**; a present `Accept` that names **only unsupported media types without `*/*` is
`406 Not Acceptable`** (Oxigraph parity, w3c/sparql-protocol#40) — sparq no longer silently
falls back to JSON in that case (the EXPLAIN `Accept: text/x-sparq-explain` short-circuits this
and the Graph-Store-Protocol read path keeps its lenient default). A type that the header names
keeps its own weight, also `q=0`; `text/*`, `application/*` and `*/*` speak for the types that it
does not name:

| Query form | Accept | Content-Type returned |
| --- | --- | --- |
| SELECT | `application/sparql-results+json` (default) / `application/sparql-results+xml` / `text/csv` / `text/tab-separated-values` | matching results media |
| ASK | `application/sparql-results+json` (default) / `application/sparql-results+xml` | matching results media (CSV and TSV requests get JSON) |
| CONSTRUCT / DESCRIBE | `application/n-triples` (default) / `text/turtle` / `application/rdf+xml` / `application/ld+json` (the `jsonld` feature — **default-on**) | matching RDF media; N-Triples, prefix-compacting Turtle, RDF/XML, <!-- sq-rt6v --> or JSON-LD: flattened, or the form a `profile` names <!-- sq-oy1f.1/.4 --> |

**CSV / TSV / XML SELECT bodies stream too** (#5517), with the CONSTRUCT / DESCRIBE contract
below: the engine materialises the `QueryResult`, then the document is written straight into
the chunked body with no row or term buffer, so the serialised bytes (which no row or byte cap
prices) are never held whole, not even for one row with a very large literal. One-chunk results keep their `Content-Length`; `HEAD` stays buffered. The library writers
`sparq_server::results::write_select_{csv,tsv,xml}` write to any `io::Write` and are
byte-identical to `select_to_{csv,tsv,xml}`.

<!-- sq-u79ee (survey §C1 / FINDINGS F21) -->
Per the W3C SPARQL Results TSV format, the **TSV** serialiser abbreviates an
`xsd:integer` / `xsd:decimal` / `xsd:double` / `xsd:boolean` literal whose lexical form is
a valid Turtle token to its **bare** token (no quotes, no `^^datatype`) — e.g. `30`, `2.2`,
`1.0E6`, `true`; everything else (incl. integer/decimal *subtypes* like `xsd:negativeInteger`
and custom datatypes) stays quoted + typed, and `xsd:string` keeps the implicit-datatype short
form. The bare token is the literal's **own** lexical form, so a data-sourced literal
round-trips its original spelling (`"1.0E6"^^xsd:double` → `1.0E6`, not canonicalised);
**computed** numerics arrive already in the engine's canonical form, so they serialise
canonically. **CSV** writes each value's bare lexical string (datatype/lang dropped — lossy by
spec); **JSON/XML** carry the full term (value + datatype) unchanged.

<!-- sq-7d3dj.34.2 -->
**SELECT-JSON streams (TTFB).** For `application/sparql-results+json` SELECT requests, a
blocking worker feeds a bounded channel so headers and early solutions can arrive during
serialisation. After admission, a plain `SELECT` or `ASK` over one basic graph pattern whose
join fits a small fixed work cap skips the worker and is answered from the in-memory indexes with
the same buffered response. Without `ORDER BY` its rows can come in another order than the
worker's. Filters, modifiers, datasets, triple terms and mapped or compressed indexes always
use the worker. With a small pending update set, an inline join can still use unchanged
predicates if all required ranges are borrowed. Variable predicates require a clean store.
With a row or byte limit, the inline join checks each step's row count and the bytes of its
full ID table, including the final step. If either limit is exceeded, the engine evaluates the
query under the same limits and decides the response. An `ASK` for one triple of IRIs remains
a plain lookup under any limit. A single-chunk result keeps its
`Content-Length`. Larger results stream without a declared length.

A scan or a large final hash, merge or index probe join can send solutions during
evaluation. Row filters, projection, DISTINCT, REDUCED, OFFSET and LIMIT can operate
on blocks, including across UNION branches. The worker uses the ordinary plan's
probe order. Use `ORDER BY` for a particular ordering. Sorting, grouping, OPTIONAL
and plans that may retry under a row or byte cap finish evaluation before delivery.

The server can still return `400`, `413` or `503` for a failure detected before the first
chunk. Once a multi-chunk response has started, a later cap or deadline can only
truncate the body. A `200` status alone does not establish completeness.

<!-- sq-7d3dj.26 -->
**Truncation safety (the invariant).** *A client MUST NOT be able to mistake a truncated stream
for a complete result.* Two mechanisms enforce it, the second strictly on top of the first:

1. **The document is never closed on a truncation.** A complete `sparql-results+json` body ends
   with `]}}`. The server WITHHOLDS the document-closing chunk until the engine confirms it
   produced the whole result, and DROPS it on any mid-stream abort — so a truncated body is not
   valid JSON and any conformant parser errors instead of silently accepting a short result.
   This is the floor guarantee and it needs no client opt-in.
2. **The reason is reported out of band.** A client that sends `TE: trailers` gets a `Trailer`
   response header plus, after the last data chunk, either `X-Sparq-Complete: true` or
   `X-Sparq-Truncated: <reason>` where the reason is `deadline` | `max-rows` | `max-bytes` |
   `cancelled` | `snapshot-pressure` | `panic` | `error` — the same classification the pre-first-byte path maps to
   `503`/`413`. A client that did NOT negotiate trailers instead sees the chunked stream abort
   **without its terminating zero-length chunk** (a transport error), since hyper would drop a
   trailers frame for it anyway.

A worker that dies mid-result (an engine panic) is treated as a truncation, not a completion:
the completeness claim is only ever made when the engine itself returned success. **A
well-formed, correctly-terminated SHORT `200` is a forbidden outcome** — `--max-results` remains
an honest refusal, never a silent truncation, and hitting it mid-stream drops the closing `]}}`
rather than emitting a clean short document. Only a client that asks for it gets part of an answer:

**Partial answers (`partial=true`).** Add the parameter to a SELECT with JSON results, in the URL
or the form body (the body wins). If the deadline, `--max-results`, `--max-query-rows` or
`--max-query-bytes` stops the query after its first rows, the response is a `200` with a complete
document. Its last member says why it stopped and how to go on:

```sh
curl -G http://127.0.0.1:3030/sparql --data-urlencode 'query=SELECT ?s ?o WHERE { ?s <http://ex/p> ?o }' \
     --data-urlencode 'partial=true'
# {"head":…,"results":{"bindings":[…]},"partial":{"reason":"max-rows","next":"1-…","rows":1000}}
```

- `reason` is `deadline`, `max-rows` or `max-bytes`, and `rows` counts the rows of this part. A
  complete answer ends with `"partial":false`.
- Send the same query with `partial=<next>` for the next part. The parts, joined in order, are the
  complete answer. `LIMIT` and `OFFSET` apply to all of it together.
- `next` is `null` if the rest can't follow: the query calls `RAND`, `UUID`, `STRUUID`, `NOW`,
  `BNODE`, `SERVICE` or an extension function or aggregate, or a `DISTINCT` reached a row or byte
  cap that also counts the rows it has seen.
- A token holds for its query, dataset and store version. A malformed token, or one for another
  query, is a `400`. Once the server no longer retains the version (see generation pins), and after a
  restart or restore, it is a `410`: start again. A token grants nothing, as each request is
  authorised on its own.
- Every part evaluates the query again up to its last join, then passes over the rows that were
  delivered. A part without rows is not an answer, so a query whose joins alone exceed a limit gets
  the usual `503` or `413`, and so does a sorted or grouped answer that doesn't fit the caps.
- `--max-results` is the size of a part. Without `--max-query-rows` it also limits the evaluation,
  so set a larger `--max-query-rows` for sorted answers that are longer than a part.
- The query stops shortly before the deadline, so that the document can be closed in time.
- `X-Sparq-Truncated` still gives the reason: as a trailer, or as a header if the part fits one
  chunk. `X-Sparq-Complete` is sent only for the last part. A cancelled or failed query, and a client
  that stops reading, still cut the body off as described above.
- `ASK`, `CONSTRUCT`, `DESCRIBE`, other result formats and EXPLAIN answer `400`.

<!-- sq-0kq6k -->
**CONSTRUCT / DESCRIBE bodies stream (TTFB).** The RDF-graph response body is written through a
chunk sink instead of being rendered into one whole document `String` first, so the first
subject blocks reach the socket before the last triple is rendered. The two response shapes
match the SELECT-JSON path: a result that fits **one 64 KiB chunk** is returned buffered with a
`Content-Length` (unchanged wire shape for every small CONSTRUCT); a larger one streams under
**chunked transfer-encoding** with **no `Content-Length`**. Turtle, N-Triples and RDF/XML stream
genuinely; **JSON-LD does not** (a JSON-LD document is node-merged, so its writer still builds
the whole document before writing). `HEAD` deliberately stays on the buffered path so it can
keep advertising the `Content-Length` a `GET` would have carried.

Unlike the SELECT stream, the status is **never** committed early: the engine materialises the
whole result graph before serialisation starts, so a budget / deadline / evaluation failure is
always known before the first byte and is always a clean `413` / `503` / `500`. Two things can
still stop a graph body that has started streaming, and both **abort the chunked body** (no
terminating chunk) rather than end it as if complete: the RDF/XML writer refusing a predicate it
cannot encode (e.g. `rdf:about`), and a client that stops reading past the read deadline.

**Stalled readers are bounded.** A streamed body (any SELECT format, or CONSTRUCT / DESCRIBE) hands
chunks to a small bounded channel. A client that stops reading without disconnecting makes the
worker wait, but only until `query_timeout` + the 2 s grace (or a `DELETE /queries/{id}` cancel);
then the worker gives up and frees its blocking thread and the result it holds. Each streaming
worker also holds one of `max_concurrent` streaming slots until it exits, so a pile-up of slow
readers is shed with `429` instead of exhausting the blocking pool.

**Slow readers and old generations.** CONSTRUCT / DESCRIBE and CSV / TSV / XML results release
their store generation before the first byte is sent. A JSON SELECT reads the store while it
serialises, so a slow reader can keep a generation in memory after writes have superseded it.
When that happens (the ring has dropped the generation and the client has not taken a chunk for
one 50 ms poll), the worker buffers the rest of the result, up to 8 MiB or `max_query_bytes` if
that is smaller, releases the generation as soon as evaluation ends, and sends the buffered bytes
at the client's pace.

A result that does not fit is sent while it is evaluated, and what happens depends on the client:

- **It keeps accepting bytes, however slowly:** nothing here cuts it off. Any bytes accepted
  restart the time.
- **It pauses,** accepting nothing for `stale_stream_timeout` (`--stale-stream-timeout`, default 60
  seconds) after the generation was superseded: it needs one of the `max_stale_streams` permits
  (default 4), and returns it when it reads again. If none is free, the body is truncated with
  reason `snapshot-pressure`, signalled like every other truncation (see above): the
  `X-Sparq-Truncated` trailer, or an aborted chunked stream (a stream reset on HTTP/2), and never
  a document that parses. Retry the query, or read faster and process afterwards.

`--stale-stream-timeout 0` turns the limit off, so that no client is truncated for this reason.
`--max-stale-streams 0` is the strictest setting: no client may pause for longer than the limit.

The trade-off is memory. A generation shares unchanged data with its successors, so holding one
costs what the writes since have replaced, up to a whole copy after the store has been compacted. A
stream that is reading, has a permit, or runs with the limit off holds its generation until its
result is evaluated or `query_timeout` ends it, so with the query timeout off or raised, up to
`max_concurrent` slow streams can each hold one. The buffers add at most 8 MiB × `max_concurrent`.
Clients that keep up, and all clients of a store that is not being written, are not affected.

"Accepted" means acknowledged by the client's network stack, which is all a server can see: a client
that takes less from its own receive buffer within the limit than its system waits for before asking
for more looks paused. On an HTTP/2 connection, bytes accepted for any of its streams count.
`sparq_server::serve` and `serve_tls` count the bytes on Unix; over HTTP/3, on other systems, or
under a listener of your own, progress shows in coarser steps, so allow more time for very slow
clients.

The buffered library writers `sparq_server::graph::triples_to_{ntriples,turtle,rdfxml}` return
`Result<String, String>`: a writer refusal is an `Err`, never a truncated document.

Honest scope: this is a **TTFB and allocation** change, not a measured peak-RSS win. Peak
process RSS on a large CONSTRUCT is dominated by materialising the result `Vec<Triple>` (and the
solutions it is instantiated from), which both paths do — see
[`bench/construct-stream/README.md`](../../bench/construct-stream/README.md) for the harness and
the first-read finding.

<!-- sq-7d3dj.34.1 -->
**Single parse for JSON SELECT and ASK.** For a direct query body or a `query=` form,
the server keeps the parse used to classify the request. After authorization and generation
selection it applies any protocol dataset override to that algebra, preserving SPARQL
`VERSION` declarations. GET and HEAD parse after authorization. Ordinary JSON SELECT and ASK
execution uses `query_json_stream_prepared_with_budget` for streamed SELECT and
`ask_prepared_with_budget` for ASK.
The parse belongs to one request. EXPLAIN and other renderers can parse the query text again.

```sh
curl -G http://127.0.0.1:3030/sparql -H 'Accept: application/sparql-results+xml' \
     --data-urlencode 'query=SELECT ?s WHERE { ?s ?p ?o }'
# prefix-compacting Turtle:
curl -G http://127.0.0.1:3030/sparql -H 'Accept: text/turtle' \
     --data-urlencode 'query=CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }'
# RDF/XML:
curl -G http://127.0.0.1:3030/sparql -H 'Accept: application/rdf+xml' \
     --data-urlencode 'query=CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }'
# JSON-LD (flattened) — default-on, works on the standard build: sq-oy1f.1/.4
curl -G http://127.0.0.1:3030/sparql -H 'Accept: application/ld+json' \
     --data-urlencode 'query=CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }'
# For framed output, save {} in frame.jsonld and start the server with
# --jsonld-document http://ex/frame frame.jsonld
curl -G http://127.0.0.1:3030/sparql \
     -H 'Accept: application/ld+json;profile="http://www.w3.org/ns/json-ld#framed"' \
     -H 'Link: <http://ex/frame>; rel="http://www.w3.org/ns/json-ld#frame"' \
     --data-urlencode 'query=CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }'
```

> **HTTP `QUERY` method (sq-b3df9, w3c/sparql-protocol#40, epic sq-my8wd) — query-only,
> Oxigraph-interop.** `/sparql` accepts the registered HTTP `QUERY` verb in addition to
> GET/POST. It is a new INPUT path that feeds the SAME query execution + Accept negotiation as
> POST, so all the result-media rows above apply unchanged. Mirroring Oxigraph
> (`("/sparql", "POST" | "QUERY")`, `let is_query = method == "QUERY"`):
> - **Send the query** as the raw `application/sparql-query` body (preferred), OR as the
>   `query=` value of an `application/x-www-form-urlencoded` body. No other Content-Type is
>   accepted (else **415**); missing Content-Type is **415**.
> - **Dataset graphs** (`default-graph-uri` / `named-graph-uri`) ride the **URL query string**.
>   A form may name more of them in its body, as with POST.
> - **Query-only:** an `update=` form field is a **400** and an `application/sparql-update`
>   body is a **415** (it is not a valid operation under QUERY). Use POST for an update.
> - It enforces the SAME auth / egress gates as GET/POST (a QUERY is a read — gated by
>   `--auth-token-read`). It does **not** emit `Cache-Control` / `Content-Location` headers
>   (Oxigraph does not either).
> ```sh
> curl -X QUERY 'http://127.0.0.1:3030/sparql?default-graph-uri=http://ex/g1' \
>      -H 'Content-Type: application/sparql-query' \
>      -H 'Accept: text/csv' \
>      --data 'SELECT * WHERE { ?s ?p ?o }'
> ```

<!-- sq-jaj38: comment separates the two adjacent blockquotes (markdownlint MD028). -->

> **SPARQL 1.1 Protocol conformance lane (sq-jaj38, epic sq-my8wd) — what is ratcheted.** The
> protocol surface above is now covered by a dedicated W3C **SPARQL 1.1 Protocol (HTTP)**
> conformance suite in `sparq-conformance` (opt-in `http-protocol` feature, OFF by default; it
> reuses the in-process loopback server — `sparq_server::serve` on an ephemeral `127.0.0.1:0`
> port — and drives RAW HTTP at the bound port, NOT the federated SERVICE transport, so it does
> not touch the engine's egress allowlist). It ratchets a MEASURED PASS floor over: query via
> GET / POST-urlencoded / POST-direct, the `QUERY` method, update via POST, the
> `default-graph-uri` / `named-graph-uri` overrides, SELECT/ASK negotiation (SRJ / SRX / CSV /
> TSV), a **present-but-unsatisfiable `Accept` → 406 Not Acceptable** (Oxigraph parity,
> w3c/sparql-protocol#40 — <!-- sq-406acc --> formerly a divergence, now a genuine
> PASS that raised the floor 20→21), and the **200 / 400 / 405 (with `Allow`) / 406 / 415**
> status codes. **Honest boundary:** two behaviours remain DOCUMENTED DIVERGENCES (reported
> separately, NOT summed into the floor, so they never inflate the conformance number): an
> **absent / `*/*` `Accept` defaults to SPARQL-results JSON** (a W3C-permitted default
> representation — only a *present-but-unsatisfiable* `Accept` is a 406), and an **ASK with
> `Accept: text/csv` falls back to a JSON boolean** (CSV/TSV have no boolean serialisation). Run
> it with
> `cargo test -p sparq-conformance --features http-protocol --test http_protocol_suite`; the row
> is in the central scoreboard (`W3C SPARQL 1.1 Protocol (HTTP)`). The same test target sends the
> W3C's own protocol and Graph Store manifests, after `scripts/fetch-conformance.sh` (row
> `W3C SPARQL 1.1 Protocol and Graph Store manifests`).

<!-- sq-1uuxz: comment separates the two adjacent blockquotes (markdownlint MD028). -->

> **Service Description + Graph Store Protocol conformance lane (sq-1uuxz, epic sq-my8wd) — what
> is ratcheted.** The federation-descriptor + GSP write surfaces (see "Federation discovery" and
> the Graph-Store-Protocol section below) are covered by a dedicated **SD + GSP** conformance suite
> in `sparq-conformance` (opt-in `federation-descriptors` feature, OFF by default; it reuses the
> in-process loopback server — `sparq_server::serve` on an ephemeral `127.0.0.1:0` port, stood up
> with the server's `federation-descriptors` runtime flag ON — and drives RAW HTTP at the bound
> port, so it does not touch the engine's egress allowlist). It ratchets a MEASURED PASS floor
> over **(A) the Service Description** (`GET /sparql` with no query): the `sd:Service` advertises
> exactly the result/input formats (SRJ/SRX/CSV/TSV + Turtle/N-Triples/RDF-XML/JSON-LD), the query/update
> languages, the SPARQL versions (`sd:supportedVersion` 1.0/1.1) and `sd:BasicFederatedQuery`
> that the server GENUINELY implements — **no over-advertising** (each advertised result format is
> cross-checked against a real SELECT or CONSTRUCT request) — and **(B) the Graph Store
> Protocol**: a GET/PUT/POST/DELETE round-trip on a named graph
> (indirect `?graph=<iri>` + direct `/graphs/<path>`) and the default graph (`?default`), VERIFYING
> store state after every op (PUT→GET-back-equal; PUT replaces; POST merges; DELETE removes;
> **200/201/204/400/404/405 (with `Allow`)/415**). **Honest boundary:** a GSP read of an ABSENT
> named graph is **200 + empty graph, NOT 404** (GSP-permitted — sparq treats an empty graph as
> existing); this is a DOCUMENTED DIVERGENCE, reported separately and NOT summed into the floor. Run
> it with `cargo test -p sparq-conformance --features federation-descriptors --test sd_gsp_suite`;
> the row is in the central scoreboard (`SPARQL 1.1 Service Description + Graph Store Protocol`).

<!-- sq-b3df9: comment separates the two adjacent blockquotes (markdownlint MD028). -->

> **JSON-LD content negotiation (`jsonld` feature — default-on, sq-oy1f.4).** The
> server speaks `application/ld+json` out of the box (the `jsonld` feature is in the default set —
> a maintainer-directed exception to opt-in-by-default). `application/ld+json` joins the
> q-value-aware RDF negotiation in BOTH directions: a CONSTRUCT/DESCRIBE or a Graph-Store-Protocol
> read with `Accept: application/ld+json` is served as the engine's *flattened* JSON-LD (a
> `{"@graph": […]}` node-object document that `toRdf`-round-trips to the same graph), and a GSP
> `PUT`/`POST` with `Content-Type: application/ld+json` is parsed into the store via the engine's
> JSON-LD parser (a body nesting arrays and objects about 128 levels deep, or chaining `@context` term
> definitions that long, is a `400`). Toggleable off via `--no-default-features --features server`: then
> `application/ld+json` is unrecognised — a Graph Store read that accepts only it falls back to a
> supported graph format, a CONSTRUCT/DESCRIBE is a `406`, and a write body in it is a plain `415`
> — byte-identical to a JSON-LD-disabled build. The service description lists JSON-LD as a result
> and input format exactly when the feature is built.
>
> **Document forms.** A `profile` on the range that wins the negotiation picks the form of a
> CONSTRUCT / DESCRIBE result or Graph Store read, and the response `Content-Type` names it. The
> first known profile of a space-separated list counts; without one the answer stays flattened.
>
> | `http://www.w3.org/ns/json-ld#…` | document |
> |---|---|
> | `expanded`, `flattened` | that form |
> | `compacted` | compacted against the context of `Link: <iri>; rel="http://www.w3.org/ns/json-ld#context"`, which the document then references; without the link, compacted with the common prefixes |
> | `framed` | framed by `Link: <iri>; rel="http://www.w3.org/ns/json-ld#frame"`, which is required |
>
> A link with an `anchor` is ignored. Successful graph answers carry `Vary: Accept, Link`
> with `jsonld` or `Vary: Accept` without it.
>
> The server **never fetches** a context or frame. An IRI resolves only to a file the operator gave
> with `--jsonld-document IRI PATH` (or `ServerConfig::jsonld_documents`), read once at startup; the
> same holds for contexts those files reference. Anything else is a `400` carrying the JSON-LD error
> code, such as `loading remote context failed`, `multiple context link headers` or `invalid frame`,
> before the query runs. A context or frame that cannot represent the graph, or that needs more work
> than the processor allows, is also a `400`. A JSON-LD write body still cannot name a context by IRI.

<!-- sq-7d3dj.30.13: comment separates the two adjacent blockquotes (markdownlint MD028). -->

> **Default-on algebra rewrite (`algebra-rewrite` feature — sq-7d3dj.30.13).** The
> server's default set also lights sparq-engine's pre-execution algebra rewrite pass (#1735): a
> result-equivalent `FILTER(?v = <iri>)` IRI-constant folding + `FILTER(!bound)` anti-join applied
> at parse time, so the shipped server executes the same plans the CLI and the canonical benchmarks
> measure. IRI constants only (a literal equality is never rewritten — the `sq-lr2ii` avoidance
> contract); zero new dependencies. Drop it with `--no-default-features --features server,jsonld`
> for an explicitly rewrite-dark build; the sparq-engine LIBRARY default remains OFF for lean
> library consumers.

<!-- sq-7d3dj.30.15: comment separates the two adjacent blockquotes (markdownlint MD028). -->

> **Default-on DPccp join-order planner (`dp-planner` feature — sq-7d3dj.30.15).** The
> server's default set also lights sparq-engine's DPccp planner (sq-7d3dj.30.5): a connected BGP
> with 3 or more patterns that fits the connected-subgraph budget is planned as a cost-optimal
> BUSHY join tree instead of by greedy GOO. It is DEFAULT-ON once compiled, so every request gets
> it with no explicit install, and it is result-equivalent — only join ORDER changes, never the
> answer. This closes the gap where sq-7d3dj.30.5 lit the planner in `sparq-cli` alone, which made
> an HTTP-measured query plan differently from the CLI-measured one the canonical benchmarks use.
> Zero new dependencies. Drop it with `--no-default-features --features server,jsonld` for an
> explicitly greedy-GOO build; the sparq-engine LIBRARY default remains OFF for lean library
> consumers.

<!-- value-join: comment separates the two adjacent blockquotes (markdownlint MD028). -->

> **Default-on equality value join (`value-join` feature).** A `FILTER(?a = ?b)` across
> disconnected pattern groups can use a hash join, including for ASK and LIMIT. Date
> and dateTime keys retain exact fractional seconds and timezone presence. The original
> FILTER rechecks candidates. Both `--max-query-rows` and `--max-query-bytes` apply to
> each input, the hash index and the cumulative pairs considered by each join, including
> exact fallback comparisons and pairs rejected by filters. If they exceed a cap, eligible
> queries retry once with the original plan. ANALYZE honors the cap under a deadline alone. A count marked `stopped at cap` has no q-error.

The default feature `sep-0002` lets queries calculate with dates, times and durations
([rules](../sparql-query/SKILL.md)).

**2. EXPLAIN a query plan (no execution) or analyze (execute + per-operator trace).**
`text/plain` response. Use `explain` / `explain=plan` (or `Accept: text/x-sparq-explain`)
for the dry run, `explain=analyze` to run + trace (SELECT/ASK only):

```sh
curl -G 'http://127.0.0.1:3030/sparql?explain=true' \
     --data-urlencode 'query=SELECT * WHERE { ?a <http://ex/knows> ?b . ?b <http://ex/age> ?age }'
```

**Structured plan tree (`explain-json` feature, default-on for the server binary —
sq-ixc3.19).** `Accept: application/x-sparq-explain+json` answers the SAME `explain` /
`explain=analyze` surface with the typed plan tree (`explain_json::PlanNode`) as camelCase
JSON — per operator `{"operator", "estimated", "actual", "nanos", "qError", "children"}`
(the sq-jbqh4 schema contract the GUI plan explorer renders; `qError` =
max(est/actual, actual/est)). Like the text CT, the JSON `Accept` alone requests a
plan-only explain. A `--no-default-features --features server,…` build answers it **406**
(the text explain still works) so clients degrade explicitly, never mis-parse text as JSON:

```sh
curl -G -H 'Accept: application/x-sparq-explain+json' \
     'http://127.0.0.1:3030/sparql?explain=analyze' \
     --data-urlencode 'query=SELECT * WHERE { ?a <http://ex/knows> ?b . ?b <http://ex/age> ?age }'
```

**3. Generation-pinned snapshot reads (DEFAULT build — `sq-ci2d6`).** Successful queries and updates at `/sparql`
carry the `Sparq-Generation` header (the generation the response was produced against; an
update's `204` carries the generation *containing* the write — the read-your-writes token).
Capture it and pin a later read with `?generation=N` (URL param or url-encoded body — body wins)
to get an **immutable snapshot** of the store as of that generation. This is available with **no
feature enabled**: the pin is bounded to the generation ring's **concurrency-retention window** —
the last **K = 4** generations older than current are always kept (`sparq_serve::ring::DEFAULT_RETAIN`;
`RingConfig::retain`). That is exactly the window that makes **multi-request `LIMIT`/`OFFSET`
pagination snapshot-consistent**: pin one generation, page it, and the pages union to the
single-shot result at that generation even if writes interleave (with a deterministic order —
add `ORDER BY`, or rely on the stable order over the immutable snapshot):

```sh
# read-your-writes: capture the generation an update lands in (default build — no feature)
G=$(curl -si http://127.0.0.1:3030/sparql -H 'content-type: application/sparql-update' \
      --data 'INSERT DATA { <http://ex/a> <http://ex/p> <http://ex/b> }' \
      | grep -i sparq-generation | tr -d '\r' | awk '{print $2}')
# page a large read pinned to that generation — page 1, then page 2, still consistent
# even if another client writes between the two requests:
curl -G http://127.0.0.1:3030/sparql --data-urlencode "generation=$G" \
     --data-urlencode 'query=SELECT ?child WHERE { <http://ex/a> <http://ex/p> ?child } ORDER BY ?child LIMIT 1000 OFFSET 0'
curl -G http://127.0.0.1:3030/sparql --data-urlencode "generation=$G" \
     --data-urlencode 'query=SELECT ?child WHERE { <http://ex/a> <http://ex/p> ?child } ORDER BY ?child LIMIT 1000 OFFSET 1000'
```
**Honest boundary (the retention contract).** The default window is bounded by the ring's
*concurrency* retention (K = 4), **not** a durable history: a pin more than K generations behind
current has **aged out** → `410 Gone` (the snapshot is gone; re-read the current generation and
restart pagination — the server **never** silently substitutes a different generation). If a
pagination sweep must survive more than K interleaved writes, build with the opt-in **`time-travel`**
feature, which EXTENDS retention (`--time-travel-generations N`, `--time-travel-max-age SECS`) so
`?generation=N` reaches far older snapshots — same header/pin mechanics, wider window:

```sh
cargo run -p sparq-server --features time-travel -- data.ttl --time-travel-generations 32
```
Status: aged-out generation → `410 Gone`; never-published / unparsable / pinning an
*update* (an update always applies to current) → `400`. All identical in both feature states —
`time-travel` only changes how far back a pin can reach.

**4. WebSocket subscriptions (SEPA-style live SELECT).** Connect to
`ws://127.0.0.1:3030/subscriptions`, send `subscribe`, get `subscribed` + an initial
`notification` (sequence 0 = full result as `addedResults`), then added/removed bindings
diffs when the result changes. Rapid commits can share one notification:

```text
client:  {"subscribe": {"query": "SELECT ?s WHERE { ?s <http://ex/age> ?o }", "alias": "ages"}}
server:  {"subscribed": {"id": 1, "alias": "ages"}}
server:  {"notification": {"id": 1, "sequence": 0, "alias": "ages", "addedResults": {…full result…},
                           "removedResults": {"head":{"vars":["s"]},"results":{"bindings":[]}}}}
         …POST /sparql update commits…
server:  {"notification": {"id": 1, "sequence": 1, "alias": "ages", "addedResults": {…}, "removedResults": {…}}}
client:  {"unsubscribe": {"id": 1}}
server:  {"unsubscribed": {"id": 1}}
```
`addedResults`/`removedResults` are each full SPARQL-JSON results objects. Refusals and
failed re-evaluations come back as `{"error": {"message": …, "id"?: n, "alias"?: …}}`.

sq-cxk5: when `--auth-token-read` is set, the upgrade is gated behind the read
token (`401` before upgrade otherwise). A non-browser client sends `Authorization: Bearer
<TOKEN>` on the handshake; a **browser** (which cannot set WS handshake headers) passes it as
a subprotocol: `new WebSocket("ws://host/subscriptions", ["bearer." + token])`. The server
takes the substring after the `bearer.` prefix as the token, validates it (constant-time),
and echoes the subprotocol back per RFC 6455. With no read token configured, the upgrade is
open (back-compatible).

**4b. SSE subscriptions (`text/event-stream`).** sq-bxog: the SAME subscription
engine over Server-Sent Events, for clients that prefer a plain HTTP GET stream to a
WebSocket. `GET /subscriptions/sse?query=<SELECT>[&alias=<x>]` opens one subscription per
stream (the query is in the query string — SSE is one-way, so there is no `subscribe`/
`unsubscribe` frame; close the stream to unsubscribe). The events carry the SAME JSON as
the WS path — only the framing differs (`event:` / `data:` / `id:` lines, blank-line
terminated, `: ping` keep-alive comments hold idle connections open). The SSE `id:` mirrors
the per-subscription `sequence`.

```sh
curl -N -G http://127.0.0.1:3030/subscriptions/sse \
  --data-urlencode 'query=SELECT ?s WHERE { ?s <http://ex/age> ?o }' --data-urlencode 'alias=ages'
```
```text
event: subscribed
data: {"subscribed":{"id":1,"alias":"ages"}}

event: notification
id: 0
data: {"notification":{"id":1,"sequence":0,"alias":"ages","addedResults":{…full result…},"removedResults":{…empty…}}}

  …POST /sparql update commits…
event: notification
id: 1
data: {"notification":{"id":1,"sequence":1,"alias":"ages","addedResults":{…},"removedResults":{…}}}
```
sq-cxk5: like the WS path, when `--auth-token-read` is set this GET is gated
behind the read token via the `Authorization: Bearer <TOKEN>` header (it is a plain GET, so
the header is the only auth channel — no WS subprotocol) — `401` before the stream opens
otherwise. A registration refusal (missing/non-SELECT/malformed `query` → `400`; capacity/budget →
`503`) is returned as a normal `{"error":"…"}` JSON HTTP response BEFORE the stream opens —
SSE cannot set a status once the stream is flowing. A later re-evaluation failure ends the
stream with a final `event: error` frame. Both transports share one registry + change
source, so the per-conn / server-wide subscription caps and the `sparq_active_subscriptions`
gauge count SSE streams and WS subscriptions together.

**5. Graph Store read + write + operational endpoints.** `graph` is one absolute IRI, else the
answer is a `400`. Relative IRIs in the body resolve against the name of the graph, and in a
query or an update without a `BASE` against the URL of the endpoint (`http://host/sparql`).

For the admin examples, substitute your write token for `<TOKEN>`. Run `sparq-server`
from your build directory or put it on `PATH`.

```sh
# READ (GET/HEAD): serialises the addressed graph in the Accept-negotiated RDF syntax
# (default N-Triples; also text/turtle = prefix-compacting Turtle, application/rdf+xml = RDF/XML,
#  and application/ld+json = JSON-LD, flattened or in the form a `profile` names)
curl http://127.0.0.1:3030/sparql/graph?default                 # GSP indirect (default graph)
curl 'http://127.0.0.1:3030/sparql/graph?graph=http://ex/g'     # GSP indirect (named graph)
curl http://127.0.0.1:3030/graphs/whatever                      # GSP direct (request URI is the graph IRI)
curl -H 'Accept: application/rdf+xml' http://127.0.0.1:3030/sparql/graph?default   # RDF/XML read sq-rt6v
curl -H 'Accept: application/ld+json' http://127.0.0.1:3030/sparql/graph?default   # JSON-LD read (--features jsonld) sq-oy1f.1

# WRITE (sq-gxsj): body is RDF, format by Content-Type
#   (text/turtle | application/n-triples | application/n-quads | application/trig
#    | application/rdf+xml | application/ld+json with the default jsonld feature)
# A body in any RDF syntax, or a SPARQL request, that expands to far more text than was sent is a 400:
# XML entities, or one long prefix, namespace, base or subject used many times, or prefixes and bases
# that each extend the one before. So is one that nests RDF 1.2 triple terms more than 128 deep, and
# RDF/XML with more than 1,000 attributes on an element, more than 1,000 namespace declarations in
# scope (fewer if a large document uses them throughout) or elements more than 2,048 deep.
# PUT = REPLACE graph contents (201 if created, 204 if replaced):
curl -X PUT 'http://127.0.0.1:3030/sparql/graph?graph=http://ex/g' \
     -H 'content-type: text/turtle' --data '<http://ex/s> <http://ex/p> <http://ex/o> .'
# JSON-LD is a 400 if it takes far more memory or time to expand than its size warrants, or has
# `@list` or `@set` directly inside a term whose `@container` is `@graph`, or a `@context` that puts a
# keyword together from parts, such as `"@vocab": "@"`.
# POST = MERGE (additive); selector-less POST to /sparql/graph creates a fresh server-named graph
# and names it in the Location header:
curl -X POST 'http://127.0.0.1:3030/sparql/graph?graph=http://ex/g' \
     -H 'content-type: application/n-triples' --data '<http://ex/s2> <http://ex/p> <http://ex/o2> .'
# POST of several files at once (all or nothing; blank nodes stay apart by file):
curl 'http://127.0.0.1:3030/sparql/graph?graph=http://ex/g' \
     -F 'a=@one.ttl;type=text/turtle' -F 'b=@two.nt;type=application/n-triples'
# DELETE = DROP the graph (204; 404 if a named graph is absent; ?default → CLEAR DEFAULT, always 204):
curl -X DELETE 'http://127.0.0.1:3030/sparql/graph?graph=http://ex/g'

# PATCH = atomic, graph-scoped in-place MODIFY (sq-hj4n; 204 on success). Two body dialects:
#   1) application/sparql-update (ALWAYS-ON) — the body IS a SPARQL Update, applied atomically
#      through the same writer, with its WHERE dataset scoped to the addressed graph:
curl -X PATCH 'http://127.0.0.1:3030/sparql/graph?graph=http://ex/g' \
     -H 'content-type: application/sparql-update' \
     --data 'DELETE DATA { GRAPH <http://ex/g> { <http://ex/s> <http://ex/p> <http://ex/o> } } ;
             INSERT DATA { GRAPH <http://ex/g> { <http://ex/s> <http://ex/p> <http://ex/o2> } }'
#   2) text/n3 (Solid N3-Patch, OPT-IN: needs the `n3-patch` build feature AND --n3-patch / SPARQ_N3_PATCH=1;
#      else 415). solid:where must have exactly one solution and every solid:deletes triple must exist, else 409.
#      Include this in data.ttl: <http://ex/alice> <http://ex/name> "Alice" ; <http://ex/age> 30 .
curl -X PATCH 'http://127.0.0.1:3030/sparql/graph?default' \
     -H 'content-type: text/n3' --data-raw '@prefix solid: <http://www.w3.org/ns/solid/terms#>.
@prefix ex: <http://ex/>.
_:p a solid:InsertDeletePatch;
  solid:where   { ?s ex:name "Alice" . };
  solid:deletes { ?s ex:age 30 . };
  solid:inserts { ?s ex:age 31 . }.'

curl http://127.0.0.1:3030/health                               # -> "ok"
curl http://127.0.0.1:3030/metrics                              # Prometheus text exposition (gated by --auth-token-read; sq-9jrx)

# Admin WAL compaction / vacuum for ERASURE-COMPLETENESS (sq-x32t). POST-only; gated by the
# WRITE token. Physically purges data removed by DELETE / DROP (incl. orphaned literal VALUES) from the
# on-disk store so a logical erasure is followed by real erasure. 200 ok; 409 if in-memory
# (no --persist, nothing to purge); 503 on a durable-write error (check server recovery logs):
curl -X POST -H 'Authorization: Bearer <TOKEN>' http://127.0.0.1:3030/admin/compact

# Online consistent-snapshot backup + restore (feature `backup`, default OFF). POST-only, WRITE-gated.
# For the delta example take this snapshot at generation 0, before the first write.
curl -X POST -H 'Authorization: Bearer <TOKEN>' http://127.0.0.1:3030/admin/backup -o snapshot.spqb
# After a write, capture the delta while generation 0 is still retained, before restoring.
curl -X POST -H 'Authorization: Bearer <TOKEN>' 'http://127.0.0.1:3030/admin/backup/delta?from=0' -o d0.spqd
# Restore atomically installs a store rehydrated from that artifact (in-memory; fail-closed):
curl -X POST -H 'Authorization: Bearer <TOKEN>' --data-binary @snapshot.spqb http://127.0.0.1:3030/admin/restore
# On a --persist server, opt into write-through so the restore survives a restart (else 409):
curl -X POST -H 'Authorization: Bearer <TOKEN>' --data-binary @snapshot.spqb 'http://127.0.0.1:3030/admin/restore?persist=true'
# Restore on start (bootstrap a fresh node / PITR base):  sparq-server --restore snapshot.spqb
#   …into a durable store (survives restart):             sparq-server --persist DIR --restore snapshot.spqb --restore-persist
# Stop the server, then restore the base and replay the delta:
sparq-server --restore snapshot.spqb --restore-delta d0.spqd
```

`/metrics` is hand-rolled Prometheus text exposition (no metrics dependency); the
middleware wraps the whole hardening stack, so shed (`429`), body-limit (`413`) and panic
(`500`) responses are counted with the status the client saw:

| Metric | Type | What |
| --- | --- | --- |
| `sparq_http_requests_total{endpoint,status}` | counter | requests by endpoint + response status |
| `sparq_query_duration_seconds` | histogram | wall time of `/sparql` (query + update); buckets 1 ms … 10 s |
| `sparq_active_subscriptions` | gauge | active WebSocket and SSE subscriptions (scrape time) |
| `sparq_graph_triples` | gauge | triples in the published default graph (scrape time) |
| `sparq_updates_total` | counter | successfully applied SPARQL updates |
| `sparq_slow_queries_total` | counter | queries and updates over `--slow-query-ms`, retained or not (only while that is set) |

**`POST /admin/compact` — WAL compaction / vacuum (erasure-completeness, `sq-x32t`).** A logical
`DELETE` / `DROP GRAPH` retracts data from the live view but leaves the superseded bytes in earlier
`--persist` WAL segments (and the dictionary) until a compaction folds the live state into a fresh
base. This admin op does that on demand: it **physically rewrites** the on-disk store to only the
current live triples, with a **re-interned (purged) dictionary**, then **atomically swaps** the
directory (rollback-safe two-rename + WAL truncate; an interrupted swap is healed on the next
open). So a deleted triple's value — including an orphaned **literal value** (e.g. personal data) —
is gone from disk, not just hidden. It runs on the single writer thread strictly **between
batches** (no race with a concurrent write), preserves the live triple set **exactly** (no
generation published; reads keep flowing throughout). **POST-only**, gated by the **write** token
(`--auth-token`), like an UPDATE. Responses: `200` ok; `409` if the server is in-memory (no
`--persist` — there is no on-disk history to purge, so a no-op success would mislead); `503` on a
durable-write error. Reads continue from the published snapshot. Check the server logs for
recovery status; a frozen store refuses further writes until it is reopened. **Offline equivalent:** stop the
server and run `sparq-cli compact <persist-dir>` (see the `cli` skill). **Honest scope:** this
scrubs the engine's own on-disk segments + dictionary; it cannot reach bytes already copied off-box
(filesystem snapshots, COW history, external backups) — those are the operator's responsibility
(see `compliance/privacy/retention-erasure-runbook.md` §7a/§7b).

**`POST /admin/backup` + `POST /admin/restore` — online consistent snapshot backup/restore
(feature `backup`, default OFF; `sq-o5bi`).** An ONLINE point-in-time backup of the live serving
store, distinct from the offline `sparq-cli save` (stop-the-world, index rebuild) and from the
`--persist` per-graph WAL. **`/admin/backup`** pins the CURRENT generation lock-free and serialises
it into a buffer **while serving**. Readers never block the writer and the
writer never blocks readers throughout. The response is **one self-describing artifact** (Stardog
backup-ID model, "Option A"): a small textual header recording the generation number (= the single
writer's seq), the per-pod epoch vectors, the triple count and a body integrity digest, then the
full dataset (default + named graphs) as N-Quads. **`/admin/restore`** imports such an artifact and
**atomically installs** a freshly-built ring+writer rehydrated from it — readers in flight keep
serving from the old store until they release their pin; every read/update after the swap sees the
restored store. **Fail-closed:** a corrupt / truncated / version-mismatched / non-artifact body is
rejected (`400`) and the live store is left **untouched** (the new core is built fully before the
swap). Both routes are **POST-only** and gated by the **write** token (the admin gate). Responses:
backup `200` (`application/octet-stream`); restore `200` on success, `400` on a rejected artifact.
**Single-flight (`sq-fy8ci`):** a restore posted while another is still in flight is rejected
**`409`** (`a restore is already in progress`) instead of being silently serialized behind it by
the writer thread (last-writer-wins) — retry after the first completes. Embedders driving
`AppState::restore_from` directly can claim the same permit via `AppState::try_begin_restore()`
(an RAII `RestoreGuard`; dropping it — even on a panic — releases the permit).

**Restore into a live durable store (`sq-ft7u`).** On a `--persist` server, a plain
`/admin/restore` (no opt-in) is **`409`** — an in-memory-only swap on a durable server would be
silently lost on the next restart (a footgun). Add **`?persist=true`** to write the restore
**THROUGH to the durable directory**, so it **survives a restart** (the on-disk base becomes the
restored image). The durable swap runs **on the single writer thread** (sequenced with updates — no
lock, no race with a concurrent durable commit) and is **crash-safe**: the imported image is written
to a sibling and swapped in with a **two-rename directory swap** (parent dir fsync'd between renames)
that an interrupted crash heals deterministically (`Graph::restore_into_durable` reuses the exact WAL
compaction swap + `recover_compaction` healer). **Fail-closed throughout:** the artifact is imported
+ validated **before** any on-disk change, so a corrupt artifact is `400` with the durable store
**untouched** and no swap-sibling leftovers. A swap I/O error is recovered at once under the
store's lock: rolled back, the OLD store is intact and the writer appends to it; completed, the
restore succeeded. Only if neither works is the durable graph frozen (every later update refused
until a restart re-opens the directory, which heals it to old-or-new); the writer stays alive. If
the swap completes but a restored named graph cannot be opened, the directory holds the restored
data while reads keep the data from before it; updates and `/admin/compact` are then `503` until a
restore succeeds or the server restarts. Every durable-store failure is `503`, and the server log
says which case it was. A
store whose parent directory is not writable (no `<dir>.lock` beside it) serves, but its restores
and compactions are refused: they rename the directory. `?persist=true` on an **in-memory** server is `409` (no durable dir). **Restore-on-start:**
`--restore <FILE>` / `SPARQ_RESTORE` seeds the in-memory store before binding (bootstrap for
horizontal-scaling stage-2 + PITR base); with `--persist DIR` it is **refused unless** you add
**`--restore-persist`** / `SPARQ_RESTORE_PERSIST=1`, which writes the artifact through to `DIR`
crash-safely on start. **Honest scope:** **at-rest encryption of the artifact is out of scope** — the
integrity digest detects accidental corruption, not tampering, and is not a confidentiality or
authenticity guarantee; protect the artifact at the storage tier.

**`POST /admin/backup/delta?from=N` + `--restore-delta` — incremental change-stream / PITR
(same `backup` feature; `sq-bu1a`).** The Option-A backup above is the BASE half of a
point-in-time-recovery story; this is the incremental companion. **`/admin/backup/delta`** returns
a single self-describing **delta artifact** (distinct magic `SPARQ-BACKUP-DELTA`) keyed off the
generation/writer-seq: a header recording the `from-generation` N → the current `to-generation`
plus the per-pod epoch vector at `to`, then the **quad-set change** (inserted + deleted quads, each
as N-Quads) between those two generations. `from` must still be **retained** by the ring — without
the `time-travel` feature only the last few generations (the concurrency window) are retained, so a
`from` older than that is `410 Gone` (widen retention with `time-travel`); a missing/invalid `from`
is `400`. To recover to a chosen point, restore the base then **replay the delta chain forward**:
`sparq-server --restore base.spqb --restore-delta d0.spqd --restore-delta d1.spqd …` (oldest
first, or set `SPARQ_RESTORE_DELTA` to a list of paths separated as in `PATH`). **Fail-closed:** a corrupt / version-mismatched / out-of-order /
gapped delta aborts the whole recovery and the live store is untouched (import + full replay happen
before any swap). **Honest scope:** deltas are **same-lineage** only — the chain must be the writer
history of that base (blank-node labels are stable within a lineage, which is what the quad-set diff
relies on); cross-lineage diffing is unsupported. At-rest encryption is out of scope, same as the
base.

**Durable, replayable change-data-capture stream (`sparq-serve` feature `change-stream`,
default OFF; `sq-b4fns`, gh-906).** Where the delta above is the PITR *backup* companion, this is
a **continuous CDC stream** in the Amazon-Neptune-Streams shape: `sparq_serve::change_stream::ChangeLog`
records **every** commit as one ordered, monotonically-sequenced **change record** —
`(seq, generation, timestamp, +inserts / −deletes as N-Quads)` — to a **segmented, fsync'd
append-only log on disk**. A consumer `poll(from_seq)`s from any offset and **replays after a
process restart** (`ChangeLog::open` re-reads the segments, recovers a torn tail, and resumes at the
next seq) — a raw durable cross-service feed (replication / live downstream index / triggers),
distinct from the *ephemeral* in-process WebSocket/SSE subscriptions (a disconnect misses every
change). Same N-Quads same-lineage quad-set diff + fail-closed FNV-1a digest as the backup family
(no new dependency; no HTTP/async in the library). At-rest encryption + authenticity are out of
scope, same as the backup family. **Retention/truncation (`sq-n9s4d`)**: `ChangeLog::apply_retention`
(and the deterministic `apply_retention_at`) drops whole OLD segments — oldest-first, never the
active segment, never a partial segment — under a `RetentionPolicy` composing a consumer-ack
watermark (a HARD safety bound: any unacked record keeps its segment), `max_age`, and
`max_total_bytes` pressure; the default policy is a no-op and nothing is ever dropped implicitly.
A `poll` from a trimmed-away offset **fails closed** (never a silent skip) — consumers resume from
`ChangeLog::first_seq`.
**External-broker sink (`sq-l6zks`, gh-3216) — the separate, heavier `sparq-serve` opt-in
`change-sink` (default OFF, implies `change-stream`).** `change_sink::ChangeSink` is the pluggable
broker seam; `BrokerRelay::open(dir, consumer, sink, config)` + `pump()` is the resumable pump from
that durable log to a sink, carrying a **durable delivered-through watermark** (persisted as
`changesink-<consumer>.offset` beside the segments) so a restarted process resumes rather than
replays. Delivery is **at-least-once** — the watermark is persisted after the sink's `flush`, so
consumers dedupe on `sequenceNumber`; the partition key is CONSTANT per stream so a partitioned
broker preserves commit order; a re-base gap record is delivered as an explicit `"op": "REBASE"`
entry, never as an empty commit. The relay runs **off the writer thread** (a broker outage stalls
the relay, never commits), and feeding `delivered_through_seq()` into
`RetentionPolicy::acked_through_seq` keeps retention from trimming past it (a trimmed watermark
fails the pump closed). One in-tree sink ships — `NatsSink` (core NATS over plain TCP, std-only,
**no TLS**). After an error it sends nothing more: connect again and replace it through
`BrokerRelay::sink_mut`. There is deliberately **no in-tree Kafka client**: Kafka (and TLS/SASL/retries) is
reached by implementing `ChangeSink` over the host's own client, so no broker client and no async
runtime enter the library-first crate. Payloads are plaintext, unsigned JSON — same boundary as the
backup family — so pointing a relay at a broker is a data-egress decision.
**Recording seam (`sq-bdaw5`):** install `ChangeLog::into_commit_hook(on_error)` via
`Writer::spawn_with_commit_hook` and every commit-publish is recorded **on the writer thread** —
one append+fsync per PUBLISHED GENERATION, gapless by construction (the writer is the sole
publisher), with **no caller-side lock and no serialisation of submitters**; acks happen-after the
record is durable. Restore publishes never fire the hook (not same-lineage — re-baseline
explicitly). A recording failure is dropped + reported to `on_error`, never failing the
already-published write; the log's discontinuity check then fail-closes later records rather than
silently gapping. **Resync (`sq-r2cu1`):** `ChangeLog::rebase_to(generation)` is that explicit
operator re-base — it appends an honest **gap record** (`ChangeRecord::rebase = true`, no changes)
marking the uncaptured span and re-arms recording from `generation` (strictly forward-only,
fail-closed otherwise) **without wiping the log**; a consumer replaying past the gap re-bootstraps
(e.g. from a backup at/after that generation) instead of trusting a silently incomplete diff stream.
On a RUNNING recorder, `ChangeLog::into_commit_hook_with_control` yields a `ChangeStreamControl`
that runs the resync on the LIVE log (serialized with the hook — no stop/re-open), and
`rebase_to_new_lineage` is the post-restore variant for a REPLACED lineage whose generation
numbering restarted (gh-2436).

**Gaps in the server's change log (`sparq-server` feature `change-stream`).** An entry with
`"op": "REBASE"` and no `data` says that the log misses something before it. Read the whole data
again there, for example from `POST /admin/backup`, then go on with the entries after it. The
server writes one

- when it starts, unless the log is new and the store is empty: generations count from 0 again in
  every run, and the last commit before a crash can be in the store but not in the log;
- after `POST /admin/restore`;
- with the next commit after a record that could not be written.

**`POST /admin/change-stream/rebase` — a gap record of your own (`sparq-server` feature
`change-stream`; gh-2436).** Tells every consumer to read the whole data again. WRITE/admin-gated,
POST-only, same double-opt-in `404` as `/streams`. Empty body = at the writer's CURRENT generation;
JSON fields `generation` (another target) and `newLineage: true` (accept a target that the log has
reached or passed already, otherwise a `409`). `200` returns the gap record (`seq`/`generation`/
`rebase` + `nextSequenceNumber`); an unknown body field is a fail-closed `400`.

**`GET /streams` — CDC poll endpoint (`sparq-server` feature `change-stream`, default OFF;
`sq-2999l`, gh-906).** The HTTP poll surface over that durable log, in the Amazon-Neptune-Streams
`GetRecords` shape. Configure a log directory (`--change-stream DIR` / `SPARQ_CHANGE_STREAM`,
`ServerConfig::change_stream_dir`) and the server (1) RECORDS every published group-commit
generation as one ordered change record on the writer thread (possibly containing several
concurrent SPARQL Updates; `sq-kqofk`), and (2) serves `GET /streams` over it (the route
is `404` unless the directory is set — the same double-opt-in as `/tpf`). Parameters: `iteratorType`
(`TRIM_HORIZON` = replay everything RETAINED, the default; `AT_SEQUENCE_NUMBER` + `at=N`;
`AFTER_SEQUENCE_NUMBER` + `after=N`, the resume case; `LATEST` = tail only) and `limit` (max commits per page, default 100,
clamped to 10000). The JSON response flattens each commit's quad-level changes to one stream record
per `(op, quad)` — `{ eventId: { commitNum: <seq>, opNum: <1-based> }, op: ADD|REMOVE, generation,
commitTimestampNanos: "<nanos>", data: { stmt: "<n-quads line>" } }` — plus a `nextSequenceNumber` continuation
token (pass as `at=`), `lastSequenceNumber` (pass as `after=` on a nonempty page),
`totalRecords` (commit count) and `hasMoreRecords`. A poll is a READ (gated by the read auth). A sequence-anchored `iteratorType` with
no anchor is a fail-closed `400` (never a silent replay-all). **Retention-aware (`sq-iz7ag`)**:
`TRIM_HORIZON` resolves to the log's TRIM HORIZON (`ChangeLog::first_seq`), not seq 0 — polling
below the horizon fails closed in the durable log, so pinning the whole-stream replay at 0 would
`500` on any trimmed log. An `at`/`after` anchor whose RESOLVED start (`after=N` ⇒ `N+1`) is below
the horizon is a `410 Gone` naming the seq to resume from — the records are permanently gone and
that consumer must re-bootstrap — never a silent restart at the horizon (which would skip records
it has not seen). The horizon is the read handle's view, taken when the server opened the log
directory: sparq-server never applies retention itself, so a host that trims through its own handle
while the server runs still gets the fail-closed `500` until a restart. With the feature off the route + the
recording hook are `#[cfg]`-stripped (byte-identical); with it on, recording rides the sequenced
writer's group commit and does not serialise submitters. Relaying that log onward to an external
broker is the separate `sparq-serve` `change-sink` opt-in (`sq-l6zks`, above), not part of this
endpoint.

**`GET /queries` + `DELETE /queries/{id}` — running-query registry (`sparq-server` feature
`query-registry`, default OFF; sq-qsm5z).** An opt-in in-memory registry of
currently executing SPARQL queries, providing GraphDB query-monitoring and kill parity.

- **`GET /queries`** — READ-gated (fail-closed). Returns `{"queries":[…]}` where each entry
  carries `id` (opaque hex), `kind` (`"query"` or `"update"`), `start` (Unix epoch ms),
  `fingerprint` (FNV-1a hex of the trimmed query text — never raw text, per the #241 /
  sq-m9prn audit-log posture), and `elapsed_ms`. Sorted by `id` (registration order).
- **`DELETE /queries/{id}`** — WRITE-gated (fail-closed). Cooperatively cancels the named
  query by flipping the `sq-kq9ia` `Arc<AtomicBool>` cancel flag wired into its `QueryBudget`.
  The engine observes it at the next poll site and aborts. Returns `204 No Content` on success;
  `404` if the id is not found (already finished or bad id).
- **RAII lifetime**: each executing SELECT/ASK/CONSTRUCT/DESCRIBE/**EXPLAIN (plan + analyze)**
  registers on start and deregisters on completion, error, or panic — the entry is always cleaned
  up. (EXPLAIN ANALYZE wiring added in sq-t1isr,.)
- **SPARQL UPDATEs are registered too** (`kind: "update"`; sq-m9prn). An UPDATE
  registers when the sequenced writer thread STARTS applying it — not when it is queued — so a
  row names exactly what is consuming the writer, which is the operation whose cancellation
  also unblocks every write queued behind it. The flag reaches the `DELETE/INSERT … WHERE`
  evaluation (the engine installs the UPDATE's `QueryBudget` thread-locally for the whole
  update). A cancelled UPDATE is **rejected, not partially applied**: the writer forks per
  batch and seals only on success, so the store is left at its pre-update state and the writer
  keeps serving. Non-WHERE operations (`INSERT DATA`, `CLEAR`/`DROP`, …) do not consult the
  budget, so they are listed but complete rather than cancel.
- **Fingerprint-only — and what that does NOT buy you (honest boundary).** The `GET /queries`
  listing never exposes raw query or update text; only the fingerprint is visible, satisfying
  the audit-log redaction discipline. But the construction is **FNV-1a: an unkeyed, 64-bit,
  non-cryptographic checksum**. It is a *stable correlation tag*, **not** a confidentiality
  boundary and **not** a one-way function in any cryptographic sense: anyone who can read the
  listing can hash candidate texts offline and confirm a match, so a guessable — or
  low-entropy, or template-generated — body is recoverable by search, and 64 bits resists
  neither exhaustive guessing of a small candidate set nor collision search. This matters most
  for `kind: "update"`, whose `INSERT DATA` body can embed secrets or personal data: the
  fingerprint stops the payload being *transmitted*, it does not stop it being *guessed*. Treat
  the fingerprint as sensitive metadata, keep `/queries` behind its READ gate (it is
  fail-closed), and do not rely on it to protect update content from a party who already has
  read access. (Keying the fingerprint — e.g. an HMAC under a per-process secret — would close
  the offline-guessing gap and is tracked as follow-up work, not shipped here.)
- **Zero cost when feature is OFF**: no `AppState` fields, no routes; byte-identical to before.

```sh
# (--features query-registry required at build time)
# List running queries:
curl -H 'Authorization: Bearer <TOKEN>' http://127.0.0.1:3030/queries

# Replace the example id with one still running from the list above.
curl -X DELETE -H 'Authorization: Bearer <TOKEN>' http://127.0.0.1:3030/queries/0000000000000001
```

**`GET /admin/slow-queries` — slow-query log (`explain-json` feature, default-on; OFF until
`--slow-query-ms N` / `SPARQ_SLOW_QUERY_MS` is set, and a 404 until then).** The slowest
operations since the log was last cleared, slowest first, each with its plan. Both verbs take the
WRITE token, like `/admin/compact`. `DELETE` empties the log (`204`).

```sh
sparq-server --slow-query-ms 500 data.ttl
curl -H 'Authorization: Bearer <TOKEN>' http://127.0.0.1:3030/admin/slow-queries
# {"thresholdMs":500,"capacity":32,"queries":[{"query":"<redacted len=… fp=…>",
#   "durationMs":…,"recordedUnixMs":…,"plan":{"operator":"Project","estimated":null,…}}]}
curl -X DELETE -H 'Authorization: Bearer <TOKEN>' http://127.0.0.1:3030/admin/slow-queries
```

- **What is recorded:** every `/sparql` query form and method, and every update the writer
  applies (Graph Store writes and update templates included, as the update the server makes of
  them). A query stopped by its timeout or a cap counts, but after a long wait for a worker its
  `durationMs` can be under the threshold and it is then left out. An update the writer has to
  replay, because another one in its batch failed, is recorded once. Not recorded: `EXPLAIN`
  requests, queries that do not parse, query templates, Graph Store reads, subscriptions and
  `/authz/query`.
- **`durationMs`** is evaluation plus serialisation. It leaves out the wait for a worker thread
  or for the write queue, and the time a streamed response waits for its client, so it can be
  much shorter than the request. For an update it also leaves out the commit of its batch: with
  `--persist`, a slow disk does not show here.
- **`recordedUnixMs`** is when the entry was made, just after the query ended and was planned.
- **`plan`** is the planning-only tree of `explain=plan`, made after the query from the snapshot it
  read. Nothing is run again, so `actual`, `nanos` and `qError` are `null`. It can differ from what
  ran where a query limit (timeout, row or byte cap) changes the plan.
- **An entry without a plan** has a single operator in its place that says why: `Update`;
  `Unplanned (dataset clause)` for a query with `FROM` / `FROM NAMED` or a protocol dataset,
  which would have to be merged again; `Unplanned (planner busy)` when another plan was being
  made, as there is at most one at a time; `Unplanned (store changed since)` when the snapshot a
  streamed response read was dropped while its client was still receiving it;
  `Unplanned (planner error)`.
- **Redaction:** by default `query` is the `<redacted len=N fp=…>` placeholder (the `fp` of
  `/queries` and the audit log) and a plan label is only the operator name. `--log-full-requests`
  gives the query text and the full labels. The choice is made when the entry is recorded: redacted
  text is not kept in memory.
- **Library:** `AppState::with_slow_query_log(threshold, capacity)`.
- **Bounds:** the ring size, 4 KiB of text, and 128 operators of 256 bytes, at most 48 deep, per plan.

GSP **writes** translate into a server-minted SPARQL Update (`DROP`/`CLEAR` + `INSERT
DATA`) and submit through the SAME sequenced group-commit writer the
`application/sparql-update` operation uses — so they share its atomicity, snapshot
consistency, blocking-on-commit semantics, the `Sparq-Generation` header (default build,
`sq-ci2d6`), AND its **auth gate** (a GSP write is as powerful as an UPDATE, so `PUT`/`POST`/
`DELETE`/`PATCH` are gated by `--auth-token` exactly like an UPDATE; `GET`/`HEAD` are reads). A
malformed body → `400` (an invalid `text/n3` patch → `422`); an unsupported body Content-Type →
`415`.

**`PATCH` — atomic, graph-scoped in-place modify (`sq-hj4n`, gh-916).** A `PATCH` on a graph
resource applies an atomic modify to the addressed graph, with two body dialects:

- **`application/sparql-update` (ALWAYS-ON, no feature):** the body IS a SPARQL Update, applied
  atomically through the shared writer. It is **scoped** to the addressed graph by defaulting the
  update's WHERE dataset to that graph (the SPARQL 1.1 Protocol §2.2 `using-graph-uri` mechanism).
  **Honest scope:** this scopes what the WHERE *reads*; an operation that explicitly names a
  *different* graph (`INSERT DATA { GRAPH <other> { … } }`, or an in-body `WITH`/`USING`) still
  targets where it says — and supplying the override alongside an in-body `USING`/`WITH` on a
  *named*-graph PATCH is the §2.2 conflict `400`. For `?default` the scoping is a no-op (the default
  graph is already the WHERE default). Success → `204`.
- **`text/n3` (OPT-IN — the `n3-patch` build feature AND `--n3-patch` / `SPARQ_N3_PATCH=1`):** a
  [Solid N3 Patch](https://solidproject.org/TR/protocol#n3-patch), read by `sparq-n3-patch`, the
  same code the Solid server uses. The body holds exactly one `solid:InsertDeletePatch` with at most
  one each of `solid:where`, `solid:deletes` and `solid:inserts`, at least one of the last two, and
  in those no blank nodes and no variable that `solid:where` lacks; anything else → `422`. All three
  are about the addressed graph alone. A `solid:where` must have **exactly one** solution, and every
  `solid:deletes` triple must be in the graph; otherwise → `409` and nothing changes. The check and
  the change are one writer submission, so no other write comes between: a `409` after someone
  else's write means read again and retry. For a change to every match, send a SPARQL Update.
  **Double opt-in** (build feature + runtime flag): without either one a `text/n3` body is `415`.
  Success → `204`. `PATCH` is a WRITE, gated by `--auth-token` like an UPDATE.

**5b. Container (ghcr.io).** Published on every `vX.Y.Z` release tag as a distroless OCI image
index at `ghcr.io/sparq-org/sparq-server`, with `linux/amd64` and `linux/arm64` runtime images.
`sq-fvzi6`: each release publishes `:X.Y.Z` (pin this for reproducible deployments),
`:X.Y` (tracks the newest patch in that minor line), and `:latest` (tracks the newest release);
an omitted tag selects `:latest`. The image sets `SPARQ_ALLOW_REMOTE=1` so the `0.0.0.0` bind it
needs (loopback is unreachable through Docker's port map) boots out of the box — running the
container is the operator's explicit choice to publish a surface. **This default has NO auth.**
For the second example, put a Turtle file at `data/dataset.ttl`. For the third, set `TOK` to your token first:

```sh
docker run --rm -p 3030:3030 ghcr.io/sparq-org/sparq-server                       # empty graph, no auth
docker run --rm -p 3030:3030 -v "$PWD/data:/data:ro" \
  ghcr.io/sparq-org/sparq-server --format turtle /data/dataset.ttl                # serve a dataset
docker run --rm -p 3030:3030 \
  -e SPARQ_AUTH_TOKEN="$TOK" -e SPARQ_AUTH_TOKEN_READ=1 \
  ghcr.io/sparq-org/sparq-server                                                  # fully Bearer-gated
```

Deliver the token over TLS (terminate at a proxy). See the root `Dockerfile`.

The image self-declares a `HEALTHCHECK` (CIS Docker §4.6, `sq-toze.36`). Since distroless has
no shell/`curl`/`wget`, the check is the server binary probing **itself**: `sparq-server
--health-probe` opens a TCP connection to the loopback `/health` and exits 0 (healthy)/non-zero
(unhealthy) — exec-form in the Dockerfile. Override the probed address with `--health-probe-addr
HOST:PORT` or `SPARQ_HEALTH_PROBE_ADDR`. `docker ps` then shows `(healthy)`/`(unhealthy)`; k8s
usually runs its own `/health` probe and ignores the image healthcheck.

**5c. Federation discovery — VoID + Service Description (OPT-IN, `sq-d3d8`).** A server can
advertise itself as a discoverable federation node by serving two read-only RDF descriptors:

- `GET /.well-known/void` — a [W3C VoID](https://www.w3.org/TR/void/) dataset description
  (`void:triples` / `void:entities` / `void:classes` / `void:properties` + one
  `void:classPartition` per class and `void:propertyPartition` per predicate, the latter with
  exact `void:distinctSubjects` and `void:distinctObjects`), **plus the
  characteristic-set source statistics** (sq-mr32, federation A3/Z2): sparq already mines
  per-entity-type predicate co-occurrence + multiplicity (Neumann & Moerkotte characteristic
  sets), so the served VoID also emits them under a documented sparq extension vocab
  `scs:` (`<http://sparq.dev/ns/cs#>`) — `scs:characteristicSet` linking the dataset to one
  `scs:CharacteristicSet` node per retained set (`scs:subjects` = `count(C)`, plus one
  per-predicate `scs:predicateStat` reusing `void:property`/`void:triples` and adding
  `scs:avgMultiplicity`), with the EXACT distinct-set count on `scs:distinctCharacteristicSets`.
  The CS stats are a strict superset of the standard VoID (a VoID-only client ignores the
  `scs:` triples; a CostFed/Odyssey-class source-selector gets sharp star/multi-join
  cardinalities). Generated by `sparq-introspect`'s `Introspection::to_void_with_cs`
  (`Introspection::to_void` remains the CS-free base).
- `GET /sparql` **with no `query` parameter** — a [SPARQL 1.1 Service
  Description](https://www.w3.org/TR/sparql11-service-description/) generated from the server's
  **actual** capabilities (sq-qfcb), never a hard-coded fiction:
    - `sd:Service` + `sd:endpoint` (the request `Host`'s `/sparql`);
    - `sd:supportedLanguage` — `SPARQL11Query` always, **plus** the SPARQL-1.2-SD
      version-agnostic `SPARQLQuery` (sq-2msb); `SPARQL11Update` + `SPARQLUpdate` **only when an
      anonymous client can run one** (suppressed when a `--auth-token` write gate is configured,
      because then an unauthenticated SD reader cannot use Update);
    - `sd:supportedVersion` (sq-2msb, gh-917) — the SPARQL language **versions** this build
      conformance-verifies, as `sparql:version-*` IRIs (`http://www.w3.org/ns/sparql#`). SPARQL
      1.2 SD moves version negotiation off `sd:Language` onto `sd:supportedVersion`, so a
      1.2-aware federation client can discover triple-term / `dir`-lang support without probing.
      sparq advertises `version-1.0` and `version-1.1` only. `VERSION "1.2"` (or
      `1.2-basic`) selects just the pinned draft EBV rule; unannounced queries use REC 2013,
      temporal values keep the REC 2013 lexical space, and UPDATE supports REC 2013 only and
      rejects non-`1.1` announcements, including through protocol dataset overrides. Because
      `sd:supportedVersion` claims the whole language version, `version-1.2` stays unadvertised
      until those semantics follow the announcement. See the
      [version-pinned EBV contract](../sparql-query/ebv-dialects.md) and generated
      conformance report for the exact tested scope;
    - `sd:resultFormat` — the four SPARQL-results serialisations (JSON/XML/CSV/TSV) plus the RDF
      graph serialisations (Turtle/N-Triples/RDF-XML and, with `jsonld`, JSON-LD).
      `sd:inputFormat` lists those RDF formats too. GSP also accepts N-Quads and TriG. An integration test
      drives a real SELECT per advertised result format and asserts the returned `Content-Type`
      matches, so the advertisement cannot over-promise;
    - `sd:feature sd:BasicFederatedQuery` — **only** when the `service` cargo feature is compiled
      in (the `SERVICE` clause is then evaluable); omitted otherwise;
    - `sd:feature <http://sparq.dev/ns/prov#lineage>` (sq-yyy3) — the sparq W3C-PROV-O
      data-lineage extension, advertised **only** when this node genuinely serves PROV-O lineage
      for the data it derives (`Capabilities::provenance`). `sparq-server` exposes no lineage
      endpoint today, so it keeps the flag `false` and the feature is **omitted** — advertising it
      would over-promise. The descriptor + the `sparq-fedclient` discovery parser
      (`Capability::provenance_lineage`) support the round-trip so a lineage-serving node can flip
      it honestly without a vocabulary change;
    - `sd:extensionFunction` — one per function the engine has **actually registered**: the
      `geof:` GeoSPARQL set with the `geo` feature (read back through
      `FunctionRegistry::iris()`, so it can never drift from what runs), none without it;
    - the default dataset — its default graph linked to the VoID document via `dcterms:source`,
      **plus** an `sd:namedGraph` enumeration of every IRI-named graph in the served dataset
      (sq-optl): each is an `sd:NamedGraph` with its `sd:name` (the `FROM NAMED`-referenceable IRI)
      and an `sd:graph` `sd:Graph` carrying that graph's `void:triples` count. The names come off
      the same pinned snapshot the VoID descriptor reads, sorted for determinism, and **IRI-only**
      — a blank-node-named graph is skipped because it is not `FROM NAMED`-referenceable, so
      advertising it would be a fiction. A default-only dataset emits no `sd:namedGraph`.

  Note `sd:UnionDefaultGraph` is deliberately **not** advertised — the engine's default graph
  holds only default-graph triples (named graphs are not folded in), so claiming it would be
  dishonest.

Both are **double opt-in** and OFF by default: compiled only with the
`federation-descriptors` cargo feature **and** served only when
`--federation-descriptors` / `SPARQ_FEDERATION_DESCRIPTORS=1` is also set. Without the
feature there is zero cost (no `sparq-introspect` dependency, no routes); with the feature
but not the flag, `/.well-known/void` is `404` and a no-query `GET /sparql` is the historical
`400 missing 'query'`. Both content-negotiate the RDF syntax (`Accept: text/turtle` default,
`application/n-triples`, `application/rdf+xml`, and `application/ld+json` with `jsonld`); reads are gated by `--auth-token-read` like
any GET. The dataset/endpoint IRIs self-describe the `Host` the client used.

```sh
cargo run -p sparq-server --features federation-descriptors -- data.ttl --federation-descriptors
curl http://127.0.0.1:3030/.well-known/void                         # VoID + scs: char-set stats (Turtle by default)
curl -H 'Accept: application/n-triples' http://127.0.0.1:3030/sparql # Service Description (no query)
```

**5c-bis. Grouped facet counts (OPT-IN, `sq-lsp7k.5.2`; feature `facets`).**
`POST /facets` evaluates one `sparq_introspect::FacetRequest` against a pinned store snapshot and
returns its `FacetResponse` JSON: candidate-subject count plus ranked type, predicate, and requested
object-value distributions. `class` is an optional `rdf:type` class IRI; every `constraints` pair is
`[predicate IRI, object N-Triples term]` and the pairs are AND-combined; `facet_predicates: null`
requests values for every candidate predicate; `top_k` bounds every retained distribution.
Build with `facets-numeric` to add a `numeric` array to the response: `min`, `max`, `count` and ten
equal-width `buckets` for each requested predicate that has finite numeric values.

```sh
cargo run -p sparq-server --features facets -- data.ttl --facets
curl -X POST -H 'Content-Type: application/json' http://127.0.0.1:3030/facets -d '{
  "class":"http://ex/Person",
  "constraints":[["http://ex/status","<http://ex/active>"]],
  "facet_predicates":["http://ex/tag"],
  "top_k":10
}'
```

The response is `200 application/json`; malformed JSON is a sanitized `400`. The scan runs on the
blocking pool and holds one immutable generation pin for the whole evaluation. The endpoint is a
READ, so `--auth-token-read` gates it. It is double opt-in and OFF by default: the `facets` cargo
feature compiles the route + `sparq-introspect` dependency, and `--facets` / `SPARQ_FACETS=1`
serves it. Feature on but flag off gives `404`; feature off compiles no route or dependency.

**5c-ter. IRI/label completion (OPT-IN, `sq-lsp7k.9.3`; feature `complete`).**
`GET /complete?q=<text>` returns the IRIs of the **default graph** whose full text, local name, or
`rdfs:label` / `skos:prefLabel` begins with `q`, ignoring case. Blank nodes are never offered.
`graph=<iri>` asks one named graph instead; its labels count, those of other graphs don't.

| Parameter | Default | Meaning |
|---|---|---|
| `q` | required, up to 1024 bytes | what has been typed |
| `graph` | the default graph | IRI of the named graph to look in; one that does not exist gives `[]` |
| `limit` | `20`, at most `100` | candidates to return |
| `lang` | any | up to 16 language ranges, best first, comma-separated (`en,de`); labels in other languages are left out, untagged ones stay |
| `fuzzy` | `0` | typos to tolerate, `0` to `2` (one from three typed characters, two from six, counted after the last `/`, `#` or `:`) |
| `distinct` | `false` | `true` returns each IRI once, as its best match |
| `rank` | omitted | `importance` requests PageRank scores (feature `complete-rank`) |

For this response to `q=ali`, include
`<http://ex/alice> <http://www.w3.org/2000/01/rdf-schema#label> "Alice" .` in `data.ttl`.

```json
[
  {"iri":"http://ex/alice","key":"alice","kind":"localName","score":0.0,"edits":0,"label":"Alice"},
  {"iri":"http://ex/alice","key":"alice","kind":"label","score":0.0,"edits":0,"label":"Alice"}
]
```

Each result gives the IRI, the folded `key` that matched and its `kind` (`iri`, `localName` or
`label`). An IRI may match several times. `edits` counts typos. When available, `label` gives
the matching label or the best display label, with `lang` for tagged literals. Results sort by
fewer typos, higher `score`, preferred language, then text.

With the optional `complete-rank` feature, `rank=importance` sets `score` to the IRI's PageRank
in that graph. Predicate-only IRIs score zero. Without `rank`, every score is zero.
An unsupported `rank`, including `importance` without the feature, returns `400`.

Eight completions run at a time and the others wait. A request that gets no answer within the query
timeout returns `503`; the first one after a write builds the index again, which can take that long.

```sh
cargo run -p sparq-server --features complete -- data.ttl --complete
curl -G http://127.0.0.1:3030/complete --data-urlencode 'q=ali' --data-urlencode 'limit=10'
```

The endpoint is a READ, so `--auth-token-read` gates it (`401`), and the query timeout and
concurrency limit apply. A bad parameter is a `400`. It is double opt-in and OFF by default: the
cargo feature compiles it, and `--complete` / `SPARQ_COMPLETE=1` serves it (`404` otherwise).
With `--solid-authz`, the endpoint refuses authorized reads with `403` because it cannot apply per-user graph permissions.

Each request reads one immutable generation. For that generation the server caches the indexes and
scores of the eight graphs asked for last. The first request for a graph builds its index on the
blocking pool and the first ranked request computes PageRank. Concurrent requests share those results. After an update or restore, the next request
uses the new graph, including deletions.

**5d. Triple Pattern Fragments / LDF source endpoint (OPT-IN, `sq-bzh1`).** A server can expose
itself as a low-cost [Linked Data Fragments](http://linkeddatafragments.org/) /
[Triple Pattern Fragments](https://www.hydra-cg.com/spec/latest/triple-pattern-fragments/)
**source** that a TPF client (Comunica / the LDF client) drives a join against — far cheaper per
request than a full SPARQL endpoint:

- `GET /tpf?subject=&predicate=&object=` — a **paged** RDF fragment of the triples matching one
  triple pattern. Each of `subject` / `predicate` / `object` is an **N-Triples term**
  (`<iri>`, `"lit"`, `"lit"@en`, `"lit"^^<dt>`); an absent / empty parameter is a variable
  (unbound). `page=N` (0-based) selects the page; the page size is bounded (default 100).
- The fragment carries **Hydra controls**: `hydra:totalItems` / `void:triples` (the matched-triple
  count, reusing the engine's cheap cardinality **estimate** — NOT a full scan),
  `hydra:itemsPerPage`, the full `PartialCollectionView` paging vocabulary —
  `hydra:next` / `hydra:previous` (present only when a next / previous page exists) plus
  `hydra:first` / `hydra:last` (emitted on EVERY page so a client can jump to either end of the
  view from anywhere; `first` is always page 0, `last` is the page holding the final match —
  derived from the same estimate as `totalItems`/`next`) — and a `hydra:search` / `hydra:template`
  / `hydra:mapping` control describing the `{subject,predicate,object}` URI template so a generic
  client can request any other pattern.

**5d-bis. brTPF — bind-restricted Triple Pattern Fragments (OPT-IN, `sq-dxhb`; feature `brtpf`,
implies `tpf`).** brTPF ([Hartig & Buil-Aranda, ODBASE 2016](http://olafhartig.de/files/HartigBuilAranda_ODBASE2016_Preprint.pdf))
extends the SAME `/tpf` endpoint so a client can attach a **set of solution mappings** and the
server returns only the page of pattern matches COMPATIBLE WITH AT LEAST ONE supplied binding —
pushing a bind-join's semi-join down to the source, so far less data crosses the wire than
re-fetching the whole pattern once per binding.

- The binding set rides the `values` query parameter (`GET`) or — preferred for a large set —
  the request **body** of a `POST /tpf`. The wire format is one mapping per line; within a line,
  whitespace-separated `position=term` pairs where `position` is `subject`/`predicate`/`object`
  (or short `s`/`p`/`o`) and `term` is the SAME N-Triples-term grammar as the pattern parameters
  (e.g. `s=<http://ex/alice>`, `o="Alice Smith"@en`). A blank line / empty payload is the no-restriction (plain-TPF)
  case; a malformed payload is a sanitized `400` (the offending input is NOT echoed).
- The fragment is the **deduplicated union** of each mapping's specialised-pattern matches.
  `hydra:totalItems` and the paging window reflect the bindings-RESTRICTED result, not the
  unrestricted pattern. The page links of a `GET` carry the `values` parameter. A set sent as a
  body is not in the links, so `POST` the same body to each page URL. The `hydra:search` control advertises an extra `hydra:mapping` for the
  `values` variable so a client discovers the dataset accepts a restriction.
- A `tpf`-only build is **byte-identical** to before: the `values` parsing + the `POST` route are
  `#[cfg]`-stripped, so a stray `values` parameter is just an ignored unknown parameter (plain
  TPF). Still governed by the same `--tpf` runtime flag and read-auth (`POST /tpf` is a READ — it
  returns a fragment, it never writes).
- **DoS caps on the binding set (`sq-r74h`).** The brTPF fragment runs ONE index scan per
  attached mapping (`tpf::evaluate_brtpf`), so the per-request cost is super-linear in the mapping
  **count**, not the payload **bytes** — and `--max-body-bytes` bounds the count only transitively
  (a 1 MiB body of `s=<a>`-sized mappings is ~150k scans) and does NOT cover the `values`
  **query-string** carrier of a `GET /tpf` at all (it is a body limit). Two dedicated, ON-by-default
  caps close that: `--brtpf-max-bindings` (default `1024`) bounds the mapping count, and
  `--brtpf-max-values-bytes` (default `1 MiB`) bounds the raw `values` payload bytes — enforced
  BEFORE any parse/index work. A breach is a `413` (the same refusal class as `--max-body-bytes`,
  distinct from the malformed-payload `400`); the message names the cap, never the caller's input
  (no echo). `0` disables either cap. The pure parser is `tpf::parse_bindings_capped(payload,
  tpf::BindingLimits { max_mappings, max_payload_bytes })`, returning `tpf::BindingError::{Malformed
  → 400, TooLarge → 413}`.

```sh
cargo run -p sparq-server --features brtpf -- data.ttl --tpf
# restrict `?s ex:knows ?o` to a single subject via the `values` parameter
curl 'http://127.0.0.1:3030/tpf?predicate=%3Chttp%3A%2F%2Fex%2Fknows%3E&values=s%3D%3Chttp%3A%2F%2Fex%2Fcarol%3E'
# a larger binding set in a POST body (one `position=term` mapping per line)
curl -X POST -H 'Accept: application/n-triples' \
  --data 's=<http://ex/alice>
s=<http://ex/carol>' \
  'http://127.0.0.1:3030/tpf?predicate=%3Chttp%3A%2F%2Fex%2Fknows%3E'
```

**Double opt-in**, OFF by default and **READ-only** (no write path): compiled only with the `tpf`
cargo feature **and** served only when `--tpf` / `SPARQ_TPF=1` is also set (mirrors
`federation-descriptors`). Without the feature, zero cost (no route); with the feature but not
the flag, `/tpf` is `404`. Content-negotiates `Accept: text/turtle` (default) /
`application/n-triples` / `application/rdf+xml` / `application/ld+json` with `jsonld`; reads are gated by `--auth-token-read` like any
GET. The fragment/dataset/template IRIs self-describe the `Host` the client used.

```sh
cargo run -p sparq-server --features tpf -- data.ttl --tpf
# all triples with predicate ex:knows, page 0 (Turtle by default)
curl 'http://127.0.0.1:3030/tpf?predicate=%3Chttp%3A%2F%2Fex%2Fknows%3E'
# subject and predicate bound, as N-Triples
curl -H 'Accept: application/n-triples' \
  'http://127.0.0.1:3030/tpf?subject=%3Chttp%3A%2F%2Fex%2Falice%3E&predicate=%3Chttp%3A%2F%2Fex%2Fknows%3E'
```

**5e. SHACL validation endpoint (OPT-IN, `sq-r868`, from-pss gh-162 follow-up; feature
`shacl`).** Validate the server's **currently-loaded data graph** against a SHACL **shapes**
graph the client POSTs — the server-side / large-graph path from gh-162 (the store is already in
memory, so there is no per-request data parse, and the 100k-node case where the JS
`rdf-validate-shacl` OOMs is handled natively by `sparq-shacl`).

- `POST /shacl/validate` — the request **body** is the SHACL shapes graph (RDF: `text/turtle` /
  `application/n-triples` / `application/n-quads` / `application/trig` / `application/rdf+xml` /
  `application/ld+json` with `jsonld`, classified by `Content-Type` like a GSP write body, and gzip-decoded under the same zip-bomb
  cap). The **data** graph is the server's pinned store snapshot.
- **Response, content-negotiated from `Accept`:** the default is the JSON projection PSS / the
  wasm `shacl` binding consume — `{ "conforms": bool, "results": [{ "focusNode", "path", "value",
  "sourceShape", "sourceConstraintComponent", "severity", "message" }] }`; `Accept: text/turtle`
  yields the W3C SHACL report-vocabulary graph (`sparq_shacl::ValidationReport::to_turtle`).
- Always `200` regardless of conformance — the verdict is in the body (`conforms`), not the HTTP
  status. A malformed shapes body is a `400`, an unsupported `Content-Type` a `415`, a non-`POST`
  method a `405`. Validation runs under the limits of a query: past `--query-timeout` it is a
  `503`, past `--max-query-rows` (validation results count as rows) or `--max-query-bytes` a `413`.
- Covers SHACL Core + SHACL-SPARQL (`sh:sparql`, §5.2) + custom SPARQL constraint components (§6)
  — whatever `sparq-shacl::validate` supports (it is the SAME engine the wasm binding and the
  `sparq-shacl` crate expose; see the `shacl-validation` skill). SHACL-AF `sh:rule` inference is
  not part of validation and is not run by this endpoint.

```sh
# Use your own shapes.ttl or copy scripts/bench-adapters/fixtures/shapes.ttl.
cargo run -p sparq-server --features shacl -- data.ttl --shacl
# validate the loaded store against POSTed shapes → JSON report (default)
curl -X POST -H 'Content-Type: text/turtle' --data-binary @shapes.ttl \
  http://127.0.0.1:3030/shacl/validate
# the W3C report vocabulary as Turtle
curl -X POST -H 'Content-Type: text/turtle' -H 'Accept: text/turtle' --data-binary @shapes.ttl \
  http://127.0.0.1:3030/shacl/validate
```

**Double opt-in**, OFF by default and **READ-only** (validation never mutates the store):
compiled only with the `shacl` cargo feature **and** served only when `--shacl` / `SPARQ_SHACL=1`
is also set (mirrors `tpf` / `federation-descriptors`). Without the feature, zero cost (no route,
no SHACL code — `sparq-core`/the wasm bundle are untouched); with the feature but not the flag,
`/shacl/validate` is `404`. Reads are gated by `--auth-token-read` like any GET.
Shapes that use the same lists, texts or queries too often to be read in full get a `413`, not a report.

**SHACL transaction guard (`sq-lsp7k.2.4`, same `shacl` feature).** Build with
`--features shacl`, load a shapes graph with `--shacl-shapes FILE` (env
`SPARQ_SHACL_SHAPES`), and enable `--shacl-guard` (env `SPARQ_SHACL_GUARD=1`) to validate the
post-state of every SPARQL Update and Graph Store write. A conforming candidate commits normally;
a non-conforming candidate is rejected with **`422 Unprocessable Entity`** and the same JSON
validation-report projection as `/shacl/validate`, and the published/durable store is unchanged.
Validation runs on the writer's private candidate before persistence and publish, so GSP
`PUT`/`POST`/`DELETE`/`PATCH`, template UPDATEs, and `/sparql` updates share the guard. The guard is
runtime-OFF by default and independent of the read-only `--shacl` endpoint flag. Enabling it
without a loaded shapes graph is a startup error. Library embedders set
`ServerConfig { shacl_guard: true, shacl_shapes: Some(ShaclShapes::new(shapes)),
..Default::default() }`.

```sh
cargo run -p sparq-server --features shacl -- data.ttl \
  --shacl-guard --shacl-shapes shapes.ttl
```

**5f. Terse transpiler endpoint (OPT-IN, `sq-vczh2`, epic `sq-2m6zm`; feature `terse`).** Transpile
a **terse** query (the `K:<name>` keyword layer over canonical SPARQL) into the **canonical,
conformant SPARQL** it expands to, returning the **verifiable expansion** — NOT an answer. This is
the LLM-ergonomic surface from `research/llm-ergonomic-sparql-surface.md` §4: the network contract
is the auditable expansion the agent can inspect, never an opaque oracle.

- `POST /terse/transpile` — the request **body** is the terse query text (read verbatim as UTF-8,
  gzip-decoded under the same zip-bomb cap). The server runs the LEAN `sparq_terse::terse_to_sparql`
  (the `K:<name>` keyword layer + the silent-rewrite canary) and returns JSON:
  `{ "canonical_sparql", "keywords": [{ "keyword", "iri", "legendVersion" }], "resolutions": [],
  "warnings": [], "legendVersion" }`.
- The whole **contract** is `canonical_sparql` — standard SPARQL the agent then runs through the
  normal `/sparql` path. The endpoint **never executes** the query.
- **Loud-fail**, never a silent guess: an unknown `K:<name>` keyword, a `PREFIX K:` collision, or
  non-conformant input (the canary) is a `400` carrying the transpiler's own message; a non-`POST`
  method is a `405`.
- `resolutions` lists the entity of each `V("phrase")`. That needs the feature `terse-vectors`;
  without it a `V(...)` is a `400`.

```sh
cargo run -p sparq-server --features terse -- data.ttl --terse
# expand the K: keyword layer to canonical SPARQL (the agent then runs canonical_sparql at /sparql)
curl -X POST --data-binary 'SELECT ?s WHERE { ?s K:derivedFrom ?o }' \
  http://127.0.0.1:3030/terse/transpile
# → {"canonical_sparql":"SELECT ?s WHERE { ?s <http://www.w3.org/ns/prov#wasDerivedFrom> ?o }",
#    "keywords":[{"keyword":"derivedFrom","iri":"http://www.w3.org/ns/prov#wasDerivedFrom",
#    "legendVersion":"pkg-keywords/v1"}],"resolutions":[],"warnings":[],"legendVersion":"pkg-keywords/v1"}
```

**Phrases (feature `terse-vectors`, which includes `terse`).** `V("phrase")` becomes the entity of
the default graph with that label (`skos:prefLabel`, `schema:name`, `foaf:name`, `dcterms:title`,
`dc:title` or `rdfs:label`, without regard to case). A part of a label also matches if only one
entity has it. Two entities that fit equally well are a `400` with `candidates`, so write the IRI
of the one you mean.

If no label matches, a vector can find the nearest entity. The server has no model: the client
embeds the phrase, with the model that made the store, and sends the vector in a JSON body.

```sh
cargo run -p sparq-server --features terse-vectors -- --persist ./db --terse --terse-vectors terms.spqv
curl -X POST -H 'Content-Type: application/json' http://127.0.0.1:3030/terse/transpile \
  -d '{"query": "SELECT ?d WHERE { ?d <http://ex/about> V(\"kitten\") }", "vectors": {"kitten": [0.9, 0.2]}}'
# → "resolutions":[{"phrase":"kitten","iri":"http://ex/cat","score":0.99,"runnerUp":"http://ex/dog",
#    "runnerUpScore":0.31,"confidence":0.68,"method":"vector"}]
```

- `--terse-vectors FILE` / `SPARQ_TERSE_VECTORS` opens a `.spqv` store (see the `vector-search`
  skill). Build it from `Graph::open(<dir>)` and use that directory for `--persist`. Startup
  requires `--terse`, an existing database and no `--restore`. It cannot verify the term ids.
- When no label matches, the vector lookup returns `409` if the graph fingerprint differs from
  the store's, even if the request omitted the vector. The fingerprint covers the dictionary
  term set and default graph triple count. A write can leave both unchanged, and a new import
  can assign different ids to the same terms. Rebuild the store and restart the server after
  writes, imports or restores. A live restore drops the loaded vector store.
- Otherwise a phrase without a label and without a vector is a `400`, and so is a vector of the wrong
  length. At most 8 phrases of 256 bytes and 1 MiB of JSON per request.
- A server with `--solid-authz` refuses phrases (`403`): labels are not filtered per user.

**Double opt-in**, OFF by default: compiled only with the `terse` cargo feature **and** served only
when `--terse` / `SPARQ_TERSE=1` is also set (mirrors `shacl` / `tpf`). Without the feature, zero
cost (no route, no terse code — `sparq-core`/`sparq-engine`/the wasm bundle untouched); with the
feature but not the flag, `/terse/transpile` is `404`. Transpiling is query-shaped, so it is gated
by `--auth-token-read` like a GET. The CLI exposes the same transpiler as `sparq-cli terse` (see the
`cli` skill).

**5g. Named parameterized SPARQL templates (OPT-IN, `sq-lsp7k.10`; feature `templates`).
** Server-stored, IRI-identified query/UPDATE templates with **typed, fail-closed
parameter binding** — the GraphDB "SPARQL templates" (smart updates) / Stardog "stored
queries" parity surface, and what an app backend or LLM agent should call instead of
composing free-form UPDATE strings.

- `GET /templates` — list every stored definition (read-gated). `GET /templates/{name}` —
  one definition; the `{name}` segment is a wildcard capture, so IRI names work verbatim.
- `PUT /templates/{name}` — store/replace (**write-gated**); the JSON body is
  `{ "text" | "sparql", "parameters": { name → auto|iri|string|boolean|integer|decimal|double|<datatype-IRI> },
  "description"? }`. **Fail-closed registration**: unparseable text, a declared parameter
  that is not a free bindable placeholder (e.g. a literal type in a predicate slot), or a
  result/aggregate/BIND output variable is a `400` — a stored template is always invocable.
  `DELETE /templates/{name}` — remove (**write-gated**).
- `POST /templates/{name}` — **invoke** with a JSON argument object. Binding is the #901
  `params` **algebra rewrite** (`sparq_engine::templates`): values become typed terms inside
  the parsed AST, never string concatenation, so a hostile value cannot inject syntax.
  **Fail-closed invocation**: an unknown/missing/mistyped argument is a `400`. SELECT/ASK →
  SPARQL-JSON; CONSTRUCT/DESCRIBE → N-Triples; an **UPDATE template is write-gated and runs
  through the SAME sequenced-writer path (`run_update`) as a `/sparql` update** — budgets,
  atomicity, durability and the gated-update posture are identical.
- `--templates-file PATH` (env `SPARQ_TEMPLATES_FILE`) makes the store durable: loaded
  fail-closed at startup (a corrupt file is a startup ERROR, never a silently-empty store),
  rewritten atomically (write-temp + rename) on every successful `PUT`/`DELETE`.

```sh
cargo run -p sparq-server --features templates -- data.ttl --templates
curl -X PUT -H 'Content-Type: application/json' http://127.0.0.1:3030/templates/friends \
  -d '{"text":"SELECT ?f WHERE { ?who <http://ex/knows> ?f }","parameters":{"who":"iri"}}'
curl -X POST -H 'Content-Type: application/json' http://127.0.0.1:3030/templates/friends \
  -d '{"who":"http://ex/alice"}'          # → SPARQL-JSON, typed + injection-safe
```

**Double opt-in**, OFF by default: compiled only with the `templates` cargo feature **and**
served only when `--templates` / `SPARQ_TEMPLATES=1` is also set (mirrors `shacl`/`tpf`/
`terse`); without the flag every `/templates` path is `404`. The MCP surface exposes the same
template layer as `template_invoke` (see the `agent-tools` skill).

### Solid WAC/ACP authorization endpoints (`solid-authz` feature, default OFF; `sq-snopa.6`, issue #992 FR-4)

A **thin, fail-closed HTTP shell** over the [`sparq-solid`](../../crates/sparq-solid) library
authoriser — the deliberately-opt-in `sparq-server` → `sparq-solid` workspace dependency. All three
endpoints are **POST** and take the pod dataset (N-Quads, incl. the `.acl`/`.acr` control graphs)
plus an **already-resolved** session in a JSON body — or, with `"source":"server"` (sq-snopa.8, see
below), the **server's own loaded store** instead of a body dataset.
The server does **NOT** authenticate — mapping a
WebID + a request path is the caller's job (`sparq-solid` is a library authoriser with no HTTP
surface, `research/sparq-solid-scope.md` §4); this is exactly that missing shell. `view` (`"wac"` /
`"acp"`) selects the model, else it is inferred (`.acr` present → ACP, else WAC). See also the
`access-control` skill for the library `decide` / `wac_allow` / `query_as` surface underneath.

- `POST /authz/decide` — body `{ "dataset", "session": { "agent"?, "client"?, "issuer"?, "now"? },
  "resource", "mode": "read"|"write"|"append"|"control", "view"? }`. Returns
  `{ "allow", "grantedModes", "governingAcl", "scope", "status", "aclLink" }`. An **allow** is `200`;
  a **deny** maps the FR-6 status — a definitive one (`resolved` without the mode / `noAcl`) is `403`,
  a retryable one (`unloaded` / `transient`) is `503`. When a governing ACL was discovered the
  response also carries `Link: <acl-iri>; rel="acl"` (RFC 8288, FR-5, sq-snopa.7) — the `aclLink`
  body field holds the same value. Fail-closed: no Link header when no governing ACL exists.
- `POST /authz/wac-allow` — body `{ "dataset", "session", "resource", "view"? }` → `{ "wacAllow":
  "user=\"…\",public=\"…\"" }`, the RFC permission advertisement. Also emits `Link: <acl-iri>;
  rel="acl"` when a governing ACL was discovered (FR-5, sq-snopa.7); omitted when none.
- `POST /authz/query` — body `{ "dataset", "session", "mode"?, "query", "view"? }` runs an
  **access-controlled** SPARQL query as the session and returns SPARQL-results JSON; a grant-less
  session sees ZERO rows (empty view), never the whole store.
  The query uses the server's existing `query_timeout` (`--query-timeout` /
  `SPARQ_QUERY_TIMEOUT`, default 30 seconds; zero disables it), starting before request
  parsing, pool admission, view construction, query rewrite, session-view setup, and
  dataset construction. The blocking task is awaited until that deadline plus the same
  two-second grace as `/sparql`. Only the deadline is applied here. A timeout returns
  the same `503` JSON error as `/sparql`, with no partial query results.
  - **ODRL lane** (`odrl-authz` cargo feature, default OFF; sq-lrtc3.1 + sq-3mu76): when the
    request dataset carries ODRL policy rules (`odrl:permission`/`odrl:prohibition`), the handler
    parses them from the UNION of the dataset's graphs and runs the `sparq-solid` bridge
    (`PodStore::materialize_odrl_policy`, BOTH sides, deny-overrides) for
    (party = session agent, action = `odrl:read`, target = each rule's target graph, and each
    member the dataset states `odrl:partOf` a target, with that edge as its asset evidence)
    BEFORE the query — an ODRL prohibition beats a static WAC grant through the unchanged
    `∪ allow ∖ ∪ deny` enforcement. A failed bridge view write returns `503` and disables
    that authorization view. The lane runs on **all three endpoints** (sq-3mu76): the
    advisory `/authz/decide` and `/authz/wac-allow` never report an allow `/authz/query` would
    refuse to honour, and their advertisements are **read-scoped** while the lane evidences only
    `odrl:read` — `grantedModes` is masked to the requested mode, `wacAllow` carries at most
    `user="read"` with `public=""` (anonymous is refused wherever the lane fires). Fail-closed 4xx
    refusals (never a silent allow): malformed
    policy, unimplementable `odrl:conflict` strategy, a rule without a concrete target graph IRI
    (pattern targets = sq-lrtc3.3), a non-read `mode` (query-action contract = sq-lrtc3.2), an
    anonymous session, or a `trust` block combined with an ODRL-carrying dataset on `/decide`
    (the trust dispatch would bypass the lane). The work is bounded BEFORE it is done: one
    `(rule, evaluated target)` pair — rule targets plus their stated collection members — is one
    evaluation, and a request over the lane's evaluation bound is `400`-refused rather than
    evaluated in part. Constraints the stateless lane cannot evidence
    (`odrl:purpose`, `odrl:count` — stateful budgets remain unimplemented) never grant. The lane
    reads the request BODY dataset, so it does not apply to `"source":"server"`; an ODRL-carrying
    server store is REFUSED there rather than un-enforced (see `"source"` below). `/decide` stays
    governing-ACL-scoped: with no discoverable `.acl`/`.acr` it returns its `noAcl` deny even
    where a bridged grant lets `/authz/query` see rows (a deny-side-only divergence). Feature OFF
    ⇒ byte-identical `solid-authz` behaviour (the standard build never compiles `sparq-policy`).

**FAIL-CLOSED (the soundness invariant):** every error path DENIES — an unparseable dataset is a
`400` (never an empty-dataset allow), a materialisation failure a `503`, an unknown mode a `403`
deny, never a grant. **Double opt-in**, OFF by default: compiled only with the `solid-authz` cargo
feature **and** served only when `--solid-authz` / `SPARQ_SOLID_AUTHZ=1` is set (mirrors `shacl` /
`terse`); with the feature but not the flag, `/authz/*` is `404`. Read-gated by `--auth-token-read`.

The stateless lane uses one `sparq_solid::AuthLedger` for bounded dataset loading,
resource enumeration, WAC/ACP materialization and ODRL policy extraction. Eligible larger
N-Quads use the ordinary parallel loader after source admission and are charged
in bulk before use; smaller inputs retain streaming admission.
`default_auth_budget()` supplies the materializer's existing caps. Dataset rows,
including duplicates and content graphs, use a separate source-sized fact account.
Union projection does not debit those facts again. Dataset and policy retention
use their separate bounded byte accounts; control/group input keeps its original
allowance. Source admission follows `max_body_bytes`.

Trust count limits apply to the whole block before key decoding, certification derivation or
credential admission, including potential derived rules even if an edge would fail verification.
An over-limit block returns the existing `403` response with `allow: false` and `trustDenied: true`.
They bound work counts rather than elapsed time; the body-size limit still applies independently.
Malformed numeric overrides leave defaults unchanged; valid overrides are nonnegative counts.

**Bounded authorization-build pool.** Materialising an authorization view is CPU-bound and its
size is chosen by untrusted input — the request's own `"dataset"` on the stateless lane, the
store's control documents on the stateful one. Every lane that builds a view therefore runs on
ONE bounded blocking pool: the stateless per-request build, stateful per-generation **cache
misses** (hits use a short cache lookup and claim no slot), the `odrl-authz` lane's store
build plus policy evaluation and index rebuild under **one claim**, and the
`solid-authz-trust` lane's **whole pipeline** (trust parsing, effective-rule derivation,
credential N-Quads parsing, admission, augmented store build and decision) under one claim.
The stateless build and the stateful miss leader keep the decision, ACL discovery,
`WAC-Allow` calculation, or query in the same blocking closure under that one permit.
Other misses await the shared view without a permit. After publication, waiter decisions
and `WAC-Allow` calculation run inline on the async worker, as cache hits do, without a
build claim. A completed view is published while the leader retains its permit through
request completion. Only a completed outcome from the shared read-lock lookup is a warm hit.
ACL targets are indexed once per view; targets longer than
`max_resource_iri_bytes` or deeper than `max_resource_path_depth` are omitted. Each
borrowed ancestor-prefix lookup hashes at most the byte cap; prefixes deeper than the
indexed targets are skipped. Resolution submits at most `max_resource_path_depth + 1`
lookup keys in total, bounding the total lookup-key bytes by
`(max_resource_path_depth + 1) * max_resource_iri_bytes`, including a zero depth cap.
This counts keys submitted to the hash table. The ancestor walks scan the request resource linearly.
Request names beyond the view's byte or depth cap are refused before discovery, with
`AuthAllowance::ResourceIri` and the existing `503` resource-budget response
(`could not materialise the authorization view`), without an ACL link.
Cache-hit and published-view waiter queries use a blocking worker so the handler can
bound their await; they claim no build slot. Every `/authz/query` request holds a permit
from the existing `max_concurrent` worker semaphore until its blocking work exits,
shared with streamed read workers. Exhausted worker admission returns the existing
`429` concurrent-request-limit response. Handler drop, including deadline expiry,
signals the engine's cooperative cancellation flag, even when `SPARQ_QUERY_TIMEOUT=0`.
A panicked cached-query worker returns `500` with `query worker panicked`, as `/sparql` does.
A saturated build pool continues serving completed-view decisions and `WAC-Allow`.
A stateless or miss-leader query holds its build permit through query completion, so
other builds can be shed during that interval.
The permit remains in the blocking task until it finishes, even if the handler is cancelled.
`SPARQ_SOLID_AUTHZ_BUILD_CONCURRENCY` is clamped to `1..=tokio::sync::Semaphore::MAX_PERMITS`
(0 becomes 1), and caps the
builds in flight (default: the CPU count — the work is CPU-bound, so more concurrency than cores
buys queueing, not throughput) and `SPARQ_SOLID_AUTHZ_BUILD_WAIT_MS` caps the WAIT: a request
that finds every slot taken waits at most that long and is then **shed** with the same retryable
`503` a materialisation failure gives, never queued without limit. The existing mappings are
unchanged — an unparseable dataset is still `400`, a materialisation refusal still `503` — and a
shed request produces no decision (fail-closed). Saturation warnings emit at most once per
second, with the count shed since the preceding warning.

**Which pod: `"source"` (`sq-snopa.8`).** Every endpoint takes an optional `"source"` field:

- `"body"` (**default**, and the only mode before sq-snopa.8) — **stateless**: the pod dataset
  arrives in `"dataset"` and dies with the response. Unchanged behaviour.
- `"server"` — **stateful**: authorise over the **server's own loaded store**. The body must NOT
  carry a `"dataset"` (a body naming both pods is ambiguous → `400`). A pod resource IS a named
  graph of the loaded store, so `"resource"` must be that graph's absolute IRI; relative paths are
  not resolved. The pinned current generation is forked, materialised once, and cached in
  `AppState` keyed by **serving lineage, generation and requested view kind** (WAC, ACP or
  inferred). Concurrent misses for one key share one build; waiters claim no pool slots
  while awaiting that build.
  Selecting a new generation or lineage drops superseded slots; restore clears the cache.
  The three kinds have independent slots. Warm hits use a shared cache read lock and
  an `Arc` clone; only misses take the write lock and re-check the key. Successful views
  and deterministic count/size allowance refusals remain cached for that key.
  `AuthAllowance::Deadline` depends on host load: current waiters receive the refusal,
  the slot is cleared, and the next request rebuilds the same generation. The native materialization budget
  `AuthBudget::max_materialize_time` defaults to five seconds (`None` disables it;
  wasm32 ignores it). Coarse checks cover input assembly and stratum boundaries;
  expiration is a fail-closed `503`, logged as `max_materialize_time`, with no partial
  view installed. Library callers recognize `[allowance=deadline]` through
  `auth_allowance_refusal`; HTTP responses contain no control-document details.
  Pool shedding, task join failures,
  panics and other materialization errors are transient and are retried on the next request.
  A shed returns `503` with `"the authorization build pool is saturated; retry"`;
  an incomplete or failed build returns the retryable materialization refusal.
  Incomplete leader tasks evict their own slot and publish `503` to current waiters.
  Cancelling the initiating handler leaves the pool build running and its outcome still
  reaches the waiters. **An `.acl`/`.acr` write re-materialises automatically**
  (every commit publishes a new generation; an in-memory `/admin/restore` replaces the serving
  lineage even when it restarts at generation zero. Both cache hits and installation check lineage,
  so a build or waiter from the replaced store receives a fail-closed `503` after restore
  and cannot install or serve the old view).

The stateful lane is fail-closed on the same terms, and additionally **refuses** (never silently
un-enforces) a combination it cannot evaluate faithfully: under `odrl-authz`, a server store
carrying ODRL policy rules (`400` — dropping a prohibition would be fail-OPEN).

Under `solid-authz-trust`, a `"trust"` block on `/authz/decide` composes with `"source":"server"`.
The facts it admits are added to a fork of the pinned generation, which is materialised for that
one request and then dropped, so the server's store and its cached view never see them and neither
does any other request. A block that admits nothing is answered from the cached view. A fact that
mentions a blank node is left out, because its label could collide with a node of the store. The
trust rules are the caller's assertion, like the session: the server has no trust policy of its
own, so expose the route only to a caller you would let assert both. Each request that admits a
fact pays for a materialisation of the whole store, on the bounded build pool.

Start the server below first. With only the sample Turtle file and no ACL, this request returns `403` (`noAcl`).

```sh
curl -s -X POST http://127.0.0.1:3030/authz/decide -H 'Content-Type: application/json' -d '{
  "source": "server", "session": { "agent": "https://alice.ex/card#me" },
  "resource": "https://pod.ex/notes/n1", "mode": "read", "view": "wac" }'
```

```sh
cargo run -p sparq-server --features solid-authz -- data.ttl --solid-authz
curl -si -X POST http://127.0.0.1:3030/authz/decide -H 'Content-Type: application/json' -d '{
  "dataset": "<https://pod.ex/n1#it> <https://ex.dev/ns#t> \"hi\" <https://pod.ex/n1> .\n<https://pod.ex/.acl#o> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/.acl> .\n<https://pod.ex/.acl#o> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> <https://pod.ex/.acl> .\n<https://pod.ex/.acl#o> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/> <https://pod.ex/.acl> .\n<https://pod.ex/.acl#o> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/.acl> .",
  "session": { "agent": "https://alice.ex/card#me" }, "resource": "https://pod.ex/n1", "mode": "read", "view": "wac" }'
# HTTP/1.1 200 OK
# link: <https://pod.ex/.acl>; rel="acl"
# → {"allow":true,"grantedModes":["read"],"governingAcl":"https://pod.ex/.acl","scope":"http://www.w3.org/ns/auth/acl#default","status":"resolved","aclLink":"<https://pod.ex/.acl>; rel=\"acl\""}
```

**6. Hardening — flags / env / library.** Each flag overrides its `SPARQ_*` env var; the
env overrides the default.

| Flag | Env | Default | Effect |
| --- | --- | --- | --- |
| `--query-timeout SECS` | `SPARQ_QUERY_TIMEOUT` | `30` (`0`=off) | per-request timeout → `503` |
| `--update-where-timeout SECS` | `SPARQ_UPDATE_WHERE_TIMEOUT` | unset (`0`/unset = use `--query-timeout`) | **separate, typically-SHORTER writer-side WHERE deadline for SPARQL UPDATE** — bounds writer-queue **head-of-line blocking** from a slow update (the single sequenced writer is released within this window instead of holding it for the full read timeout); the update WHERE budget is `min(query_timeout, update_where_timeout)` → slow update `503` (`sq-nulp`) |
| `--no-adaptive-commit` | `SPARQ_ADAPTIVE_COMMIT` (`0` disables) | adaptive **on** | **adaptive group-commit**: a serial interactive client commits in engine-time (µs) instead of paying a fixed group-commit window; concurrent load still batches. Pure latency change — FIFO/atomicity/durability unchanged. `--no-adaptive-commit` restores the always-windowed writer (`sq-p7kk5`) |
| `--max-body-bytes N` | `SPARQ_MAX_BODY_BYTES` | `1048576` | body cap → `413` |
| `--max-concurrent N` | `SPARQ_MAX_CONCURRENT` | `32` | in-flight cap, load-shed → `429` |
| `--stale-stream-timeout SECS` | `SPARQ_STALE_STREAM_TIMEOUT` | `60` (`0`=off) | **paused readers during writes**: how long the client of a streamed JSON SELECT too large to buffer may accept no bytes while its stream keeps a superseded store generation in memory; any progress restarts it. Exceeded without a free permit → truncated with reason `snapshot-pressure`; see "Slow readers and old generations" |
| `--max-stale-streams N` | `SPARQ_MAX_STALE_STREAMS` | `4` (`0`=none) | how many such clients may pause for longer than `--stale-stream-timeout` |
| `--header-read-timeout SECS` | `SPARQ_HEADER_READ_TIMEOUT` | `15` (`0`=off) | **slow-loris guard**: max time a connection may take to send its complete request-header block — enforced at hyper's HTTP/1 connection layer by `sparq_server::serve` (NOT `axum::serve`, which never installs a timer so its header deadline is inert), so it fires BEFORE a handler and frees the concurrency slot a dribbling client would otherwise hold forever; connection closed when exceeded (`sq-2gqr`) |
| `--body-read-timeout SECS` | `SPARQ_BODY_READ_TIMEOUT` | `30` (`0`=off) | **slow-body guard** (complement to `--header-read-timeout`): idle deadline between consecutive request-**body** reads — applied by `sparq_server::serve` via a `tower_http` `RequestBodyTimeoutLayer`. Closes the slow-**body** dribble a complete-header client could otherwise use (declare a large `Content-Length`, send a few bytes, stall) to hold the slot under `--max-body-bytes` and before `--query-timeout` starts. The timer RESETS after each received chunk, so an honest large upload is not penalised — only an idle stall is; body read fails → request aborted (`sq-lodb`) |
| `--max-results N` | `SPARQ_MAX_RESULTS` | unlimited (`0`=off) | result/solution cap (SELECT + CONSTRUCT/DESCRIBE WHERE-solutions and triples + EXPLAIN ANALYZE; not ASK/GSP-read/UPDATE) → honest `413` (not truncation) |
| `--max-query-rows N` | `SPARQ_MAX_QUERY_ROWS` | unlimited (`0`=off) | **memory cap** (coarse): working-set ROW ceiling on **every** form → honest `413` (`sq-ebii`) |
| `--max-query-bytes N` | `SPARQ_MAX_QUERY_BYTES` | unlimited (`0`=off) | **byte-accounted memory cap**: prices working-set row WIDTH (`rows × vars × id-size`) + computed-literal bytes on **every** form → honest `413` (`sq-s5is`). While off, computed strings are still bounded: 64 MiB for one, 16 KiB for a computed regex pattern, 1 GiB for all held at once → `413`; setting the cap replaces both |
| `--max-decompress-ratio N` | `SPARQ_MAX_DECOMPRESS_RATIO` | `20` (`0`=refuse gzip) | **zip-bomb guard**: cap on decompressed:compressed for a `Content-Encoding: gzip` body → `413` (`sq-ebii`) |
| `--max-subscriptions N` | `SPARQ_MAX_SUBSCRIPTIONS` | `256` | server-wide subs |
| `--max-subscriptions-per-conn N` | `SPARQ_MAX_SUBSCRIPTIONS_PER_CONN` | `16` | per-socket subs |
| `--verbose` | — | off | TraceLayer request logging (respects `RUST_LOG`); request URIs **redacted by default** — see "Request-log redaction" |
| `--log-full-requests` | `SPARQ_LOG_FULL_REQUESTS` | off (redaction ON) | (`sq-toze.34`) OPT OUT of log redaction: with `--verbose`, log the raw request URI (incl. the full `?query=` SPARQL text) verbatim; wherever warnings are logged (`--verbose` or `--audit-log`), log error details in full — see "Request-log redaction" |
| `--slow-query-ms N` | `SPARQ_SLOW_QUERY_MS` | off (`0`=off) | (feature `explain-json`, default-on) record queries and updates that take at least N ms at the write-gated `GET /admin/slow-queries`; see "Slow-query log" |
| `--slow-query-ring N` | `SPARQ_SLOW_QUERY_RING` | `32` | how many the slow-query log retains, slowest first (clamped to 1 to 1024) |
| `--auth-token TOKEN` | `SPARQ_AUTH_TOKEN` | off (no auth) | require `Authorization: Bearer TOKEN` on every WRITE (SPARQL Update + GSP PUT/POST/DELETE/PATCH) → `401` + `WWW-Authenticate: Bearer` otherwise; constant-time compared (QLever's `-a`) |
| `--auth-token-read` | `SPARQ_AUTH_TOKEN_READ` | off | ALSO gate reads with the same token (only meaningful with a token set) |
| `--allow-remote` | `SPARQ_ALLOW_REMOTE` | off | opt in to a non-loopback bind; without it a non-loopback `--addr` is **refused** unless the surface is fully authenticated (`--auth-token` AND `--auth-token-read`), with it it warns and proceeds |
| `--service-allow HOST[:PORT]\|*.SUFFIX[:PORT]` (repeatable) | `SPARQ_SERVICE_ALLOW` (comma/ws-sep) | empty = **deny ALL SERVICE** | (feature `service`) allowlist a SERVICE egress host (exact or `*.suffix` wildcard); a `:PORT` makes it **port-scoped** — that host on THAT port only (else every port) (`sq-a7jw4`); CLI + file + env are all merged (combined additively) |
| `--service-allow-file PATH` | — | — | (feature `service`) load allowlist entries, one per line (`#` comments + blanks ignored) |
| `--load-allow HOST[:PORT]\|*.SUFFIX[:PORT]` (repeatable) | `SPARQ_LOAD_ALLOW` (comma/ws-sep) | empty = **deny every `LOAD` over HTTP** | (feature `load-http`) a host that `LOAD <http://…>` in an update may read from; the syntax of `--service-allow`, flags and env are merged, see "LOAD over HTTP" |
| `--load-max-bytes N` | `SPARQ_LOAD_MAX_BYTES` | `67108864` | (feature `load-http`) the most bytes that the documents of one update may have together, then `413` |
| `--jsonld-document IRI PATH` (repeatable) | — | none = **every request context or frame is a `400`** | (feature `jsonld`) a JSON-LD context or frame that requests may name in a `Link` header; read at startup, never fetched — see "Document forms" |
| `--cors-allow-origin ORIGIN` (repeatable) | `SPARQ_CORS_ALLOW_ORIGIN` (comma/ws-sep) | empty = **no CORS headers** | allowlist a first-party browser origin (`scheme://host[:port]`); a listed `Origin` is reflected into `Access-Control-Allow-Origin` (never `*`, never credentials) + `Vary: Origin`, preflight `OPTIONS` answered; CLI + file + env merged additively — see "CORS" |
| `--cors-allow-origin-file PATH` | — | — | load CORS origins, one per line (`#` comments + blanks ignored) |
| `--time-travel-generations N` | `SPARQ_TIME_TRAVEL_GENERATIONS` | `16` | (feature) retained generations |
| `--time-travel-max-age SECS` | `SPARQ_TIME_TRAVEL_MAX_AGE` | off | (feature) age-out window |
| `--federation-descriptors` | `SPARQ_FEDERATION_DESCRIPTORS` | off | (feature `federation-descriptors`) serve a VoID at `/.well-known/void` + a SPARQL Service Description on `GET /sparql` with no query — see "Federation discovery" |
| `--facets` | `SPARQ_FACETS` | off | (feature `facets`) serve `POST /facets` grouped type/predicate/value counts over a pinned snapshot; read-gated — see "Grouped facet counts" (sq-lsp7k.5.2) |
| `--complete` | `SPARQ_COMPLETE` | off | (feature `complete`) serve `GET /complete?q=<text>` IRI/local-name/label completion over the default graph or one named graph; read-gated, refused under `--solid-authz` — see "IRI/label completion" (sq-lsp7k.9.3) |
| `--tpf` | `SPARQ_TPF` | off | (feature `tpf`) serve a Triple Pattern Fragments / LDF source endpoint at `GET /tpf?subject=&predicate=&object=` (paged, full Hydra paging incl. `first`/`last`, read-only); same flag also serves brTPF bind-restricted fragments (`values` param / `POST` body) when built with the `brtpf` feature — see "Triple Pattern Fragments" |
| `--shacl` | `SPARQ_SHACL` | off | (feature `shacl`) serve the SHACL validate endpoint `POST /shacl/validate` — POST a shapes graph, the server validates its loaded data graph against it; JSON report (default) or W3C report Turtle (`Accept: text/turtle`); read-only — see "SHACL validation endpoint" |
| `--shacl-guard` | `SPARQ_SHACL_GUARD` | off | (feature `shacl`) reject non-conforming UPDATE/GSP post-states with `422` + JSON validation report; store unchanged |
| `--shacl-shapes FILE` | `SPARQ_SHACL_SHAPES` | unset | (feature `shacl`) load the guard shapes graph once at startup, in the format of its extension (`.nt`, `.nq`, `.trig`, `.rdf` / `.owl`, else Turtle); required when the guard is on |
| `--solid-authz` | `SPARQ_SOLID_AUTHZ` | off | (feature `solid-authz`) serve the Solid WAC/ACP authorization endpoints `POST /authz/decide`+`/wac-allow`+`/query` — a fail-closed HTTP shell over `sparq-solid`; POST the pod dataset (or `"source":"server"` for the server's own loaded store, sq-snopa.8) + an already-resolved session, get the decision / `WAC-Allow` value / access-controlled query result; read-only — see "Solid WAC/ACP authorization endpoints" |
| *(env only — no flag)* | `SPARQ_SOLID_AUTHZ_TRUST` | off | (feature `solid-authz-trust`, implies `solid-authz`) opt-in stateless trust-graph extension to `POST /authz/decide` — a request may carry an additional `"trust"` JSON block containing credentials, a trust policy, and signed certification edges; the server runs the cert-graph closure (`derive_effective_rules`) and the `sparq_trust::admit` gate over them, injects any admitted facts into the pod dataset (the request's own, or a per-request fork of the server's store under `"source":"server"`), then runs the unchanged WAC/ACP decision; double-opt-in: the feature must be compiled AND this flag set AND the request must carry a `"trust"` block — see "Stateless trust-graph decision extension (sq-pfae.17)"; honest scope: anchored-not-proven clear-path only (no ZK/unlinkability claim; sq-qhy4 external audit PENDING) |
| *(env only — no flag)* | `SPARQ_SOLID_AUTHZ_TRUST_MAX_PAIRS` | `16384` | (feature `solid-authz-trust`) combined verify budget: `3 × certifications + direct rules + presented credentials + (direct rules + certifications) × presented credentials`. This includes key decodes and per-credential canonicalize-and-commit, even without a matching rule. Checked before key decoding and admission; excess → `403` with `trustDenyReason: "trust verify budget exceeded"`, retaining `trustDenied: true`. A sole override retains the legacy signature/pair ceiling and derives the combined allowance; with both limits explicit, `0` permits none of this work. |
| *(env only — no flag)* | `SPARQ_SOLID_AUTHZ_TRUST_MAX_PAIR_CHECKS` | `4096` | (feature `solid-authz-trust`) certification signatures plus potential rule/credential pairs; checked alongside the combined decode/commit allowance. Preserves the original pairing boundary. Excess → `403` trust deny before verification. |
| *(env only — no flag)* | `SPARQ_SOLID_AUTHZ_TRUST_MAX_CERTIFICATIONS` | `2048` | (feature `solid-authz-trust`) maximum certification edges per block, checked before any signature verification; excess → `403` trust deny. `0` permits no certifications. |
| *(env only — no flag)* | `SPARQ_SOLID_AUTHZ_TRUST_MAX_VALIDATION_WORK` | `65536` | (feature `solid-authz-trust`) maximum potential rule/triple validations: `(direct rules + certifications) × sum(credential triple counts)`; checked before derivation/admission because a pair can carry many triples. Excess → `403` trust deny. `0` permits no validation work. |
| *(env only — no flag)* | `SPARQ_SOLID_AUTHZ_BUILD_CONCURRENCY` | CPU count | (feature `solid-authz`) how many authorization-view BUILDS may run at once on the bounded blocking pool, across every `/authz/*` lane; `0` is read as `1` — see "Bounded authorization-build pool" |
| *(env only — no flag)* | `SPARQ_SOLID_AUTHZ_BUILD_WAIT_MS` | `2000` | (feature `solid-authz`) how long an `/authz/*` request waits for a free build slot before the fail-closed, retryable `503`; `0` refuses immediately when the pool is saturated — see "Bounded authorization-build pool" |
| `--brtpf-max-bindings N` | `SPARQ_BRTPF_MAX_BINDINGS` | `1024` (`0`=off) | (feature `brtpf`) **DoS cap on the brTPF binding-set mapping COUNT** — one index scan per mapping, so cost is super-linear in the count, not the bytes → `413` (`sq-r74h`) |
| `--brtpf-max-values-bytes N` | `SPARQ_BRTPF_MAX_VALUES_BYTES` | `1048576` (`0`=off) | (feature `brtpf`) **DoS cap on the raw brTPF `values` payload BYTES** — bounds the GET query-string carrier that `--max-body-bytes` never sees → `413` (`sq-r74h`) |
| `--audit-log` | `SPARQ_AUDIT_LOG` | off | (feature `audit-log`) per-query **access audit log** — see "Access audit log" |
| `--access-audit <file\|stderr>` | `SPARQ_ACCESS_AUDIT` | off | (feature `access-audit`) richer **structured access-audit sink** (typed JSON-Lines: actor / action / resource / decision+basis / ts / fingerprint) — see "Structured access-audit sink" |
| `--access-audit-graphs` | `SPARQ_ACCESS_AUDIT_GRAPHS=1` | off | (feature `access-audit`) also record **which graphs each `/sparql` query reads**; needs `--access-audit` — see "Structured access-audit sink" |
| `--audit-webid-header <name>` | `SPARQ_AUDIT_WEBID_HEADER` | off | (feature `access-audit`) **trust a fronting auth layer's forwarded WebID header** so the audit `actor` is the real authenticated subject (`webid:<iri>`) — set ONLY behind a trusted front (spoofable otherwise); see "Structured access-audit sink" |

In a library: `AppState::with_config(graph, ServerConfig { max_concurrent: 64, ..Default::default() })`
then `router(state)`, or `harden(my_router, &config)`.

### Server hardening — the DoS/SSRF limits (`sq-ebii` + `sq-4w18` + `sq-s5is`)

The threat model (a public, unauthenticated endpoint behind a gateway) calls for these
distinct limits. **Be precise about what each bounds** — only the body-size and ratio caps
are byte-hard; the timeout and both memory caps are *cooperative* (approximate in time), and
the memory caps are coarse working-set ceilings (row count / estimated bytes), not an RSS
quota:

1. **Query timeout** (`--query-timeout`, `SPARQ_QUERY_TIMEOUT`, default `30s`, `0`=off).
   The engine's cooperative `QueryBudget.deadline` stops the worker at its next coarse check
   (operator entry / per outer loop iteration); a wall-clock hard cap of `timeout + 2s` grace
   guarantees the HTTP `503` even if the engine is mid-stretch. Applies to **all** forms now
   — SELECT / ASK / CONSTRUCT / DESCRIBE / GSP-read **and** SPARQL Update
   (`application/sparql-update` + GSP `PUT`/`POST`/`DELETE`/`PATCH`): the update path runs under the
   same cooperative budget on the writer thread *and* the same wall-clock await cap on the
   HTTP side. *Bounds:* wall-clock per request, approximately (next-check granularity).
   *Caveat:* updates are sequenced on a single writer, so a long update blocks the queue
   behind it until it finishes — this cap bounds the **client's own wait**, while the writer
   runs the WHERE to its cooperative stop. To bound that **head-of-line blocking** of the
   queue, set a separate, shorter WHERE deadline — see (1b).
   - **1b. UPDATE writer-side WHERE deadline / head-of-line bound**
     (`--update-where-timeout`, `SPARQ_UPDATE_WHERE_TIMEOUT`, default **unset** = use
     `--query-timeout`; `sq-nulp`). A SEPARATE, typically-shorter cooperative deadline applied
     ONLY to the WHERE phase of a SPARQL UPDATE on the writer thread: the update's budget
     deadline becomes `min(query_timeout, update_where_timeout)`, so a slow update releases the
     single sequenced writer within this window instead of holding it for the full (usually
     longer) read timeout — bounding how long one slow update can head-of-line block every
     queued update behind it. Cooperative, like the query timeout (next-check granularity); a
     tunable backstop, not hard preemption. Unset ⇒ the update WHERE budget is exactly
     `--query-timeout` (unchanged). The offending update gets a `503`.
2. **Memory cap** (`--max-query-rows`, `SPARQ_MAX_QUERY_ROWS`, default **off**, `0`=off).
   A coarse OOM circuit-breaker: an upper bound on the **row count** of any *materialised
   intermediate or final* result the engine builds, on **every** form (including
   CONSTRUCT/DESCRIBE and an UPDATE's `DELETE/INSERT … WHERE`), via the engine's
   `QueryBudget.max_rows` working-set bound. A join blow-up aborts with an honest `413`
   instead of OOMing; the speculative cross-product allocation is also capped up-front.
   *Bounds:* **cardinality (rows), not bytes.* Peak heap ≈ `rows × per-row term cost`, so a
   query with few but very wide rows (many vars / huge literals) can still exceed the implied
   memory; dictionary growth and sort/group scratch are outside it. It
   is also approximate in time (coarse checks). Treat it as a blunt anti-OOM breaker, **not**
   an RSS quota. Distinct from `--max-results` (the result/solution cap, folded into the
   budget on SELECT / CONSTRUCT/DESCRIBE / EXPLAIN ANALYZE — but not ASK / GSP-read / UPDATE);
   on a path where both apply, the effective cap is the tighter of the two. For the row cap's
   width/literal blind spots, see the byte-accounted companion (2b).
2b. **Byte-accounted memory cap** (`--max-query-bytes`, `SPARQ_MAX_QUERY_BYTES`, default
   **off**, `0`=off; `sq-s5is`). The byte-accounted twin of (2): instead of counting ROWS it
   costs the estimated working-set BYTES — `rows × width × size_of::<Id>()` for each
   materialised intermediate (so it prices the WIDTH the row cap is blind to) PLUS the bytes
   of query-COMPUTED terms (BIND / aggregate / CONSTRUCT scratch interned into the per-query
   local vocab — the non-row allocations the row cap misses), of the triples that CONSTRUCT and
   DESCRIBE return, and of the quads that an UPDATE's templates delete and insert. Enforced via
   `QueryBudget.max_bytes` on **every** form (incl. an UPDATE's WHERE), at the same coarse
   cooperative sites, honest `413` on overflow. *Bounds:* the QUERY working set, estimated as
   a portable **lower** bound on real heap (ignores allocator overhead, `SmallVec`
   inline-vs-spill, and the pre-existing dictionary/index memory) — so it is strictly tighter
   and more width/literal-aware than the row cap, but still a coarse circuit-breaker, **not**
   an exact RSS quota. Composes with (2) and `--max-results`: whichever ceiling trips first
   aborts. **Computed strings are bounded even while this cap is off**: a function, cast or
   `GROUP_CONCAT` result above 64 MiB, a `REGEX`/`REPLACE` pattern above 16 KiB that is not a
   constant in the query, or more than 1 GiB of computed strings held at once (the first 128
   bytes of each are free) is the same `413`, raised before the string is allocated or the
   pattern compiled. What a `CONSTRUCT` or UPDATE template copies for every solution (its
   constants, and variables it uses more than once) counts towards the 1 GiB. Setting `--max-query-bytes` replaces both defaults, so raise it for a query that
   really needs a longer string. Stored strings that a query only reads are not counted, and
   neither are rows: a large join still needs (2) or this cap.
   Both caps measure the plan that runs. If a faster plan exceeds one, the query is evaluated
   once more with a more conservative plan, and only that outcome is final. The query timeout
   spans both attempts. A limited query can do its work twice, so a query that previously
   finished close to its deadline can time out. Queries containing SERVICE or calls to
   registered functions or aggregates start with the conservative plan to avoid
   repeating external calls.
   A query cannot start over once part of its response has been sent.
3. **Decompression-ratio cap** (`--max-decompress-ratio`, `SPARQ_MAX_DECOMPRESS_RATIO`,
   default `20`×, `0`=refuse gzip). When a request body arrives `Content-Encoding: gzip`
   the server inflates it with a hard ceiling of
   `min(ratio × compressed_len, max_body_bytes)`, checked **during** inflate (bounded
   `Read::take`), and refuses with `413` the moment the decompressed output would cross it —
   so a tiny but pathologically compressible body cannot inflate into an OOM. `0` refuses
   gzip bodies outright (fail-closed). *Bounds:* the bodies **the server itself** inflates
   (a query, an update or an RDF document). An unknown `Content-Encoding` is a `415`.
   *Caveat:* it does **not** cover what the *engine* fetches for a `SERVICE` or a
   `LOAD <url>`. Limit 4 controls which hosts it may contact, and `--load-max-bytes`
   limits how much a `LOAD` reads. The
   compressed bytes pass the `--max-body-bytes` gate first, and the decompressed ceiling is
   `min(ratio × compressed_len, max_body_bytes)` — so the decompressed output is itself capped
   at `max_body_bytes`, never `max_body_bytes × ratio`.
4. **SERVICE-SSRF egress allowlist** (`--service-allow` / `--service-allow-file` /
   `SPARQ_SERVICE_ALLOW`, default **deny ALL**, feature `service`) — shipped in `sq-4w18`,
   see "SERVICE federation (egress allowlist)" below. A `SERVICE <iri>` turns
   attacker-controlled query text into an outbound request from the server host (textbook
   SSRF; worst case the `169.254.169.254` cloud-metadata IP), so it reaches **nothing**
   unless its host is allowlisted, enforced on the *resolved* IP before any socket opens
   (DNS-rebinding-safe), uniformly across queries / ASK / CONSTRUCT/DESCRIBE / subscriptions
   / federated `INSERT … WHERE`. An entry may be **port-scoped** (`host:port`) to permit a
   host on exactly one port — strictly narrower than the bare host (`sq-a7jw4`).
   The SERVICE agent ignores `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY`: it always
   connects directly to the vetted address, so a proxy can never stand in for the
   destination the allowlist checked (#7012).
   `LOAD <http://…>` (`--load-allow` / `SPARQ_LOAD_ALLOW`, default **deny ALL**, feature
   `load-http`) has a list of its own with the same checks, see "LOAD over HTTP" below.

Library callers set these on `ServerConfig` (`query_timeout`, `max_query_rows`,
`max_query_bytes`, `max_decompress_ratio`, `service_allow`). Embedders driving the engine
directly thread a `sparq_engine::QueryBudget { deadline, max_rows, max_bytes, ..QueryBudget::unlimited() }` into
`*_with_budget` query entry points and `update_in_place_with_budget`, and wrap calls in
`sparq_engine::with_service_egress_policy(strict, [host], || …)`.

### CORS — off by default; opt-in first-party origin allowlist (`sq-o7o0`, ASVS V14.5.3)

`sparq-server` is a SPARQL **data API**, so by default it emits **no CORS headers** — a
cross-origin browser `fetch` cannot read its responses (the safe posture). Do nothing and you
keep that. For a **first-party** browser app on another origin, allowlist its exact origin(s):

```sh
cargo run -p sparq-server -- --cors-allow-origin https://app.example.org data.ttl
SPARQ_CORS_ALLOW_ORIGIN='https://app.example.org, http://localhost:5173' \
  cargo run -p sparq-server -- data.ttl
# or one origin per line: --cors-allow-origin-file ./cors-origins.txt
```

Each entry is an RFC 6454 origin `scheme://host[:port]`. CLI + `--cors-allow-origin-file` + env
merge additively (same precedence as the SERVICE allowlist). When non-empty, a middleware in
`harden()` reflects an **allowlisted** request `Origin` into `Access-Control-Allow-Origin` (+
`Vary: Origin`) and answers the `OPTIONS` preflight for it; an **un-listed** origin gets **no**
CORS header (browser blocks it). Deliberately conservative: **never** `Access-Control-Allow-
Origin: *`, **never** `Access-Control-Allow-Credentials`, a `*` entry is rejected at startup. It
is a **browser-read gate only** — it does *not* relax the Bearer-token auth gate, the bind
posture, the body limit, the SERVICE allowlist, or the row caps (an allowlisted browser still
needs the token to write). Library callers set `ServerConfig.cors_allow: CorsAllowlist`
(re-exported at the crate root).

### Access audit log — opt-in per-query audit trail (`sq-0bxp`, CDMC CD-2)

A **per-query access audit log** for compliance regimes that need a per-subject / per-query
trail (CDMC CD-2, ISO 27001 A.8.15, EU CRA logging) — distinct from the aggregate-only
`/metrics`. **Doubly opt-in:** compile with the `audit-log` cargo feature, then turn it on at
runtime with `--audit-log` (env `SPARQ_AUDIT_LOG=1`). Off (either), the module and every call
site are `#[cfg]`-stripped or short-circuited before any record is built — a request pays
essentially zero.

For each query / update / Graph-Store request the server emits **one** structured `tracing`
event under the dedicated `target: "sparq_server::audit"` (`tracing::info!`). Route it to your
sink with the standard `RUST_LOG` machinery, independently of the `--verbose` request log:
`RUST_LOG=sparq_server::audit=info`. (`--audit-log` installs a subscriber on its own if
`--verbose` did not.) Fields:

| field | meaning |
| --- | --- |
| `requester` | `anonymous`, or `token:<fnv1a-hash>` of the presented Bearer token — **never the raw token** |
| `op` | `query` / `update` / `graph_read` / `graph_write` (operation class, keyed on whether it mutates) |
| `fingerprint` | FNV-1a hash (hex) of the trimmed query/update text — **not the query text** |
| `decision` | `allowed` or `denied` |
| `reason` | denial reason (`auth: missing or invalid Bearer token`); empty when allowed |
| `status` | the HTTP status the client saw (`200` / `401` / `413` / …) |
| `rows` | result-row count when known (else absent — `status` is the authoritative outcome) |
| `duration_us` | handler wall-clock in microseconds |

**No-PII / no-info-leak posture (reuses the #241 lesson):** this is a **server-side** log under
the operator's control — it is NEVER written to the HTTP response. It deliberately does **not**
log the full query text (raw SPARQL can disclose loaded-data fragments or caller PII — the #241
contract) nor the Bearer secret; only a stable, non-reversible fingerprint of each, enough to
correlate repeated identical queries / a recurring caller across requests and restarts. Library
callers set `ServerConfig { audit_log: true, .. }` (field present only with the feature). See
`crates/sparq-server/src/audit.rs`.

### Request-log redaction — keep query text out of the `--verbose` log (`sq-toze.34`, ON by default)

`--verbose` installs `tower_http::trace`, whose default span records the request **URI** — and
for `GET /sparql?query=…` the *full SPARQL query text is in that URI*, where it can carry PII (a
patient IRI, an email in a `FILTER`, a literal in `INSERT DATA`). Logging it verbatim leaks
sensitive content into operator logs.

**Redaction is ON by default** (always compiled — no feature gate): with `--verbose` the request
log keeps the URI *path* verbatim but replaces the *query string* with `?<redacted len=N fp=…>`
— a length signal + a stable, non-reversible FNV-1a fingerprint (the same construction the audit
log uses). Logs stay correlation-useful (same query → same `fp`) without exposing content.
For `/tpf`, only `subject`, `predicate`, `object`, `graph`, and `page` names are retained:
term values and nonnumeric `page` values get placeholders, while nonempty ASCII-digit
`page` values remain visible. Unknown fields, including their names, are redacted in full.
**`--log-full-requests`** (env `SPARQ_LOG_FULL_REQUESTS=1`) opts OUT and logs the URI verbatim,
as the bare TraceLayer did — the deliberate debug escape hatch. Library: `ServerConfig {
verbose: true, redact_logs: true /* default */, .. }`.

The same switch governs the detail an error withholds from its client when that detail is drawn
from the request or the data (a parse error quoting the query, a term or a body; an engine
message quoting data; a refused `SERVICE` host): the warning that records it logs the
`<redacted len=N fp=…>` placeholder (`sparq_server::redact::placeholder`) unless
`--log-full-requests` is set, and then the detail in full. The binary logs warnings only with
`--verbose` (or `--audit-log`); an embedder's own subscriber sees them either way. Operator detail
(a persist path, an I/O error, a backup or compaction failure) is always logged in full. A short
detail's fingerprint can be confirmed by guessing it, as a short query's can.

**Default rationale:** enabling `--verbose` for debugging should not silently write
potentially-sensitive query text to disk / a SIEM; content-logging is the *deliberate* choice.
**Honest boundary — log-CONTENT redaction, not anonymity:** the log still records method,
path/endpoint, status, a size signal and timing (it would not be a request log otherwise), so
an adversary still learns *that* a request of roughly-this-size hit *this* endpoint at *this*
time and (via `fp`) that the same query recurred. That metadata is not erased. It is also NOT
the ZK/MPC privacy story — purely operator-log hygiene, complementary to error-body sanitisation
(`sq-kfel`/#241) and the audit fingerprint. See `crates/sparq-server/src/redact.rs`.

### Structured access-audit sink — opt-in pluggable JSON-Lines trail (`sq-gos8`, epic sq-toze, ASVS V7 / ISO 27001 A.8.15 / CDMC CD-2)

A **richer, structured** sibling of the `audit-log` trail above, for compliance audit trails that
need a TYPED, self-describing access record per ENFORCED decision rather than a flat `tracing`
line. **Opt-in:** compile with the `access-audit` cargo feature, then configure a sink with
`--access-audit <file|stderr>` (env `SPARQ_ACCESS_AUDIT`; the literal `stderr` writes to stderr,
any other value is a file path). Off (no feature, or no sink configured), the module + every call
site are `#[cfg]`-stripped / short-circuited (`Option` check) — a request pays essentially zero.

It hooks the **real enforcement seam** (the same `auth_gate` that actually allows/denies the
request), so the recorded decision is the one the server enforced — never a claimed-but-
disconnected one. Each event is emitted through a pluggable **`AuditSink` trait** (the default
`WriterSink` writes one JSON object per line; heavy/external sinks — a SIEM client, an OTel
exporter — stay OUT of core, an embedder implements the trait and installs an
`Arc<dyn AuditSink>`). Record fields:

| field | meaning |
| --- | --- |
| `ts` | RFC-3339 UTC timestamp (`YYYY-MM-DDTHH:MM:SS.mmmZ`) |
| `actor` | `anonymous`, `token:<fnv1a>` (Bearer fingerprint, **never the raw token**), or `webid:<iri>` (an authenticated WebID/agent IRI — recorded verbatim) |
| `action` | `query` / `update` / `graph_read` / `graph_write` |
| `resource` + `resource_kind` | the dataset (`/sparql`) or the named-**graph IRI** the request addressed (`named_graph`) |
| `decision` | `allow` / `deny` (the ACTUALLY-enforced outcome) |
| `policy_basis` | the enforcement reason (`bearer-auth: allowed` / `bearer-auth: missing or invalid token`) |
| `fingerprint` | FNV-1a hash (hex) of the trimmed query/update — **not the query text** (`-` for a GSP body) |
| `status` | the HTTP status the client saw |
| `duration_us` | handler wall-clock, microseconds |

**Privacy boundary — stated honestly:** an audit trail exists to record WHO accessed WHAT, so —
**by design, and unlike the request log** — this sink **records identities and resource IRIs**
(the actor + the named-graph IRI are first-class fields; that is the operator's deliberate opt-in
choice). What it does **NOT** record is query **CONTENT**: the query/update text is logged only as
its non-reversible `fingerprint`, never raw, because a query body can carry PII (a patient IRI in a
`FILTER`, an email literal) — the #241 / sq-toze.34 redaction posture. It does **not** double-log
the content the redaction work just protected. One line: **identities + resources are logged;
content stays fingerprinted.** Library callers set `ServerConfig { access_audit:
Some(SinkTarget::File(path)), .. }` (field present only with the feature). See
`crates/sparq-server/src/access_audit.rs`.

**Actor enrichment from a trusted front (`sq-ljfz`).** By default the `actor` is derived from the
local Bearer gate (`token:<fnv1a>` / `anonymous`) — `sparq-server`'s own auth is a single shared
secret, not per-user. To record the **real authenticated WebID** instead, run the server behind a
fronting authorization layer — `sparq-solid`, or any Solid/WAC reverse-proxy / identity gateway
(the "reverse proxy / gateway or sparq-solid" the bind warnings name) — that authenticates the
user (resolves their WebID from a WAC/ACP session) and forwards it in a request header, then name
that header with `--audit-webid-header <name>` (env `SPARQ_AUDIT_WEBID_HEADER`, library field
`ServerConfig { audit_webid_header: Some(name), .. }`). When set, a present non-empty value of that
header becomes `actor = webid:<iri>` (the audit attributes access to *who*, not to *which shared
secret*); empty/absent falls back to the Bearer gate, byte-identical to before. **Security:** a
forwarded header is client-spoofable, so this is honoured ONLY when an operator explicitly names a
trusted header — set it **only** when the server runs behind that trusted front (never exposed
directly to untrusted clients), and ensure the front sets/overwrites the header so a direct client
cannot inject an arbitrary WebID. With no trusted header configured (the default) any such header
is ignored.

**Which graphs a query reads (`--access-audit-graphs`).** The access record names what a request
addresses, which for a query is only `/sparql`. With this flag (library:
`AppState::with_graph_read_audit()`) the server writes a second record for each query that `/sparql`
evaluates, when the evaluation ends, also if it fails:

```json
{"ts":"…","event":"graph_reads","actor":"anonymous","fingerprint":"…","default_graph":false,"graphs":["http://ex/g"],"truncated":false}
```

`actor` and `fingerprint` match the access record, and only this record has an `event` key. A graph
that is not listed did not influence the answer. A listed one was read, which does not mean that it
contributed a solution: `GRAPH ?g` reads every graph it tries. A record holds at most 1024 graph
names, and `truncated` says that there were more. A plan without `ANALYZE` reads nothing and has no
such record. Updates, subscriptions, query templates, `/authz/query`, Triple Pattern Fragments and
remote `SERVICE` endpoints are not covered. A custom `AuditSink` gets the event through
`record_graph_reads`, which ignores it by default.

**Composing the two audit sinks (`sq-bif.14`).** `audit-log` (a process-global `tracing` sink) and
`access-audit` (a per-`AppState` JSON-Lines file sink) can be compiled in and turned on at runtime
TOGETHER. They hook the SAME request handler, so a single request emits BOTH records. The
load-bearing invariant — verified by `tests/audit_composition.rs` (gated on
`--features audit-log,access-audit`) — is that the two independently-derived records AGREE on the
request's operation, the ACTUALLY-enforced decision, the HTTP status, and the NON-reversible query
`fingerprint` (both sinks share the same FNV-1a-over-trimmed-text fingerprint), and that the
redaction boundary holds in BOTH (neither writes the raw query text or the Bearer token, and the
fingerprint never leaks to the HTTP response body) for an allowed AND a denied request. This is a
redaction-posture invariant, not an unqualified security guarantee — the audit trail records
identities and resource IRIs by design (see the privacy-boundary note above).

## Gotchas / feature flags / prerequisites

- **Auth — optional Bearer write gate; loopback-by-default; non-loopback bind refused
  unless safe.** With no `--auth-token` the server is unauthenticated (read+write open to
  anyone who can reach the port) — the back-compat default. Set `--auth-token <TOKEN>` (env
  `SPARQ_AUTH_TOKEN`) to require `Authorization: Bearer <TOKEN>` on every WRITE (SPARQL Update
  + GSP `PUT`/`POST`/`DELETE`/`PATCH`); `401` + `WWW-Authenticate: Bearer` otherwise (constant-time
  compared; QLever's `-a <token>`; missing-vs-wrong are indistinguishable). The classification
  keys on whether the request **mutates**, not the route — an Update smuggled through the
  query path is gated too. Add `--auth-token-read` (env `SPARQ_AUTH_TOKEN_READ=1`) to ALSO
  gate reads — INCLUDING the subscription transports (`/subscriptions` WS + `/subscriptions/sse`
  SSE, both a read surface), closing the prior read-auth bypass (bead `sq-cxk5`): the SSE GET
  takes the `Authorization: Bearer` header; the WS upgrade accepts that header OR (for browsers)
  a `Sec-WebSocket-Protocol: bearer.<token>` subprotocol. The binary binds
  `127.0.0.1:3030` by default and **refuses** a non-loopback
  `--addr` (incl. `0.0.0.0`/`::`) unless `--allow-remote` / `SPARQ_ALLOW_REMOTE=1` OR the
  whole surface is authenticated (`--auth-token` AND `--auth-token-read`); even then it warns.
  A write-token alone still leaves reads open, so it does NOT by itself make a remote bind
  safe. Deliver the token over TLS (terminate at a proxy). For per-user authz front it with a
  reverse proxy / gateway (or `sparq-solid`). The token is authentication, NOT a resource
  cap: it is orthogonal to the DoS caps. No rate limit; `--max-results` / `--max-query-rows`
  are unlimited by default — set the four hardening caps (timeout, memory, decompression-ratio,
  SERVICE allowlist; see "Server hardening — the four DoS/SSRF limits") **plus** a gateway
  rate limiter before exposing it (beads `sq-zcby`, `sq-o4qf`, `sq-ebii`, `sq-4w18`).
- **SERVICE federation (egress allowlist).** `SERVICE` is OFF in the default build (build
  with `--features service` to enable it). Even enabled, the server is **default-DENY-all
  SERVICE**: a `SERVICE <iri>` clause reaches **nothing** unless its host is allowlisted —
  via `--service-allow HOST` / `*.SUFFIX` (repeatable), `--service-allow-file PATH` (one
  entry per line), or `SPARQ_SERVICE_ALLOW` (comma/whitespace-separated). All three are
  combined additively (the CLI only ever widens the env baseline). Rationale: a `SERVICE`
  clause turns attacker-controlled query text into an outbound request from the server
  host (textbook SSRF; worst case the `169.254.169.254` cloud-metadata IP), so the
  network-exposed surface must opt in to every reachable host. Matching is
  case-insensitive against the SERVICE IRI authority; a `*.example.org` entry matches the
  apex `example.org` and any subdomain. An entry may be **host-level** (`192.0.2.10` — every
  port) or **port-scoped** (`192.0.2.10:8080`, `[::1]:8053`, `sparql.example.org:8443`,
  `*.example.org:443` — that host on THAT port ONLY, rejecting every other port) (`sq-a7jw4`):
  a port-scoped entry is strictly NARROWER — the way to permit exactly one ephemeral loopback
  endpoint for in-process SERVICE federation without re-opening the whole host. (This TIGHTENS
  earlier behaviour: a `host:port` entry used to have its port stripped and widen to every
  port; it now means EXACTLY that port. A port-LESS entry is unchanged — still every port.)
  An entry that is not a host or `host:port`, such as a URL, stops the start with an error.
  Unlike the engine's standalone default (which lets
  public IPs through and only blocks private ones), the server is **strict**: even a public
  host must be on the allowlist. The allowlist applies uniformly to queries, ASK,
  CONSTRUCT/DESCRIBE, subscriptions and federated `INSERT … WHERE` updates, and is enforced
  before any socket is opened (DNS-rebinding-safe, on the *resolved* IP). The startup log
  prints the effective allowlist. A non-`SILENT` `SERVICE` that is refused is an honest
  **`403 Forbidden`** (`sq-iu0c`) — a *policy* refusal, distinct from the `500` an
  unclassified execution error gives, so clients and alerting can tell a blocked egress
  target apart from a real server fault (the refused host is sanitized out of the body and
  goes only to the server log). `SERVICE SILENT` still swallows the refusal to the empty
  relation (no `403`). Beads `sq-4w18` (this wiring), `sq-2v6f` (the engine SSRF
  filter), `sq-iu0c` (the `403` classification). Embedders that drive the engine directly use
  `sparq_engine::with_service_egress_policy(strict, [host], || …)` /
  `with_service_egress_allow([host], || …)`.
  - **Per-request / per-query egress override (`sq-9xoh`, feature `service`).** A multi-tenant
    or gateway deployment can make the reachable SERVICE host set depend on the *request* instead
    of the single static allowlist: set `ServerConfig::service_allow_override` to a
    `ServiceAllowOverride::new(|headers| …)` hook (a `Fn(&HeaderMap) -> Option<ServiceAllowlist>`,
    `Send + Sync`). It is invoked once per **read** request (SELECT / ASK / CONSTRUCT / DESCRIBE /
    EXPLAIN ANALYZE); returning `Some(allowlist)` substitutes that allowlist for that one request
    (installed in the same STRICT/allowlist-only mode — an empty returned allowlist therefore
    **denies all** SERVICE for the request), and `None` falls back to the static `service_allow`.
    `None` (the default) keeps the historical single-allowlist behaviour exactly. The hook can
    only narrow or substitute the host set — it can never relax the fail-closed posture. It is
    **not** applied to the SPARQL-Update writer path: updates are sequenced and group-committed on
    one shared writer thread with no per-request header context (batch-mates may carry different
    tokens), so federated `INSERT … WHERE` updates continue to use the operator's static
    `service_allow`.
- **LOAD over HTTP** (feature `load-http`, off by default). `LOAD <http://…>` and
  `LOAD <https://…>` in an update read a document from another server. Without the feature this is
  a `400`. With it, only hosts in `--load-allow` or `SPARQ_LOAD_ALLOW` can be reached, and none by
  default. Syntax and checks are those of SERVICE above, also for each redirect, but permission
  for SERVICE is none for `LOAD`, or the other way round.
  - The server reads all documents of an update before the update takes its turn, so other updates
    don't wait for the network. If one can't be read, nothing of the update is applied, except that
    `LOAD SILENT` goes on without its document.
  - Reading may take as long as a query (`--query-timeout`; 30 seconds if that is off) and
    `--load-max-bytes` in total. Up to `--max-concurrent` updates can read at the same time, so
    plan memory for that many. The loaded triples count for `--max-query-rows` and
    `--max-query-bytes`.
  - A host that is not allowed is a `403`, documents that are too long a `413`, too slow a `503`,
    and any other failure a `400`. The body doesn't say more. The reason is in the log with
    `--verbose --log-full-requests`.
  - Formats: Turtle, TriG, N-Triples, N-Quads, and RDF/XML and JSON-LD in builds that have them. A
    JSON-LD document whose context is another address is refused: contexts are not fetched.
  - `LOAD <file://…>` stays refused.
- **Feature flags.** `server` (default-on) pulls axum/tokio/tower — the binary needs it
  (`required-features = ["server"]`). `?generation=N` pinning + the `Sparq-Generation`
  header are in the **default build** (bounded to the ring's concurrency-retention window —
  `sq-ci2d6`); `time-travel` (default **off**) only EXTENDS the retention window (the
  `--time-travel-generations` / `--time-travel-max-age` flags, `AppState::at`, and the wider
  `?generation=N` reach). `geo` (default **off**) installs sparq-geo's `geof:` GeoSPARQL
  functions on query/update/subscription paths; without it an unknown `geof:` IRI is a
  `500`. `federation-descriptors` (default **off**, `sq-d3d8`) pulls the light
  `sparq-introspect` crate and serves the OPT-IN VoID + Service-Description discovery
  endpoints (still gated at runtime by `--federation-descriptors`; see "Federation
  discovery"). `facets` (default **off**, `sq-lsp7k.5.2`) uses the same light
  `sparq-introspect` dependency for `POST /facets`, still gated at runtime by `--facets`;
  `facets-numeric` (default **off**) implies it and adds numeric ranges to the response.
  `complete` (default **off**, `sq-lsp7k.9.3`) pulls `sparq-text` with its default
  features disabled and serves `GET /complete`, still gated at runtime by `--complete`;
  `complete-rank` (default **off**) implies it, pulls `sparq-algos` and adds `rank=importance`.
  Run feature tests: `cargo test -p sparq-server --features time-travel` / `--features geo` /
  `--features federation-descriptors` / `--features facets` / `--features complete`.
- **Named graphs are real (since conformance round 3).** The engine stores the FULL dataset
  — default graph + named graphs — so `GRAPH <g> { … }` / `GRAPH ?g { … }` evaluate, and a
  GSP graph resource (`?graph=<iri>` or the direct request URI) addresses a genuine named
  graph (no longer a default-graph alias). `FROM`/`FROM NAMED` re-scope the active dataset, and
  the protocol's dataset-override params are **applied** (sq-z33x), not just accepted:
  `default-graph-uri`/`named-graph-uri` synthesize the query's active dataset (replacing any
  in-query `FROM`/`FROM NAMED` per §2.1.4), and `using-graph-uri`/`using-named-graph-uri` re-scope
  an update's `WHERE` (per §2.2; combining with an in-update `USING`/`USING NAMED`/`WITH` is a
  `400`, as is a non-IRI graph value). Time-travel pinning is `/sparql` queries only (GSP
  read/write and subscriptions always operate on current).
- **Update operations.** Engine handles `INSERT DATA`, `DELETE DATA`, `CLEAR`/`DROP`/`CREATE`
  (DEFAULT / named / ALL), `LOAD`, and `DELETE/INSERT … WHERE` — over the default graph AND
  named graphs. After an operation's `;`, `PREFIX` and `BASE` can change for later operations.
  The `using-graph-uri` and `using-named-graph-uri` parameters preserve each operation's
  resolved IRIs and base for `IRI()` and `URI()`. Empty templates such as `DELETE WHERE {}`
  also accept a dataset override. These parameters apply to `WHERE` clauses, so together with `ADD`, `COPY` or `MOVE` the answer
  is `400`; the same holds for a graph-store `PATCH` of a named graph. Put `VERSION` only in the initial prologue.
  A failing operation is refused with `400` (a `LOAD` over HTTP also with `403`, `413` or `503`),
  atomically (no partial effect published). `apply_update` **blocks** (group-commit + O(graph) fork) — never call it on the
  async runtime directly; the HTTP handler (and the GSP write verbs) already use
  `spawn_blocking`.
- **Multi-operation update bodies are accepted and applied ATOMICALLY (one request, one
  commit).** A SPARQL 1.1 Update request is a sequence of `;`-separated operations, and the
  endpoint takes the WHOLE body as ONE update (it is never split on `;`): e.g. a Solid PSS
  `putDocument` body — `PREFIX ldp: <http://www.w3.org/ns/ldp#> DROP SILENT GRAPH <urn:r> ;
  INSERT DATA { GRAPH <urn:r> { <urn:r> <urn:p> 1 } GRAPH <urn:parent> { <urn:parent> ldp:contains <urn:r> } }` — is one request → a single `204`, with the resource graph AND the parent
  containment triple either BOTH applied or (on any operation failing) NEITHER. The sequenced
  writer applies the body to a private fork and publishes only on full success, so a partial
  body is never visible (in-memory all-or-nothing). On `--persist` the whole body's resolved
  delta is committed as ONE fsync'd transaction-journal frame BEFORE the `204`, so a crash
  mid-body can never leave the parent `ldp:contains` desynced from the child graph it points at
  (the journal redoes the whole frame, or none of it, on `Graph::open`). (sq-ycle / gh-48; see
  `crates/sparq-server/tests/persist.rs::pss_combined_multiop_body_accepted_and_atomic` and
  `::invalid_second_op_leaves_no_partial_write`.)
- **GSP write created-vs-replaced status is advisory.** PUT/POST sample graph existence from
  the current generation to choose `201` vs `204`. The check looks for a triple, so an
  empty named graph counts as absent for this check and for GSP DELETE (`404`).
  The write itself is atomic on the sequenced writer.
- **Durability — opt-in via `--persist DIR` (default in-memory).** With NO `--persist` the
  server is in-memory and updates are **lost on restart** (the back-compat default). Pass
  `--persist <DIR>` (env `SPARQ_PERSIST_DIR`) to make the on-disk index at `DIR` the durable,
  rebuildable source of truth (QLever's `--persist-updates`): every committed UPDATE — default
  graph AND named graphs — is write-ahead-logged + **fsync'd before the group-commit ack** (the
  `204`), so a process restart on the same `DIR` restores **all** prior updates with **no
  rebuild** (`Graph::open` replays the WAL). On startup an existing store at `DIR` is opened (its
  WAL replayed; any `DATA_FILE` seed ignored — the persisted store wins); an empty `DIR` is
  seeded from `DATA_FILE`. Library callers set `ServerConfig::persist_dir` and build with
  `AppState::try_with_config` (returns the durable-open error). Deferred hardening (beaded):
  byte-accounted durability metrics, graceful degradation on a *transient* disk error (today a
  durability failure refuses the write rather than losing it). (sq-7cxr / gh-44.) The fail-closed contract under a
  durable-write failure is regression-guarded over HTTP by `tests/persist.rs` via the
  `test-seams`-only seal seam (`AppState::with_config_inject_durable_failure`): a refused write
  returns `503` and is NEVER published, the writer thread survives, reads keep serving the last
  published snapshot, and a recovered write is durable across a restart — covered for a transient
  burst, a permanent jam, AND (sq-bif.14) an INTERLEAVED recover→fail→recover sequence whose final
  durable set is exactly the successful writes (no refused write resurrects).
- **Durable UPDATE journals include named-graph existence.** One committed frame records
  inserts, deletes, creates and drops in order. Recovery supports both the previous data-only
  journal and the current operation format. A failed journal materialization or indeterminate
  log write freezes the tree; later durable writes are refused until recovery.
- **Named-graph layout recovery is hardened.** The manifest records stable slot ids and the
  next allocation id. Creating a graph adds one manifest entry; dropping one removes only that
  entry. Removing a child from the attached in-memory set does not remove its on-disk manifest
  entry. Use the durable drop methods to change the persisted set. Public named accessors refuse
  moving durable children and refuse inserting in-memory children into a directory-backed root.
  A stale child may be removed from memory without changing the current directories.
- **Startup opens every named graph.** One that cannot be opened is a startup error naming its
  directory, and the store is left as it was.
- **Cleanup follows validation.** The complete declared tree, including nested
  named graphs, must open before undeclared slots are swept, by the open itself when it leaves
  no named graph unopened and otherwise by `/admin/compact` or `sparq-cli compact`. Cleanup preserves separate root
  stores, unmarked store images and directories containing held locks. Linked `named/`
  containers are refused before cleanup or a DROP ALL manifest commit. Only a writable handle holding the
  exclusive store lock cleans undeclared slots. Cleanup failures leave the slot in place and
  emit a warning naming its path. Read-only opens perform no sweep. A whole-store rewrite
  (save, compaction or vacuum) produces a fresh layout.
- **Manifest publication follows the durability barrier.** Child files and directories, the
  named container, and root files (including numeric, temporal and streamed caches) are synced
  before publication. Default-only saves and builds sync root files as well. Slot reservation
  creates a fresh directory, skips occupied ids and reports other errors.
- **One server per `--persist DIR`.** The server holds `DIR`'s exclusive lock (sparq-core
  `dir_lock`; `Graph::open_or_create`) for its lifetime: a second server, `sparq-cli compact`, or a
  read-only `sparq-cli query-mmap` on the same `DIR` fails at once (`WouldBlock`) while it runs.
  The lock files are `DIR.lock` **beside** `DIR` (taken when it exists or can be created) and
  `DIR/sparq.lock` inside it. `/admin/restore?persist=true` and `/admin/compact` swap `DIR` under
  that same lock (`Graph::restore_in_place`, `Graph::vacuum`), and a swap renames `DIR`, so it
  needs `DIR.lock`: with `--persist` at a volume root on a read-only root filesystem (`/data`,
  whose `DIR.lock` would go in `/`) the server starts and keeps one writer through the inside
  lock, but those two endpoints are refused with an error naming the parent; point `--persist`
  at a subdirectory (`/data/store`) to have both. Never delete either lock file as stale while
  `DIR` may be in use.
- **Online backup/restore — opt-in `backup` feature (default OFF).** Build with
  `--features backup` to mount the WRITE-gated, POST-only `/admin/backup` (return a
  self-describing snapshot artifact of the live store WITHOUT stopping the world) and
  `/admin/restore` (atomically install a store rehydrated from one, **fail-closed** on a
  corrupt/mismatched artifact). On an in-memory server the restore is RAM-only; on a `--persist`
  server it is `409` UNLESS you opt in with `?persist=true`, which writes the restore THROUGH to the
  durable dir (crash-safe, fail-closed) so it survives a restart (`sq-ft7u`).
  `--restore <FILE>` / `SPARQ_RESTORE` runs the same restore on start (bootstrap a fresh
  replica / PITR base); with `--persist` it is refused unless `--restore-persist` /
  `SPARQ_RESTORE_PERSIST=1` is set (then it writes through to the durable dir on start). DISTINCT from the offline `sparq-cli
  save` and from the `--persist` WAL. **At-rest encryption of the artifact is out of scope** —
  the body digest detects accidental corruption, not tampering. Without the feature the routes +
  the `--restore` setting are compiled out AND the serving core stays the plain `ring`/`writer`
  pair — the `ArcSwap<ServingCore>` that backs the atomic online restore is `backup`-gated, so the
  DEFAULT read path is byte-identical to before #941 (no extra atomic load when `backup` is OFF;
  sq-0g6g resolved in the lean direction). (sq-o5bi.)
- **Incremental change-stream / PITR — same `backup` feature (sq-bu1a).** The base backup above
  is the BASE half of point-in-time recovery; `/admin/backup/delta?from=N` returns an incremental
  **delta artifact** (distinct `SPARQ-BACKUP-DELTA` kind) — the quad-set change between a *retained*
  generation N and the current one, keyed off the generation/writer-seq range + the epoch vector at
  `to`. Recover to a chosen point by restoring the base then replaying the chain forward:
  `--restore base --restore-delta d0 --restore-delta d1 …` (oldest first, or set `SPARQ_RESTORE_DELTA` to a list of paths separated as in `PATH`).
  **Fail-closed** on a corrupt / out-of-order / gapped chain (import + full replay before any swap);
  `from` not retained is `410` (widen retention with `time-travel`). **Same-lineage only** — the
  chain must be the writer history of that base (the diff relies on lineage-stable blank-node
  labels). At-rest encryption out of scope, same as the base.
- **Time-travel memory cost is real.** Each retained generation is a full *logical* `Graph`
  snapshot, but not an independent copy of the store: today's `Graph::fork` shares the base's
  immutable storage structurally (the permutation indexes, planner stats, the dictionary's frozen
  base and the numeric/temporal caches are `Arc`-shared) and copies only the pending delta. So the
  extra memory a generation costs grows with how far it has diverged from the base it shares — and
  a compaction folds the overlay into a *fresh* base, after which generations retained from before
  it hold the older base resident on their own. Size `--time-travel-generations` conservatively —
  retain only as many generations as your deployment's memory budget allows. See
  [`research/concurrent-serving.md`](../../research/concurrent-serving.md) for architecture details.
- **Error bodies.** Standard protocol errors use JSON `{"error": "..."}` with
  `Content-Type: application/json` (the `405` keeps its `Allow` header). POST query
  requires `Content-Type: application/sparql-query` or `application/x-www-form-urlencoded`
  (else `415`); a GET without `query=` is `400` unless Service Description is enabled. An **unmatched route** is a `404` with the
  categorised body `{"error":"not found"}` (sq-pj6u — previously the bare
  `{"error":""}`); the message is server-constructed and never echoes the requested path.
- **Transient vs permanent status contract (for retry classifiers — sq-r5bv / gh-50).** A retry
  classifier should treat **only `429` and `503` as transient** (a retry of the identical request
  may succeed): `429` is a concurrency shed (the request never ran), `503` is a query/UPDATE
  **timeout**, a durable-write refusal (write NOT applied), or a subscription-capacity refusal.
  Everything else is **permanent** for the identical request — `400`/`401`/`404`/`405`/`410`/
  `413`/`415` — and `500` is a defect (caught panic / unclassified internal error), not
  back-pressure. The trap a `5xx`-only classifier hits against sparq: a **`413` result/row cap is a
  PERMANENT honest refusal** (narrow the query / add `LIMIT`), not a transient signal and not a
  truncation. **Classify on the status code, not the body text** (bodies are sanitised generic
  classes — see the next bullet). There is **no `Retry-After`** header today. Full contract +
  rationale: the `sparq_server::status_contract` crate doc, asserted by `tests/status_contract.rs`.
- **The versioned HTTP wire contract (sq-fdurb / gh-1416, PSS ask).** The endpoints,
  params, media types, negotiation rules, status codes and error-body shape an **HTTP-only
  consumer** may rely on are enumerated as the **v1 wire contract** in
  [`docs/http-wire-contract.md`](../../docs/http-wire-contract.md) — frozen-vs-unstable
  partition, plus the wire-semver policy (breaking vs additive). Pinned end-to-end by the
  served-surface snapshot suite `tests/wire_contract.rs` (one direct test per documented
  endpoint behaviour / error class), so an accidental wire break fails CI. Status: **PROPOSED**
  — the freeze ratification is the maintainer's call, like the embedding freeze in
  [`docs/api-stability.md`](../../docs/api-stability.md).
- **Error bodies are sanitized — no information leak (sq-cz89 / sq-j9zs).** On the
  no-auth-by-default path an error body carries only a **stable, generic CLASS message**
  (e.g. `malformed query`, `malformed RDF body`, `malformed gzip body`,
  `query execution error`, `update failed: invalid SPARQL update`). It deliberately does
  **NOT** echo the caller's submitted query/UPDATE/RDF text, a fragment of the loaded RDF
  (parsers like `oxttl`/`spargebra` quote the offending token — that would confirm loaded
  triples), or any server-side filesystem path (e.g. a `--persist` mirror's path inside a
  transient durable-write `503`). The server logs request-derived details under `sparq_server` as placeholders
  unless `--log-full-requests` is set. Status semantics
  (the `400`/`413`/`415`/`503`/`500` classification) are unchanged; only the prose detail
  is withheld. Regression tests assert a sentinel token never appears in any error body.
- **mimalloc** is the binary's global allocator (matters under concurrent load).

## See also

- [graph-explorer and graph-notebook](references/graph-explorer-and-notebook.md) — tested recipes
  for the two tools against this server, and what does not work.
- `serve` — the underlying `sparq-serve` generation-ring + sequenced group-commit writer
  (the concurrency primitives `router`/`AppState` wire up).
- `engine` — `sparq-engine` query/ask/construct/describe + `QueryBudget` the server drives.
- `cli` — the `sparq` command-line surface over the same engine.
- `geo` — the `geof:` GeoSPARQL extension functions enabled by `--features geo`.
- `core` — `sparq_core::Graph` (`Graph::load_str`) the dataset is loaded into.

Stateless dataset source admission follows `ServerConfig::max_body_bytes`, including
operator overrides. Dataset rows use a separate source-sized fact allowance;
`max_input_facts` retains its control/group and structural-input scope. The trust
lane charges the original dataset source before appending admitted facts, which
use the generated-input allowance. Early trust work checks precede malformed-rule
and certification parsing; an over-budget block reports the verify-budget refusal.
ODRL mode and agent validation precede union projection. Policy parsing and
membership extraction have independent phase caps; their evaluation bound is
independent of authorization closure work.

Over-budget trust blocks use `trustDenyReason: "trust verify budget exceeded"`
in place of the former pair-only label; the status, `trustDenied` tag and remaining
response fields are unchanged.

When only `SPARQ_SOLID_AUTHZ_TRUST_MAX_PAIRS` is set, its value retains the legacy
certification-signature plus pair ceiling. The combined ceiling is derived by
adding the configured transport allowance, so the additional decode and commit
pricing does not replace that legacy boundary. Setting only
`SPARQ_SOLID_AUTHZ_TRUST_MAX_PAIR_CHECKS` derives the same companion ceiling.
When both are set, the two explicit values apply independently. With neither set,
the ordinary defaults apply; a larger transport ceiling also expands the combined
allowance. Invalid overrides are ignored.

Trust admitted-fact text is bounded while formatting: generated bytes are charged
before each fragment is reserved or appended. A refusal stops the build before
that fragment is retained.

Code-built `ServerConfig` values and environment-loaded values finalize trust
allowances when installed in `AppState`. Raising `max_body_bytes` with the default
combined limit derives the same wider companion allowance. Changing only the
signature/pair ceiling also derives its companion. With the default
`solid_authz_trust_auto_budget: None`, a non-default
`solid_authz_trust_max_pairs` value keeps the legacy signature/pair meaning,
matching a sole environment override. Finalization moves that value into the
legacy ceiling and derives its combined companion. `Some(true)` always derives the combined limit from pair checks plus
transport bytes, while `Some(false)` preserves a fixed combined value even when
it equals the default. Environment loading records sole overrides as derived and
paired overrides as explicit. Repeated finalization remains idempotent and a
later transport override updates a derived allowance.

Eligible parallel dataset ingestion retains occurrence charges before row
deduplication. A native syntax refusal resumes the streaming parser at the
incomplete statement, with original line and column locations; earlier accepted
source rows are not parsed again.
