<!-- sq-0z43i (gh #909): new opt-in crate. -->
# sparq-mcp

<p>
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT"></a>
</p>

An opt-in **Model Context Protocol (MCP)** server for a sparq RDF graph. It exposes
the query engine and schema mining as tools, with writes disabled by default.
The server handles JSON-RPC 2.0 framing with `serde_json`.
Its **default** feature set does light two sparq-engine planner opt-ins — `algebra-rewrite` and `dp-planner` — so a tool call executes the same plans the CLI and the canonical benchmarks measure; both are result-equivalent and pull zero new dependencies, and `--no-default-features` opts out. <!-- sq-mc06h -->

## 🚀 Quickstart

```rust,no_run
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use sparq_core::Graph;
use sparq_mcp::{McpServer, ServerConfig};

let graph = Graph::load_str("<a> <b> <c> .", "ntriples")?;

// Read-only by default (update tool not advertised or callable).
let mut server = McpServer::new(graph);

// Drive it with your own transport: feed one JSON-RPC line, get one line back.
let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#;
let reply = server.handle_message(init).unwrap();
assert!(reply.contains("serverInfo"));

// To allow writes, opt in EXPLICITLY:
let _writable = ServerConfig { allow_update: true, ..ServerConfig::default() };
# Ok(()) }
```

The `stdio` feature ships the **`sparq-mcp` binary**: `cargo run -p sparq-mcp --features
stdio -- [--allow-update] [--format FMT] [--query-timeout SECS] [--max-rows N] [DATA_FILE]`
loads the file (format inferred from `.nt`/`.nq`/`.trig`, else turtle) and serves it over the
standard MCP stdio transport — the same loop `serve_stdio(&mut server)` runs for an embedder.
For form edits use `cargo run -p sparq-mcp --features stdio,shacl -- --allow-update DATA_FILE`.

## ✨ Tools

- **`query`** — run a read-only SELECT/ASK; returns SPARQL 1.1 Query Results JSON. Bounded by a configurable `QueryBudget` (default 30 s / 1M rows).
- **`construct`** — run a read-only CONSTRUCT/DESCRIBE; returns N-Triples text.
- **`introspect`** — the effective schema the graph actually uses (classes, predicates, prefixes, characteristic sets) as JSON or token-budgeted text; exact counts, no sampling.
- **`shapes`** — given a class IRI, the data-grounded SHACL-style shape of that class: valid predicates, datatypes/object-kinds, observed range, and only the cardinalities the data proves. Structured grounding for a **client** LLM — no server-side model.
- **`stats`** — totals of the default graph (triples, distinct subjects, typed entities, class / predicate / namespace counts), and how many named graphs there are with how many triples.
- **`classes`** — list class IRIs with instance and predicate counts, largest class first. <!-- sq-cekgj -->
- **`prefixes`** — list detected namespace declarations and distinct IRI term counts, largest namespace first. <!-- sq-kx5b0 -->
- **`void`** — emit a W3C VoID dataset descriptor as N-Triples, optionally including characteristic-set statistics; `dataset` defaults to `urn:sparq:dataset`.
- **`facets`** — count the subjects that match a class and value filters, with their most frequent types, predicates and values; `top_k` (at most 50) bounds every list.
- **`ask`** / **`nl_query`** *(feature `nlq`, OFF by default)* — NL via `sparq-nlq`: `ask` runs NL→SPARQL→validate→**execute** server-side (executed SPARQL + real result rows + citations); `nl_query` **translates only**, returning a validated (parses, no `SERVICE`) but **unexecuted** query to review and run via `query`. Both embed a **configurable** LLM call (`ANTHROPIC_API_KEY`, or OpenAI-compatible `SPARQ_NLQ_ENDPOINT_URL`+`_MODEL`); no model is bundled, and unconfigured they are unadvertised and error "not configured" — never fabricate.
- **`update`** *(gated, OFF by default)* — apply an atomic SPARQL 1.1 Update; neither advertised in `tools/list` nor callable unless `ServerConfig::allow_update` is set.
- **`template_list` / `template_invoke`** *(feature `templates`, OFF by default)* — named parameterized templates (registered on `ServerConfig::templates`) invoked with **typed, fail-closed** JSON arguments through the #901 injection-safe algebra binding; an UPDATE template stays behind the same `allow_update` gate (sq-lsp7k.10).
- **`text_search`** *(feature `text`, OFF by default)* — BM25 full-text search over the string literals of the default graph (`sparq-text`; lazily built, incrementally reconciled).
- **`complete`** *(feature `text`, OFF by default)* — Find IRIs used in default graph triples by the start of the IRI, local name or label. Blank nodes are excluded. Returns up to 100 candidates with `truncated` when more exist.
- **`validate`** *(feature `shacl`, OFF by default)* — read-only validation against caller-supplied shapes; returns `{conforms, results}`, with parse failures as tool errors. sq-lsp7k.22
- **`describe_form`** *(feature `shacl`)* — returns the read-only description for `focus` and `shapes`, with optional `format`, `shape` and `mode`. It includes RDF 1.2 annotations, computed values, labels, text direction and classes for new resources. Use `validate: true` for repair suggestions.
- **`apply_form_edit`** *(feature `shacl`, writes enabled)* — send the same `focus`, `shapes`, `format` and `shape` with a suggestion's `changes` object (`added` and `removed`). Both whole-graph checks always run within the fixed form budget and any tighter server limits. With `guard: false` an exhausted guard is reported in `notes` and the write can proceed. A missing removal returns `stale: true`. Only the generated update goes through the atomic `update` path.
  The result includes `applied`, `violations`, `new_violations`, `notes`, `update` and the resulting `form`. New blocking violations prevent writes by default (`guard: true`). Set `dry_run: true` for a preview. Pass the original description as `based_on` to get `stale: true` and the fresh form if its values changed.
  Invalid terms, ambiguous blank nodes, unwritable fields and excessive changes are tool errors. See [form edits](../../skills/agent-tools/SKILL.md) for the limits and example.

## ✨ Resources, prompts, and pod mode

Beyond `tools`, the default build declares the MCP **`resources`** and **`prompts`**
capabilities — read-only, adding no crate to the build, both `listChanged: false`/no `subscribe`
(nothing pushes unsolicited notifications). `resources/list` exposes `urn:sparq:dataset`
(the VoID descriptor), `urn:sparq:graph:default`, and one resource per **named graph**
(`uri` = the graph IRI); `resources/read` returns N-Triples through the same budgeted
engine path as `construct`. `prompts/list` / `prompts/get` serve four canned query
prompts — `explore-dataset`, `count-by-class`, `class-overview`, `predicate-usage` —
whose IRI arguments are RFC-3987-validated before interpolation into a SPARQL `IRIREF`,
so a hostile argument is refused rather than rendered. <!-- sq-sjey1 -->

**Pod mode** *(feature `solid`, OFF by default)* omits `apply_form_edit` because form edits
lack per-resource permission checks. `SolidMcpServer` serves a `sparq-solid`
`PodStore` (named graph per document, WAC/ACP-authorized, bound to one session) with LDP
tools per the [MCP for Solid proposal draft](../../site/specs/mcp-solid.typ) — session-scoped `query`, `resource_get`,
`container_list` (containment from stored `ldp:contains` data, never IRI-path guessing; members the session cannot read are omitted),
`introspect` / `shapes` / `stats` mined from **only the documents the session may read** (all three derive from the same authorized `DatasetView` `query` runs under, so no grants means an empty schema and zero totals — the base server's whole-graph versions would instead hand one principal the classes, predicates and volume of documents it cannot open, an aggregate leak no per-resource check catches; `facets` and `complete` are not offered here for the same reason) <!-- sq-8n6iv -->, and gated `update` / `resource_put` / `resource_delete` / `container_create`. A resource the session cannot read errors **identically to one that does not exist**; `.acl`/`.acr` writes route
through the pod store's atomic fail-closed ACL write-through. `resource_get` serves
N-Triples or `text/turtle` on `accept` (anything else refused, never coerced), and
**non-RDF binaries are scoped out by decision** (an RDF pod has nowhere to put the bytes). <!-- sq-wbsf5 --> Its own `resources` surface adds **`subscribe: true`**:
`resources/subscribe` binds a Solid Notifications subscription, a change queues a
**content-free** `notifications/resources/updated` (topic + ActivityStreams verb, never
the triples) drained via `take_notifications()`, and read access is re-checked **at every
delivery** — a revoked session silently stops receiving, since a revocation notice would
itself disclose the change. <!-- sq-cmjmr -->

**Many pods** *(feature `pods`, OFF by default)*: `PodsMcpServer`, or `--pods FILE` of the binary, serves a local copy of all Solid pods that one user may read. Its tools `pods`, `reload`, `introspect`, `shapes`, `search` and `query` only read. Each result has the resources that it comes from, which the pods are asked for again first, and names the pods that are missing.

Each tool ships a proper MCP `inputSchema` (JSON-Schema); `tools/call` wraps output in the MCP `CallToolResult` shape, and a bad query or an argument that does not fit the schema is an MCP tool error (`isError: true`), not a protocol error, so the agent can read it and retry.

## 🔒 Trust model — read this

This is a **local agent-tool server, not a hardened multi-tenant endpoint**. It has **no
built-in authentication or authorization**: the MCP transport (stdio) is a trust boundary
you, the operator, establish — whoever can speak to the server has exactly the access the
server was configured with. Run it only against a client you trust.

- **Read-only by default.** Default tools cannot mutate; the feature-gated `validate` and `describe_form` tools are read-only.
- **`update` and `apply_form_edit`** require `ServerConfig::allow_update = true`
  (the binary's `--allow-update` flag). Enable writes only for trusted clients.
- **Queries are bounded** by a `QueryBudget` (deadline + row cap) so one tool call cannot
  run the server unbounded — a blunt anti-DoS ceiling, not a fairness quota.

No overclaim: it adds no isolation, sandboxing, or auth the host process does not provide.

## 📚 Learn more

- **How-to** — [`skills/agent-tools/SKILL.md`](../../skills/agent-tools/SKILL.md).
- **API reference** — `cargo doc -p sparq-mcp --open` (not published to crates.io).
- **MCP spec** — <https://modelcontextprotocol.io>.
- **Underlying engine** — [`sparq-engine`](../sparq-engine) (query path) and
  [`sparq-introspect`](../sparq-introspect) (schema mining).
- **Contribute** — [`AGENTS.md`](../../AGENTS.md).

## License

[MIT](../../LICENSE).
