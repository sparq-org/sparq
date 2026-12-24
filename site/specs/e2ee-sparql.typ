// E2EE-SPARQL: end-to-end encrypted RDF that stays queryable, an Unofficial Proposal Draft.
//
// Inputs: research/e2ee-program-reconciliation-2026-07.md (canonical where records disagree),
// research/e2ee-queryable-options.md, and the wire format of crates/sparq-e2ee-ng (Annex A).
// Each requirement carries its implementation state, so a reader sees at the assertion site
// whether code exists. Nothing here has had an external cryptographic review (sq-qhy4).

#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite

#set document(title: "E2EE-SPARQL: Querying End-to-End Encrypted RDF on the Client")
#set text(size: 11pt)
#set par(justify: true)
#set heading(numbering: "1.")

// `state` is "proposal" or the crate that implements the requirement.
#let req(id, state, body) = context {
  let label = if state == "proposal" { "[" + id + "] Proposal" } else {
    "[" + id + "] Implemented in " + state
  }
  if target() == "html" {
    html.elem("aside", attrs: (
      class: if state == "proposal" { "note proposal" } else { "note" },
      id: "req-" + lower(id),
    ))[
      #html.elem("span", attrs: (class: "note-title"))[#label]
      #body
    ]
  } else {
    block(
      width: 100%,
      inset: 8pt,
      radius: 3pt,
      stroke: (left: 3pt + if state == "proposal" { rgb("#c80") } else { rgb("#37a") }),
      fill: if state == "proposal" { rgb("#fdf8ee") } else { rgb("#f0f6fb") },
    )[
      #strong[#label.] #body
    ]
  }
}
#let must = strong[MUST]
#let mustnot = strong[MUST NOT]
#let should = strong[SHOULD]
#let may = strong[MAY]
#let ng = "sparq-e2ee-ng"

#spec-head()

#intro-section("abstract", "Abstract")[
  This document specifies how RDF can be stored and shared under end-to-end encryption and
  still be queried with SPARQL. Clients decrypt the data and evaluate SPARQL locally. Servers
  store and forward ciphertext.

  Three profiles share one cryptographic core. #strong[Profile CS] (mandatory) keeps encrypted
  resources on an ordinary HTTP or Solid server. #strong[Profile BR] (optional) lets several
  writers collaborate through a relay that forwards encrypted commits. #strong[Profile SE]
  (optional) encrypts only literal values and leaves the graph structure readable by the
  server. The document also defines how SPARQL-CRDT deltas are encrypted under Profile BR, and
  states what each party learns under each profile.
]

#sotd()

#intro-section("security-standing", "Security standing")[
  #strong[No external cryptographic review of this design or of its implementation exists.]
  Every security property below is a design intention. The review is an open gate of the sparq
  project (`sq-qhy4`), and production use should wait for it.

  No known construction evaluates general SPARQL on a server over end-to-end encrypted data
  without leakage. This document does not claim one. Its profiles either move query evaluation
  to the client or reveal structure to the server and say so.
]

= Introduction <sec-introduction>

A SPARQL engine needs plaintext. A user who does not want the storage operator to read their
data therefore has two choices: evaluate the query where the keys are, or let the server see
part of the data. Profiles CS and BR take the first choice, Profile SE the second.

#table(
  columns: 4,
  align: (left, left, left, left),
  table.header[Profile][Server role][Where SPARQL runs][Use it for],
  [CS, mandatory], [stores opaque files], [client, full SPARQL 1.1 Query], [private data with few writers],
  [BR, optional], [stores and forwards opaque blocks], [client, full SPARQL 1.1 Query],
    [several writers, live updates],
  [SE, optional], [stores RDF with sealed literals], [server for structure, client for values],
    [hiding some values from a server that must see the structure],
)

== Running example <sec-example>

Alice records blood pressure readings. One reading is this quad:

```nquads
<https://alice.example/log/42> <https://vocab.example/systolic> "131"^^<http://www.w3.org/2001/XMLSchema#integer> <https://alice.example/log> .
```

Alice stores the log on `pod.example` and shares it with her physician, Bob. Later both of them
write to it through the relay `relay.example`. When Bob retires, Alice removes him and admits
his successor, Carol. Each profile below shows what this means for the reading.

== Out of scope

The following are not defined here: server-side decryption, including inside trusted hardware;
encryption at rest with keys held by the server; searchable, deterministic, order-revealing and
homomorphic encryption (@sec-rationale gives the reasons); group key agreement; and the location
of recipient keys in a WebID profile document. Access control composes with this document and is
unchanged by it.

= Conformance <sec-conformance>

The key words #strong[MUST], #strong[MUST NOT], #strong[SHOULD] and #strong[MAY] are to be
interpreted as described in #cite("RFC2119") and #cite("RFC8174") when, and only when, they appear
in all capitals. Requirements are the numbered boxes and Annex A. A box marked #emph[Proposal]
has no implementation in this repository; other boxes name the crate that implements them.

#table(
  columns: 2,
  align: (left, left),
  table.header[Class][Must satisfy],
  [#dfn[CS client]], [`CORE`, `CS` and `STMT` requirements],
  [#dfn[BR client]], [everything a CS client satisfies, `BR` and `ED` requirements, and Annex A],
  [#dfn[SE client]], [everything a CS client satisfies and `SE` requirements],
  [#dfn[Relay]], [`RL` requirements],
)

A #dfn[storage host] is any HTTP server that stores the files of Profile CS. It has no
requirements beyond #cite("RFC9110"); a server that implements the Solid Protocol
#cite("SOLID-PROTOCOL") can be one without changes.

== Terms

- A #dfn[read secret] is a random 256-bit symmetric key, written `K_read`. All content keys are
  derived from it.
- An #dfn[object] is one plaintext octet string sealed as a tree of encrypted #dfn[blocks]. Its
  #dfn[root digest] is the SHA-256 digest of its canonical encrypted root block.
- An #dfn[epoch] is an unsigned integer that counts key and membership changes.
- A #dfn[recipient] is the holder of an X25519 private key to which a read secret is wrapped. A
  person with three devices can be three recipients.
- A #dfn[collection] is the unit of sharing in Profile CS: a set of resources under one read
  secret per epoch.
- A #dfn[branch] is the unit of sharing in Profile BR: one replicated RDF dataset with one read
  secret per epoch. A #dfn[repository] groups branches under one administrator.
- A #dfn[commit] is a signed record that names its parent commits and the objects it adds. The
  #dfn[frontier] of a set of commits is the set of its members that are not the parent of
  another member.
- A #dfn[topic] is the random identifier under which a relay routes one branch in one epoch.

= Cryptographic core <sec-core>

All profiles seal plaintext with the blocks and objects of @sec-annex-a, which gives the exact
encodings, labels and associated data.

#req("CORE-1", ng)[
  An implementation #must use the suite identified in @sec-annex-a and #must reject data that
  names any other suite. It #mustnot substitute an algorithm or fall back to another one.
]

#req("CORE-2", ng)[
  Read secrets, identifiers, nonces and ephemeral keys #must come from a cryptographically
  secure random number generator. They #mustnot be derived from plaintext or ciphertext. Two
  seals of the same plaintext therefore give unrelated blocks.
]

#req("CORE-3", ng)[
  Every block plaintext #must be padded to the smallest padding class that holds it. A receiver
  #must reject a block whose decrypted length is not a padding class.
]

#req("CORE-4", ng)[
  The associated data of a block #must bind the suite, the two scope identifiers, the epoch, the
  object identifier, the block identifier, the position and count of blocks, the kind of content
  and the padding class. A receiver #must rebuild the scope identifiers, epoch and kind from its
  own context, because the block does not carry them.
]

#req("CORE-5", ng)[
  A receiver #must verify the whole tree of an object against its root digest before it uses any
  plaintext of the object. A missing, additional, repeated or misplaced block #must cause
  rejection.
]

#req("CORE-6", ng)[
  A decoder #must enforce limits on string, array and nesting sizes before it allocates memory,
  and #must reject encodings that are not in the canonical form of @sec-annex-a.
]

= Profile CS: encrypted files, local queries <sec-cs>

== Files of a collection <sec-cs-files>

A collection is one container on a storage host. Alice's collection looks like this:

```text
https://pod.example/c7f1/
  e2ee-keys                                        key document (signed, readable)
  e2ee-manifest                                    manifest (sealed)
  mF0kq3y0Zx8J0cQvU7H5b2nqk1nq0Rr3bq8C5yqJ7dA      one sealed resource version
```

#req("CS-FILE-1", "proposal")[
  A collection #must contain a key document named `e2ee-keys`, an object named `e2ee-manifest`,
  and one object per stored resource version. A sealed resource version #must be named with the
  unpadded base64url form #cite("RFC4648") of its object identifier. An object #must be stored as
  a CBOR sequence #cite("RFC8742") of its blocks, root block first, with media type
  `application/cbor-seq`. The key document has media type `application/cbor`.
]

#req("CS-FILE-2", "proposal")[
  A sealed resource version #mustnot be modified after it is stored. A client that changes a
  resource #must store a new object under a new object identifier, then update the manifest, and
  only then #may delete the previous file.
]

#req("CS-FILE-3", "proposal")[
  A client #mustnot place resource names, media types, sizes, triple counts, vocabulary terms or
  other descriptions of plaintext in file names, container names, link headers or unsealed
  metadata of the collection.
]

== Key document <sec-cs-keys>

The key document tells each recipient how to obtain the read secret and tells everyone who may
write. Its structure is given in CDDL #cite("RFC8610"); `block`, `wrapped-secret` and `id` are
defined in @sec-annex-a.

```cddl
key-document = {
  1: 0,                        ; version
  2: id,                       ; collection identifier, random
  3: uint,                     ; epoch
  4: tstr,                     ; suite
  5: [+ bstr .size 32],        ; writers, Ed25519 public keys, ascending
  6: [+ recipient],            ; ascending by key identifier
  ? 7: "forward-only" / "history-rekeyed",   ; absent only at epoch 0
  8: bstr .size 32,            ; owner, Ed25519 public key
  9: bstr .size 64             ; owner signature over fields 1 to 8
}
recipient = {
  1: bstr .size 32,            ; SHA-256 of the recipient's X25519 public key
  2: wrapped-secret            ; the read secret of this epoch
}
```

#req("CS-KEY-1", "proposal")[
  The wrapped plaintext #must be the 32 octets of the read secret. The associated data of the
  wrapping #must be the octets of `urn:jeswr:w3id:e2ee-ng:draft:2026-07 cs-key-wrap v0`, one zero
  octet, the collection identifier and the epoch as eight big-endian octets. The owner signature
  #must cover the octets of `urn:jeswr:w3id:e2ee-ng:draft:2026-07 cs-key-document v0`, one zero
  octet, and the canonical encoding of fields 1 to 8.
]

#req("CS-KEY-2", "proposal")[
  A client #must verify the owner signature against an owner key that it already trusts for this
  collection. It #must obtain that key, and the public keys of the recipients it wraps to, through
  a channel that the storage host does not control, or else record the first key it sees and tell
  the user that the first use was not verified. It #must refuse a later change of the owner key.
]

A WebID profile document that is served by the same storage host is not an independent channel:
that host can replace the keys it publishes.

#req("CS-KEY-3", "proposal")[
  A client #must remember the highest epoch it has accepted for a collection and #must reject a
  key document with a lower one. Within one epoch an owner #may only add recipients or writers.
  Every removal #must start a new epoch.
]

== Manifest <sec-cs-manifest>

The manifest is a sealed object that lists the current resources. It gives the client the names
and types that the container listing omits, and it binds the collection together: a resource
counts only if the manifest names its root digest.

```cddl
manifest = {
  1: 0,                        ; version
  2: id,                       ; collection identifier
  3: uint,                     ; epoch
  4: uint,                     ; sequence number
  5: [* entry],                ; ascending by resource identifier
  6: [* former-secret],        ; ascending by epoch
  7: bstr .size 32,            ; writer, Ed25519 public key
  8: bstr .size 64             ; writer signature over fields 1 to 7
}
entry = {
  1: id,                       ; resource identifier, random, stable across versions
  2: id,                       ; object identifier of the current version
  3: uint,                     ; epoch under which that version is sealed
  4: bstr .size 32,            ; root digest of that version
  5: tstr,                     ; media type of the plaintext
  6: tstr                      ; absolute IRI of the resource
}
former-secret = { 1: uint, 2: bstr .size 32 }   ; epoch, read secret
```

#req("CS-MAN-1", "proposal")[
  In Profile CS the first scope identifier #must be the collection identifier. The second #must be
  the resource identifier for a resource and the collection identifier for the manifest. The kind
  #must be 3. The writer signature #must cover the octets of
  `urn:jeswr:w3id:e2ee-ng:draft:2026-07 cs-manifest v0`, one zero octet, and the canonical encoding
  of fields 1 to 7.
]

#req("CS-MAN-2", "proposal")[
  A client #must reject a manifest that does not open under the epoch of the accepted key
  document, whose writer is not in that key document, or whose signature does not verify. It #must
  remember the sequence number and root digest of the last manifest it accepted. It #must reject a
  lower sequence number, and an equal sequence number with a different root digest, and #must
  report either case as a rollback or fork.
]

#req("CS-MAN-3", "proposal")[
  A writer #must increase the sequence number by one and #must store the manifest with an
  `If-Match` condition on the strong entity tag it read, or with `If-None-Match: *` when it creates
  the manifest. When the server answers 412, the writer #must read the new manifest and apply its
  change again. If the server supplies no strong entity tag, the collection #must have only one
  writing client.
]

== Reading and querying <sec-cs-query>

#req("CS-QUERY-1", "proposal")[
  A client #must build its local dataset only from resources that the accepted manifest lists and
  whose root digest and blocks verify. Triples of a graph format go to the named graph whose name
  is the IRI in entry field 6. Quads of a dataset format keep their graphs. That IRI is also the
  base IRI for parsing.
]

#req("CS-QUERY-2", "proposal")[
  A client #must evaluate queries locally, with the semantics of SPARQL 1.1 Query
  #cite("SPARQL11-QUERY"), and #mustnot send a query, a query plan or a result to the storage host.
  If a resource that the client selected could not be fetched or verified, the client #must report
  the result as incomplete.
]

#req("CS-SYNC-1", "proposal")[
  A client #must support #emph[full replica] fetching: it fetches every new resource version in
  the manifest, whether or not a query needs it. It #may offer #emph[selective] fetching, which
  fetches resources in response to queries and reveals to the host which files each query
  touched. Selective fetching #mustnot be the default.
]

For Alice's reading, Bob fetches the key document, unwraps the read secret, opens the manifest,
fetches the sealed log and loads it into the graph `<https://alice.example/log>`. The query
`SELECT ?v { GRAPH ?g { ?s <https://vocab.example/systolic> ?v } FILTER(?v > 130) }` then runs on
Bob's device. The host sees four downloads.

== Listing

A container listing shows the host's view of the collection: the number of files, their sizes in
blocks, and their times of creation. A Solid server also shows the media type, size and
modification time of each member #cite("SOLID-PROTOCOL").

#req("CS-LIST-1", "proposal")[
  A client #must take the set of resources from the manifest and #mustnot infer it from the
  container listing. It #should delete files that the current manifest does not name and that it
  wrote itself.
]

== Sharing and removal <sec-cs-share>

The recipient list decides who can decrypt. Access control decides who can fetch and store. To
share, the owner adds a recipient and grants read access. A person removed from access control
alone can still decrypt any copy they obtain.

#req("CS-REVOKE-1", "proposal")[
  To remove a recipient or writer, the owner #must start a new epoch with a fresh read secret,
  wrap it to the remaining recipients only, seal a new manifest under it, and revoke access to the
  container. The owner #must repeat these writes until all of them succeed. A client that finds a
  manifest and a key document of different epochs #must treat the collection as unavailable.
]

#req("CS-REVOKE-2", "proposal")[
  The key document #must state one history policy. With `forward-only`, earlier versions stay
  sealed under their old read secrets, which the manifest carries in field 6, and the removed
  person can still open them. With `history-rekeyed`, the owner #must seal every listed resource
  again under the new secret, leave field 6 empty, and delete the old files.
]

Neither policy withdraws plaintext, ciphertext or keys that the removed person already holds.

= Profile SE: sealed literals in readable structure <sec-se>

Profile SE replaces chosen literals with sealed ones. The server can still match subjects,
predicates and links, and learns all of them.

#req("SE-1", "proposal")[
  An SE client #must be configured with a set of #dfn[protected predicates] and the key document
  of a collection. It #must replace each literal object of a protected predicate with a literal of
  datatype `urn:jeswr:w3id:e2ee-ng:draft:2026-07#encryptedLiteral`. The lexical form is the epoch
  in shortest decimal form, a full stop, and the unpadded base64url form of one block. Both scope
  identifiers of the block are the collection identifier, its kind is 3, its position is 0 and
  its count is 1.
]

#req("SE-2", "proposal")[
  The block plaintext #must be the complete original quad as one line of canonical N-Quads
  #cite("RDFC10"). After decryption the client #must compare subject, predicate and graph name with
  the quad that carried the sealed literal and #must reject the value if any of them differs. The
  subject and the graph name #must be IRIs or the default graph; literals of blank-node subjects
  cannot be protected.
]

#req("SE-3", "proposal")[
  A client #must treat an unsealed literal under a protected predicate as an error in the data. To
  delete a protected value, it #must delete the exact stored term, because sealing the same value
  again gives a different term.
]

#req("SE-4", "proposal")[
  A client #must send a query to the server only if every variable that can bind to a sealed
  literal occurs once in the `WHERE` clause and otherwise only in a `SELECT` clause without
  `DISTINCT`, `REDUCED`, expressions or aggregates, or in a `CONSTRUCT` template. It #must evaluate any other query
  locally or reject it. A sealed literal is a fresh random term, so a server-side join, comparison
  or grouping on it gives wrong answers.
]

Alice's reading becomes a quad with the same subject, predicate and graph and a sealed object. The
server can count Alice's readings and see when each was added. It cannot read the value `131`.

= Profile BR: encrypted commits through a relay <sec-br>

== Clients

#req("BR-1", "proposal")[
  #strong[Placement.] A client #must evaluate SPARQL locally over the dataset it builds from
  verified commits. It #mustnot send a read secret, private key, query or result to a relay.
]

#req("BR-2", ng)[
  #strong[Encryption.] Every commit, operation and snapshot #must be sealed as an object of
  @sec-core with the repository identifier and branch identifier as scope identifiers. Commit
  headers, including parent identifiers, are inside the ciphertext.
]

#req("BR-3", ng)[
  #strong[Read capability.] A read capability #must cover whole branches and exactly one epoch, and
  #must carry a different read secret for each branch it covers and for no other branch.
]

There is no capability for part of a branch. To share a part of a dataset, a client creates another
branch.

#req("BR-4", "proposal")[
  #strong[Authority.] Reading, publishing and administration #must use separate keys, and one
  capability #mustnot hold both a publishing key and an administration key. Every commit #must be
  signed by its author. A client #must reject a commit whose signature fails or whose author key is
  not a publisher of the branch in the commit's epoch. The author of a transition commit
  (@sec-admission) is the administrator instead. The signed commit #must name each
  operation and snapshot by its root digest, so that the signature covers their content.
]

#req("BR-5", "proposal")[
  #strong[Replicated data.] The content of a branch #must be one SPARQL-CRDT dataset
  #cite("SPARQL-CRDT") in the format `sparq-crdt-delta/1`, composed as @sec-delta requires. A client
  #mustnot use another merge rule.
]

#req("BR-6", "proposal")[
  #strong[Synchronisation.] A client #must hold a commit back until it holds all of the commit's
  parents, except that a client without earlier state #may start at a commit that names a snapshot.
  A rejected or incomplete commit #mustnot change the dataset. The amount of data held back #must be
  bounded.
]

#req("BR-7", "proposal")[
  #strong[Removal.] An administrator #must start a new epoch to remove a member. The new epoch has a
  fresh read secret, a fresh topic and a new publisher set, and new capabilities are wrapped to
  remaining members only. The signed transition record #must state one history policy:
  `forward-only`, where earlier epochs stay readable to former members, or `history-rekeyed`, where the
  transition commit names a snapshot sealed under the new epoch and old ciphertext is scheduled for
  deletion. There
  is no default. Neither policy is forward secrecy or recovery from compromise, and an
  implementation #mustnot describe it as such.
]

#req("BR-8", "proposal")[
  #strong[Disclosure.] A BR client #must publish the disclosure statement of @sec-statement. The
  statement #must say that a relay learns more than a storage host does under Profile CS. If a
  deployment sends parent identifiers in clear, it #must also say that the relay sees the commit graph.
]

#req("BR-9", "proposal")[
  #strong[No proven properties.] A conformance claim #mustnot assert proven cryptographic
  security, forward secrecy or post-compromise security.
]

#req("BR-10", "proposal")[
  #strong[Freshness label.] A client #must return with every query result the repository identifier,
  branch identifier, epoch and frontier it was computed at. It #mustnot describe the result as
  current in any wider sense.
]

== Relay <sec-relay>

A relay offers four operations on opaque data: store blocks, fetch blocks by identifier, announce a
commit on a topic, and subscribe to a topic from a cursor. It acts on three signed records:

#table(
  columns: 3,
  align: (left, left, left),
  table.header[Record][Signed by][Content],
  [admission], [administrator], [topic, epoch, administrator key, publisher key, validity],
  [announcement], [publisher], [topic, epoch, commit identifier, identifier of the root block,
    publisher key],
  [epoch advance], [administrator], [old and new topic and epoch, identifier of the transition commit,
    whether to delete the old ciphertext],
)

This draft does not fix the encoding of these records or a binding to Solid storage. A relay may
answer anyone who knows a topic, so a topic identifier is shared only with members.

#req("RL-1", "proposal")[
  A relay #must store and return the exact octets of each block, #must treat a repeated store of the
  same block as a success, and #must reject a different block under an existing identifier.
]

#req("RL-2", "proposal")[
  A relay #must accept an announcement only if it is signed by a publisher key that the topic's
  administrator admitted. The three records #mustnot contain a repository or branch identifier.
  Clients #mustnot send a relay the grants or transition records of @sec-annex-a in clear, because
  those contain both.
]

#req("RL-3", "proposal")[
  A relay #mustnot offer a message that asks for a read secret, a private key or a query. It
  #mustnot claim that its answer to a synchronisation request is complete.
]

= Encrypted SPARQL-CRDT deltas <sec-delta>

SPARQL-CRDT defines the merge of replicated datasets and leaves authentication and confidentiality
to its deployment. This section supplies both for one branch. Its rule is that the encryption
layer moves exact octets and never looks inside the algebra.

== Boundary

#req("ED-1", "proposal")[
  The plaintext of an operation object (kind 2) #must be the exact canonical octets of one
  `sparq-crdt-delta/1` envelope. A client #mustnot re-encode, reorder or normalise them, and #must
  pass the decrypted octets unchanged to the SPARQL-CRDT validation. The whole envelope, with terms,
  dots, causal context, origin and sequence, is inside the ciphertext.
]

#req("ED-2", "proposal")[
  Field 8 of a commit that carries envelopes #must be `sparq-crdt-delta/1`. The `dataset` of every envelope and snapshot
  #must be the IRI formed from `urn:jeswr:w3id:e2ee-ng:draft:2026-07:dataset:`, the unpadded base64url
  form of the repository identifier, a colon, and the unpadded base64url form of the branch
  identifier. A client #must reject any other value. The IRI #mustnot appear outside ciphertext.
]

#req("ED-3", "proposal")[
  The epoch of the branch and the membership epoch of SPARQL-CRDT are one counter. The `epoch` of an
  envelope or snapshot #must equal the epoch of the commit that names it, and that epoch is bound in
  the associated data of every block. A client #mustnot keep a second counter.
]

#req("ED-4", "proposal")[
  Receivers #must apply the concrete adds and removes of an envelope and #mustnot evaluate a `WHERE`
  clause again. Replica identifiers and dots #mustnot be derived from a read secret, a publisher
  key or an administration key.
]

Associated data and signature together give this boundary for Alice's delta:

#table(
  columns: 3,
  align: (left, left, left),
  table.header[Element][Protected by][Visible to the relay],
  [quads, dots, causal context, origin, sequence, `dataset`, `epoch` in the envelope],
    [encryption; author signature through the root digest], [no],
  [repository and branch identifiers, kind of object], [associated data], [no],
  [parents, author, clock, format token], [encryption and author signature], [no],
  [epoch], [associated data], [yes, in announcements],
  [object and block identifiers, block position and count, padding class, suite, nonce],
    [associated data; nonce by use], [yes],
  [topic, commit identifier, publisher key and signature, cursor], [publisher signature, except
    the cursor], [yes],
)

#req("ED-5", "proposal")[
  The routing metadata sent in clear #must be limited to the rows marked #emph[yes] above, the
  records of @sec-relay, and the connection and peer identifiers of the relay protocol.
]

== Replay and admission <sec-admission>

#req("ED-6", "proposal")[
  The dataset #must be a function of the set of valid commits received. Duplicates, delivery order and
  replays #mustnot change it. A block replayed into another branch or epoch fails to open. Commits with
  the same content digest (@sec-annex-a) are one commit, and the same envelope named by two commits is
  one envelope. If SPARQL-CRDT refuses an envelope, the client #must skip it at its place in the replay
  order of @sec-annex-a, keep the commit and its descendants, and report it.
]

A new epoch begins with a #dfn[transition commit]. The administrator signs it. It carries the
transition record, belongs to the new epoch and is sealed under the new read secret. Its parents belong
to the old epoch and mark the point at which that epoch is closed.

#req("ED-7", "proposal")[
  Every parent of a commit that is not a transition commit #must belong to the same epoch and descend
  from the same transition commit. Only commits of epoch 0, and a transition out of an empty epoch 0, #may
  have no parents. Once a client holds the transition commit that closes an epoch, a commit of that
  epoch counts if and only if it is an ancestor of the transition commit. The client #must recompute the
  dataset if it had counted others. If it has deleted data that it needs for this, it #must rebuild the
  branch from a snapshot or the full history, and report that.
]

#req("ED-12", "proposal")[
  If a client holds two valid transition commits that close the same epoch, the one with the smaller
  content digest counts, and the other one and all its descendants do not. The client #must report the
  conflict. The administrator #should then start another epoch, because members may hold the read secret
  of only one of the two.
]

#req("ED-8", "proposal")[
  When a writer's own envelope no longer counts because of `ED-7`, the writer #must publish its
  effects again in the new epoch: a new envelope with the new epoch and the next unused sequence
  number, the same quads with the #emph[same dots], and the same observed removals. Rotation #mustnot
  change the dot of an existing quad or reuse a dot for another quad.
]

Suppose Alice moves from epoch 3 to epoch 4 to remove Bob while Bob is adding a reading. If the
transition commit does not descend from Bob's commit, no member of epoch 4 counts the reading, even
one that had already shown it. Bob cannot change this later, and neither can a remaining member. If the unfinished reading was Alice's own, her client publishes it
again in epoch 4 with the same dot, so a replica that knew it does not see a second addition.

== Snapshots

#req("ED-9", "proposal")[
  The plaintext of a snapshot object (kind 3) #must be the snapshot record of @sec-annex-a. Its field 7
  #must be the exact octets of a SPARQL-CRDT snapshot of the join of all envelopes that count at the
  parents of the commit naming it, with all dots and the complete causal context. The object #must be
  sealed under that commit's epoch. A client that has the history #should compare the snapshot with its
  own state and #must report a difference.
]

A client that starts from a snapshot trusts the snapshot's author for everything before it.

== Padding and batching

The relay sees when each commit appears, how many objects and blocks it has, and the padding class of
each block. Padding hides the exact size of one delta, not the number of blocks or the time.

#req("ED-10", "proposal")[
  A client #should offer to delay and combine local updates, so that one commit carries several
  envelopes. It #must state the default delay in its disclosure statement. It #mustnot claim that
  padding or batching hides activity.
]

== Replica identifiers <sec-replica-id>

A replica identifier is a stable pseudonym, in practice of one device. Every envelope carries, in its
causal context, the identifiers of all replicas whose additions its author has seen, each with a
counter. The relay does not see them. Everyone who can read the branch does.

#req("ED-11", "proposal")[
  The disclosure statement of a BR client #must contain this sentence, or one that discloses no less:
  "Everyone who can read a branch, including a member who joins later, can see a persistent
  pseudonym for every replica (in practice, every device) that has written to it, and can work out
  which writes came from the same replica, their causal order and how much each replica wrote,
  including from before that member joined."
]

This holds for Carol even under `history-rekeyed`, because the snapshot must keep the dots and the causal
context. Skolem IRIs also contain the replica identifier, so query results and exports that contain
such IRIs reveal it outside the branch.

A new replica identifier for each epoch is not required, because it hides little: the old identifiers
stay in every causal context, and commits still name their authors. A deployment that does replace
identifiers #must draw the new one at random, #must start a new counter lineage with it, #mustnot use
the old one again, and #mustnot describe the change as anonymity.

== Profile SE cannot be combined with this section

SPARQL-CRDT identifies a quad by term equality. Sealed literals are random, so two replicas that add
the same value add two different quads, and a new epoch would have to replace every sealed term,
which rewrites replicated data. A server that merges sealed literals would also see all structure and
causal metadata. A branch #mustnot therefore contain sealed literals as a substitute for `ED-1`.

= Security considerations <sec-security>

== Assumptions

The design relies on the suite's primitives, on correct random numbers, on uncompromised client
devices, and on authentic owner, administrator and recipient keys. The composition of the
primitives has had #strong[no external cryptographic review]. Tests and test vectors show that
implementations agree. They do not show that the design is secure.

== What each party learns <sec-leakage>

#table(
  columns: 4,
  align: (left, left, left, left),
  table.header[Observer][Profile CS][Profile SE][Profile BR],
  [Storage host or relay],
    [Number of files, blocks per file, last-block size class, times of storing and deleting, who
     fetches and stores; hashes of recipient keys; owner and writer keys; with selective fetching,
     which files each query touched],
    [All subjects, predicates, links, graph names and unprotected literals; which statements carry sealed values,
     their size class and times; the structural queries sent to it],
    [Topics; who publishes and subscribes; a member's connected devices; time, order and size
     class of commits; blocks fetched; publisher and administrator public keys; that two topics
     are consecutive epochs of one branch when it processes an epoch advance],
  [Observer of the network],
    [Endpoints, times and traffic volume], [As CS], [As CS],
  [Authorised reader],
    [All current resources; under `forward-only`, all earlier versions still stored],
    [All sealed values of the collection],
    [The whole branch in the epochs they hold; authors; replica pseudonyms and counters],
  [Future joiner],
    [As an authorised reader, including resources written before joining],
    [As an authorised reader],
    [The state at the snapshot or, with old capabilities, all history; pseudonyms and counters of
     all replicas since the branch began],
  [Removed member],
    [Everything they saw; under `forward-only`, older files if they can obtain them],
    [Everything they saw; values sealed in epochs they hold],
    [Everything they saw; old-epoch ciphertext if they can obtain it],
)

Profile SE hides values only. Predicates often reveal what a hidden value is about, and the shape of a
graph can identify a person.

== What a storage host or relay can still do

Encryption and signatures do not make a server honest. A host or relay can delete or withhold data
and can serve an old state. A client detects an older state than one it has already accepted
(`CS-KEY-3`, `CS-MAN-2`). A new client has nothing to compare with. A server can also show different
clients different valid histories. Clients detect this only if they compare manifest digests or
frontiers through another channel, or if one of them receives commits from both histories. Clients
#should offer a way to compare them.

== Readers, writers and administrators

Encryption under a shared read secret does not show which member produced a block, since every
reader can seal valid blocks. For that reason resources count only through a signed manifest and
operations only through a signed commit that names their root digest.

An admitted writer is trusted. It can add false data, remove any data, and mint dots or sequence
numbers that belong to another replica, which can stop replicas from converging. The author
signature identifies the key that did it. SPARQL-CRDT assumes honest replicas, and encryption does
not remove that assumption.

== Compromise of a key

#table(
  columns: 3,
  align: (left, left, left),
  table.header[Compromised key][Consequence][Response],
  [Read secret], [All content of that collection or branch in that epoch, past and future, can be read
    by anyone who obtains the ciphertext; in Profile CS also the former secrets in the manifest],
    [new epoch],
  [Recipient private key], [Every read secret ever wrapped to it, and so the content of those epochs;
    wrapping has no forward secrecy], [replace the key, then start a new epoch],
  [Writer or publisher key], [An attacker who also has a read secret can write as that writer; without
    one, a publisher key only allows junk announcements], [new epoch without that key],
  [Owner or administrator key], [The attacker can admit recipients and writers for future epochs;
    it does not itself decrypt], [new collection or repository with a new key, distributed as in
    `CS-KEY-2`],
  [Client device], [All of the above for the keys and plaintext on it], [all of the above],
)

== Removal is not forward secrecy

A new epoch protects content written afterwards from a removed member who gets no new key. It does
not protect earlier content from anyone who held the keys, and a read secret that leaks later opens
all recorded ciphertext of its epoch. This follows from the requirement that new members can read
existing data. A user interface #mustnot say that removal takes data back.

== Denial of service

Anyone who can publish can make clients fetch and decrypt large objects or hold incomplete
commits. `CORE-6` and `BR-6` require limits. Clients #should make rejected commits visible to the
user, since a silent rejection looks like missing data.

= Privacy considerations and disclosure statement <sec-privacy>

A recipient key identifier is a hash of a public key. A host that can find a person's public key,
for example in a WebID profile document, can test whether that person is a recipient. A client #should
use a separate key for each device, and #may use a separate key for each collection to prevent this
test. In Profile BR recipient-wrapped capabilities #should travel outside the relay.

A relay links a member's topics through the connection, account, administrator key and publisher key.
Using a different publisher and administrator key for each branch removes the last two links only.

== Disclosure statement <sec-statement>

#req("STMT-1", "proposal")[
  An implementation #must publish, for each profile it implements, a statement that contains:

  - the profile, suite, and fetching mode or batching delay used by default;
  - the content of the matching column of the table in @sec-leakage, for every observer, in language
    a user can follow;
  - the available history policies, and the fact that removal does not withdraw what a member
    already holds;
  - the replica pseudonym statement of `ED-11`, for Profile BR; and
  - the fact that no external cryptographic review exists, for as long as that is so.
]

= Implementation status <sec-status>

#table(
  columns: 3,
  align: (left, left, left),
  table.header[Part][State in this repository][Gap],
  [Core (`CORE`)], [`sparq-e2ee-ng`: suite, key schedule, blocks, objects, wrapping, signatures,
    golden vectors], [external review],
  [Capabilities, commits, epoch transitions (Annex A)], [`sparq-e2ee-ng`: encoding, signing and
    validation of single records], [content digest, snapshot record, and the use of commit fields 9 and
    10 that Annex A defines],
  [Profile CS], [none; the core seals and opens its objects], [key document, manifest, client],
  [Profile SE], [none; the core seals and opens its blocks], [literal codec, query check],
  [Profile BR synchronisation, relay], [none], [admission, replay, relay protocol],
  [Encrypted deltas (`ED`)], [`sparq-crdt`: strict envelope codec, journal, snapshots], [the binding
    to commits, transitions and state],
  [Local queries], [`sparq-engine`, and `@sparq-org/sparq` in the browser], [none known for this use],
)

= Rationale <sec-rationale>

#emph[This section is informative.]

- #strong[Local evaluation.] Leakage-abuse attacks recover queries or plaintext from searchable,
  property-preserving and order-revealing encryption in realistic settings #cite("CGPR15")
  #cite("NKW15") #cite("GSBNR17"). RDF makes them easier, because vocabularies are public and small.
  Homomorphic evaluation has to touch the whole dataset and is impractical for joins.
- #strong[Equality tags are left out of Profile SE.] A deterministic tag per value would allow
  server-side joins on values and would reveal the frequency of each value, which is what the cited
  attacks use.
- #strong[Random identifiers and keys.] Content-derived keys would allow deduplication and would show
  the server which blocks are equal. This draft gives up deduplication.
- #strong[One read secret per collection or branch.] One signed recipient list per unit makes sharing
  and removal a single operation. Content keys still differ for every object. Finer sharing needs
  smaller collections.
- #strong[No default history policy.] The choice depends on whether former members may keep access to
  old data. No default would be safe to assume.
- #strong[Recompute after a transition.] A rule based on arrival order would let two honest replicas
  that received the same commits end in different states.

Profile BR follows the architecture of NextGraph #cite("NEXTGRAPH"): repositories, branches, encrypted
commits and relays that cannot decrypt. It is not wire compatible with it, and it differs in using random
identifiers and keys.

#counter(heading).update(0)
#set heading(numbering: "A.", supplement: [Annex])

= E2EE-NG wire binding <sec-annex-a>

This annex is normative for the core and for Profile BR. Its encodings are those of version 0 of
`sparq-e2ee-ng`; @sec-status lists the parts that the crate does not have yet. Golden vectors for the
implemented parts are in `crates/sparq-e2ee-ng/tests/vectors.rs`.

== Encoding

Structures use the core deterministic encoding of CBOR #cite("RFC8949"), section 4.2.1, restricted to
unsigned integers, byte strings, text strings, arrays and maps with integer keys. A decoder #must
reject duplicate or unordered keys, longer-than-necessary integers, indefinite lengths, trailing
octets and unknown non-negative keys. It #must ignore unknown negative keys.

== Suite and key schedule

The suite identifier is
`urn:jeswr:w3id:e2ee-ng:draft:2026-07#suite-v0-x25519-xchacha20poly1305-hkdf-sha256-ed25519`. It selects
XChaCha20-Poly1305 #cite("XCHACHA") with 24-octet nonces, HKDF with SHA-256 #cite("RFC5869"), Ed25519
#cite("RFC8032") and X25519 #cite("RFC7748"). The name is a placeholder until a suite has been reviewed.

Each derived key is `HKDF(salt, input key, info)` with 32 octets of output. The salt is the label
prefixed by `urn:jeswr:w3id:e2ee-ng:draft:2026-07` and one space. The `info` value is the concatenation of its parts, each
preceded by its length as two big-endian octets. Integers in `info` are eight big-endian octets.

#table(
  columns: 4,
  align: (left, left, left, left),
  table.header[Key][Label][Input key][Parts of `info`],
  [object key], [`object-key v0`], [`K_read`], [scope 1, scope 2, epoch, object identifier],
  [block key], [`block-key v0`], [object key], [block identifier, block position],
  [wrap key], [`recipient-wrap v0`], [X25519 shared secret],
    [recipient public key, ephemeral public key],
)

== Blocks and objects

```cddl
id = bstr .size 32
block = {
  1: 0,                  ; version
  2: id,                 ; block identifier, random
  3: id,                 ; object identifier, random
  4: uint,               ; position in the object
  5: uint,               ; number of blocks in the object
  6: tstr,               ; suite
  7: bstr .size 24,      ; nonce
  8: bstr,               ; ciphertext and tag
  9: uint                ; padding class in octets
}
associated-data = {      ; not transmitted
  1: 0, 2: tstr,         ; version, suite
  3: id, 4: id,          ; scope 1 and 2: repository and branch in Profile BR
  5: uint,               ; epoch
  6: id, 7: id,          ; object identifier, block identifier
  8: uint, 9: uint,      ; position, count
  10: 1 / 2 / 3,         ; kind: commit, operation, snapshot or resource
  11: uint               ; padding class
}
node = {                 ; plaintext of an inner block
  1: 0, 2: uint,         ; version, level (1 = children are leaves)
  3: [+ {1: id, 2: uint, 3: bstr .size 32}],
                         ; child: block identifier, position, digest
  4: uint                ; plaintext octets below this node
}
```

The padded plaintext is the plaintext length as four big-endian octets, the plaintext, and zero octets
up to the padding class. The classes are 256, 1024, 4096, 16384, 65536, 262144, 1048576 and 4194304
octets.

An object has at least two blocks: an inner root block at position 0 and one leaf. Leaves hold
consecutive parts of the plaintext and take positions from 1; inner blocks follow, level by level. A
child digest is the SHA-256 digest of the child's canonical block. The root digest is that digest for the root block.

== Wrapped secrets

```cddl
wrapped-secret = {
  1: 0,                  ; version
  2: bstr .size 32,      ; ephemeral X25519 public key
  3: bstr .size 24,      ; nonce
  4: bstr                ; ciphertext and tag
}
```

The associated data names the purpose. For capabilities it is
`urn:jeswr:w3id:e2ee-ng:draft:2026-07 capability-wrap v0`. An implementation #must reject an X25519 shared
secret of all zeros.

== Commits

```cddl
commit = {
  1: 0, 2: id, 3: id,    ; version, repository, branch
  4: uint,               ; epoch
  5: [* id],             ; parent commit identifiers, strictly ascending
  6: bstr .size 32,      ; author, Ed25519 public key
  7: uint,               ; logical clock
  8: tstr,               ; content token
  9: [* bstr .size 32],  ; root digests of operation objects
  ? 10: bstr .size 32,   ; root digest of a snapshot object
  11: bstr .size 64      ; author signature over fields 1 to 10
}
```

The commit identifier is the root digest of the sealed commit. Sealing is random, so one signed commit
can have several commit identifiers. Its #dfn[content digest] is unique: the SHA-256 digest of the
octets of `urn:jeswr:w3id:e2ee-ng:draft:2026-07 commit-content v0` followed by the signed octets.

A commit has at most 1024 parents. Its logical clock #must be 1 if it has no parents, and otherwise one
more than the largest clock of its parents. Clients replay commits in ascending order of clock, then
content digest.

The content token is `sparq-crdt-delta/1`, or
`urn:jeswr:w3id:e2ee-ng:draft:2026-07#epoch-transition-v0` for a transition commit. A transition commit
is authored with the administrator key. Its field 9 names exactly one object, whose plaintext is the
transition record below, and its field 4 is the new epoch. Field 10 is required when that record says `history-rekeyed`.

== Snapshots

```cddl
snapshot = {
  1: 0, 2: id, 3: id,    ; version, repository, branch
  4: uint,               ; epoch of the commit that names the snapshot
  5: bstr,               ; content digests of that commit's parents, ascending
  6: bstr,               ; covered commits, ascending by commit identifier
  7: bstr                ; SPARQL-CRDT snapshot
}
```

Fields 5 and 6 are concatenations without separators. An entry of field 6 has 72 octets: a commit identifier, its
content digest, and its clock as eight big-endian octets. The covered commits are all ancestors, in
the same epoch, of the commit that names the snapshot, so a client that starts from the snapshot can
check the parents and clocks of later commits. Field 6 is empty in the snapshot of a transition commit.

== Capabilities

A capability is a signed public grant with the secret fields 10, 11, 12 and 19 added. A decoder of a
public grant #must reject these fields.

```cddl
capability = {
  1: 0, 2: id, 3: id,    ; version, repository, primary branch
  4: uint, 5: id,        ; epoch, topic of the primary branch
  6: [+ authority],      ; in the order read, publish, admin
  7: {1: uint, 2: uint}, ; not before, not after, in Unix seconds
  8: [* tstr],           ; relay locators
  9: tstr,               ; suite
  ? 10: bstr .size 32,   ; read secret of the primary branch (secret)
  ? 11: bstr .size 32,   ; publisher private key (secret)
  ? 12: bstr .size 32,   ; administrator private key (secret)
  13: bstr .size 32,     ; random nonce
  ? 14: bstr .size 64,   ; administrator signature
  ? 15: bstr .size 32,   ; publisher public key
  ? 16: bstr .size 32,   ; parent capability identifier
  ? 17: uint,            ; last epoch in which the grant may be used
  ? 18: [+ {1: id, 2: id}],   ; further branches with their topics
  ? 19: [+ {1: id, 2: bstr .size 32}]
                         ; read secrets of the branches in field 18 (secret)
}
authority = "read" / "publish" / "admin"
```

The signature covers all public fields except field 14. The capability identifier is the SHA-256 digest
of the same octets. The following also #must hold:

- Field 10 is present exactly when `read` is granted, fields 11 and 15 exactly when `publish` is granted,
  and field 12 exactly when `admin` is granted. Fields 11 and 12 are never both present.
- Field 19 is present exactly when `read` is granted and field 18 is present. It then names exactly the
  branches of field 18. No two read secrets are equal.
- Fields 18 and 19 are ascending by branch identifier, the primary branch has the lowest identifier, and
  no two branches share a topic.
- Field 17 is not less than field 4.
- A delegated grant has field 16 and does not widen the branches, authorities, validity or last epoch of its
  parent. The capability delivered with it contains no secret that the grant does not cover.

A relay and the holder check the validity window against their clocks. Clients #mustnot use it to decide
which commits count.

== Epoch transitions

```cddl
transition = {
  1: 0, 2: id, 3: id,    ; version, repository, branch
  4: uint, 5: uint,      ; old epoch, new epoch (greater)
  6: id, 7: id,          ; old topic, new topic
  8: [* bstr .size 32],  ; publisher public keys of the new epoch
  9: "forward-only" / "history-rekeyed",
  10: bstr .size 64      ; administrator signature over fields 1 to 9
}
```

= Verifiable answers <sec-annex-b>

#emph[This annex is informative.]

Zero-knowledge proofs and secure multi-party computation address other questions than this document: whether an
answer is consistent with committed data, and how data owners can compute jointly without exchanging
their data. Both start from plaintext at its owner, so neither is a form of encrypted storage. A client could
prove an answer about its decrypted dataset with the method of #cite("ZKSPARQL"). No requirement here depends on
that. The sparq zero-knowledge and multi-party crates are research-grade and externally unaudited, and no
soundness claim is made, or may be made, until the external audit (`sq-qhy4`) is complete.

#set heading(numbering: none)

= References

#references((
  ("RFC2119", [Bradner, S. #emph[Key words for use in RFCs to Indicate Requirement Levels].
    RFC 2119, IETF, March 1997. https://www.rfc-editor.org/rfc/rfc2119.]),
  ("RFC4648", [Josefsson, S. #emph[The Base16, Base32, and Base64 Data Encodings]. RFC 4648,
    IETF, October 2006, section 5. https://www.rfc-editor.org/rfc/rfc4648.]),
  ("RFC5869", [Krawczyk, H.; Eronen, P. #emph[HMAC-based Extract-and-Expand Key Derivation Function
    (HKDF)]. RFC 5869, IETF, May 2010. https://www.rfc-editor.org/rfc/rfc5869.]),
  ("RFC7748", [Langley, A.; Hamburg, M.; Turner, S. #emph[Elliptic Curves for Security]. RFC 7748,
    IRTF, January 2016. https://www.rfc-editor.org/rfc/rfc7748.]),
  ("RFC8032", [Josefsson, S.; Liusvaara, I. #emph[Edwards-Curve Digital Signature Algorithm (EdDSA)].
    RFC 8032, IRTF, January 2017. https://www.rfc-editor.org/rfc/rfc8032.]),
  ("RFC8174", [Leiba, B. #emph[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words].
    RFC 8174, IETF, May 2017. https://www.rfc-editor.org/rfc/rfc8174.]),
  ("RFC8610", [Birkholz, H.; Vigano, C.; Bormann, C. #emph[Concise Data Definition Language (CDDL)].
    RFC 8610, IETF, June 2019. https://www.rfc-editor.org/rfc/rfc8610.]),
  ("RFC8742", [Bormann, C. #emph[Concise Binary Object Representation (CBOR) Sequences]. RFC 8742,
    IETF, February 2020. https://www.rfc-editor.org/rfc/rfc8742.]),
  ("RFC8949", [Bormann, C.; Hoffman, P. #emph[Concise Binary Object Representation (CBOR)]. RFC 8949,
    STD 94, IETF, December 2020. https://www.rfc-editor.org/rfc/rfc8949.]),
  ("RFC9110", [Fielding, R.; Nottingham, M.; Reschke, J. (eds.) #emph[HTTP Semantics]. RFC 9110, STD 97,
    IETF, June 2022. https://www.rfc-editor.org/rfc/rfc9110.]),
  ("XCHACHA", [Arciszewski, S. #emph[XChaCha: eXtended-nonce ChaCha and AEAD_XChaCha20_Poly1305].
    Internet-Draft draft-irtf-cfrg-xchacha-03, IRTF, 10 January 2020 (expired).
    https://datatracker.ietf.org/doc/html/draft-irtf-cfrg-xchacha-03.]),
  ("SOLID-PROTOCOL", [Capadisli, S.; Berners-Lee, T.; Kjernsmo, K. (eds.) #emph[Solid Protocol],
    version 0.11.0. Draft Community Group Report, 12 May 2024.
    https://solidproject.org/TR/2024/protocol-20240512.]),
  ("SPARQL11-QUERY", [Harris, S.; Seaborne, A. (eds.) #emph[SPARQL 1.1 Query Language]. W3C
    Recommendation, 21 March 2013. https://www.w3.org/TR/2013/REC-sparql11-query-20130321/.]),
  ("RDFC10", [Longley, D.; Kellogg, G.; Yamamoto, D. (eds.) #emph[RDF Dataset Canonicalization]. W3C
    Recommendation, 21 May 2024. https://www.w3.org/TR/2024/REC-rdf-canon-20240521/.]),
  ("SPARQL-CRDT", [Wright, J. #emph[SPARQL-CRDT: Conflict-Free Replicated RDF Datasets under SPARQL
    Update]. Unofficial Proposal Draft, the sparq project. `site/specs/sparql-crdt.typ`.]),
  ("ZKSPARQL", [Wright, J. #emph[zkSPARQL: Zero-Knowledge Query Proofs over SPARQL]. Unofficial
    Proposal Draft, the sparq project. `site/specs/zksparql.typ`.]),
  ("NEXTGRAPH", [NextGraph. #emph[Sync Protocol] and #emph[Encryption].
    https://docs.nextgraph.org/en/protocol/, https://docs.nextgraph.org/en/encryption/. Consulted
    July 2026.]),
  ("CGPR15", [Cash, D.; Grubbs, P.; Perry, J.; Ristenpart, T. #emph[Leakage-Abuse Attacks Against
    Searchable Encryption]. ACM CCS 2015. https://doi.org/10.1145/2810103.2813700.]),
  ("NKW15", [Naveed, M.; Kamara, S.; Wright, C. V. #emph[Inference Attacks on Property-Preserving
    Encrypted Databases]. ACM CCS 2015. https://doi.org/10.1145/2810103.2813651.]),
  ("GSBNR17", [Grubbs, P.; Sekniqi, K.; Bindschaedler, V.; Naveed, M.; Ristenpart, T.
    #emph[Leakage-Abuse Attacks against Order-Revealing Encryption]. IEEE S&P 2017.
    https://doi.org/10.1109/SP.2017.44.]),
))
