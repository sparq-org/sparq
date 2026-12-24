// Solid Vector Search API: an optional extension of the Solid SPARQL query specification.
// It adds vector index resources, an ingestion interface for embeddings computed outside the
// server, and the meaning of the `vec:` patterns of sparql-vector-genai.typ over the
// requester's authorized dataset. It defines no similarity vocabulary of its own.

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
  This document adds vector search to a Solid storage that offers a SPARQL query service. A
  vector index is a resource of the storage, created, described and deleted with the Solid
  Protocol. Embeddings are computed outside the server and written one source resource at a
  time. Queries use the `vec:` patterns of the SPARQL Vector & GenAI Extension, evaluated only
  over entries whose source resource the requester can read. Exact search is mandatory;
  approximate search is optional, requested per query, and carries a recall disclosure. The
  whole document is optional: a Solid SPARQL query server that implements none of it remains
  conformant.
]

#sotd()

#intro-section("implementation-standing", "Implementation standing")[
  #strong[Every requirement in this document is a proposal.] No sparq component claims a
  conformance class defined here. @sec-status lists the existing building blocks and the gaps.
]

= Introduction <sec-intro>

#cite("SOLID-SPARQL-QUERY") (the #emph[base specification]) lets a client query the RDF content
of one Solid storage. It evaluates each query over the resources that the requester can read
and hides the existence of all others. #cite("SPARQL-VEC-GENAI") (the #emph[vector
extension]) lets a SPARQL query retrieve the RDF terms nearest to a given term or vector.

This document combines them. It defines how an index and its contents are managed through HTTP
(@sec-index, @sec-entries), what a `vec:` pattern means for a particular requester
(@sec-query), and which observations must not reveal data that the requester cannot read
(@sec-security).

== Example storage <sec-example>

The examples use the storage `https://alice.pod.example/`. Alice can read everything in it. Bob
can read the three notes and the index descriptor `/indexes/notes`, but not `/private/journal`.
Vectors have three components to keep the arithmetic visible. Similarity is the cosine with the
vector of `</notes/garden#it>`.

#table(
  columns: 4,
  table.header[Source resource][Indexed term][Vector][Similarity],
  [`/notes/garden`], [`</notes/garden#it>`], [`[1, 0, 0]`], [1],
  [`/private/journal`], [`</private/journal#it>`], [`[0.96, 0.28, 0]`], [0.96],
  [`/notes/recipes`], [`</notes/recipes#it>`], [`[0.8, 0.6, 0]`], [0.8],
  [`/notes/shopping`], [`</notes/shopping#it>`], [`[0, 1, 0]`], [0],
)

The two terms nearest to the garden note are the journal and the recipes for Alice, and the
recipes and the shopping list for Bob. Bob receives two results, as he would if the journal did
not exist.

= Conformance <sec-conformance>

The key words #strong[MUST], #strong[MUST NOT], #strong[SHOULD], #strong[SHOULD NOT],
#strong[MAY] and #strong[OPTIONAL] are to be interpreted as described in #cite("RFC2119") and
#cite("RFC8174") when, and only when, they appear in all capitals.

This document defines three conformance classes. Each is #strong[OPTIONAL]. An implementation
conforms to a class if it satisfies every requirement of the sections listed.

#table(
  columns: 3,
  table.header[Class][What it is][Requirements],
  [#dfn[Vector query service]], [a query service, as defined by the base specification, that
    evaluates `vec:` patterns], [@sec-conformance, @sec-query, @sec-approx, @sec-security],
  [#dfn[Index host]], [a Solid server that manages vector indexes and their entries],
    [@sec-index, @sec-entries, @sec-security],
  [#dfn[Ingestion agent]], [an HTTP client that computes embeddings and writes them to an index
    host], [@sec-agent],
)

This document places no requirement on a server that claims none of these classes. Conformance
to the base specification does not depend on this document.

- A vector query service #strong[MUST] satisfy every requirement that the base specification
  places on servers, and #strong[MUST] answer a query that contains no `vec:` pattern as if this
  document were not implemented. #rid("SV-OPT-1")
- A vector query service #strong[MUST] satisfy the requirements that the vector extension places
  on a vec-extended processor. Where the vector extension refers to the vectors, candidates or
  scores of a store, the definitions of @sec-query apply instead. #rid("SV-OPT-2")
- A query service that does not conform to the vector query service class #strong[MUST NOT]
  advertise the feature `solid-sparql:VectorSearch`. #rid("SV-OPT-3")

Examples, notes, @sec-intro, @sec-rationale, @sec-status and @sec-open are non-normative.

= Terms and namespaces <sec-terms>

The terms #emph[storage], #emph[requester], #emph[RDF source], #emph[readable], #emph[resource
graph], #emph[authorized dataset] and #emph[query service] are used as the base specification
defines them. In particular, a resource is readable by a requester exactly when the storage's
access control system, WAC #cite("WAC") or ACP #cite("ACP"), would authorize a `GET` on it.

- A #dfn[vector index] is a set of index entries described by an #dfn[index descriptor], an RDF
  source of the storage (@sec-index). The IRI of the descriptor names the index.
- An #dfn[index entry] consists of a #dfn[source resource], an indexed term, and a vector. The
  source resource is an RDF source of the same storage; the indexed term is an IRI or a literal
  that occurs in its resource graph.
- An #dfn[entry set] is all the entries of one index that have one source resource.
- The #dfn[provenance record] of an index states which embedding function produced its vectors.
- The #dfn[bound index] of a query service is the index it searches (@sec-binding).

#table(
  columns: 2,
  table.header[Prefix][Namespace],
  [`solid-sparql:`], [`http://www.w3.org/ns/solid/sparql#`, the namespace of the base
    specification],
  [`vec:`], [`http://sparq.dev/vec#`, the query vocabulary of the vector extension],
  [`spqvp:`], [`http://sparq.dev/spqv-prov#`, the terms with which `sparq-vectors` writes a
    provenance record as RDF],
  [`sd:`], [`http://www.w3.org/ns/sparql-service-description#`
    #cite("SPARQL11-SERVICE-DESCRIPTION")],
)

This document proposes the following additions to the `solid-sparql:` namespace.

#table(
  columns: 3,
  table.header[Term][Kind][Meaning],
  [`VectorIndex`], [class], [index descriptors],
  [`vectorEntries`], [link relation], [from an index descriptor to its entries resource],
  [`vectorIndex`], [property], [from a query service to its bound index],
  [`VectorSearch`], [`sd:Feature`], [the service is a vector query service],
  [`ApproximateVectorSearch`], [`sd:Feature`], [the service accepts requests for approximate
    search],
  [`recallReport`], [property], [from a query service to its recall report (@sec-approx)],
)

= Vector indexes <sec-index>

== The index descriptor <sec-descriptor>

An RDF source with IRI _D_ is an index descriptor if its resource graph contains the triple
_D_ `rdf:type` `solid-sparql:VectorIndex`. Being an ordinary resource, it is created, read,
replaced and deleted as the Solid Protocol #cite("SOLID-PROTOCOL") prescribes, and the access
control system of the storage governs each operation.

The resource graph of a descriptor carries the provenance record as triples with subject _D_:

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
- An index host #strong[MUST] include in its responses to successful `GET` and `HEAD` requests
  on an index descriptor a `Link` header #cite("RFC8288") with relation type
  `http://www.w3.org/ns/solid/sparql#vectorEntries`. Its target is the #dfn[entries resource] of
  the index, an IRI without query or fragment that is unique to the index. #rid("SV-IDX-2")
- An index host #strong[MUST] remove all entry sets of an index when its descriptor is deleted,
  when the descriptor ceases to be an index descriptor, and when its provenance record changes.
  An index created later at the same IRI #strong[MUST] start empty. #rid("SV-IDX-3")

The absence of the `Link` header tells a client that the server stored the document but does not
host an index for it.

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

A later `GET` on the descriptor returns this header:

```http
Link: </indexes/notes.vectors>; rel="http://www.w3.org/ns/solid/sparql#vectorEntries"
```

== Binding an index to a query service <sec-binding>

A storage can hold several indexes, for example while its owner moves to another model. A
`vec:` pattern has no argument that selects one.

- A vector query service #strong[MUST] have at most one bound index at a time, and it
  #strong[MUST] be an index of the storage that the service queries. #rid("SV-BND-1")
- The bound index #strong[MUST] be chosen by an explicit action of the storage owner or the
  server operator. A service #strong[MUST NOT] bind an index merely because a descriptor was
  created. #rid("SV-BND-2")
- A vector query service #strong[MUST] return a service description as the base specification
  describes, and that description #strong[MUST] state `sd:feature solid-sparql:VectorSearch` for
  every requester, whether or not an index is bound. #rid("SV-BND-3")
- The description #strong[MUST] state `solid-sparql:vectorIndex` with the IRI of the bound index
  if the requester can read its descriptor, and #strong[MUST NOT] indicate in any way that an
  index is bound if the requester cannot. #rid("SV-BND-4")

Bob's service description contains:

```turtle
<https://alice.pod.example/sparql> a sd:Service ;
  sd:endpoint <https://alice.pod.example/sparql> ;
  sd:feature solid-sparql:VectorSearch ;
  solid-sparql:vectorIndex <https://alice.pod.example/indexes/notes> .
```

= Index entries <sec-entries>

== Addressing and authorization <sec-entry-access>

The entry set of source resource _S_ is addressed by the IRI of the entries resource followed by
`?source=` and _S_, encoded in UTF-8 with every octet outside the unreserved set of
#cite("RFC3986") percent-encoded. The operations are:

#table(
  columns: 3,
  table.header[Method][Effect][Condition],
  [`GET`], [returns the entry set], [the requester can read the descriptor and _S_],
  [`PUT`], [creates or replaces the entry set], [the requester can read the descriptor and _S_,
    and would be authorized to replace the descriptor with `PUT`],
  [`DELETE`], [removes the entry set if it exists], [the requester can read the descriptor and
    would be authorized to replace it with `PUT`],
)

- An index host #strong[MUST] authenticate these requests as it does any other request in the
  storage, and #strong[MUST] refuse a request that does not meet its condition.
  #rid("SV-ENT-1")
- If a condition on the descriptor fails, the status #strong[MUST] be the one the same requester
  receives for a `GET` on the descriptor if they cannot read it, and otherwise the one with which
  the server refuses their `PUT` on it. #rid("SV-ENT-2")
- For `GET` and `PUT`, the status #strong[MUST] be 404 if _S_ is unreadable by the requester,
  does not exist, or is not an RDF source of the storage. For `GET` it #strong[MUST] also be 404
  if no entry set for _S_ exists. Responses in these cases #strong[MUST] be indistinguishable
  from one another. #rid("SV-ENT-3")
- A `DELETE` that meets its condition #strong[MUST] receive status 204, whether or not an entry
  set existed. #rid("SV-ENT-4")
- An index host #strong[MUST] prevent shared caches from serving a response of the entries
  resource to another requester. #rid("SV-ENT-5")

An entries resource is not an RDF source and therefore contributes no graph to the queried
dataset.

== Representation <sec-representation>

An entry set is represented as a JSON #cite("RFC8259") object of media type `application/json`
with these members:

- `sourceETag`: a string holding the entity tag #cite("RFC9110") of the representation of the
  source resource from which the vectors were computed, including its quotation marks and, if
  present, its `W/` prefix.
- `provenance`: an object that repeats the provenance record. Its member names are the local
  names of the `spqvp:` properties, `dimension` is a number, and the other values are strings.
- `entries`: a non-empty array of objects with the members `term` and `vector`. `term` encodes
  an IRI or a literal as in the SPARQL 1.1 JSON results format #cite("SPARQL11-RESULTS-JSON").
  `vector` is an array of numbers, each denoting the nearest IEEE 754 binary32 value.

```http
PUT /indexes/notes.vectors?source=https%3A%2F%2Falice.pod.example%2Fnotes%2Frecipes HTTP/1.1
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

An index host #strong[MUST] accept a `PUT` that meets its condition and passes every check
below, with status 201 if it created the entry set and 204 if it replaced one.
#rid("SV-ENT-6") If a check fails, the host #strong[MUST] respond with the status shown and
#strong[MUST] leave the stored entry set unchanged. #rid("SV-ENT-7") When several checks fail,
any of their statuses is allowed. The refusals of #rref("SV-ENT-2") take precedence over every
check, and the 404 of #rref("SV-ENT-3") over 409 and 422, so that a malformed request reveals no
more than a well-formed one.

#table(
  columns: 2,
  table.header[Status][The request fails the check if],
  [400], [`source` is missing, repeated, or not an absolute IRI without a fragment; or the body
    is not a JSON object of the form in @sec-representation],
  [413], [the body exceeds a size limit that the host documents],
  [415], [the media type is not `application/json`],
  [409], [`sourceETag` is not a current entity tag of the source resource, using the weak
    comparison of #cite("RFC9110")],
  [422], [`provenance` differs from the provenance record in any member],
  [422], [a term is a blank node or triple term, does not occur in the resource graph of the
    source resource, or appears in two entries],
  [422], [a vector has a number of components other than the declared dimension, has a component
    that is not finite in binary32, or has an L2 norm that differs from 1 by more than 0.001],
)

== Currency and atomicity <sec-currency>

- An index host #strong[MUST] send an `ETag` header with every representation of an RDF source
  of the storage, and the entity tag #strong[MUST] change whenever the resource graph changes.
  #rid("SV-ENT-8")
- When a source resource is deleted or its resource graph changes, the index host #strong[MUST]
  remove its entry sets from every index. A request that starts after the change completes
  #strong[MUST NOT] observe them. #rid("SV-ENT-9")
- A `PUT` #strong[MUST] take effect atomically. A concurrent query observes the previous entry
  set or the new one, and an entry set #strong[MUST NOT] become observable for a state of the
  source resource other than the one its `sourceETag` names. #rid("SV-ENT-10")
- An index host #strong[SHOULD] erase the stored vectors of a removed entry set, including
  copies in derived search structures, within a period that it documents. #rid("SV-ENT-11")

If Alice edits her recipes, that note disappears from search results until its new text has been
embedded and written.

= Ingestion agents <sec-agent>

The embedding model runs outside the index host and the query service. Any component that
computes embeddings of storage content is an ingestion agent, wherever it runs.

- An ingestion agent #strong[MUST] satisfy the requirements that the vector extension places on
  an embedding client. #rid("SV-AGT-1")
- It #strong[MUST] compute the vectors of an entry set only from the resource graph of the
  source resource, using the model and rendering rule that the provenance record names. Content
  of other resources #strong[MUST NOT] influence them. #rid("SV-AGT-2")
- It #strong[MUST] send as `sourceETag` the entity tag from the response whose content it
  embedded. #rid("SV-AGT-3")
- It #strong[MUST NOT] send storage content to an embedding provider unless its configuration
  names that provider, and its default configuration #strong[MUST NOT] name a remote one.
  #rid("SV-AGT-4")
- After a 409 response it #strong[MUST NOT] send the same vectors again with a newer entity tag;
  it reads and embeds the source resource again. #rid("SV-AGT-5")

#rref("SV-AGT-2") protects readers. A vector that also encoded the journal would disclose
something about the journal to everyone who can read the recipes.

= Querying <sec-query>

== Which entries a query can use <sec-eligible>

The #dfn[effective index] of a request is the bound index if the requester can read its
descriptor. Otherwise the request has no effective index.

The #dfn[eligible entries] of a query are the entries of the effective index whose source
resource is readable by the requester and contributes its resource graph to the query's dataset,
either as a named graph or as part of the default graph.

- If a request has no effective index, every well-formed `vec:` pattern #strong[MUST] yield zero
  solutions. #rid("SV-QRY-1")
- A `vec:` pattern #strong[MUST] be evaluated using eligible entries only.
  #rid("SV-QRY-2")

The vector extension requires an error when the dimension of a query vector differs from that of
the index (#vg("VG-ERR-5")). This error arises only if the request has an effective index, whose
dimension the requester can read in its descriptor. Errors in the form of a pattern depend on
the query text alone and arise for every requester.

== Candidates and scores <sec-candidates>

For a `vec:` pattern evaluated against an active graph:

+ The #dfn[active entries] are the eligible entries whose source resource contributes its
  resource graph to the active graph.
+ The #dfn[candidate terms] are the indexed terms of the active entries, without the seed term
  if the query argument is an IRI. If other triple patterns constrain the neighbour variable,
  only terms in the candidate mask of #vg("VG-FILT-1"), derived over the active graph, are
  candidates.
+ The #dfn[score] of a candidate term is the greatest cosine similarity between the query vector
  and the vectors of its active entries.

- A `vec:` pattern #strong[MUST] return the `min(k, n)` candidate terms with the greatest
  scores, each once, where _n_ is the number of candidate terms. Ties at the boundary are broken
  as #vg("VG-TIE-1") requires. #rid("SV-QRY-3")
- The computed similarity of two vectors #strong[MUST] be within 0.001 of their cosine
  similarity and #strong[MUST] depend on those two vectors only. The comparisons of
  #rref("SV-QRY-3") and the `?score` binding use the same computed values. #rid("SV-QRY-4")
- A service #strong[MAY] limit _k_, the number of `vec:` patterns, or the work done per query.
  If a limit is exceeded, the service #strong[MUST] return an error and #strong[MUST NOT] return
  a shortened result. #rid("SV-QRY-5")

The all-zero query vector and `k = 0` yield zero solutions, as the vector extension specifies.

== The seed vector <sec-seed>

- If the query argument is an IRI, the query vector #strong[MUST] be the vector of an eligible
  entry with that indexed term. The entry need not be active. If the query has no such entry, the
  pattern #strong[MUST] yield zero solutions. #rid("SV-QRY-6")
- If several eligible entries have that term, the service #strong[MUST] use the one whose source
  resource IRI equals the seed IRI without its fragment, if there is one, and otherwise the one
  whose source resource IRI comes first in Unicode codepoint order. #rid("SV-QRY-7")

== Examples <sec-query-examples>

The default graph of the base specification is empty unless the query describes one, so a
`vec:` pattern outside `GRAPH` needs a `FROM` clause. This query searches everything that the
requester can read:

```sparql
PREFIX vec: <http://sparq.dev/vec#>
SELECT ?note ?score
FROM <http://www.w3.org/ns/solid/sparql#union-default-graph>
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

Inside `GRAPH ?g`, the active graph is one resource graph at a time. The next query returns up
to two terms #emph[per resource] and binds `?g` to the source resource of each:

```sparql
PREFIX vec: <http://sparq.dev/vec#>
SELECT ?g ?note ?score WHERE {
  GRAPH ?g {
    ( ?note ?score ) vec:search ( <https://alice.pod.example/notes/garden#it> 2 )
  }
}
```

To search by text, a client embeds the text with the model that the descriptor names and passes
the vector as a literal, for example `( "0.8,0.6,0" 2 )`.

#note[
  A query service that does not implement this document treats a `vec:` pattern as ordinary
  triple patterns, which normally match nothing. The query succeeds without solutions. A client
  avoids mistaking this for an empty search by first checking the service description for
  `solid-sparql:VectorSearch`.
]

= Approximate search <sec-approx>

Support for approximate search is #strong[OPTIONAL]. A requester asks for it by adding the
parameter `vector-search=approximate` to a SPARQL Protocol #cite("SPARQL11-PROTOCOL") query
request, in the place where that request would carry `default-graph-uri`.

- Without this parameter, a vector query service #strong[MUST] evaluate every `vec:` pattern
  exactly, as #rref("SV-QRY-3") requires. If a request whose query contains a `vec:` pattern
  repeats the parameter or gives it another value, the service #strong[MUST] respond with
  status 400. #rid("SV-APX-1")
- With the parameter, a service that supports approximate search #strong[MAY]
  return fewer candidate terms than #rref("SV-QRY-3") requires, or omit a term in favour of one
  with a lower score. Every other requirement still applies: returned terms are candidate terms,
  and their scores satisfy #rref("SV-QRY-4"). #rid("SV-APX-2")
- A service that supports approximate search #strong[MUST] state
  `sd:feature solid-sparql:ApproximateVectorSearch` in its service description and give a
  `solid-sparql:recallReport`. Any other vector query service #strong[MUST NOT] state the
  feature, and #strong[MUST] evaluate exactly if it receives the parameter. #rid("SV-APX-3")
- The value of `solid-sparql:recallReport` #strong[MUST] be the IRI of a publicly readable
  document. The document #strong[MUST] state that results can omit true neighbours. For each
  measurement it #strong[MUST] give the dataset, the dimension, _k_, the settings of the search
  structure, and the recall. It #strong[MUST NOT] be based on storage content that is not
  publicly readable. #rid("SV-APX-4")

#dfn[Recall] is the fraction of the terms in the exact result that the approximate result also
contains.

Approximation does not weaken #rref("SV-SEC-1"). A proximity graph built over all entries of an
index does not satisfy it when some entries are unreadable to the requester: the unreadable
vectors shaped the graph, so they influence which readable terms the search finds, even if they
are never returned. A conforming service can search one structure per source resource, or one per
group of resources with the same readers, and merge the results.

= Security and privacy considerations <sec-security>

== Results depend only on readable data

- Suppose two states of a storage differ only in resources that a requester cannot read, in
  entries whose source resource or descriptor the requester cannot read, and in whether an index
  with such a descriptor is bound. The responses to the same query, to the same request for the
  service description, and to the same request on an entries resource whose descriptor the
  requester can read #strong[MUST] then be the same in both states. Header fields that vary
  independently of storage content, such as `Date`, are exempt. A randomized approximate search
  #strong[MUST] have the same distribution of responses in both states. #rid("SV-SEC-1")
- The time taken to answer #strong[SHOULD NOT] depend on descriptors or entries that the
  requester cannot use. #rid("SV-SEC-2")

These requirements cover the following channels.

/ Result size: A service that ranks all entries and then drops unreadable ones returns fewer
  than _k_ results when an unreadable entry ranks high. By choosing query vectors, a requester
  could map the unreadable entries. #rref("SV-QRY-3") fixes the size as a function of readable
  data.
/ Scores: A score is a function of two vectors. Both must come from the query or from eligible
  entries, so an unreadable seed gives no solutions (#rref("SV-QRY-6")). Aggregates over scores
  inherit this property.
/ Existence of an index: A requester who cannot read the descriptor gets the same answers whether
  or not an index is bound (#rref("SV-QRY-1"), #rref("SV-BND-4")). To let another person search,
  the owner grants read access to the descriptor as well as to the notes. The descriptor names a
  model and lists no resources.
/ Caches: A candidate mask cached under the query pattern alone would carry one requester's data
  to another. A cache key has to include the authorized dataset.
/ Timing: Scanning the whole index and skipping ineligible entries makes the response time grow
  with content that the requester cannot read. Storing entries by source resource and visiting
  only eligible sources avoids the largest part of this effect. Shared caches and storage latency
  remain.

== Vectors are personal data

Text can be partly reconstructed from its embedding #cite("EMB-INVERSION"), and embeddings reveal
attributes of the text they encode #cite("EMB-LEAKAGE"). A vector therefore needs the same
protection as its source resource, including in backups and logs. A literal query vector reveals
what the requester was looking for, so query logs that contain one need the confidentiality that
the base specification asks for query logs.

An ingestion agent that uses a remote embedding provider discloses to it the text of every
resource that it embeds. #rref("SV-AGT-4") makes this a deliberate choice, but does not limit
what the provider does with the text.

== Trust in the index

An agent that can write to an index can store any vector for a term in a resource that it can
read, and so promote or hide that term in the results of other readers. The index host cannot
detect this. Rank and score are therefore not evidence about the content of a resource, and
write access to a descriptor should be granted as carefully as write access to the resources it
covers. A forged vector does not give anyone access to a resource that they cannot read.

This document protects against requesters. It gives no protection against the server, which holds
all vectors in the clear.

= Rationale <sec-rationale>

#emph[This section is non-normative.]

- #strong[Entries belong to one source resource] because access control in Solid does. The same
  IRI can occur in a public and a private resource. If the index held one vector per IRI, there
  would be no correct answer to the question of who may use it.
- #strong[An entry set is discarded when its source changes.] Checking only that the indexed term
  still occurs would keep a vector computed from text that the owner has since deleted. The cost
  is that an edited resource is not searchable until it is embedded again.
- #strong[Using an index requires read access to its descriptor.] The alternative, answering from
  readable entries whatever the access to the descriptor, reveals the existence and dimension of
  an index that the requester may not read. It would also have to replace the dimension error of
  the vector extension with an empty result for everyone.
- #strong[A term is returned once per pattern], with its best score, so that _k_ counts distinct
  neighbours and the tie-break of the vector extension, which is defined on terms, still applies.
- #strong[Exact search is the baseline] because it needs no structure that relates entries to one
  another, and so satisfies #rref("SV-SEC-1") for any combination of readers.

= Implementation status in sparq <sec-status>

#emph[This section is non-normative.] The repository contains the parts on both sides of this
design. No code connects them, and no vector feature is exposed by the Solid server.

#table(
  columns: 3,
  table.header[Requirements][Available today][Missing],
  [`SV-OPT`, `SV-BND`], [`sparq-solid` evaluates a query over the readable graphs of a session
    and passes the query-semantics suite of the base specification. `sparq-lws-core` serves
    `/sparql` under WAC], [service description terms; binding],
  [`SV-IDX`, `SV-ENT`], [`sparq-vectors` rejects vectors with a wrong dimension, a non-finite
    component or zero length. With the feature `spqv-provenance` it stores a provenance record,
    which it can write as RDF with the `spqvp:` terms], [the HTTP interface; source resources; norm check;
    removal when a source changes. A `.spqv` store holds one vector per term for a whole graph],
  [`SV-AGT`], [the `Embedder` trait, text rendering, and a default build without network
    access], [an agent that reads resources over HTTP; embedding is per graph, not per resource],
  [`SV-QRY`], [with the features `vec-predicate` and `filtered-ann`, the `vec:` patterns, exact
    search with the required tie-break, and search within a set of candidate terms],
    [eligible entries; the best of several vectors per term; the seed rule. The query rewrite
    runs one search per pattern over the whole store and ignores `GRAPH`],
  [`SV-APX`], [an on-disk Vamana index and, with the feature `approx-ann`, an HNSW index],
    [the request parameter and the report. Both indexes span a whole store, so they satisfy
    #rref("SV-SEC-1") only if every requester can read every entry],
  [`SV-SEC`], [exact search over a candidate set gives the same result whatever lies outside the
    set], [an end-to-end comparison test; caching of masks per authorized dataset],
)

= Conformance tests <sec-tests>

No test suite accompanies this draft. A suite needs at least the tests below, which use the
storage of @sec-example. "Compare" means that two runs give responses that satisfy
#rref("SV-SEC-1").

#table(
  columns: 2,
  table.header[Test][Covers],
  [Run the test suite of the base specification with and without a bound index],
    [`SV-OPT-1`, `SV-OPT-3`],
  [Create a descriptor; repeat with each property missing, duplicated or invalid; check the
    `Link` header], [`SV-IDX-1`, `SV-IDX-2`],
  [Change `spqvp:modelVersion`; delete and recreate the descriptor; confirm that no entry set
    remains], [`SV-IDX-3`],
  [Create a second descriptor and confirm that the binding is unchanged. Compare Bob's service
    description with and without a bound index he cannot read], [`SV-BND-1` to `SV-BND-4`],
  [As an index writer without access to `/private/journal`, `GET` and `PUT` its entry set and
    that of a missing resource; compare. `DELETE` both; compare], [`SV-ENT-1` to `SV-ENT-5`],
  [Violate each check of @sec-accept in turn; confirm the status and that the previous entry set
    is still served], [`SV-ENT-6`, `SV-ENT-7`],
  [Edit `/notes/recipes`; confirm that its term is no longer returned and that the old
    `sourceETag` gives 409. Edit it while an entry set is being written],
    [`SV-ENT-8` to `SV-ENT-10`],
  [Run an agent against a recording provider: with the default configuration; after a change to
    an unrelated resource; and through a 409 response], [`SV-AGT-1` to `SV-AGT-5`],
  [Run the queries of @sec-query-examples as Alice, as Bob, and as a requester who cannot read
    the descriptor], [`SV-OPT-2`, `SV-QRY-1` to `SV-QRY-4`],
  [As Bob, compare the queries with and without `/private/journal`, with that resource as the
    seed, and with `FROM </notes/recipes>`, which excludes the seed's source],
    [`SV-QRY-2`, `SV-QRY-6`, `SV-SEC-1`],
  [Write entries for one term from two sources with different vectors; use it as neighbour and as
    seed], [`SV-QRY-3`, `SV-QRY-7`],
  [Constrain the neighbour with a triple pattern that the best-ranked term does not match; expect
    `min(k, n)` solutions], [`SV-QRY-3`],
  [Exceed each documented limit; expect an error], [`SV-QRY-5`],
  [Send `vector-search=approximate` to a service with and without support; check the description
    and the report; compare with and without unreadable entries], [`SV-APX-1` to `SV-APX-4`],
)

`SV-ENT-11` and `SV-SEC-2` need inspection or statistical measurement rather than a pass or fail
exchange.

= Open questions <sec-open>

#emph[This section is non-normative.]

+ #strong[Namespaces.] The `solid-sparql:` additions need the agreement of the editors of the
  base specification. The `vec:` and `spqvp:` namespaces belong to the sparq project and do not
  resolve today. The vector extension has yet to name its RDF terms for the provenance record; if
  it chooses others, they replace `spqvp:` here.
+ #strong[Binding through the API.] A client can create and fill an index but cannot bind it. An
  interface for this needs a rule for who may change what every reader's queries search.
+ #strong[Choosing among indexes.] Selecting an index per query needs an argument in the `vec:`
  vocabulary, which the vector extension defines.
+ #strong[Shared approximate structures.] Whether one structure can serve readers with different
  access, satisfy #rref("SV-SEC-1"), and stay smaller than separate structures is unresolved.
+ #strong[Compact encoding.] JSON arrays suit one resource at a time. Large resources would
  benefit from a binary representation, chosen together with the vector extension.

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
  ("ACP", [W3C Solid Community Group. #emph[Access Control Policy (ACP)], Version 0.9.0. 18
    May 2022. https://solidproject.org/TR/2022/acp-20220518.]),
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
