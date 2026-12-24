// Solid Vector Search API: an optional extension of the Solid SPARQL query specification.
// It reuses the `vec:` vocabulary of sparql-vector-genai.typ and defines no second one.

#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#set document(title: "Solid Vector Search API")
#set text(size: 11pt)
#set par(justify: true)
#set heading(numbering: "1.")
#show heading: heading-anchor
#show table: set par(justify: false)
#set table(align: left)

#let rid(id) = context {
  let mark = "[" + id + "]"
  if target() == "html" {
    html.elem("span", attrs: (class: "req-id", id: "req-" + lower(id)))[#mark]
  } else {
    text(size: 8pt, weight: "bold", fill: rgb("#555"))[#mark]
  }
}

#let link-to(path, id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "req-ref", href: path + "#req-" + lower(id)))[#id]
  } else { id }
}
#let rref = link-to.with("")
#let vg = link-to.with("../sparql-vector-genai/")

#spec-head()

#intro-section("abstract", "Abstract")[
  This document adds vector search to the SPARQL query service of a Solid storage. A vector index
  is a resource of the storage. Embeddings are computed outside the server and written one source
  resource at a time. Queries use the `vec:` patterns of the SPARQL Vector & GenAI Extension over
  the entries whose source resource the requester can read. Search is exact unless the requester
  asks for approximate results.
]

#sotd()

= Introduction <sec-intro>

#cite("SOLID-SPARQL-QUERY") (the #emph[base specification]) lets a client query the RDF content of
one Solid storage. It evaluates each query over the resources that the requester can read.
#cite("SPARQL-VEC-GENAI") (the #emph[vector extension]) lets a SPARQL query retrieve the RDF terms
nearest to a given term or vector. This document combines them.

== Example storage <sec-example>

The examples use the storage `https://alice.pod.example/`. Alice can read everything in it. Bob can
read the three notes and the index descriptor `/indexes/notes`, but not `/private/journal`.
Similarity is the cosine with the vector of `</notes/garden#it>`.

#table(
  columns: 4,
  table.header[Source resource][Indexed term][Vector][Similarity],
  [`/notes/garden`], [`</notes/garden#it>`], [`[1, 0, 0]`], [1],
  [`/private/journal`], [`</private/journal#it>`], [`[0.96, 0.28, 0]`], [0.96],
  [`/notes/recipes`], [`</notes/recipes#it>`], [`[0.8, 0.6, 0]`], [0.8],
  [`/notes/shopping`], [`</notes/shopping#it>`], [`[0, 1, 0]`], [0],
)

= Conformance <sec-conformance>

The key words #strong[MUST], #strong[MUST NOT], #strong[SHOULD], #strong[SHOULD NOT] and
#strong[MAY] are to be interpreted as described in #cite("RFC2119") and #cite("RFC8174") when, and
only when, they appear in all capitals. Examples, notes, @sec-intro, @sec-rationale, @sec-status and
@sec-open are non-normative.

An implementation conforms to a class below if it satisfies every requirement of the sections
listed. All three classes are optional, and conformance to the base specification does not depend on
them.

#table(
  columns: 3,
  table.header[Class][What it is][Requirements],
  [#dfn[Vector query service]], [a query service, as defined by the base specification, that
    evaluates `vec:` patterns],
    [@sec-conformance, @sec-binding, @sec-query, @sec-approx, @sec-security],
  [#dfn[Index host]], [a Solid server that manages vector indexes and their entries],
    [@sec-descriptor, @sec-entries, @sec-security],
  [#dfn[Ingestion agent]], [an HTTP client that computes embeddings and writes them to an index
    host], [@sec-agent],
)

- A vector query service #strong[MUST] satisfy every requirement that the base specification places
  on servers, and #strong[MUST] answer a query that contains no `vec:` pattern as if this document
  were not implemented. #rid("SV-OPT-1")
- A vector query service #strong[MUST] satisfy the requirements that the vector extension places on
  a vec-extended processor. Where the vector extension refers to the vectors, candidates or scores
  of a store, the definitions of @sec-query apply instead. #rid("SV-OPT-2")

= Terms and namespaces <sec-terms>

The terms #emph[storage], #emph[requester], #emph[RDF source], #emph[readable], #emph[resource
graph], #emph[authorized dataset] and #emph[query service] are used as the base specification
defines them. A resource is readable by a requester if the access control system of the storage, WAC
#cite("WAC") or ACP #cite("ACP"), would authorize their `GET` on it.

- A #dfn[vector index] is a set of index entries described by an #dfn[index descriptor], an RDF
  source of the storage (@sec-descriptor), whose IRI names the index.
- An #dfn[index entry] consists of a #dfn[source resource], which is an RDF source of the same
  storage; an #dfn[indexed term], which is an IRI or a literal that is the subject, predicate or
  object of a triple in its resource graph; and a vector.
- An #dfn[entry set] is all the entries of one index with the same source resource.
- The #dfn[provenance record] of an index states which embedding function produced its vectors.
- The #dfn[bound index] of a query service is the index it searches (@sec-binding).

#table(
  columns: 2,
  table.header[Prefix][Namespace],
  [`solid-sparql:`], [`http://www.w3.org/ns/solid/sparql#`, the namespace of the base
    specification],
  [`vec:`], [`http://sparq.dev/vec#`, the query vocabulary of the vector extension],
  [`spqvp:`], [`http://sparq.dev/spqv-prov#`, provenance terms of the `sparq-vectors` crate],
  [`sd:`], [`http://www.w3.org/ns/sparql-service-description#`
    #cite("SPARQL11-SERVICE-DESCRIPTION")],
)

This document proposes the following additions to the `solid-sparql:` namespace.

#table(
  columns: 3,
  table.header[Term][Kind][Meaning],
  [`VectorIndex`], [class], [index descriptors],
  [`vector-entries`], [link relation], [from an index descriptor to its entries resource],
  [`vectorIndex`], [property], [from a query service to its bound index],
  [`VectorSearch`], [`sd:Feature`], [the service is a vector query service],
  [`ApproximateVectorSearch`], [`sd:Feature`], [the service is a vector query service that
    supports approximate search],
  [`recallReport`], [property], [from a query service to its recall report (@sec-approx)],
)

= Vector indexes <sec-index>

== The index descriptor <sec-descriptor>

An RDF source with IRI _D_ is an index descriptor if its resource graph contains the triple _D_
`rdf:type` `solid-sparql:VectorIndex`. Like any resource, it is created, read, replaced and deleted
as the Solid Protocol #cite("SOLID-PROTOCOL") prescribes, under the access control of the storage.
Its resource graph carries the provenance record as triples with subject _D_:

#table(
  columns: 3,
  table.header[Property][Occurs][Value],
  [`spqvp:model`], [once], [string that identifies the embedding model],
  [`spqvp:modelVersion`], [once], [string that identifies the version or a digest of the model],
  [`spqvp:metric`], [once], [`"cosine"`],
  [`spqvp:normalization`], [once], [`"l2"`],
  [`spqvp:dimension`], [once], [`xsd:integer` greater than zero],
  [`spqvp:verbalization`], [at most once], [string that names the rule for rendering RDF as
    text],
  [`spqvp:contentVersion`], [at most once], [string that identifies the version of that rule],
)

- An index host #strong[MUST] reject, with status 422, a request that would leave an index
  descriptor without a provenance record of this form, and #strong[MUST] then leave the resource
  unchanged. #rid("SV-IDX-1")
- An index host #strong[MUST] include in its responses to successful `GET` and `HEAD` requests on an
  index descriptor a `Link` header #cite("RFC8288") with relation type
  `http://www.w3.org/ns/solid/sparql#vector-entries`. Its target is the #dfn[entries resource] of
  the index, an IRI without query or fragment that is unique to the index. #rid("SV-IDX-2")
- The IRI of an entries resource #strong[MUST NOT] be one at which a client can create a resource,
  whether or not the index exists. It need not be in the URI space of the storage. #rid("SV-IDX-3")
- When a descriptor is deleted or ceases to be an index descriptor, the index host #strong[MUST]
  remove all entry sets of the index, and any binding of the index (@sec-binding) ends. When its
  provenance record changes, the index host #strong[MUST] remove all entry sets. #rid("SV-IDX-4")

Alice creates an index:

```http
PUT /indexes/notes HTTP/1.1
Host: alice.pod.example
Content-Type: text/turtle
If-None-Match: *

@prefix solid-sparql: <http://www.w3.org/ns/solid/sparql#> .
@prefix spqvp: <http://sparq.dev/spqv-prov#> .

<> a solid-sparql:VectorIndex ;
  spqvp:model "example-embedding-model" ;
  spqvp:modelVersion "2026-03" ;
  spqvp:metric "cosine" ;
  spqvp:normalization "l2" ;
  spqvp:dimension 3 .
```

A later `GET` on the descriptor confirms that the server hosts the index:

```http
Link: </.vectors/notes>; rel="http://www.w3.org/ns/solid/sparql#vector-entries"
```

== Binding an index to a query service <sec-binding>

- A vector query service #strong[MUST] have at most one bound index at a time, which #strong[MUST]
  be an index of the storage that it queries. #rid("SV-BND-1")
- The bound index #strong[MUST] be chosen by an explicit action of the storage owner or the server
  operator. Creating a descriptor, including one at the IRI of a deleted descriptor, is not such an
  action. #rid("SV-BND-2")
- A vector query service #strong[MUST] return a service description, as the base specification
  describes, that states `sd:feature solid-sparql:VectorSearch`, whether or not an index is bound.
  #rid("SV-BND-3")
- The service description #strong[MUST] state `solid-sparql:vectorIndex` with the IRI of the bound
  index if the requester can read its descriptor, and #strong[MUST] omit it otherwise.
  #rid("SV-BND-4")

A client should check the feature before it searches. A service that does not support `vec:`
patterns matches them as ordinary triple patterns, so the query succeeds, normally without
solutions.

= Index entries <sec-entries>

== Addressing and authorization <sec-entry-access>

The entry set of source resource _S_ is addressed by the IRI of the entries resource followed by
`?source=` and _S_, encoded in UTF-8 with every octet outside the unreserved set of #cite("RFC3986")
percent-encoded. Every operation requires that the requester can read the descriptor.

#table(
  columns: 3,
  table.header[Method][Effect][Further condition],
  [`GET`], [returns the entry set], [the requester can read _S_],
  [`PUT`], [creates or replaces the entry set], [the requester can read _S_ and would be
    authorized to replace the descriptor with `PUT`],
  [`DELETE`], [removes the entry set if it exists], [the requester would be authorized to replace
    the descriptor with `PUT`],
)

- If the requester cannot read the descriptor, the index host #strong[MUST] answer a request on the
  entries resource as it answers the same request for an IRI that it could assign to an entries
  resource but has not. #rid("SV-ENT-1")
- If the requester can read the descriptor but would not be authorized to replace it, the status of
  a `PUT` or `DELETE` #strong[MUST] be the one with which the server refuses their `PUT` on the
  descriptor. #rid("SV-ENT-2")
- For `GET` and `PUT`, the status #strong[MUST] be 404 if _S_ is unreadable by the requester, does
  not exist, or is not an RDF source of the storage. For `GET` it #strong[MUST] also be 404 if _S_
  has no entry set. Responses in these cases #strong[MUST] be indistinguishable. #rid("SV-ENT-3")
- #rref("SV-ENT-1") and #rref("SV-ENT-2") #strong[MUST] take precedence over the checks of
  @sec-accept, and #rref("SV-ENT-3") over those with status 409 and 422. #rid("SV-ENT-4")
- A `DELETE` that meets its conditions #strong[MUST] receive status 204, whether or not an entry set
  existed. #rid("SV-ENT-5")
- Every response at an IRI that the index host has assigned, or could assign, to an entries resource
  #strong[MUST] carry the `Cache-Control` directive `private` or `no-store`. #rid("SV-ENT-6")

An entries resource contributes no graph to the queried dataset.

== Representation <sec-representation>

An entry set is represented as a JSON #cite("RFC8259") object of media type `application/json` with
these members:

- `sourceETag`: a string holding the entity tag #cite("RFC9110") of the representation from which
  the vectors were computed, with its quotation marks and any `W/` prefix.
- `provenance`: an object that repeats the provenance record. Its member names are the local names
  of the `spqvp:` properties, `dimension` is a number, and the other values are strings.
- `entries`: a non-empty array of objects with the members `term` and `vector`. `term` encodes an
  IRI or a literal as in the SPARQL 1.1 JSON results format #cite("SPARQL11-RESULTS-JSON"). `vector`
  is an array of numbers, each denoting the nearest IEEE 754 binary32 value.

```http
PUT /.vectors/notes?source=https%3A%2F%2Falice.pod.example%2Fnotes%2Frecipes HTTP/1.1
Host: alice.pod.example
Content-Type: application/json

{
  "sourceETag": "\"r7\"",
  "provenance": {
    "model": "example-embedding-model", "modelVersion": "2026-03",
    "metric": "cosine", "normalization": "l2", "dimension": 3
  },
  "entries": [
    {
      "term": {"type": "uri", "value": "https://alice.pod.example/notes/recipes#it"},
      "vector": [0.8, 0.6, 0]
    }
  ]
}
```

== Accepting an entry set <sec-accept>

An index host #strong[MUST] accept a `PUT` that meets its conditions and passes every check below,
with status 201 if it created the entry set and 204 if it replaced one. #rid("SV-ENT-7") If a check
fails, the host #strong[MUST] respond with the status shown and #strong[MUST] leave the stored entry
set unchanged. If several fail, it uses the status of any of them. #rid("SV-ENT-8")

#table(
  columns: 2,
  table.header[Status][The request fails the check if],
  [400], [`source` is missing, repeated, or not an absolute IRI without a fragment; or the body
    is not a JSON object of the form in @sec-representation],
  [413], [the body exceeds a size limit that the host documents],
  [415], [the media type is not `application/json`],
  [409], [`sourceETag` is not a current entity tag of _S_ under the weak comparison of
    #cite("RFC9110")],
  [422], [`provenance` differs from the provenance record in any member],
  [422], [a term is not an indexed term as defined in @sec-terms, or appears in two entries],
  [422], [a vector has a number of components other than the declared dimension, has a component
    that is not finite in binary32, or has an L2 norm that differs from 1 by more than 0.001],
)

== Currency and atomicity <sec-currency>

- An index host #strong[MUST] send an `ETag` header with every representation of an RDF source of
  the storage, and the entity tag #strong[MUST] change whenever the resource graph changes.
  #rid("SV-ENT-9")
- When a source resource is deleted or its resource graph changes, the index host #strong[MUST]
  remove its entry sets from every index. A request that starts after the change completes
  #strong[MUST NOT] observe them. #rid("SV-ENT-10")
- A `PUT` #strong[MUST] take effect atomically. A concurrent query observes the previous entry set
  or the new one, and an entry set #strong[MUST NOT] become observable for a state of the source
  resource other than the one its `sourceETag` names. #rid("SV-ENT-11")
- An index host #strong[SHOULD] erase the stored vectors of a removed entry set, including copies in
  derived search structures, within a period that it documents. #rid("SV-ENT-12")

An edited resource is therefore not found by vector search until it is embedded again.

= Ingestion agents <sec-agent>

- For each text that it embeds, an ingestion agent #strong[MUST] obtain exactly one finite vector of
  the declared dimension and write it for the term whose text produced it. If the output of the
  provider does not allow this, the agent #strong[MUST NOT] write the entry set. #rid("SV-AGT-1")
- It #strong[MUST] compute the vectors of an entry set only from the resource graph of the source
  resource, using the model and rendering rule that the provenance record names. #rid("SV-AGT-2")
- It #strong[MUST] send as `sourceETag` the entity tag from the response whose content it embedded;
  after a 409 response it therefore reads and embeds the source resource again. #rid("SV-AGT-3")
- It #strong[MUST NOT] send storage content to an embedding provider unless its configuration names
  that provider, and its default configuration #strong[MUST NOT] name a remote one. #rid("SV-AGT-4")

If the vector of the recipes also encoded the journal, it would disclose something about the journal
to Bob.

= Querying <sec-query>

== Which entries a query can use <sec-eligible>

The #dfn[effective index] of a request is the bound index. There is none if the requester cannot
read its descriptor.

The #dfn[eligible entries] of a query are the entries of the effective index whose source resource
is readable by the requester and contributes its resource graph to the query's dataset, either as a
named graph or as part of the default graph.

- If a request has no effective index, every well-formed `vec:` pattern #strong[MUST] yield zero
  solutions. The dimension error of #vg("VG-ERR-5") #strong[MUST NOT] be raised, because it would
  reveal the index. #rid("SV-QRY-1")

== Candidates and scores <sec-candidates>

For a `vec:` pattern evaluated against an active graph:

+ The #dfn[active entries] are the eligible entries whose source resource contributes its resource
  graph to the active graph.
+ The #dfn[candidate terms] are the indexed terms of the active entries, without the seed term if
  the query argument is an IRI. If other triple patterns constrain the neighbour variable, only
  terms in the candidate mask of #vg("VG-FILT-1"), derived over the active graph, are candidates.
+ The #dfn[score] of a candidate term is the greatest cosine similarity between the query vector and
  the vectors of its active entries, so that _k_ counts distinct terms.

- A `vec:` pattern #strong[MUST] return the `min(k, n)` candidate terms with the greatest scores,
  each once, where _n_ is the number of candidate terms. This is the true top-_k_ of
  #vg("VG-MODE-1"), with ties at the boundary broken as #vg("VG-TIE-1") requires. #rid("SV-QRY-2")
- The similarity of two vectors #strong[MUST] be computed from their binary32 components, as written
  to the index or given in the query, with at least binary32 arithmetic and without quantization or
  dimension reduction. Its value #strong[MUST] depend on those two vectors only. The same values
  #strong[MUST] decide the ranking and be bound to `?score`. #rid("SV-QRY-3")
- A service #strong[MAY] limit _k_, the number of `vec:` patterns, or the work done per query. If a
  limit is exceeded, it #strong[MUST] return an error, not a shortened result. #rid("SV-QRY-4")

#note[
  Rounding differs between implementations. A test can accept a `?score` within 0.001 of the cosine
  similarity. Its vectors should be identical or have similarities more than 0.002 apart.
]

== The seed vector <sec-seed>

- If the query argument is an IRI, the query vector #strong[MUST] be the vector of an eligible entry
  with that indexed term, active or not. Without such an entry, the pattern #strong[MUST] yield zero
  solutions. #rid("SV-QRY-5")
- If several eligible entries have that term, the service #strong[MUST] use the one whose source
  resource IRI equals the seed IRI without its fragment, if there is one, and otherwise the one
  whose source resource IRI comes first in Unicode codepoint order. #rid("SV-QRY-6")

== Example <sec-query-example>

The default graph of the base specification is empty unless the query describes one, so a `vec:`
pattern outside `GRAPH` needs `FROM` clauses:

```sparql
PREFIX vec: <http://sparq.dev/vec#>
SELECT ?note ?score
FROM <https://alice.pod.example/notes/garden>
FROM <https://alice.pod.example/notes/recipes>
FROM <https://alice.pod.example/notes/shopping>
FROM <https://alice.pod.example/private/journal>
WHERE {
  ( ?note ?score ) vec:search ( <https://alice.pod.example/notes/garden#it> 2 )
}
ORDER BY DESC(?score)
```

#table(
  columns: 2,
  table.header[Requester][Solutions],
  [Alice], [`</private/journal#it>` with 0.96; `</notes/recipes#it>` with 0.8],
  [Bob], [`</notes/recipes#it>` with 0.8; `</notes/shopping#it>` with 0],
  [a requester who cannot read `/indexes/notes`], [none],
)

Where the service states `solid-sparql:UnionDefaultGraphOptIn`, the clause
`FROM <http://www.w3.org/ns/solid/sparql#union-default-graph>` instead searches everything that the
requester can read. Inside `GRAPH ?g`, the pattern returns up to _k_ terms for each resource graph.

To search by text, a client embeds the text with the model that the descriptor names and passes the
vector as a literal, for example `( "0.8,0.6,0" 2 )`.

= Approximate search <sec-approx>

A vector query service #strong[MAY] support approximate search. A requester asks for it by adding
the parameter `vector-search=approximate` to a SPARQL Protocol #cite("SPARQL11-PROTOCOL") query
request, in the place where that request would carry `default-graph-uri`. A service without support
evaluates exactly.

- If a request whose query contains a `vec:` pattern repeats the parameter or gives it another
  value, a vector query service #strong[MUST] respond with status 400. #rid("SV-APX-1")
- With the parameter, a service that supports approximate search #strong[MAY] return fewer candidate
  terms than #rref("SV-QRY-2") requires, or omit a term in favour of one with a lower score. The
  scores that it returns still satisfy #rref("SV-QRY-3"). #rid("SV-APX-2")
- A service that supports approximate search #strong[MUST] state
  `sd:feature solid-sparql:ApproximateVectorSearch` and a `solid-sparql:recallReport` in its service
  description. #rid("SV-APX-3")
- The value of `solid-sparql:recallReport` #strong[MUST] be the IRI of a publicly readable document.
  The report #strong[MUST] state that results can omit true neighbours, #strong[MUST] give the
  recall (the fraction of the exact result that the approximate result contains) with the dataset,
  dimension, _k_ and search settings of each measurement, and #strong[MUST NOT] be based on storage
  content that is not publicly readable. #rid("SV-APX-4")

Approximation does not weaken #rref("SV-SEC-1"). A proximity graph or a quantizer codebook built
over all entries lets unreadable vectors influence which readable terms the search finds. A
conforming service can keep one structure for each group of resources with the same readers and
merge the results.

= Security and privacy considerations <sec-security>

== Results depend only on readable data

- For given permissions of the requester, responses to queries and to requests for the service
  description or an entries resource #strong[MUST NOT] depend, other than through the resource
  graphs of resources that the requester can read, on resources that they cannot read, on entries
  whose source resource or descriptor they cannot read, or on whether an index with such a
  descriptor exists or is bound. #rid("SV-SEC-1")
- The time taken to answer #strong[SHOULD NOT] depend on them either. #rid("SV-SEC-2")

A readable container is an example of the exception: its resource graph lists its members, including
unreadable ones.

Three implementation choices need care:

/ Late filtering: Ranking all entries and then dropping unreadable ones violates #rref("SV-SEC-1"),
  because the result is shorter when an unreadable entry ranks high.
/ Caches: The key of a cached candidate mask has to include the authorized dataset. Otherwise one
  requester's data reaches another.
/ Timing: Skipping ineligible entries in a scan of the whole index makes the response time grow with
  unreadable content. Storing entries by source resource and visiting only eligible sources avoids
  most of this.

== Vectors are personal data

Text can be partly reconstructed from its embedding #cite("EMB-INVERSION"), and embeddings reveal
attributes of the text they encode #cite("EMB-LEAKAGE"). A vector therefore needs the same
protection as its source resource, including in backups. A literal query vector reveals what the
requester was looking for, so query logs need protection too. Nothing here limits what a remote
embedding provider does with the text that it receives.

== Trust in the index

An agent that can write to an index can store any vector for a term in a resource that it can read,
and so promote or hide that term for other readers. The index host cannot detect this, so rank and
score are not evidence about the content of a resource. This document gives no protection against
the server, which holds all vectors in the clear.

= Rationale <sec-rationale>

Entries belong to one source resource because Solid controls access per resource. The same IRI can
occur in a public and a private resource, so a single vector for it would have no correct access
rule.

= Implementation status <sec-status>

Every requirement in this document is a proposal. In sparq, `sparq-solid` and `sparq-lws-core`
provide access-controlled queries, and `sparq-vectors` provides vector storage, the provenance
record and the `vec:` patterns. The parts are not connected:

#table(
  columns: 2,
  table.header[Requirements][Missing],
  [`SV-OPT`, `SV-BND`], [the binding and its service description terms],
  [`SV-IDX`, `SV-ENT`], [the HTTP interface, entry sets per source resource, and their removal
    when the source changes],
  [`SV-AGT`], [an agent that reads and embeds resources over HTTP],
  [`SV-QRY`], [selection of eligible and active entries, several vectors per term, and the seed
    rule],
  [`SV-APX`], [the request parameter, the recall report, and search structures that satisfy
    #rref("SV-SEC-1")],
  [`SV-SEC`], [a test that compares responses with and without unreadable data],
)

= Open questions <sec-open>

+ #strong[Namespaces.] The `solid-sparql:` additions need the agreement of the editors of the base
  specification. The `vec:` and `spqvp:` namespaces do not resolve today.
+ #strong[Binding through the API.] A client can create and fill an index but cannot bind it. An
  interface needs a rule for who may change what every reader's queries search.

= References

#references((
  ("SOLID-SPARQL-QUERY", [Wright, J. (ed.) #emph[Access-Controlled SPARQL Query over a Solid
    Pod]. Draft, revision `e7553b674e0a5b546ddb265e093741d928c93f38`.
    https://github.com/jeswr/solid-sparql-query.]),
  ("SPARQL-VEC-GENAI", [Wright, J.; the sparq project. #emph[SPARQL Vector & GenAI Extension].
    Unofficial Proposal Draft, 1 July 2026. https://sparq.jeswr.org/specs/sparql-vector-genai.]),
  ("SOLID-PROTOCOL", [Capadisli, S.; Berners-Lee, T.; Kjernsmo, K. (eds.) #emph[Solid Protocol],
    Version 0.11.0. Draft Community Group Report, 12 May 2024.
    https://solidproject.org/TR/2024/protocol-20240512.]),
  ("WAC", [Capadisli, S. (ed.) #emph[Web Access Control], Version 1.0.0. Draft Community Group
    Report, 12 May 2024. https://solidproject.org/TR/2024/wac-20240512.]),
  ("ACP", [Bosquet, M. (ed.) #emph[Access Control Policy (ACP)], Version 0.9.0. Editor's Draft,
    18 May 2022. https://solidproject.org/TR/2022/acp-20220518.]),
  ("SPARQL11-PROTOCOL", [Feigenbaum, L.; Williams, G. T.; Clark, K. G.; Torres, E. (eds.)
    #emph[SPARQL 1.1 Protocol]. W3C Recommendation, 21 March 2013.
    https://www.w3.org/TR/2013/REC-sparql11-protocol-20130321/.]),
  ("SPARQL11-SERVICE-DESCRIPTION", [Williams, G. T. (ed.) #emph[SPARQL 1.1 Service Description].
    W3C Recommendation, 21 March 2013.
    https://www.w3.org/TR/2013/REC-sparql11-service-description-20130321/.]),
  ("SPARQL11-RESULTS-JSON", [Seaborne, A. (ed.) #emph[SPARQL 1.1 Query Results JSON Format]. W3C
    Recommendation, 21 March 2013.
    https://www.w3.org/TR/2013/REC-sparql11-results-json-20130321/.]),
  ("RFC2119", [Bradner, S. #emph[Key words for use in RFCs to Indicate Requirement Levels].
    RFC 2119, IETF, March 1997.]),
  ("RFC3986", [Berners-Lee, T.; Fielding, R.; Masinter, L. #emph[Uniform Resource Identifier
    (URI): Generic Syntax]. RFC 3986, IETF, January 2005.]),
  ("RFC8174", [Leiba, B. #emph[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words].
    RFC 8174, IETF, May 2017.]),
  ("RFC8259", [Bray, T. (ed.) #emph[The JavaScript Object Notation (JSON) Data Interchange
    Format]. RFC 8259, IETF, December 2017.]),
  ("RFC8288", [Nottingham, M. #emph[Web Linking]. RFC 8288, IETF, October 2017.]),
  ("RFC9110", [Fielding, R.; Nottingham, M.; Reschke, J. (eds.) #emph[HTTP Semantics]. RFC 9110,
    IETF, June 2022.]),
  ("EMB-INVERSION", [Morris, J. X.; Kuleshov, V.; Shmatikov, V.; Rush, A. M. #emph[Text
    Embeddings Reveal (Almost) As Much As Text]. EMNLP, 2023.
    https://doi.org/10.18653/v1/2023.emnlp-main.765.]),
  ("EMB-LEAKAGE", [Song, C.; Raghunathan, A. #emph[Information Leakage in Embedding Models]. ACM
    CCS, 2020. https://doi.org/10.1145/3372297.3417270.]),
))
