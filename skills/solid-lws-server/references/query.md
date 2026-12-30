# Query readable resources

The default `sparql-endpoint` feature mounts `/sparql` in Solid mode and
`/.lws/sparql` in LWS mode. Disabling it removes the route and its catalog entry.
In LWS, `/sparql` remains available as an ordinary client-created resource.

```sh
curl -G https://lws.example/.lws/sparql \
  -H 'Authorization: Bearer ACCESS_TOKEN' \
  -H 'Accept: application/sparql-results+json' \
  --data-urlencode 'query=SELECT ?g WHERE { GRAPH ?g {} }'
```

In Solid mode use `/sparql` and the ordinary Solid-OIDC DPoP headers:
`Authorization: DPoP ACCESS_TOKEN` and `DPoP: FRESH_REQUEST_BOUND_PROOF`.
For `POST`, send a direct `application/sparql-query` body or an
`application/x-www-form-urlencoded` body with a `query` field. Both modes support
`SELECT`, `ASK`, and `CONSTRUCT`; LWS also supports `DESCRIBE`. Result types are
`application/sparql-results+json` for SELECT/ASK and `application/n-triples` for
CONSTRUCT/DESCRIBE. Unsupported Accept types return `406`. LWS refuses Update
parameters, valid Update text and `application/sparql-update` with `405` and
`Allow: GET, POST`; other unsupported body types return `415`.

Each admitted resource has a named graph identified by its resource URI. The
default graph is empty. Query `FROM` clauses and protocol `default-graph-uri` /
`named-graph-uri` parameters select only from this authorized dataset. Either
protocol parameter replaces the query's complete dataset selection.
`FROM <http://www.w3.org/ns/solid/sparql#union-default-graph>` (or that IRI as
`default-graph-uri`) expands to the union of the admitted named graphs.

Solid uses the same per-resource WAC Read decision as LDP GET, with Control
required for ACL resources. Its view comes from one server generation, as [below](#one-generation-within-bounds):
every LDP mutation, history restore, purge and sweep moves the generation. A resource
that is not RDF, or whose document is malformed, is no graph. Existing Solid responses, including its rejection of DESCRIBE and
Update, are retained.

LWS evaluates `access::allowed(Read, ...)` live per resource, using the token's
subject and client id, the current dateTime and the resource's format and types.
The owner and creator retain their usual access. Purpose constraints retain the
existing access layer's behavior: there is no request purpose carrier, so they
are unsatisfied. This endpoint defines no new purpose header or token claim.
Revoking a grant changes the next query's view.

LWS traverses containment, omitting `/.lws/`, `/.well-known/` and `.meta` records.
A readable container or non-RDF resource has an empty named graph. A readable
RDF document that cannot be parsed also has an empty named graph. No placeholder
triples are added. Blank node identifiers
are scoped separately for each document, including nested triple terms.

In both modes an answer never leaves out what could not be read. A failed listing,
authorization check or body read fails the query with `500` and no storage detail.
The server logs a warning with the IRI of the resource it could not read: a failure that lasts,
such as an ACL whose encryption key is gone, fails every query whose view needs it until that
resource, or the ACL that governs it, is repaired or removed. Stored LWS metadata that does not
parse denies access to its resource instead, as in every access check. A
version replaced while it was read is read and authorized again; when that keeps
happening, and in LWS while a failed change is still being put back, the query gets
`503` with `Retry-After`. A resource the caller may not read is no graph and is not
reported.

## One generation, within bounds

Both modes collect the view, then parse and evaluate it, through one implementation with
one type of limits (`SparqlLimits`: `LwsConfig::sparql` in LWS mode,
`LdpState::set_sparql_limits` in Solid mode). They differ in [defaults](#limits) and in what admits a change. LWS lets
independent mutations run together; Solid runs one LDP mutation at a time in every feature
profile, so a conditional write's check and its commit are one step. The rest of this section
applies to both, with the LWS mutation leases described where they matter.

The server uses a storage-wide generation guard through enumeration, authorization
and reads. Changes to resource data or metadata mark activity and advance
the generation; grant publication, settlement and
restored resource visibility do the same. Queries start only between
logical changes and validate the generation immediately after assembly. An
overlapping change discards the whole attempt, including any error, before its next
resource is read, and the query rebuilds after activity settles. After two unsuccessful optimistic attempts, a query
queues a fair barrier: existing changes finish, new top-level changes wait,
and the query collects its authorized resource view while holding the barrier.
A Solid attempt begins when the mutation in progress ends.
In LWS, nested work uses its task's existing mutation lease, and independent mutations keep
their existing concurrency; queries acquire no per-resource locks. The snapshot,
including its barrier, is released after validating the collected graph names
and owned RDF bodies. Parse outside the assembly barrier: RDF parsing, dataset
construction, named-graph restriction and evaluation run together in a single
blocking task after release. One server runs as many of these tasks at a time as there are
processors; further queries wait for one to end, within their deadline. Blank node scoping follows the collected document
order. Concurrent changes do not invalidate that collected view.
Memory retained for document bodies and for each copy of a listed name stays within the working
limit, which counts both as they are read. A single listing is read whole before it is counted.

`SparqlLimits::barrier_budget` bounds waiting for in-flight changes to drain
and enumeration, authorization and reads under the barrier together. It defaults
to 500 ms in both modes. Collecting the view of a large storage can take longer, so a query that
changes keep overlapping can end in `503` there; raise the budget to give it more time. An
embedder of the Solid mode may set `None`: a barrier then ends when the view is collected or the
request deadline passes, and every change waits for it meanwhile. LWS mode refuses `None`.
`SparqlLimits::with_env` reads
`SOLID_SERVER_LWS_SPARQL_BARRIER_MS` as positive integer
milliseconds; an empty value means unset. The value must be shorter than the
existing mutation admission wait of two seconds, for both environment and
embedded configurations; invalid values prevent startup. When this budget is spent, the query releases its queued
or held barrier and returns `503` with `Retry-After: 5` and the detail
`the storage is too busy to assemble a consistent view now`.
No partial result is returned. New top-level changes retain their existing
mutation admission wait. A query's barrier releases within its shorter budget,
and parsing, dataset construction and evaluation hold no mutation admission
lease. The request deadline also releases a queued or held barrier when the
request expires.

Record publication holds a mutation lease for its bounded store and memory
steps. Record settlement fence waits, principal-permit waits and retry loops run outside that lease.
Pending-listing claims remain through memory confirmation instead of reacquiring their listing
locks. Subscriber records still take the container shared for an arrival or removal, preserving
an owner's whole-listing conditional-create window; that guard precedes the fresh publication
lease, so waiting for it retains no query admission. A service-record fence
resolves its private record before publication and contributes no data graph.

### Limits

| Field | Variable | LWS default | Solid default | Past it |
|---|---|---|---|---|
| `max_resources` | `SOLID_SERVER_LWS_SPARQL_MAX_RESOURCES` | 10000 | none | `507` |
| `max_bytes` | `SOLID_SERVER_LWS_SPARQL_MAX_BYTES` | 64 MiB | none | `413` |
| `max_working_bytes` | `SOLID_SERVER_LWS_SPARQL_MAX_WORKING_BYTES` | 16 GiB, for the view only | 16 GiB, for the view only | `413` |
| `barrier_budget` | `SOLID_SERVER_LWS_SPARQL_BARRIER_MS` | 500 ms | 500 ms | `503` |
| `timeout` | `SOLID_SERVER_REQUEST_TIMEOUT_SECS` | 30 s | 30 s | `504` |

`SparqlLimits::default()` holds the Solid defaults and `SparqlLimits::lws()` the LWS ones;
`with_env` replaces each limit whose variable is set. The variables take positive integers (for
the timeout, `0` disables it). No refusal returns a partial query result. LWS refusals are
`application/problem+json`; Solid ones are plain text.

Only admitted resources and admitted RDF bytes count against `max_resources` and `max_bytes`,
malformed RDF bytes included. A Solid view holds readable RDF documents only, a container's
stored RDF body among them, so other resources count in LWS mode alone.

`max_working_bytes` applies to each stage of a query separately. By default it bounds the first
two only, the collection of the view:

1. the names listed and the documents collected;
2. the N-Quads made of them;
3. the rows and computed terms that one step of the evaluation holds, when the limit is set;
4. a SELECT response, when the limit is set.

By default an evaluation has no memory limit. The response ends at the deadline; the work stops at
its next check after the deadline or the end of the request. A query with a very large intermediate
result may need more memory than the host has before then. Set the limit to refuse such a query. That has a cost: under any limit, however high, the
engine declines the plans that cannot count what they hold, so some queries, among them `OPTIONAL`
and `NOT EXISTS` over several patterns, can run very much slower.

A row counts as 32 bytes, or as the size of its term identifiers where that is more. A row of more
than four columns takes more memory than it counts for. In a 32-bit address space, such as the
WebAssembly build, the default for the view is 2 GiB, the largest single allocation there.
The limit is a ceiling, not a fit for the host: allocator overhead, the indexed dataset and
concurrent queries come on top, so set it well below the memory the server can spare.

`SparqlLimits::timeout` defaults to the server request timeout. Embedders may set an optional duration directly. The deadline covers snapshot
waiting, assembly, and evaluation and is also passed to the engine's cooperative
query budget. RDF parsing, dataset construction and query evaluation run in one
blocking task after snapshot release, so the asynchronous deadline can end the
response while CPU work finishes against owned data. When the request ends early, its
work is cancelled at the next document parsed, before the dataset is built, or at the engine's
next budget check. Until it stops, it keeps its processor and its share of the server's
admission limit. Expiry returns `504`.

The server binary applies the environment in both modes; the `SOLID_SERVER_LWS_` names are
shared. The WebAssembly build has neither a clock nor an environment: its `/sparql` keeps the
default bound on collecting the view, and neither a barrier nor its evaluation has a time limit.
