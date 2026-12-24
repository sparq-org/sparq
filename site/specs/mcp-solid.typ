// MCP for Solid: an Unofficial Proposal Draft.
//
// The tool contract has one source, site/public/ns/mcp-solid/tools.json. The site serves that
// file and this document renders its tables from it, so the two cannot disagree.
//
// Every requirement is written with `req`, which carries a stable identifier and the standing
// of that requirement in this repository. site/test/mcp-solid.test.mjs checks both.

#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite

#set document(title: "MCP for Solid: Model Context Protocol Access to Solid Storages")
#set text(size: 11pt)
#set par(justify: true)
#set heading(numbering: "1.")

#let req(id, standing, body) = context {
  let label = [#id · #standing]
  if target() == "html" {
    html.elem("aside", attrs: (class: "note requirement", id: "req-" + lower(id)))[
      #html.elem("span", attrs: (class: "note-title"))[#label]
      #body
    ]
  } else {
    block(
      width: 100%,
      inset: 8pt,
      radius: 3pt,
      stroke: (left: 3pt + rgb("#47a")),
      fill: rgb("#f4f7fc"),
    )[#strong[#label] — #body]
  }
}

#let contract = json("../public/ns/mcp-solid/tools.json")
#let tool(name) = contract.tools.find(t => t.definition.name == name).definition
#let kind(schema) = {
  if "const" in schema { raw(json.encode(schema.const)) } else if schema.type == "array" { [array of objects] } else { schema.type }
}
#let tool-table(name) = {
  let def = tool(name)
  let rows(direction, schema) = schema.properties.pairs().map(((member, s)) => (
    direction,
    raw(member),
    kind(s),
    if member in schema.required [yes] else [no],
    s.description,
  ))
  table(
    columns: 5,
    align: left,
    table.header([Direction], [Member], [Type], [Required], [Meaning]),
    ..rows([in], def.inputSchema).flatten(),
    ..rows([out], def.outputSchema).flatten(),
  )
}

#spec-head()

#intro-section("abstract", "Abstract")[
  This document defines how a Model Context Protocol (MCP) server gives an AI application access
  to a Solid storage. It fixes the names and schemas of the tools, the way a client finds the
  server of a storage, and the identity that every tool call acts under: the WebID of the user
  together with the identifier of the client application. Reading single resources and listing
  containers is required of every server. Writing, protection against concurrent changes, SPARQL
  query, SPARQL Update and change notifications are optional classes that a server advertises.
]

#sotd()

= Introduction <sec-introduction>

This document applies to MCP revision 2026-07-28 #cite("MCP"), the Solid Protocol 0.11.0
#cite("SOLID"), Solid-OIDC 0.1.0 #cite("SOLID-OIDC"), Web Access Control 1.0.0 #cite("WAC") and
Access Control Policy 0.9.0 #cite("ACP").

== Example used in this document <sec-example>

Alice keeps a storage at `https://alice.example/`. Her WebID is
`https://alice.example/profile#me`. She uses a note-taking assistant, Notes, whose client
identifier is `https://notes.example/client`. The MCP server of her storage is at
`https://alice.example/mcp`. The storage contains the resource
`https://alice.example/trips/oslo`, which Alice may read and write through Notes, and
`https://alice.example/health/2026`, which her policies withhold from Notes.

== Terms

- A #dfn[storage] is a Solid storage #cite("SOLID"), identified by the URL of its root container.
- A #dfn[resource] is a resource in the storage, identified by an absolute URL without a fragment.
- The #dfn[server] is an MCP server that implements this document for one storage. It is either
  part of the software that hosts the storage, or a #dfn[gateway] that reaches the storage over
  the network.
- The #dfn[endpoint] is the URL of a server that uses the Streamable HTTP transport.
- The #dfn[client] is the MCP client, together with the host application that embeds it.
- The #dfn[caller] is the identity a request acts under: a WebID, a client identifier and the
  OpenID issuer that authenticated the WebID. Each of the three can be absent.
- A caller #dfn[may read] a resource if the storage's access-control system grants the caller
  read access to it.
- An #dfn[access-control resource] is a resource that states access rules: an ACL resource in WAC
  or an access control resource in ACP.
- An #dfn[etag] is an opaque string that a server returns to identify the current state of a
  resource.

= Conformance <sec-conformance>

The key words #strong[MUST], #strong[MUST NOT], #strong[SHOULD], #strong[SHOULD NOT] and
#strong[MAY] are to be interpreted as described in #cite("RFC2119") and #cite("RFC8174") when they
appear in capitals.

Each requirement has an identifier and one of three standings, which describes the `sparq-mcp`
crate of the sparq repository and is not normative. #emph[Implemented] means that the crate
satisfies the requirement. #emph[Partial] means that it does not satisfy all of it.
#emph[Proposal] means that the repository contains no implementation. @sec-status lists the main
features that are missing.

== Classes <sec-classes>

A server conforms to one or more of the six server classes. An application conforms to the client
class.

#table(
  columns: 3,
  align: left,
  table.header([Class], [Contents], [Requirements]),
  [`Read`], [Discovery, authorization, errors, `resource_get`, `container_list`], [@sec-discovery to @sec-read],
  [`Write`], [`resource_put`, `resource_delete`, `container_create`], [@sec-write],
  [`Concurrency`], [Etags, and changes that fail if the resource has changed], [@sec-concurrency],
  [`Query`], [`query`], [@sec-query],
  [`Update`], [`update`], [@sec-update],
  [`Notify`], [Storage resources as MCP resources, with change notifications], [@sec-notify],
  [Client], [Behaviour of the application that calls a server], [@sec-client],
)

#req("CONF-1", "Partial")[
  Every server #strong[MUST] satisfy all requirements of the `Read` class, and all requirements of
  each other class that it advertises.
]

#req("CONF-2", "Proposal")[
  A server #strong[MUST] implement MCP revision 2026-07-28. It #strong[MAY] also serve earlier
  revisions.
]

== Capability negotiation

A server describes itself in the result of the MCP method `server/discover`, as an MCP extension
with the identifier `org.jeswr.sparq/solid`.

#req("CONF-3", "Proposal")[
  The `capabilities.extensions` object of the `server/discover` result #strong[MUST] contain the
  member `org.jeswr.sparq/solid`, an object with these members: `storage`, the URL of the storage;
  `classes`, an array that contains `Read` and the name of each other server class that is enabled;
  and `accessControl`, an array that contains `WAC`, `ACP` or both. A server #strong[MUST NOT] name
  a class that is disabled.
]

#req("CONF-4", "Proposal")[
  A client #strong[MUST] ignore members of the extension object, and of tool results, that it does
  not know. The exception is `revision`, a string that an incompatible later version of this document
  adds to the extension object. A client #strong[MUST NOT] use the tools of a server whose `revision`
  it does not know.
]

= Discovery <sec-discovery>

A Solid client finds the storage description of a storage from any resource in it, through the
link relation `http://www.w3.org/ns/solid/terms#storageDescription` #cite("SOLID"). This section
adds the endpoint to that description.

#req("DISC-1", "Proposal")[
  The storage description of a storage that has an endpoint #strong[MUST] contain the following
  triples, where `did:` is `https://www.w3.org/ns/did#`: the storage has a `did:service`; that
  service has the `rdf:type` `https://w3id.org/sparq/mcp-solid#McpService`; and the service has the
  endpoint as its `did:serviceEndpoint`.
]

```turtle
PREFIX did: <https://www.w3.org/ns/did#>
PREFIX pim: <http://www.w3.org/ns/pim/space#>

<https://alice.example/> a pim:Storage ; did:service <#mcp> .
<#mcp> a <https://w3id.org/sparq/mcp-solid#McpService> ;
  did:serviceEndpoint <https://alice.example/mcp> .
```

#req("DISC-2", "Proposal")[
  A client #strong[MUST NOT] treat an endpoint as the server of a storage unless the storage
  description of that storage names the endpoint, and the `storage` member that the endpoint
  returns (CONF-3) equals the URL of that storage. Both comparisons are of strings.
]

DISC-1 and DISC-2 do not apply to a server that the user starts on their own machine (@sec-local),
because the user's configuration makes the binding.

Tools are discovered with the MCP method `tools/list`.

#req("DISC-3", "Partial")[
  The result of `tools/list` #strong[MUST] contain each tool of each enabled class, under the name
  given in this document, and #strong[MUST NOT] contain a tool of a disabled class. A server
  #strong[MAY] leave out tools that the scopes of the request do not permit. It #strong[MUST] then
  give the result the `cacheScope` value `private`.
]

#req("DISC-4", "Partial")[
  The `inputSchema` of each of these tools #strong[MUST] accept every input that the schema in
  `https://sparq.jeswr.org/ns/mcp-solid/tools.json` accepts, and #strong[MUST NOT] contain
  `x-mcp-header`, which copies an argument into an HTTP header. Each tool #strong[MUST] declare an
  `outputSchema` and the `annotations` of that file. Every successful result #strong[MUST] conform to
  the output schema in that file.
]

= Authorization <sec-authorization>

== The caller of a request

#req("AUTH-1", "Implemented")[
  Every tool call, every MCP resource operation and every notification delivery #strong[MUST] be
  authorized for exactly one caller by the access-control system of the storage. The WebID, the
  client identifier and the issuer #strong[MUST] all be available to that decision.
]

#req("AUTH-2", "Implemented")[
  A server #strong[MUST] take the caller only from a validated access token (@sec-http) or from its
  launch configuration (@sec-local). It #strong[MUST NOT] take any part of the caller from tool
  arguments, from the self-reported `io.modelcontextprotocol/clientInfo`, from the HTTP `Origin`
  header, or from content of the storage.
]

#req("AUTH-3", "Partial")[
  A rule that requires a particular WebID, client identifier or issuer #strong[MUST NOT] grant access
  to a caller without one. If the caller has a WebID, but its client identifier or issuer is absent,
  the server #strong[MUST] grant access only if the rules would grant it whatever the absent value
  were. A rule that excludes one client or issuer therefore also excludes a caller whose client or
  issuer is unknown.
]

#req("AUTH-4", "Partial")[
  When the storage uses ACP, the client identifier #strong[MUST] be compared with the values of
  `acp:client`. When it uses WAC, the origin of the client identifier #strong[MUST] be compared with
  the values of `acl:origin`, whether or not the HTTP request has an `Origin` header. An
  authorization that has `acl:origin` #strong[MUST NOT] grant access to a caller with another origin
  or none, unless the access mode is available to all agents.
]

#req("AUTH-5", "Proposal")[
  A gateway to a storage that uses WAC #strong[MUST] send the origin of the client identifier as the
  `Origin` header of each request that it makes for a caller. If the caller has a WebID and no client
  identifier, the gateway #strong[MUST] fail the call with the error `unavailable`.
]

#note[
  This is stricter than WAC 1.0.0, which considers `acl:origin` only when the request has an `Origin`
  header. A storage that follows WAC 1.0.0 would otherwise ignore the client. WAC 1.0.0 also has no
  rule about issuers, so a WAC policy cannot restrict them. The editor's draft of WAC 1.1.0
  #cite("WAC-ED") defines `acl:ClientCondition` and `acl:IssuerCondition`, which express both
  restrictions directly.
]

== Servers on HTTP <sec-http>

An endpoint is an OAuth 2.0 protected resource, as the MCP authorization specification
#cite("MCP-AUTH") requires. The requirements below add what a Solid storage needs.

#req("TOKEN-1", "Proposal")[
  A server #strong[MUST] publish protected resource metadata #cite("RFC9728") whose `resource` is
  the endpoint and whose `authorization_servers` lists every issuer from which the server accepts
  tokens. Its `scopes_supported` #strong[MUST] contain only `solid.read`, because a client can request
  every scope listed there. The `WWW-Authenticate` challenge of a 401 response #strong[SHOULD] name
  the scopes that the call needs.
]

#req("TOKEN-2", "Proposal")[
  A server #strong[MUST] accept an access token only if it is valid, was issued by a listed
  authorization server, has the endpoint in its audience, and carries the claims `webid`,
  `webid_issuer` and `client_id`. The caller's WebID is the value of `webid`, and its issuer is the
  value of `webid_issuer`. Its client identifier is the value of `client_id` if that is an HTTPS URL,
  and is absent otherwise. The server #strong[MUST] answer any other token with HTTP status 401.
]

A Solid-OIDC ID token does not meet TOKEN-2. Its audience is the client and the string `solid`, so
it does not show that the user authorized the client to use this endpoint.

#req("TOKEN-3", "Proposal")[
  An authorization server that issues these tokens #strong[MUST] authenticate the user as Solid-OIDC
  specifies, including the check that the WebID profile names the OpenID issuer, before it asserts
  `webid`. It #strong[MUST] set `webid_issuer` to the OpenID issuer that it checked, and `client_id`
  to the identifier under which it authorized the client. It #strong[MUST NOT] set `client_id` to an
  HTTPS URL unless it checked the client's metadata document at that URL.
]

Other client identifiers are unique only within one authorization server, so a policy cannot safely
name them. One document can describe a client to both protocols if it has the JSON-LD context that
Solid-OIDC requires and the members `client_id`, `client_name` and `redirect_uris` that MCP requires.

#req("TOKEN-4", "Proposal")[
  A server #strong[MUST NOT] send an access token that it received to any party other than the
  authorization server that issued it. A gateway #strong[MUST] use a separate token that was issued
  for the storage and that carries the caller's WebID, client identifier and issuer, for example one
  obtained by token exchange #cite("RFC8693"). If it cannot obtain one, it #strong[MUST] fail the call
  with the error `unavailable`. It #strong[MUST NOT] use an identity of its own instead.
]

#req("TOKEN-5", "Proposal")[
  When a token is bound to a key, the server #strong[MUST] verify the proof of possession on every
  request. A server #strong[SHOULD] support DPoP #cite("RFC9449").
]

This goes beyond MCP revision 2026-07-28, which specifies bearer tokens and treats DPoP as an
experimental extension.

#req("TOKEN-6", "Proposal")[
  A server #strong[MAY] accept requests that carry no token. The caller of such a request has no
  WebID, no client identifier and no issuer. A server #strong[MUST NOT] treat a request with an
  invalid token as a request without one. Scopes do not apply to requests without a token.
]

== Scopes <sec-scopes>

Scopes let a user give an application less than the user's own access. They restrict what the
access-control system grants and never add to it.

#table(
  columns: 2,
  align: left,
  table.header([Scope], [Needed for]),
  [`solid.read`], [`resource_get`, `container_list`, `query`, `update`, and the `Notify` class],
  [`solid.write`], [`resource_put`, `resource_delete`, `container_create`, `update`],
  [`solid.control`], [any call that reads or changes an access-control resource, in addition to the scope above],
)

A client starts with `solid.read` and obtains `solid.write` through the challenge of SCOPE-1. That
challenge does not name `solid.control`, so a client requests this scope when its user asks it to
manage access.

#req("SCOPE-1", "Proposal")[
  A server #strong[MUST] refuse a call that needs a scope the token lacks. If the tool name alone
  determines the missing scope, the server #strong[MUST] answer with HTTP status 403 and the
  `insufficient_scope` challenge of the MCP authorization specification. If the missing scope is
  `solid.control`, the server #strong[MUST] treat the access-control resource as one that the caller
  may neither read nor change.
]

== Servers on the user's machine <sec-local>

A server that uses the stdio transport receives no token. Its host supplies the caller.

#req("LOCAL-1", "Partial")[
  A server that uses the stdio transport #strong[MUST] take the caller from its launch configuration
  and #strong[MUST] use the same caller until it exits. Where the configuration names no WebID, the
  caller has none.
]

= Results, errors and limits <sec-results>

#req("RESULT-1", "Partial")[
  A successful tool call #strong[MUST] return `structuredContent` that conforms to the tool's
  `outputSchema`, and one text item that contains the same value serialised as JSON.
]

#req("ERR-1", "Partial")[
  A tool call that fails #strong[MUST] return a result with `isError` set to `true`, without
  `structuredContent`, and with one text item. The text #strong[MUST] be a JSON object with the
  member `error`, an object with the string members `code`, taken from the table below, and
  `message`, written for a person or a model to read. This does not apply to a call that TOKEN-2 or
  SCOPE-1 answers with an HTTP status.
]

The error object is text because MCP requires structured content to match the output schema.

#table(
  columns: 2,
  align: left,
  table.header([Code], [Condition]),
  [`invalid_request`], [An argument is missing or malformed, the content does not parse, or the operation does not apply to this kind of resource.],
  [`not_found`], [The resource does not exist, or the caller may not know whether it does.],
  [`forbidden`], [The caller may read the resource but may not perform this operation.],
  [`conflict`], [The resource already exists, or the container to delete is not empty.],
  [`precondition_failed`], [The value of `if_match` is not an etag of the current state.],
  [`unsupported_media_type`], [The server cannot return or store the requested media type.],
  [`limit_exceeded`], [A limit of the server ended the call.],
  [`unavailable`], [The server cannot reach the storage, or cannot act as the caller.],
)

#req("ERR-2", "Implemented")[
  A tool call that fails #strong[MUST] leave the storage unchanged. The exception is `unavailable`,
  after which the outcome of a change can be unknown.
]

#req("ERR-3", "Partial")[
  When a caller names a resource that it may not read, and the call would fail, the server
  #strong[MUST] return `not_found`, with the response it would return if the resource did not exist.
  An error that does not depend on the resource takes precedence. The only exception is the
  `conflict` that WRITE-2 allows.
]

Notes asks for `https://alice.example/health/2026`, which Alice's policies withhold from it, and for
`https://alice.example/nothing-here`. Apart from the URL, the two results are the same:

```json
{
  "resultType": "complete",
  "isError": true,
  "content": [{
    "type": "text",
    "text": "{\"error\":{\"code\":\"not_found\",\"message\":\"No such resource: https://alice.example/health/2026\"}}"
  }]
}
```

#req("LIMIT-1", "Partial")[
  A server #strong[MUST] enforce a finite limit on the size of a request, on the duration of a call
  and on the size of its result. A call that reaches a limit #strong[MUST] fail with
  `limit_exceeded`. The server #strong[MUST NOT] return a shortened result as if it were complete.
]

#req("ISOLATE-1", "Partial")[
  A server #strong[MUST NOT] dereference, while it handles a tool call, a URL that it found in the
  arguments or in the content of a resource, except to read the storage itself. In particular it
  #strong[MUST] refuse SPARQL `SERVICE` and `LOAD`, and remote JSON-LD contexts that it does not
  hold locally. Evaluation of access rules #strong[MAY] dereference the documents that WAC or ACP
  require.
]

#req("ISOLATE-2", "Implemented")[
  Tool names, tool descriptions and the `instructions` of the server #strong[MUST NOT] contain
  content of the storage.
]

#req("EXTRA-1", "Implemented")[
  A server #strong[MAY] offer further tools. Their results #strong[MUST] be computed only from
  resources that the caller may read. This applies to counts, schemas, suggestions and search
  indexes as well as to content.
]

= The Read class <sec-read>

== `resource_get`

#tool-table("resource_get")

#req("READ-1", "Partial")[
  `resource_get` #strong[MUST] return the representation that the storage would return to the same
  caller for an HTTP `GET` request with the same preference, together with its media type. Exactly
  one of `content` and `content_base64` is present.
]

#req("READ-2", "Partial")[
  For a resource that holds RDF, a server #strong[MUST] support the `accept` value `text/turtle` and
  #strong[SHOULD] support `application/ld+json`. When the server cannot return the requested media
  type, it #strong[MUST] fail with `unsupported_media_type` and not substitute another one.
]

== `container_list`

#tool-table("container_list")

#req("READ-3", "Partial")[
  `container_list` #strong[MUST] return the members that the storage records for the container. It
  #strong[MUST NOT] infer members from the form of URLs, and #strong[MUST] leave out each member
  that the caller may not read. A result without `next_cursor` #strong[MUST] complete the listing.
]

This does not make the names of unreadable members secret. Under the Solid Protocol the
representation of a container contains its containment triples, so a caller that may read the
container can obtain the names with `resource_get`.

#req("READ-4", "Implemented")[
  All tools and MCP resources of a server #strong[MUST] observe the same storage state. A call that
  starts after a change was reported as successful #strong[MUST] observe that change.
]

= The Write class <sec-write>

#req("WRITE-1", "Partial")[
  The `Write` class #strong[MUST] be disabled until the operator of the server enables it. The access
  required for each call #strong[MUST] be what the storage requires for the corresponding HTTP
  request: `PUT` for `resource_put` and `container_create`, and `DELETE` for `resource_delete`.
]

== `resource_put`

#tool-table("resource_put")

#req("WRITE-2", "Partial")[
  Without `if_match`, `resource_put` #strong[MUST] create the resource, and #strong[MUST] fail with
  `conflict` if it exists. A caller that may create resources in the container receives `conflict` even
  if it may not read the existing resource. A caller that may not create them receives `not_found`,
  or `forbidden` if the resource exists and the caller may read it. With `if_match`, `resource_put`
  #strong[MUST] replace an existing resource, as ETAG-2 or WRITE-3 specifies.
]

#req("WRITE-3", "Proposal")[
  A server without the `Concurrency` class #strong[MUST] refuse every value of `if_match` except `*`
  with `invalid_request`. With `*`, `resource_put` replaces and `resource_delete` deletes the current
  state, whatever it is. The results of the `Write` tools #strong[MUST] have the value `false` for
  `concurrency_checked`.
]

A gateway can thus offer the `Write` class for a storage that has no etags. The caller learns that a
concurrent change may have been lost.

#req("WRITE-4", "Implemented")[
  Creating a resource or container #strong[MUST] add it to the containment triples of its parent, and
  #strong[MUST] create missing intermediate containers, as the Solid Protocol specifies for `PUT`.
]

== `resource_delete`

#tool-table("resource_delete")

#req("WRITE-5", "Partial")[
  `resource_delete` #strong[MUST] delete the resource and its auxiliary resources, and #strong[MUST]
  remove it from the containment triples of its parent. It #strong[MUST] fail with `conflict` for a
  container that has members, including members that the caller may not read, and with
  `invalid_request` for the root container and its access-control resource.
]

== `container_create`

#tool-table("container_create")

#req("WRITE-6", "Partial")[
  `container_create` #strong[MUST] fail with `conflict` if the container exists, under the same
  conditions as WRITE-2, and with `invalid_request` if the URL does not end in a slash.
]

== Access-control resources

#req("WRITE-7", "Implemented")[
  A server #strong[MAY] refuse every call that changes an access-control resource. A server that
  permits them #strong[MUST] require control access to the resource that the rules govern, and
  #strong[MUST] apply new rules to every later call. It #strong[MUST] refuse rules that it cannot
  evaluate, and leave the previous rules in force.
]

= The Concurrency class <sec-concurrency>

This class lets a caller change a resource only if it is still in the state that the caller read. It
is separate because the Solid Protocol does not require a storage to provide etags.

#req("ETAG-1", "Proposal")[
  The results of `resource_get` and `container_list` #strong[MUST] contain an `etag`. Those of
  `resource_put` and `container_create` #strong[MAY] contain one if it identifies the state that the
  call produced. A server without this class #strong[MUST NOT] return an etag. A server
  #strong[MUST] accept in `if_match` any etag that it returned for the current state of the resource,
  whatever the media type of the representation, and #strong[MUST NOT] accept an etag of an earlier,
  different state.
]

#req("ETAG-2", "Proposal")[
  With `if_match`, `resource_put` and `resource_delete` #strong[MUST] fail with `precondition_failed`
  unless the value is an etag of the current state. They #strong[MUST] refuse the value `*` with
  `invalid_request`. This comparison, or the check that a resource or container to create does not
  exist, #strong[MUST] form one atomic step with the change that follows, with respect to every other
  change to the resource through any interface of the storage. The results of the `Write` tools
  #strong[MUST] have the value `true` for `concurrency_checked`.
]

#req("ETAG-3", "Proposal")[
  A gateway #strong[MUST NOT] advertise this class unless the storage returns a strong etag for every
  resource that the gateway serves, honours `If-Match` on `PUT` and `DELETE`, and honours
  `If-None-Match` on `PUT`.
]

Notes adds a hotel to Alice's trip. It read the resource with etag `"a1"`, and sends:

```json
{
  "name": "resource_put",
  "arguments": {
    "url": "https://alice.example/trips/oslo",
    "content_type": "text/turtle",
    "content": "<#trip> <https://schema.org/name> \"Oslo\", \"Hotel Fjord\" .",
    "if_match": "\"a1\""
  }
}
```

If Alice edited the resource on her phone in the meantime, the call fails with
`precondition_failed`. Notes then reads the resource again and merges her edit (CLIENT-4).

= The Query class <sec-query>

#tool-table("query")

#req("QUERY-1", "Implemented")[
  `query` #strong[MUST] evaluate a `SELECT` or `ASK` query, as defined by SPARQL 1.1
  #cite("SPARQL11"), over a dataset in which each resource that holds RDF is one named graph, named
  by the URL of the resource. A query without `FROM` and `FROM NAMED` #strong[MUST] have an empty
  default graph. These clauses select from the resources that the caller may read, and
  `FROM <http://www.w3.org/ns/solid/sparql#union-default-graph>` selects all of them. The result is a
  SPARQL 1.1 Query Results JSON object #cite("SPARQL11-JSON").
]

#req("QUERY-2", "Implemented")[
  The dataset #strong[MUST] contain only resources that the caller may read. The server
  #strong[MUST NOT] report that other resources were left out.
]

= The Update class <sec-update>

#tool-table("update")

#req("UPDATE-1", "Partial")[
  The `Update` class #strong[MUST] be disabled until the operator enables it by a setting separate
  from the one for the `Write` class.
]

#req("UPDATE-2", "Implemented")[
  `update` #strong[MUST] apply all operations of a SPARQL 1.1 Update request
  #cite("SPARQL11-UPDATE") or none of them. The graphs that the request changes #strong[MUST] be
  resources for which the caller has the required write access. If any of them is not, the whole
  request #strong[MUST] fail.
]

#req("UPDATE-3", "Implemented")[
  The patterns of a request #strong[MUST] be evaluated over the dataset of QUERY-1 and QUERY-2. A
  caller cannot copy data out of a resource that it may not read.
]

#req("UPDATE-4", "Partial")[
  A request #strong[MUST NOT] change the default graph, or triples that the Solid Protocol reserves to
  the server, such as containment triples. A server #strong[MAY] refuse a request that would create a
  resource. If it does not, WRITE-4 applies to the resource.
]

= The Notify class <sec-notify>

This class presents the resources of the storage as MCP resources whose `uri` is the URL of the
resource. MCP recommends `https` URIs only for resources that a client can fetch by itself. This class
uses them for resources that need the caller's identity, so that a resource has the same URL in every
tool. A client reads them with `resources/read`.

#req("NOTIFY-1", "Partial")[
  The server #strong[MUST] declare the MCP `resources` capability with `subscribe` set to `true`. The
  result of `resources/list` #strong[MUST] contain only resources that the caller may read.
  `resources/read` #strong[MUST] return what `resource_get` returns without `accept`, and
  #strong[MUST] return the same error for a resource that the caller may not read as for one that does
  not exist. Both results #strong[MUST] have the `cacheScope` value `private`.
]

#req("NOTIFY-2", "Proposal")[
  A client subscribes with `subscriptions/listen` and the filter member `resourceSubscriptions`. The
  acknowledgement #strong[MUST] list only URLs of resources that the caller may read, and
  #strong[MUST NOT] explain why others are missing.
]

#req("NOTIFY-3", "Proposal")[
  A server on HTTP #strong[MUST] end a subscription stream no later than the expiry of the token
  that opened it.
]

#req("NOTIFY-4", "Partial")[
  When the state of a subscribed resource changes, through any interface of the storage, the server
  #strong[MUST] send `notifications/resources/updated` with the URL of the resource. The
  notification #strong[MUST NOT] contain content or an etag. Its `_meta` object #strong[SHOULD]
  contain the member `org.jeswr.sparq/activity`, with one of the Activity Streams 2.0 types
  `Create`, `Update`, `Delete`, `Add` and `Remove`. Several changes #strong[MAY] be reported as one.
]

#req("NOTIFY-5", "Partial")[
  Immediately before each delivery the server #strong[MUST] check again that the caller may read the
  resource. For a deletion, it #strong[MUST] check that the caller could read the resource before the
  deletion. If the check fails, the server #strong[MUST] discard the notification and
  #strong[MUST NOT] tell the client.
]

A gateway can obtain changes from a Solid Notifications Protocol 0.3.0 #cite("SOLID-NOTIFY") channel
of the storage. The requirements of this section apply to what it forwards.

= Requirements for clients <sec-client>

#req("CLIENT-1", "Proposal")[
  A client of a server on HTTP #strong[MUST] request its access token with the endpoint as the
  `resource` parameter #cite("RFC8707"). It #strong[MUST NOT] send a Solid-OIDC ID token, or a token
  issued for another resource, to an endpoint. Before its first call it #strong[SHOULD] read the
  protected resource metadata, because a server that accepts calls without a token does not ask for
  one.
]

#req("CLIENT-2", "Proposal")[
  A client #strong[MUST] obtain the user's approval before it calls a tool whose `readOnlyHint` is
  not `true`. The approval prompt #strong[MUST] show the tool, the storage, and the target URL or the
  text of the update. If `if_match` is `*`, the prompt #strong[MUST] say that a concurrent change can
  be lost. The user #strong[MAY] approve a tool in advance, except for calls with `*` and calls that
  change an access-control resource.
]

#req("CLIENT-3", "Proposal")[
  A client #strong[MUST] present tool results to its model as data returned by a tool, with the URL
  they came from. It #strong[MUST NOT] place them where the model expects instructions from the user
  or the application, and #strong[MUST NOT] let them count as an approval or change an endpoint.
]

#req("CLIENT-4", "Proposal")[
  After `precondition_failed` or `unavailable`, a client #strong[MUST] read the resource again before
  it repeats a change.
]

= Security considerations <sec-security>

== Instructions in stored content

Anyone who can write to a resource can address the model that later reads it. An inbox open to the
public is the plainest case. CLIENT-3 makes the origin of the text visible, but it does not stop a
model from following it. The controls that hold when the model is deceived are the ones outside the
model: the access rules of the storage (AUTH-1), narrow scopes (SCOPE-1), disabled write classes
(WRITE-1, UPDATE-1) and per-call approval (CLIENT-2).

The most damaging combination is a session that can read private resources, reads content written by
others, and can write to a place that others can read. A model misled by the content can then publish
private data without breaking any access rule. Users and operators can break the combination by
granting such a client no write access outside the container it works in. Tools of other MCP servers
in the same session can also send data out, and no server can prevent that.

== Client identifiers

The strength of a client identifier depends on how the authorization server established it. A native
application that redirects to the user's own machine can present the identifier of another
application. Policies that grant access by client identifier restrict honest applications reliably
and dishonest native ones only as far as the consent screen is read with care. A WAC policy names
only an origin, so it treats all applications whose identifiers share an origin alike.

== Servers on the user's machine

A server that uses stdio gives its caller's access to any process that can write to its input.

= Privacy considerations <sec-privacy>

#emph[Existence.] ERR-3, QUERY-2 and NOTIFY-2 limit what a caller learns about resources that it may
not read. They do not hide everything. A caller that may create resources in a container learns which
names are taken (WRITE-2). A caller that may read a container learns the names of all its members from
its representation, through `resource_get`, `query` or `resources/read`, and sees its etag and its
notifications change when a member is added or removed. A caller that may delete a container learns
that it has members (WRITE-5). The time a server takes to answer can also differ, so implementations
should make the access decision before they look up the resource. This list may not be complete.

#emph[Aggregates.] A count or a schema computed over a whole storage describes resources that the
caller cannot read. EXTRA-1 prohibits it.

#emph[Exposure to the model provider.] Whatever a tool returns is usually sent to the operator of the
model. Access rules decide what the client receives, and the client's own terms decide what happens
next. A scope request is the point at which a user can weigh this.

#emph[Logs.] Resource URLs often describe their content. Over HTTP, MCP copies the URI of a
`resources/read` request into the `Mcp-Name` header, where intermediaries can log it. The arguments of
a tool call are sent only in the body (DISC-4), so `resource_get` avoids this.

= Implementation status <sec-status>

This section is not normative. The sparq repository implements parts of this document in the crate
`sparq-mcp`, as the type `SolidMcpServer` behind the Cargo feature `solid`, which is off by default.
Access decisions come from the crate `sparq-solid`. #strong[No conformance to any class is claimed]
(CONF-1), because the crate does not yet speak MCP revision 2026-07-28. The implementation has not had
an external security audit.

The table lists the main missing features. It does not give every reason for the standing Partial.

#table(
  columns: 2,
  align: left,
  table.header([Area], [Missing from `sparq-mcp`]),
  [Protocol], [Revision 2026-07-28, `server/discover` and the extension object (CONF-2, CONF-3)],
  [Transport], [A stdio or HTTP transport for `SolidMcpServer`, which an application embeds (LOCAL-1, TOKEN-1)],
  [Discovery], [The service entry in the storage description (DISC-1); output schemas and annotations (DISC-4)],
  [Authorization], [Access tokens, scopes and protected resource metadata (TOKEN-1 to TOKEN-6, SCOPE-1); a gateway (AUTH-5)],
  [Results], [`structuredContent` (RESULT-1) and error codes (ERR-1)],
  [`Read`], [Representations in JSON-LD, and of resources that do not hold RDF (READ-1, READ-2); pages (READ-3)],
  [`Write`], [The argument `if_match` (WRITE-2, WRITE-3)],
  [`Concurrency`], [The whole class],
  [`Update`], [A setting separate from the one for `Write` (UPDATE-1)],
  [`Notify`], [`subscriptions/listen` (NOTIFY-2, NOTIFY-3), for which the crate has the earlier `resources/subscribe`; changes made through other interfaces (NOTIFY-4)],
)

The crate also offers `introspect`, `shapes` and `stats`, which satisfy EXTRA-1. The crate
`sparq-lws-core` serves Solid storages over HTTP with storage descriptions, etags and Solid
Notifications, and has no MCP endpoint. The claim name `webid_issuer` is new. The namespace
`https://w3id.org/sparq/mcp-solid#` is proposed and its redirect is not registered.

= References

#references((
  ("ACP", [Bosquet, M. (ed.) #emph[Access Control Policy (ACP)]. Version 0.9.0, W3C Solid Community
    Group, 18 May 2022. https://solidproject.org/TR/2022/acp-20220518]),
  ("MCP", [#emph[Model Context Protocol Specification]. Revision 2026-07-28.
    https://modelcontextprotocol.io/specification/2026-07-28]),
  ("MCP-AUTH", [#emph[Model Context Protocol Specification: Authorization]. Revision 2026-07-28.
    https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization]),
  ("RFC2119", [Bradner, S. #emph[Key words for use in RFCs to Indicate Requirement Levels].
    RFC 2119, IETF, March 1997. https://www.rfc-editor.org/rfc/rfc2119]),
  ("RFC8174", [Leiba, B. #emph[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words].
    RFC 8174, IETF, May 2017. https://www.rfc-editor.org/rfc/rfc8174]),
  ("RFC8693", [Jones, M.; Nadalin, A.; Campbell, B.; Bradley, J.; Mortimore, C. #emph[OAuth 2.0
    Token Exchange]. RFC 8693, IETF, January 2020. https://www.rfc-editor.org/rfc/rfc8693]),
  ("RFC8707", [Campbell, B.; Bradley, J.; Tschofenig, H. #emph[Resource Indicators for OAuth 2.0].
    RFC 8707, IETF, February 2020. https://www.rfc-editor.org/rfc/rfc8707]),
  ("RFC9449", [Fett, D.; Campbell, B.; Bradley, J.; Lodderstedt, T.; Jones, M.; Waite, D.
    #emph[OAuth 2.0 Demonstrating Proof of Possession (DPoP)]. RFC 9449, IETF, September 2023.
    https://www.rfc-editor.org/rfc/rfc9449]),
  ("RFC9728", [Jones, M.; Hunt, P.; Parecki, A. #emph[OAuth 2.0 Protected Resource Metadata].
    RFC 9728, IETF, April 2025. https://www.rfc-editor.org/rfc/rfc9728]),
  ("SOLID", [Capadisli, S.; Berners-Lee, T.; Kjernsmo, K. (eds.) #emph[Solid Protocol].
    Version 0.11.0, W3C Solid Community Group, 12 May 2024.
    https://solidproject.org/TR/2024/protocol-20240512]),
  ("SOLID-NOTIFY", [Capadisli, S. (ed.) #emph[Solid Notifications Protocol]. Version 0.3.0, W3C Solid Community Group,
    12 May 2024. https://solidproject.org/TR/2024/notifications-protocol-20240512]),
  ("SOLID-OIDC", [Coburn, A.; Pavlik, e.; Zagidulin, D. (eds.) #emph[Solid-OIDC]. Version 0.1.0,
    W3C Solid Community Group, 28 March 2022. https://solidproject.org/TR/2022/oidc-20220328]),
  ("SPARQL11", [Harris, S.; Seaborne, A. (eds.) #emph[SPARQL 1.1 Query Language]. W3C
    Recommendation, 21 March 2013. https://www.w3.org/TR/2013/REC-sparql11-query-20130321/]),
  ("SPARQL11-JSON", [Seaborne, A. (ed.) #emph[SPARQL 1.1 Query Results JSON Format]. W3C
    Recommendation, 21 March 2013. https://www.w3.org/TR/2013/REC-sparql11-results-json-20130321/]),
  ("SPARQL11-UPDATE", [Gearon, P.; Passant, A.; Polleres, A. (eds.) #emph[SPARQL 1.1 Update]. W3C
    Recommendation, 21 March 2013. https://www.w3.org/TR/2013/REC-sparql11-update-20130321/]),
  ("WAC", [Capadisli, S. (ed.) #emph[Web Access Control]. Version 1.0.0, W3C Solid Community Group,
    12 May 2024. https://solidproject.org/TR/2024/wac-20240512]),
  ("WAC-ED", [Capadisli, S. (ed.) #emph[Web Access Control]. Version 1.1.0, Editor's Draft, 20 April
    2026. https://solid.github.io/web-access-control-spec/]),
))
