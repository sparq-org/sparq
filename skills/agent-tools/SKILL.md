---
name: agent-tools
description: Use when an LLM/agent should access a sparq RDF dataset over the Model Context Protocol (MCP) as first-class tools — run SPARQL queries, mine the dataset schema, list class profiles or namespace prefixes, read stats or a VoID descriptor, count facets over a filtered set of subjects, complete an IRI from the start of its name or label, optionally SHACL-validate against caller-supplied shapes or inspect a form with describe_form, and (with writes enabled) review and commit a suggestion or a set of triples with apply_form_edit or run a SPARQL update. Covers the opt-in sparq-mcp crate — a JSON-RPC 2.0 MCP server (initialize, tools/list, tools/call, plus the default-build read-only resources/list, resources/read, prompts/list and prompts/get surfaces that expose the dataset VoID descriptor, the default graph and each named graph as N-Triples resources and serve four canned query prompts — explore-dataset, count-by-class, class-overview, predicate-usage — whose IRI arguments are RFC-3987-validated before they reach a SPARQL IRIREF) exposing query (SELECT/ASK to SPARQL-JSON), construct (CONSTRUCT/DESCRIBE to N-Triples), introspect (effective schema as JSON or token-budgeted text), stats, classes (class IRIs with instance and predicate counts), prefixes (namespace declarations and term counts), void (W3C VoID N-Triples), facets (type, predicate and value counts under a class and value filters), opt-in complete and text_search tools (feature text), opt-in validate and describe_form tools, and gated update and apply_form_edit tools that are OFF by default; the transport-agnostic handle_message dispatch core plus the optional stdio feature; and the honest trust model (a local agent-tool server with no built-in auth, read-only by default, queries bounded by a QueryBudget). Also covers the opt-in solid feature — SolidMcpServer, a pod-backed server over sparq-solid's PodStore with WAC/ACP-authorized session-scoped query plus LDP resource tools (resource_get, container_list from stored ldp:contains data, and gated resource_put/resource_delete/container_create with existence non-disclosure and atomic ACL write-through) and session-scoped introspect/shapes/stats mined only from the documents the session may read (closing the whole-graph aggregate leak the base server's versions would open in a multi-principal deployment), plus the MCP resources capability with subscribe:true — resources/list, resources/read, resources/subscribe and content-free notifications/resources/updated bound to Solid Notifications semantics, authorized at subscribe time and again at every delivery. Also covers the opt-in nlq feature's two natural-language tools — ask (NL to SPARQL, validated and executed server-side, returning the executed query plus its real result rows) and nl_query (the translate-only variant — the same grounding and validation, but the query is returned unexecuted with executed:false and no rows, for review before you run it with query). Also covers the opt-in pods feature — PodsMcpServer and the --pods flag, six read-only tools (pods, reload, introspect, shapes, search, query) over a local copy of many Solid pods, each result with the resources it comes from and the pods that are missing. Complements genai-retrieval (sparq-nlq/sparq-introspect) — that is the NL-to-SPARQL loop; this is the MCP front door.
---

# sparq agent-tools (MCP)

The **MCP front door** of the sparq RDF + SPARQL engine: the opt-in **`sparq-mcp`**
crate turns a loaded `sparq_core::Graph` into a **Model Context Protocol** server so an
LLM/agent can use the dataset as first-class tools.

It is **opt-in** (a separate crate; nothing in the workspace depends on it, the default
engine build does not compile it) and a **thin wrapper** over existing surfaces — it adds
no engine capability. JSON-RPC 2.0 framing is hand-rolled over `serde_json`; there is no
heavy MCP-SDK dependency.

## Tools

| tool | wraps | returns |
| --- | --- | --- |
| `query` | `sparq_engine::query_json` (SELECT/ASK) | SPARQL 1.1 Query Results JSON |
| `construct` | `sparq_engine::construct_ntriples` (CONSTRUCT/DESCRIBE) | N-Triples text |
| `introspect` | `sparq_introspect::Introspection` | effective schema — JSON or token-budgeted text |
| `shapes` | `sparq_introspect::Introspection` (per-class) | data-grounded SHACL-style shape for one class IRI |
| `stats` | graph counts + introspection totals of the default graph | small JSON object; `named_graphs` and `named_graph_triples` give the size of the named graphs |
| `classes` | `sparq_introspect::Introspection` | class IRIs + instance and predicate counts, largest first |
| `prefixes` | `sparq_introspect::Introspection` | namespace declarations + distinct IRI term counts, largest first |
| `void` | `sparq_introspect::Introspection` | W3C VoID N-Triples; optional characteristic sets |
| `facets` | `sparq_introspect::facets` | matching-subject count + the most frequent types, predicates and values, JSON |
| `ask` *(feature `nlq`, OFF by default)* | `sparq_nlq` NL→SPARQL loop | executed SPARQL + real result rows (+ citations) |
| `nl_query` *(feature `nlq`, OFF by default)* | `sparq_nlq` grounding + `spargebra` validation, **no execution** | validated SPARQL, `executed: false`, **no rows** |
| `update` *(gated, OFF by default)* | `sparq_engine::update_in_place_atomic` | new triple count |
| `template_list` / `template_invoke` *(feature `templates`, OFF by default)* | `sparq_engine::templates` (#901 injection-safe binding) | definitions / typed fail-closed invocation |
| `text_search` *(feature `text`, OFF by default)* | `sparq_text::TextIndex` (BM25, lazily built + reconciled) | ranked literal hits JSON |
| `complete` *(feature `text`, OFF by default)* | `sparq_text::CompletionIndex` (lazily built, rebuilt after an update) | `{candidates: [{iri, key, kind}], truncated}` JSON |
| `validate` *(feature `shacl`, OFF by default)* | `sparq_shacl::validate` | `{conforms, results}` JSON |
| `describe_form` *(feature `shacl`, OFF by default)* | `sparq_forms::derive_form` | `FormDescription` JSON, verbatim |
| `apply_form_edit` *(feature `shacl`, writes enabled)* | `sparq_forms::review_changes` | reviewed update, validation results and resulting form |

**Arguments** are checked against the `inputSchema` that the tool advertises. An unknown
name, a value of another JSON type or a number outside the stated range is a tool error that
names the argument; nothing is ignored or cut to fit. `null` stands for an argument that is
left out. The same holds for the tools of the pod server below.

### SHACL validation (feature `shacl`, OFF by default) — sq-lsp7k.22

Call `validate` with `{"shapes": "...Turtle..."}` and optionally `format` (defaults to
`turtle`). The tool parses the shapes as a separate graph, validates the server's data
graph, and returns `conforms` plus disallowed-severity results containing `focusNode`,
`path`, `severity`, and `message`. It never mutates the served graph. A malformed shapes
string returns an MCP tool result with `isError: true`, not a JSON-RPC protocol error.
So does a validation, or a `describe_form` call, that exceeds the server's query limits.

### Shape-aware forms (feature `shacl`, OFF by default) — sq-lsp7k.1.6

Call `describe_form` with `focus` (IRI or `_:label`) and `shapes` (RDF text). The optional
`format` defaults to `turtle`, `mode` to `edit` (also `view`), and `shape` selects a node-shape IRI.
The [form](../shacl-forms/SKILL.md) includes RDF 1.2 annotations, computed values, labels,
direction and class choices. Set `validate: true` for repairs.

With writes enabled, send a repair's `changes` with the same `focus`, `shapes` and optional
`format` and `shape`. Here `call` returns the JSON parsed from the MCP text content.

```js
const args = { focus, shapes };
const before = await call("describe_form", { ...args, validate: true });
const repair = before.groups[0]?.fields[0]?.validation?.[0]?.suggestions?.[0];
if (repair) {
  const edit = { ...args, changes: repair.changes, based_on: before };
  const preview = await call("apply_form_edit", { ...edit, dry_run: true });
  if (!preview.stale && !preview.new_violations.length && preview.update) {
    const result = await call("apply_form_edit", edit);
    console.log(result.applied, result.form);
  }
}
```

For manual edits, `changes` has two arrays, `added` and `removed`. Each entry has
`subject` and `object` term references and a bare predicate IRI string in `predicate`.
Reuse blank-node labels from the description. Every other label denotes a fresh node
throughout the edit, including inside triple terms. Only the generated update goes
through the atomic update path.

Both whole-graph checks always run, before and after the proposed edit, within the
form's fixed budget. Server limits can tighten these bounds. The row cap includes
validation results. Exhausting the budget during preparation or a required guard
returns a tool error and leaves the graph unchanged.
The pod server omits this tool because form edits lack per-resource permission checks.

- `violations` lists blocking results after the edit. With `guard: true` (default),
  only `new_violations` block the write. `guard: false` still reports both lists.
  If that optional guard runs out of budget, the write may proceed and `notes`
  reports the incomplete check. Both lists are then empty.
- `applied` records a write. `dry_run: true` (default false) previews the same `form`,
  `notes` and `update`. An unchanged graph needs no update (`null`).
- Optional `based_on` detects changed values. A missing removal is always stale.
  Expect `stale: true`, `applied: false`
  and the current form. Refresh the edit before trying again.
- Invalid terms, ambiguous blank nodes, read-only fields and excessive edits are tool
  errors. The request byte limit covers all inputs. Shapes have RDF expansion and
  nesting checks. `changes` and `based_on` allow 64 levels of JSON nesting and check
  the triple terms in them separately. One edit can change at most 10,000 triples.

### Named templates + full-text search (features `templates` / `text`, OFF by default) — sq-lsp7k.10

Register validated `sparq_engine::templates::Template`s on `ServerConfig::templates`; the
server then advertises `template_list` (definitions: name/kind/text/typed parameters) and
`template_invoke` (bind typed JSON arguments through the #901 **algebra rewrite** — never
string concatenation — and execute; **fail-closed** on an unknown template or an
unknown/missing/mistyped parameter). An **UPDATE template stays behind the same
`allow_update` gate** as the raw `update` tool: listed on a read-only server, refused at
invocation. `text_search` (feature `text`) BM25-ranks the string literals of the default graph
via a lazily-built `sparq-text` index, reconciled incrementally (`O(new dict terms)`) before
every search so it stays current across updates (a literal whose last triple was deleted is
left out); modes `and`/`any`, `tok*` prefix matching for autocomplete-style discovery. The HTTP server exposes the same template layer at
`/templates` (see the `http-server` skill §5g).

### Dataset discovery: `facets` (default build) and `complete` (feature `text`)

`facets` answers "what do these subjects have in common?" in one call:

```json
{"class": "http://ex/Person",
 "constraints": [{"predicate": "http://ex/status", "object": "<http://ex/active>"}],
 "predicates": ["http://ex/tag"], "top_k": 10}
```

Every argument is optional. `class` and `constraints` are AND-combined. An `object` is an
N-Triples term, the form in which the answer lists values, so a returned value can be the
next constraint. `top_k` (default 10, at most 50) bounds every list. Without `predicates`
(at most 50) the answer has the values of the `top_k` most frequent predicates. It covers the
default graph, and a call without a filter scans all of it. A malformed IRI or term is a tool error, never an
empty answer.

With the `text` feature, call `complete` with a nonempty prefix, for example
`{"prefix": "ali", "limit": 20}`. It searches IRIs used in default graph triples, excluding blank
nodes. It matches the start of a full IRI, local name or `rdfs:label` / `skos:prefLabel` value
using Unicode case folding. Each candidate gives the exact `iri`, folded `key` and `kind`
(`iri`, `localName` or `label`). One IRI can match several times. Results are in key order.
`limit` defaults to 20 and accepts 1 through 100. `truncated` indicates more matches.
The first call after an update rebuilds the index, so deletions take effect too.

The pod server (`SolidMcpServer`) offers neither: both count or list over the whole store,
which would disclose documents that the session may not read.

### Resources + prompts (default build, read-only) — sq-sjey1

Beyond `tools`, `initialize` declares the MCP **`resources`** and **`prompts`**
capabilities. Both sub-capability flags are `false` and mean it: this server implements no
`resources/subscribe` and pushes no `notifications/*/list_changed` (pod mode, below, is the
one that declares `subscribe: true`). Neither surface adds a crate to the build or an
engine capability, and neither can mutate.

**`resources/list` / `resources/read`** project the served dataset:

| `uri` | content |
| --- | --- |
| `urn:sparq:dataset` | the W3C VoID descriptor (the `void` tool's default output) |
| `urn:sparq:graph:default` | every triple of the default graph, as N-Triples |
| *the graph IRI* | every triple of that **named graph**, as N-Triples |

Named graphs are listed sorted by IRI (deterministic), and a graph named by a blank node
is omitted rather than given an invented URI. A read materialises the graph through the
**same budgeted `sparq_engine` CONSTRUCT path** the `construct` tool uses, so the server's
deadline and row cap apply. Both `urn:sparq:` URIs are **reserved**. A URI the server does
not serve is `-32002` (`RESOURCE_NOT_FOUND`); a served resource that could not be
materialised (a tripped budget) is `-32603` — reporting that as "not found" would assert
something false about the dataset. `resources/read` on a graph hands the agent the whole
document; for anything selective use `query` / `construct`.

**`prompts/list` / `prompts/get`** serve a static, dataset-independent catalog of canned
query prompts, each rendering to one `user` text message: `explore-dataset` (which
introspection tools to call, in what order, plus a first probe), `count-by-class` (the
ready-to-run class census), `class-overview` (argument `class`) and `predicate-usage`
(argument `predicate`). Nothing here queries the graph, so a `prompts/get` is free.

The `class`/`predicate` arguments are interpolated into a SPARQL `IRIREF` (`<…>`), so they
are **parsed as absolute RFC-3987 IRIs first** — such an IRI cannot contain `<`, `>`, `"`,
`{`, `}`, `|`, `\`, `^`, a backtick, or any character below `0x21`, so a validated
argument provably cannot close the `IRIREF` and append clauses of its own. A hostile or
missing argument, and an unknown prompt name, are all `-32602` (`INVALID_PARAMS`) — the
prompt is refused, never rendered around unvalidated text.

### Pod mode (feature `solid`, OFF by default) — sq-u16eq

`SolidMcpServer` serves a **`sparq_solid::PodStore`** (one named graph per pod document
+ a materialized WAC/ACP authorization view), bound to ONE authenticated session fixed
at construction — the MCP-Solid proposal draft's local-trusted-agent deployment mode
(`site/specs/mcp-solid.typ`; its status section lists the main missing features). Tools:
Directory-backed input keeps its durable store: the `update` tool journals writes that
survive reopening. Resource-slot tools (`resource_put`, `resource_delete`, and
`container_create`, including ACL slot edits) return a clear error on such stores;
their replacement and rollback require an in-memory dataset.

| tool | wraps | notes |
| --- | --- | --- |
| `query` | `wrap_for_view_opt_in` + `query_json_view_with_budget` | session-scoped; empty default graph, union opt-in via the reserved `FROM` IRI |
| `resource_get` | the document's named graph, serialized | same dataset `query` reads — the two surfaces cannot disagree; optional `accept` picks `application/n-triples` (default) or `text/turtle` |
| `container_list` | `ldp:contains` triples in the container's OWN graph | data-derived, never IRI-path guessing; a member the session cannot read is omitted (existence non-disclosure) |
| `introspect` | `sparq_introspect::Introspection` over the session's authorized projection | schema of the readable documents only — never the whole pod |
| `shapes` | the same miner, one class | a class only unreadable documents use reports as absent |
| `stats` | totals over the same projection | two sessions get different totals; no grants ⇒ zeros |
| `update` *(gated)* | `PodStore::update_as_with_budget` / `update_as_acp_with_budget` | per-graph session write check, fail-closed; its SPARQL *evaluation* is bounded by the SAME per-call budget the read tools use (LIMIT-1) — the one place an update evaluates SPARQL, its `DELETE`/`INSERT … WHERE`. The rest is NOT budgeted, and a request cap covers only the inline `INSERT`/`DELETE DATA`: `CLEAR`/`DROP` cost whatever the session may write, and `LOAD` is refused unless the embedder installs an allowlisted base |
| `resource_put` *(gated)* | atomic named-graph swap (+ containment link on create) | `.acl`/`.acr` route through `put_acl`/`put_acl_acp`; a document it creates records the SESSION AGENT as creator for `acp:CreatorAgent` rules, while an existing resource, and any container the write brings into being above it, keeps its creator and owner (`PodStore::rematerialize_after_edit`); a rolled-back write changes no provenance, and a containment chain that cannot be completed adds nothing |
| `resource_delete` *(gated)* | slot removal + containment unlink | needs Write on the resource and on its parent container; also removes the resource's own `.acl`/`.acr`, all or nothing; containers with anything stored below them (or a non-empty listing) and the root container (or any other name without a parent container) rejected; `.acl` via `delete_acl`; a resource that no longer exists afterwards (a deleted document, or an emptied container) loses its creator and owner, unless it is a container emptied under its own stored `.acr` |
| `container_create` *(gated)* | typed `ldp:BasicContainer` graph + containment | slash-terminated IRIs only; records the session agent as the created container's creator, like `resource_put` does for a document |

A document or container is created only under a name of its own: a URL with a fragment or
with `.`/`..` segments is refused, and so is one that differs only in its last slash from an
existing resource (`notes` beside `notes/`), also when a parent container would. The blank
nodes of a document that `resource_put` writes get labels of their own, so that a query over
several documents never joins them; writing the same content again is no change. A JSON-LD
document with named graphs is refused, because a resource is a single graph.

Key contracts: a resource the session cannot read errors **byte-identically** to a
nonexistent one (existence non-disclosure, ERR-3); ACL writes are gated on
`acl:Control` of the governed resource and re-derive authorization **atomically with
fail-closed rollback**; creation is authorized at the closest existing parent container
(the Solid creation rule); every content write re-materializes the view so the next
tool call sees it. RDF sources only (Turtle / N-Triples, plus JSON-LD under the `jsonld`
feature) — see the content-negotiation and non-RDF notes below.

**Session-scoped aggregates — sq-8n6iv.** The base server's `introspect` /
`shapes` / `stats` mine the WHOLE served graph. In a multi-principal deployment that is
an **aggregate leak**: it discloses the classes, predicates, vocabularies and volume of
documents the caller cannot open, and no per-resource check catches it because no
resource was read. Pod mode therefore does not reuse them. All three are mined from one
input — the session's *authorized projection*, CONSTRUCTed through the SAME
`sparq_engine::DatasetView` the `query` tool evaluates under — so an unauthorized
document contributes to no count in any of them, and a session with no grants gets an
empty schema and zero totals rather than the pod's real ones. The projection is rebuilt
per call (a write or an `.acl` change must not leave a stale schema behind) and runs
under the configured `QueryBudget`, whose `max_rows` **refuses rather than truncates** —
so an over-budget pod yields an error, never a quietly undercounted schema. What the
projection *does* legitimately include is data in readable documents that happens to name
an unreadable one — e.g. a readable container's `ldp:contains` link to a container the
session cannot read (the raw document says so; `container_list` itself omits such a member).

**Content negotiation + the non-RDF story — sq-wbsf5.** `resource_get`
takes an optional `accept` and serves either `application/n-triples` (the default when
`accept` is absent, so existing callers are unchanged) or `text/turtle` — the SAME
triples from the SAME read gate, written by `oxttl`'s `TurtleSerializer` with the pod
vocabularies (`ldp`/`acl`/`acp`/`solid`/…) registered for compaction. It is ONE media
type, not an HTTP `Accept` list; `;`-parameters (`q=`) are ignored; anything else is a
tool error naming what IS served, never a silent coercion. Negotiation is a pure
function of the `accept` string evaluated BEFORE the read gate, so it cannot become an
existence oracle. Resource and container writes check the store's
`AuthBudget::max_resource_iri_bytes` and `max_resource_path_depth` before parsing content
or creating containment graphs, using the materializer's allowance refusal kind and cap
clause with `write refused` context. The bounds are inclusive. Control-document writes
retain their separate write-through path;
deletions can still remove names beyond the current caps. JSON-LD is INGEST-only (`resource_put` under the `jsonld` feature) —
there is no JSON-LD writer, so `accept: application/ld+json` is refused.
`resources/read` has no per-request `accept` in MCP, so it stays N-Triples.

**Non-RDF (binary) resources are SCOPED OUT — by decision, not omission.** The pod IS an
RDF dataset (one named graph per document); a binary body has nowhere to live, and a
base64-in-a-literal side-channel would be a fake pod whose ACL has no graph to anchor
to. `resource_put` therefore refuses a non-RDF `content_type` with a message that names
the scope-out, and no non-RDF resource can exist to be read. Adding one is a
`sparq-solid` STORAGE design (blob half + its authorization join), not an MCP
tool-surface change; if it lands, the MCP shape is already known — `resources/read`
carries a base64 `blob` field alongside `text`.

#### The `resources` surface + notifications (the `Notify` class) — sq-cmjmr

Pod mode declares the MCP **`resources`** capability with **`subscribe: true`** and
binds it to Solid Notifications Protocol semantics:

| method | behaviour |
| --- | --- |
| `resources/list` | the pod documents this session may READ, one resource per document, `uri` = the resource IRI. An unreadable document is simply ABSENT — never an entry, never an error |
| `resources/read` | the same N-Triples bytes `resource_get` serves, in the MCP `contents` shape; unreadable and nonexistent share one error (`-32002`) |
| `resources/subscribe` | subscribes to the topic IRI (the MCP spelling of a Solid Notifications subscription on that topic) |
| `resources/unsubscribe` | idempotent and uniform — an unknown topic gets the same empty result, so it discloses nothing |

**Authorization is checked twice** (NOTIFY-5): at subscribe time (no read access ⇒ the
existence-non-disclosure not-found error, so subscribing cannot probe for resources) and
**again before every delivery**. When a session's read access is revoked mid-stream,
deliveries stop **silently** — no notification at all, least of all a "your access was
revoked" one, which would itself disclose that a resource it may no longer read had
changed. The subscription survives, so restoring access resumes deliveries. The
delivery check runs at the target's authorization anchor, so a `Delete` (whose resource
no longer has a policy of its own) is authorized by the container that governs its IRI —
and additionally requires that the topic itself was readable immediately BEFORE the
deletion, so the ancestor fallback cannot re-grant read that a resource-specific ACL had
revoked.

The **authorization anchor** of a write is the target itself when the view can decide it —
the store holds it as a resource (`PodStore::holds_resource`), or its own `.acl`/`.acr` is
stored — else the nearest ancestor container that is one, which is the Solid creation rule:
a create is authorized by the closest EXISTING container's policy. When no ancestor is one
the decision fails closed.

An ACP server with an `agent` must be given its `client` and `issuer` too, or
`SolidMcpServer::with_config` refuses: ACP rules can exclude either by name, which applies
only to a session that states it. Without an OIDC client, state the embedding application's
own identifier, not a placeholder.

An ACP pod's trusted context (creator/owner facts and verified credentials) is the
embedder's to assert. After a change that failed part way the store refuses to rebuild from
facts that may no longer describe it, and the pod denies until the context is supplied again:
`SolidMcpServer::supply_acp_context(&AccessProvenance, &VerifiedCredentials)` does that, and
passing empty ones rebuilds with no such facts at all — the conservative choice when the
embedder cannot restate them. It is an ACP-only call; a WAC server holds no such context.

Emission is **pull-based**, matching the transport-agnostic dispatch core: a mutating
tool call queues what it changed and the embedder drains it with
`SolidMcpServer::take_notifications()` after each `handle_message`, writing the messages
to its transport. The drain checks read access again and drops what the session may no
longer read. Payloads are **content-free** — `notifications/resources/updated`
carries the topic IRI and an ActivityStreams 2.0 verb (`Create`/`Update`/`Delete`, and
`Add`/`Remove` when a container's stored `ldp:contains` membership grew/shrank), never
the changed triples; the subscriber re-reads through the authorized read path. Change
detection digests each subscribed topic before/after a mutation, so the SPARQL `update`
tool — which does not report the documents it touched — is covered like the LDP tools.
Honest limit: the digest is a 64-bit order-independent content digest, not a
cryptographic hash, so a collision could suppress one signal (a missed update, never a
leak — the same class the Solid Notifications reconnect contract asks clients to
reconcile by re-reading). v1 requires a subscribed topic to exist at subscribe time.

### Many pods (feature `pods`, OFF by default)

`PodsMcpServer` gives an agent the data of many Solid pods that one user may read, for example those
of 100 friends and colleagues. It keeps a local copy (`Mirror` of `sparq-pod-mirror`), so the pods
don't see the questions. Before a result leaves the server, the pods are asked again if the user may
still read the resources behind it.

```bash
cargo run -p sparq-mcp --features stdio,pods -- --pods pods.json
```

```json
{
  "pods": [
    {
      "storage": "https://alice.example/",
      "sparql": "https://alice.example/sparql",
      "token_file": "alice.token"
    }
  ],
  "allow_hosts": ["localhost:3000"],
  "max_triples": 1000000,
  "vocabularies": { "http://xmlns.com/foaf/0.1/": "foaf.ttl" }
}
```

Only `pods` with `storage` and `sparql` is needed. Paths start at the folder of the file.

- `sparql` is an endpoint that has each resource as a named graph and applies the user's rights.
- `token_file` has the user's bearer token. It is read again for each request, so another program can
  renew it. The token goes to that endpoint only, and only over HTTPS or to this machine.
- `allow_hosts` names hosts that may have a private address. Without it, the server only connects
  to public ones.
- `max_triples` leaves out pods with more triples than that.
- `vocabularies` turns on answers that follow from what classes and properties mean. Each file has the
  statements about the terms of one namespace, in Turtle or N-Triples. Pods can then say what their own
  terms mean, too.

| tool | arguments | returns |
| --- | --- | --- |
| `pods` | | each pod with the number of its resources, or why it is missing |
| `reload` | `pod` (optional) | the same list after a new copy, of one pod from the list or of all |
| `introspect` | `format`, `budget_chars` | classes, properties and prefixes of all pods together |
| `shapes` | `class` | what the instances of a class have |
| `search` | `text`, `limit` | the best hits, each with its subject, resource, pod and properties |
| `query` | `sparql` (SELECT or ASK) | SPARQL Query Results JSON with `sources` for each row, `missing`, and `axioms` with `vocabularies` |

- **The first call** of a tool copies the pods. After that, a resource that is new or changed is
  unknown until `reload`, unless it is behind a result.
- **Missing pods** are in `missing`. If their data could do more than add rows, for example to a
  count, `query` returns an error that names them.
- **`introspect` and `shapes`** count what was there at the last copy, also what the user may not read
  any more.
- **Texts from pods go to the model** behind the client, and anybody who may write to a pod can put
  instructions there. The server tells the model to treat them as data, which is no protection. Its
  own tools can't write, send, or open a URL that isn't in the file. Take care which other tools the
  same agent has.

In a program, `PodsMcpServer::new(mirror, pods, config)` takes a `Mirror` that you set up, for example
with an embedder for a search by meaning or with other credentials, and
`PodsMcpServer::from_file` reads the file. See [`federated-planning`](../federated-planning/SKILL.md)
for the mirror itself.

Every tool ships a proper MCP `inputSchema` (JSON-Schema). `tools/list` returns
`name` / `description` / `inputSchema` per tool. A `tools/call` result is the MCP
`CallToolResult` shape (`content` text item + `isError`); a bad SPARQL string is an MCP
**tool error** (`isError: true`), not a JSON-RPC protocol error, so the agent can read it
and retry.

### Grounding tools (2026-06-23 design call — `shapes` + `ask`; later `nl_query`)

Complementary ways to turn a natural-language question into SPARQL. `shapes` and `ask`
were chosen **both, opt-in** on the 2026-06-23 call; `nl_query` was added later under the
same `nlq` feature:

- **`shapes`** (structured, **no LLM**, default build) — give it a **class IRI** and it
  returns the predicates instances of that class actually use, each with coverage,
  observed datatypes / object-kind (IRI vs literal), observed range (all counted on the
  instances of that class only), and the cardinalities the data proves (`min_count`/`max_count` emitted **only** when the data
  establishes the bound). The **client's own** LLM grounds NL→SPARQL on this. Reuses the
  introspection miner; describes the **effective** schema (what the graph asserts), not an
  aspirational contract.
- **`ask`** (NL, **opt-in `nlq` feature**) — runs the whole NL→SPARQL→validate→execute
  loop **server-side** via `sparq-nlq` and returns the **executed SPARQL** + the **real
  result rows** (+ in-graph citations). It embeds a **configurable** LLM call: cost and
  quality depend on the model **you** configure — `ANTHROPIC_API_KEY`, or an
  OpenAI-compatible `SPARQ_NLQ_ENDPOINT_URL` + `SPARQ_NLQ_ENDPOINT_MODEL` (+ optional
  `_KEY`). **No model is bundled**, nothing phones home. With the feature ON but **no**
  backend configured, `ask` is unadvertised and a direct call returns a clear *"not
  configured"* error — **never** a fabricated answer, never a panic. The answer is the
  query's real rows, not a free-form paragraph.

- **`nl_query`** (NL, same **opt-in `nlq` feature**, `sq-sj1f9`) — the **translate-only**
  middle ground: the same grounding as `ask` and the same **pre-execution** checks — the
  question guard, a `spargebra` parse, and the forbidden-construct refusal — but it stops
  before execution and hands back the query. The response carries `executed: false` and
  **no rows** — it is a query to review, not an answer. A query that parses is still
  refused if it uses a construct the loop will not run (`SERVICE` federation), so
  translation cannot be used to route around `ask`'s refusal; run the returned query with
  `query`. The honest cost of skipping execution is that validation is only **syntactic**:
  the query may still fail at runtime or match nothing. Note that sparq-nlq's
  dictionary-grounding constraint (`NlqConfig::check_dictionary`) is opt-in and **off** in
  the default config, for `ask` as well as `nl_query` — so an ungrounded predicate/class
  IRI is accepted by **both** (`ask` just executes it to zero rows). Both tools start
  from one shared config, and the library entry point `run_nl_query_with(graph, question,
  config, llm)` takes an explicit `NlqConfig`: with `check_dictionary` on it applies the
  same dictionary repair `ask` does, so the two cannot drift. Same backend, same
  fail-closed "not configured" error.

These are **ergonomics / grounding aids pending measurement** — *not* a token-saving
claim (the project measured representation/token tricks as duds). `shapes` is the lean
no-model default; `ask` trades a model call for not writing SPARQL yourself, and
`nl_query` trades it for the query alone when you want to read it before it runs. The
first two overlap deliberately (`shapes` puts the model on the client; `ask` on the
server).

## Use it

```rust,no_run
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use sparq_core::Graph;
use sparq_mcp::{McpServer, ServerConfig};

let graph = Graph::load_str("<a> <b> <c> .", "ntriples")?;

// Embed: feed one JSON-RPC line, get one line back (no transport needed).
let mut server = McpServer::new(graph); // read-only by default
let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#;
let _reply = server.handle_message(init).unwrap();

// Allow writes EXPLICITLY:
let cfg = ServerConfig { allow_update: true, ..ServerConfig::default() };
# let _ = cfg;
# Ok(()) }
```

`initialize` negotiates the MCP protocol revision: a client-proposed `protocolVersion`
in `sparq_mcp::SUPPORTED_PROTOCOL_VERSIONS` is accepted verbatim; otherwise the server
answers with its latest (`sparq_mcp::PROTOCOL_VERSION`) and the client decides whether
to proceed. The tools flow is identical across the supported revisions.

`handle_message` takes one complete JSON **value**, which may be a single request object
or a top-level **JSON-RPC 2.0 §6 batch array**. Batches are what the `2025-03-26`
revision requires (batching was added there and removed again in `2025-06-18`), and
receiving them is what lets that revision sit in `SUPPORTED_PROTOCOL_VERSIONS`. A batch
is dispatched element by element, in order, against the same server, and answered with
an array of the non-notification responses; a batch of nothing but notifications gets no
response at all, an empty array is answered with a single `-32600` error object, and a
malformed element gets an error of its own without voiding the rest of the batch.
Text that is not JSON is answered with `-32700`. JSON that is no request is answered with
`-32600`, under its `id` where that is a string or a number and otherwise under `null`; a
request whose `id` is `null` is such an error, not a notification. A response gets no answer,
because the server sends no requests.
Batches are accepted whatever revision was negotiated — an array is only ever emitted in
reply to an array, so a client on a batch-free revision is never handed one it did not
ask for.

### Which engine plans a tool call runs (default-on, sq-mc06h)

`sparq-mcp` is a **native** engine-embedding surface with no bundle-size floor, so — like
`sparq-cli`, `sparq-server` and the `sparq-rdf` Python wheel — its **default** feature set
lights two `sparq-engine` planner opt-ins that the engine LIBRARY leaves off:

- **`algebra-rewrite`** — the pre-execution algebra rewrite pass: `FILTER(?v = <iri>)`
  IRI-constant substitution plus `FILTER(!bound)` → anti-join, applied before evaluation.
  IRI constants **only** — a literal equality is never rewritten (the `sq-lr2ii` avoidance
  contract).
- **`dp-planner`** — the DPccp join-order planner. A connected BGP of 3 or more patterns
  that fits the connected-subgraph budget is planned as a cost-optimal **bushy** join tree
  instead of by greedy GOO. It is default-on once compiled, so a `tools/call` gets it with
  no explicit install; `sparq_engine::without_dp_planner` opts out for one scope.

Both are **result-equivalent** — they change which plan runs, never the answer — and pull
**zero** new dependencies, so the default dependency graph is unchanged. The point is that
an agent's `query` / `construct` call executes the same plans the CLI and the canonical
benchmarks measure, rather than a rewrite-dark, greedy-GOO variant of the same engine.
Build `sparq-mcp` with `--no-default-features` for the unoptimised engine.

This is a **per-surface** decision, not a blanket one: `sparq-wasm` deliberately keeps both
off, because that surface has a bundle-size floor the native ones do not.
`crates/sparq-mcp/tests/planner_features_default.rs` is the tripwire that the default set
keeps them lit and that the forwarding actually reaches the engine.

The standard MCP stdio transport is behind the **`stdio`** feature:
`sparq_mcp::serve_stdio(&mut server)` runs the line-delimited JSON-RPC loop over this
process's stdin/stdout. For an arbitrary reader/writer pair use `sparq_mcp::serve`.
Each request line is capped by `ServerConfig::max_request_bytes` (default
`DEFAULT_MAX_REQUEST_BYTES`, 16 MiB; `None` disables it): an over-cap line gets an
`INVALID_REQUEST` error (id `null`) and is discarded as it streams, never buffered whole.
Both `McpServer::handle_message` and `SolidMcpServer::handle_message` apply the
same byte check before JSON parsing, including batches and notifications.
`SolidMcpServer::set_max_request_bytes(Some(bytes))` changes the same default cap;
passing `None` disables it. `SolidServerConfig` retains its existing struct fields.
Embedders should also bound buffering at their transport boundary.

Solid ACL/ACR puts use `PodStore` admission before replacing a slot. Writes to a
referenced group document use metered parsing with the store's `AuthBudget`;
a refusal leaves the stored document and authorization view unchanged.
A later rebuild refusal restores the slot and rematerializes the previous view.

## Running the server binary

The `stdio` feature ships a server that an MCP client can launch as a subprocess.
For form edits, use `--features stdio,shacl` and pass `--allow-update` after `--`.

```bash
cargo run -p sparq-mcp --features stdio -- [--allow-update] [--format FMT] \
    [--query-timeout SECS] [--max-rows N] [DATA_FILE]
```

- `DATA_FILE` is loaded into the served graph (omit it for an empty graph); the format is
  taken from `--format`, else inferred from the extension (`.nt` → ntriples, `.nq` →
  nquads, `.trig` → trig, anything else turtle). N-Quads/TriG keep their named graphs.
- `--allow-update` is the write switch — **without it the process is read-only** and
  neither `update` nor `apply_form_edit` is advertised or callable. `--query-timeout 0` / `--max-rows 0`
  disable the corresponding bound.
- `--pods FILE` serves [many pods](#many-pods-feature-pods-off-by-default) instead, with the feature
  `pods`. It can't be used with `DATA_FILE`, `--format` or `--allow-update`.
- Startup lines go to **stderr**; stdout carries nothing but JSON-RPC responses. A bad
  flag or an unreadable/malformed data file exits non-zero instead of serving.

`sparq_mcp::cli` (`parse_args` / `load_graph` / `format_for` / `USAGE`) is the same
library code the binary runs, for a host that wants the flags but its own transport.
sq-5xgxe

## Trust model (read this — no overclaim)

This is a **local agent-tool server, not a hardened multi-tenant endpoint**. There is
**no built-in authentication or authorization**: the MCP transport is the trust boundary
you, the operator, establish, and whoever can speak to the server has exactly the access it
was configured with.

- **Read-only by default.** `update` and `apply_form_edit` require `ServerConfig::allow_update`
  (the binary's `--allow-update` flag). There is no finer per-tool ACL.
- **Queries are bounded** by a `QueryBudget` (deadline + row cap; default 30 s / 1M rows)
  so one `tools/call` cannot run the server unbounded — a blunt anti-DoS ceiling, not a
  fairness quota. For a sub-second deadline set `query_timeout_ms` (on `ServerConfig` and
  `SolidServerConfig`), which overrides `query_timeout_secs` when set.

## Status / scope

Opt-in crate (`publish = false` — not on crates.io; build it from the workspace); verified against branch `main` (default `classes` tool
2026-07-13, sq-cekgj; default `prefixes` tool 2026-07-13, sq-kx5b0;
default `void` tool 2026-07-12, sq-2kkym;
default resources + prompts surfaces 2026-07-28, sq-sjey1;
default-on `algebra-rewrite` + `dp-planner` 2026-07-30, sq-mc06h;
pod mode 2026-07-11).
Tested by a real in-memory MCP round-trip (default features), a real stdio serve-loop
round-trip, and a spawned-process session against the shipped binary (feature `stdio`,
2026-07-28, sq-5xgxe). Only the **stdio** transport plus the embeddable
`handle_message` ship today; SSE/HTTP transports are **not implemented** (follow-up beads).
The read-only default is proven fail-closed (a disabled `update` or `apply_form_edit`
returns `-32601` and leaves the graph unchanged).

## Learn more

- **Crate** — [`sparq-mcp`](../../crates/sparq-mcp) (README + rustdoc).
- **MCP spec** — <https://modelcontextprotocol.io>.
- **NL→SPARQL & schema grounding** — [`genai-retrieval`](../genai-retrieval/SKILL.md).
- **Underlying query API** — [`sparql-query`](../sparql-query/SKILL.md).

Solid resource writes meter group documents only when the installed model is WAC
and an accepted control document references the URL. ACP references and rejected
controls do not make ordinary content a group input. Refusals name the written
URL and preserve its previous slot and authorization generation.

The accepted group-input set is cached per authorization generation and invalidated
with the view. Selection uses the loader's model-specific rejection analysis;
ACP dependency rejections do not turn WAC group references into ACP inputs.
