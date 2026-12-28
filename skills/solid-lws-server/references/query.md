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
authorization check or body read fails the query with `500` and no storage detail. A
version replaced while it was read is read and authorized again; when that keeps
happening, and in LWS while a failed change is still being put back, the query gets
`503` with `Retry-After`. A resource the caller may not read is no graph and is not
reported.

## One generation, within bounds

Both modes collect the view, then parse and evaluate it, through one implementation with
one set of limits (`SparqlLimits`: `LwsConfig::sparql` in LWS mode,
`LdpState::set_sparql_limits` in Solid mode). They differ in what admits a change. LWS lets
independent mutations run together; Solid runs one LDP mutation at a time in every feature
profile, so a conditional write's check and its commit are one step. The rest of this section
applies to both, with the LWS mutation leases described where they matter.

The server uses a storage-wide generation guard through enumeration, authorization
and reads. Changes to resource data or metadata mark activity and advance
the generation; grant publication, settlement and
restored resource visibility do the same. Queries start only between
logical changes and validate the generation immediately after assembly. An
overlapping change discards the whole attempt, including any error, and the
query rebuilds after activity settles. After two unsuccessful optimistic attempts, a query
queues a fair barrier: existing changes finish, new top-level changes wait,
and the query collects its authorized resource view while holding the barrier.
A Solid attempt begins when the mutation in progress ends.
In LWS, nested work uses its task's existing mutation lease, and independent mutations keep
their existing concurrency; queries acquire no per-resource locks. The snapshot,
including its barrier, is released after validating the collected graph names
and owned RDF bodies. Parse outside the assembly barrier: RDF parsing, dataset
construction, named-graph restriction and evaluation run together in a single
blocking task after release. Blank node scoping follows the collected document
order. Concurrent changes do not invalidate that collected view.
Memory retained for document bodies stays within the existing byte cap because
these are exactly the RDF bytes counted during authorized reads.

`SparqlLimits::barrier_budget` bounds waiting for in-flight changes to drain
and enumeration, authorization and reads under the barrier together. It defaults
to 500 ms; `SparqlLimits::from_env` reads `SOLID_SERVER_LWS_SPARQL_BARRIER_MS` as positive integer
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

With `sparql-endpoint`, `SparqlLimits::max_resources` defaults to 10000 and
`SparqlLimits::max_bytes` to 67108864 bytes. `SparqlLimits::from_env` reads
`SOLID_SERVER_LWS_SPARQL_MAX_RESOURCES` and `SOLID_SERVER_LWS_SPARQL_MAX_BYTES`,
respectively; both require a positive integer. Only admitted resources and
admitted RDF bytes count, including malformed RDF bytes. Crossing the resource
cap returns `507`; crossing the byte cap returns `413`. Neither returns a partial query
result. LWS refusals are `application/problem+json`; Solid ones are plain text. A Solid
view holds readable RDF documents only, a container's stored RDF body among them, so other
resources count in LWS mode alone.

`SparqlLimits::max_working_bytes` (`SOLID_SERVER_LWS_SPARQL_MAX_WORKING_BYTES`, a positive
integer) defaults to 1073741824 bytes, and to 268435456 in the WebAssembly build. It bounds
the engine's estimate of what a query holds while it is evaluated, and separately the bytes of
a SELECT response. Past either, the query gets `413`. The estimate leaves allocator overhead
out, so a process needs more memory than the limit. Reading a graph copies its terms, so keep
this limit several times `max_bytes`.

`SparqlLimits::timeout` defaults to the server request timeout. `from_env`
uses `SOLID_SERVER_REQUEST_TIMEOUT_SECS` (default 30 seconds; `0` disables it).
Embedders may set an optional duration directly. The deadline covers snapshot
waiting, assembly, and evaluation and is also passed to the engine's cooperative
query budget. RDF parsing, dataset construction and query evaluation run in one
blocking task after snapshot release, so the asynchronous deadline can end the
response while CPU work finishes against owned data. When the request ends early, its
evaluation is cancelled at the engine's next budget check. Expiry returns `504`.

The server binary applies the environment in both modes; the `SOLID_SERVER_LWS_` names are
shared. The WebAssembly build has neither a clock nor an environment: its `/sparql` keeps the
default resource, byte and working limits and runs without a deadline or a barrier budget.
