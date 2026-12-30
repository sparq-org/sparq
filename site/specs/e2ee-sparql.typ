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
#let broker = "sparq-e2ee-ng-broker"
#let client = "sparq-e2ee-sync"
#let queryd = "sparq-e2ee-queryd"

#spec-head()

#intro-section("abstract", "Abstract")[
  This document specifies how RDF can be stored and shared under end-to-end encryption and
  still be queried with SPARQL. Clients decrypt the data and evaluate SPARQL locally. Servers
  store and forward ciphertext. #strong[Profile CS] (mandatory) keeps encrypted resources on an
  ordinary HTTP or Solid server. #strong[Profile BR] (optional) lets several writers exchange
  encrypted SPARQL-CRDT deltas through a relay. A server can answer queries for others only if it is
  admitted as a reader. The document states what each party learns.
]

#sotd()

#intro-section("security-standing", "Security standing")[
  #strong[No external cryptographic review of this design or of its implementation exists.]
  Every security property below is a design intention. The review is an open gate of the sparq
  project (`sq-qhy4`), and production use should wait for it.

  No known practical construction evaluates general SPARQL on a server over end-to-end encrypted
  data without leakage. This document does not claim one: queries run where a reader has decrypted
  the data.
]

= Introduction <sec-introduction>

== Running example <sec-example>

Alice records blood pressure readings. One reading is this quad:

```nquads
<https://alice.example/log/42> <https://vocab.example/systolic> "131"^^<http://www.w3.org/2001/XMLSchema#integer> <https://alice.example/log> .
```

Alice stores the log on `pod.example` and shares it with her physician, Bob. Later both of them
write to it through the relay `relay.example`. When Bob retires, Alice removes him and admits
his successor, Carol. Each profile below shows what this means for the reading.

== Out of scope

This document does not define decryption by a storage host or relay, including inside trusted hardware;
searchable,
deterministic, order-revealing or homomorphic encryption, or sealed literals in readable graphs (see
@sec-rationale); or group key agreement.

= Conformance <sec-conformance>

The key words #strong[MUST], #strong[MUST NOT], #strong[SHOULD] and #strong[MAY] are to be
interpreted as described in #cite("RFC2119") and #cite("RFC8174") when, and only when, they appear
in all capitals. Requirements are the numbered boxes and Annex A. A box marked #emph[Proposal]
is not implemented in this repository, or only in part; other boxes name the crate that implements them.
These crates are libraries, so what such a box asks of an administrator or a user interface is left to
the application. These labels are the implementation status of this document.

#table(
  columns: 2,
  align: (left, left),
  table.header[Class][Must satisfy],
  [#dfn[CS client]], [`CORE`, `CS`, `SEC`, `PRIV` and `STMT` requirements],
  [#dfn[BR client]], [everything a CS client satisfies, `BR` and `ED` requirements, and Annex A],
  [#dfn[BR client on a pod]], [everything a BR client satisfies, and `POD` requirements],
  [#dfn[Relay]], [`RL` requirements],
  [#dfn[Query server]], [everything a client of its profile satisfies, and `QS` requirements],
)

The JSON files in
#link("https://github.com/sparq-org/sparq/tree/main/crates/sparq-e2ee-ng/tests/fixtures")[`crates/sparq-e2ee-ng/tests/fixtures`]
of the sparq repository are test cases for any implementation of Profile BR and Annex A. The `README.md` there
defines their format, how the expected outcomes follow from this document, and which clauses have no case.
If a case and this document disagree, this document prevails. Passing all cases is not a proof of
conformance and says nothing about secrecy.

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
- A #dfn[transition commit] is a commit by which the administrator starts a new epoch
  (@sec-admission). The #dfn[epoch root] of a commit is the transition commit with which the commit's
  epoch began: a transition commit is its own epoch root, any other commit has the epoch root of its
  parents, and any other commit without parents has none.
- A #dfn[topic] is the random identifier under which a relay routes one branch in one epoch.

= Cryptographic core <sec-core>

Both profiles seal plaintext with the blocks and objects of @sec-annex-a, which gives the exact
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
  A receiver #must verify the whole tree of an object against its root digest before it uses any
  plaintext of the object. A missing, additional, repeated or misplaced block #must cause
  rejection. The receiver #must rebuild the associated data from its own context, as @sec-annex-a
  requires.
]

#req("CORE-4", ng)[
  @sec-annex-a fixes the limits that decide whether a record is valid. A decoder #must also enforce
  limits of its own on sizes before it allocates memory. Data that exceeds a local limit #must be
  treated as not processed yet and reported. It #mustnot be treated as invalid, because other clients
  may accept it. A local limit #should not be lower than a fixed one, or the client falls behind the
  others.
]

#req("CORE-5", "proposal")[
  A client #must use TLS with authentication of the server for every connection to a storage host or
  relay.
]

#req("CORE-6", ng)[
  Every sealed block and every wrapped secret carries a commitment to its key. Before decrypting, a
  receiver #must derive the key commitment from its own key, as @sec-annex-a defines, and compare all of it
  in constant time with the one received. If they differ, the receiver #must reject the block or wrapped
  secret under that key, in the same way as when decryption fails.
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
  4: uint,                     ; sequence number of the key document
  5: tstr,                     ; suite
  6: [+ bstr .size 32],        ; writers, Ed25519 public keys, ascending
  7: [+ recipient],            ; ascending by key identifier
  ? 8: "forward-only" / "history-rekeyed",   ; absent only at epoch 0
  9: bstr .size 32,            ; owner, Ed25519 public key
  10: bstr .size 64            ; owner signature over fields 1 to 9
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
  octet, and the canonical encoding of fields 1 to 9. The writers #must include the owner key, so that
  the owner can seal a manifest for a new epoch.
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
  Within one epoch an owner #may only add recipients or writers. Every removal #must start a new epoch.
  Each new key document #must have a sequence number one higher than the document it replaces, also
  across epochs, and #must be stored as `CS-MAN-3` requires for the manifest.
]

#req("CS-KEY-4", "proposal")[
  A client #must remember the epoch, the sequence number and the digest of the signed octets of the
  last key document it accepted. It #must reject a key document with a lower epoch or sequence number,
  or with the same sequence number and a different digest, and #must report either case as a rollback
  or fork.
]

#req("CS-KEY-5", "proposal")[
  A writer #must fetch the key document before it stores anything, and #mustnot seal new content under an
  epoch when it knows of a later one.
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
  remember the sequence number of the last manifest it accepted and the digest of its signed octets. It
  #must reject a lower sequence number, and an equal one with a different digest, and #must report
  either case as a rollback or fork. It #mustnot compare root digests for this, since anyone with the
  read secret can seal the same signed manifest again.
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

#req("CS-QUERY-3", "proposal")[
  Evaluation #mustnot cause a network request that depends on decrypted data unless the user has allowed
  it. This covers `SERVICE`, `FROM` with an IRI outside the collection, and remote JSON-LD contexts.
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
Bob's device. The host sees three downloads.

#req("CS-LIST-1", "proposal")[
  A client #must take the set of resources from the manifest and #mustnot infer it from the
  container listing. It #should delete files that the current manifest does not name and that it
  wrote itself.
]

== Sharing and removal <sec-cs-share>

To share, the owner adds a recipient, who can then decrypt, and grants access, so that the recipient can
fetch. A person removed from access control alone can still decrypt any copy they obtain.

#req("CS-REVOKE-1", "proposal")[
  To remove a recipient or writer, the owner #must start a new epoch with a fresh read secret,
  wrap it to the remaining recipients only, seal a new manifest under it, and revoke access to the
  container. The owner #must store the key document before the manifest, and #must repeat these writes until
  all of them succeed. A client that finds a
  manifest and a key document of different epochs #must treat the collection as unavailable.
]

#req("CS-REVOKE-2", "proposal")[
  The key document #must state one history policy. With `forward-only`, earlier versions stay
  sealed under their old read secrets, which the manifest carries in field 6. The removed person can
  still open them, including current resources that nobody has rewritten since the removal. With
  `history-rekeyed`, the owner #must seal every listed resource again under the new secret, leave
  field 6 empty, and delete the old files.
]

#req("CS-REVOKE-3", "proposal")[
  An owner's client #must complete only an epoch that it started itself, which it recognises by the digest
  of the signed octets of the key document. It #must report any other unfinished epoch to the user, because
  it can mean that the owner key was stolen. If the user confirms that the device that started the epoch
  is lost, the client #must discard the unfinished epoch and start a further one with a higher epoch
  number from the last complete epoch, for the recipients and writers that the user confirms.
]

= Profile BR: encrypted commits through a relay <sec-br>

== Clients

#req("BR-1", client)[
  #strong[Placement.] A client #must evaluate SPARQL locally over the dataset it builds from
  verified commits. It #mustnot send a read secret, private key, query or result to a relay. It #must
  refuse a query or update that would send a part of itself or of the dataset to another endpoint, or
  fetch data from there. This covers `SERVICE` and `LOAD`, also with `SILENT`.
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

#req("BR-4", ng)[
  #strong[Check of a read secret.] The administrator signs a digest of the read secret of each branch, in
  every read grant and in every transition record (@sec-annex-a). A client #must check a received
  capability before it opens or seals anything with a secret from it: the signature in field 14 with the
  administrator key it expects, each read secret against its digest in field 20, and the other rules of
  @sec-annex-a for capabilities. The transition record of a new epoch is itself sealed under the new read
  secret. Once the client has opened it, and before it seals anything with that secret, the client #must also
  check the signature of the record with the same key and the secret against field 11. If a check fails, the
  client #mustnot use the secret or any other part of the capability.
]

Under a made-up secret the commits of the branch do not open, and whoever made it up can read what the
client seals with it.

There is no capability for part of a branch. To share a part of a dataset, a client creates another
branch.

#req("BR-5", ng)[
  #strong[Authority.] Reading, publishing and administration #must use separate keys, and one
  capability #mustnot hold both a publishing key and an administration key. Every commit #must be
  signed by its author. A client #must reject a commit whose signature fails or whose author key is
  not a publisher of the branch in the commit's epoch. The author of a transition commit
  (@sec-admission) is the administrator instead. The signed commit #must name each operation and
  snapshot object by its root digest.
]

#req("BR-6", ng)[
  #strong[Synchronisation.] A client #must hold a commit back until it holds all of the commit's parents
  and all blocks of its operation object, unless `ED-5` skips that object. A commit whose root block
  opens under none of the read secrets that the client holds is unread, not rejected: the client #must
  try again when it gets another read secret. If the root block opens and the commit object then fails a
  check of @sec-objects, the commit is invalid. A rejected or incomplete commit #mustnot change the
  dataset. A rejection #must apply to the rejected commit identifier only, because the same signed
  commit can be sealed again under another identifier. The amount of data that is fetched for one object
  or held back #must be bounded, since anyone who can publish can send large objects and incomplete
  commits. The client #should show rejected and unread commits to the user, since otherwise they look
  like missing data.
]

#req("BR-7", client)[
  #strong[Joining.] A client without earlier state #may start at a commit that names a snapshot, if that
  commit counts. It #should prefer one authored by the administrator, because the snapshot decides its
  whole initial state. If that commit is a transition commit, its parents and the checks that need them
  are not required. If not, the snapshot replaces the parents, and the client #must have the transition
  record of the epoch or, for epoch 0, what `BR-11` supplies. If a transition commit learnt later does
  not count the commit, `ED-8` applies. An administrator who admits a member #must supply either such a
  commit or capabilities for all earlier epochs, issued so that they pass `BR-12` now.
]

#req("BR-8", client)[
  #strong[Removal.] An administrator #must start a new epoch to remove a member. The new epoch has a
  fresh read secret, a fresh topic and a new publisher set, and new capabilities are wrapped to
  remaining members only. The signed transition record #must state one history policy:
  `forward-only`, where earlier epochs stay readable to former members, or `history-rekeyed`, where the
  transition commit names a snapshot sealed under the new epoch and old ciphertext is scheduled for
  deletion. There is no default.
]

#req("BR-9", client)[
  #strong[End of an epoch.] A client that holds an authentic capability or transition commit of a later
  epoch, or has been told by the relay that its topic is retired, #mustnot publish in the earlier epoch.
  A capability for an epoch whose transition commit does not count (`ED-7`) is not one of a later epoch.
  A client with the administrator key that holds a capability of a later epoch, but no transition commit
  that ends the earlier one, #may still publish commits that it has already made there.
]

The exception lets an administrator finish: its next transition commit names those commits as ancestors, so
others need them.

#req("BR-10", client)[
  #strong[Freshness label.] A client #must return with every query result the repository identifier,
  branch identifier, epoch and frontier it was computed at, and #must express the frontier as content
  digests (@sec-annex-a). It #mustnot describe the result as current in any wider sense.
]

#req("BR-11", client)[
  #strong[Publishers.] The publisher set of an epoch #mustnot change. To admit a publisher, an
  administrator #must start a new epoch, whose transition record lists the publishers. The administrator
  #must give every member the same publisher set, topics and read-secret digests for epoch 0, together with
  the administrator key, through a channel that the relay does not control.
]

#req("BR-12", "proposal")[
  #strong[Use of a capability.] The expected administrator key #must come from a source other than the
  capability, as `BR-11` requires. The client #must also check that the capability is for the expected
  repository, and that the epoch and topic for each branch are those of the transition record, if the
  epoch has one. When it accepts the capability, and again when it publishes, it #must check that the
  time is within field 7 and that the current epoch is not before field 4 or after field 17. A read
  secret that it has accepted keeps opening the commits of its own epoch after that. The read secrets in
  a capability are for the epoch in field 4 only. The client #mustnot use them in any other epoch, even
  if field 17 is absent or later. Fields 4 and 17 say when the grant may be used, not which epochs its
  secrets open.
]

== Relay <sec-relay>

A relay offers four operations on opaque data: store blocks, fetch blocks by identifier or by
digest, announce a commit on a topic, and subscribe to a topic from a cursor. It acts on three signed records:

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

This draft does not fix the encoding of these records. A relay may answer anyone who knows a topic, so a
topic identifier is shared only with members. @sec-pod describes how a Solid pod can take the place of a
relay.

#req("RL-1", broker)[
  A relay #must store and return the exact octets of each block, #must treat a repeated store of the
  same block as a success, and #must reject a different block under an existing identifier. It #must serve
  every stored block by its identifier and also by its digest (@sec-annex-a), so that a client can fetch an
  operation or snapshot object by the root digest that its commit names.
]

#req("RL-2", broker)[
  A relay #must accept an announcement only if it is signed by a publisher key that the topic's
  administrator admitted. The three records #mustnot contain a repository or branch identifier.
  Clients #mustnot send a relay in clear anything beyond these records, the connection and peer
  identifiers of the relay protocol, and the rows of the table in @sec-boundary that are marked as
  visible. Grants and the transition records of @sec-annex-a contain both identifiers and the digests of
  read secrets, so they stay in ciphertext.
]

#req("RL-3", broker)[
  When a relay processes an epoch advance, it #must stop accepting announcements on the old topic and
  #must tell its subscribers that the topic is retired and which commit is the transition commit. It
  #mustnot name the new topic to them, because a removed member may be among them.
]

#req("RL-4", broker)[
  A relay #mustnot offer a message that asks for a read secret, a private key or a query. It
  #mustnot claim that its answer to a synchronisation request is complete.
]

== A Solid pod in the place of a relay <sec-pod>

A pod stores files, lists them, and tells who may do so. It does not know topics, blocks or signatures.
So the clients do the work of a relay themselves, and the pod needs no change: it can be any server that
implements the Solid Protocol #cite("SOLID-PROTOCOL"). This section fixes which files there are, but not
the encoding of what is in them.

An #dfn[upload] is one file with any number of blocks, at most one announcement, or both.

#req("POD-1", client)[
  #strong[Files.] Each topic #must have a container of its own, whose name is the topic identifier in
  hexadecimal. In it are

  - `topic`, the admission record with which the administrator opened the topic;
  - the container `log/` with the uploads; and
  - `retired`, once the topic is retired, with the identifiers of the topic and of the transition commit.

  A client #mustnot put a repository or branch identifier, or anything else that is inside a ciphertext,
  into the name of a file or into a file in clear.
]

#req("POD-2", "proposal")[
  #strong[Access.] The administrator #must give access to the container of a topic to members of its epoch
  only. All of them may read everything in it. Publishers may also add files to `log/`, but #mustnot be
  able to change or delete one. Only the administrator may write anything else. The administrator
  #should keep others from listing the container that holds the containers of the topics, where they would
  see the topics of later epochs.
]

The rules of the pod replace the check of `RL-2`, which keeps strangers from filling the store. They are an
additional barrier and not a proof: the pod can ignore them, and a publisher can add any file.

#req("POD-3", client)[
  #strong[Reading.] A client #must read every upload that the pod lists, whatever its name, its date or its
  place in the list. It #must skip a file that is no upload, and an announcement whose signature fails or that
  is for another topic or epoch. It #mustnot take the place of a file as a sign that a publisher wrote it:
  `BR-5` applies to every commit. Since nobody rejects a second block under an existing identifier
  (`RL-1`), a client #must be able to get each of them, and #must identify a commit by its digest.
]

#req("POD-4", client)[
  #strong[Adding.] A client #must add an upload as a new file, and #mustnot change or delete one, except as in
  `POD-5`. If it does not learn whether the pod took an upload, it #should look for it before it sends it
  again. If files are missing that it has seen before, it #must publish again as if they had never been
  there.
]

#req("POD-5", client)[
  #strong[End of a topic.] To retire a topic, the administrator writes `retired`, which #mustnot name the
  new topic. A client #must look for this file whenever it synchronises, and #mustnot add uploads to a topic
  that has it (`BR-9`). The pod does not do what `RL-3` asks of a relay, so the administrator #should also
  withdraw the right to add files. Old ciphertext that is scheduled for deletion under `history-rekeyed`
  stays until the administrator deletes the uploads.
]

#req("POD-6", client)[
  #strong[News.] A client #may use the notifications of the pod to learn when to synchronise. It
  #mustnot rely on hearing of every change, and #must look at the list again after it has begun to
  listen. It #must send the login of its user only to the server on which the topics are.
]

The members of an epoch see each other's uploads, with their times, sizes and signatures of publishers. Under
a relay they learn the same from the announcements and the blocks.

= A reader that answers queries for others <sec-query-server>

Some programs cannot hold the data or the keys: a web page that shows one number, a device with little
memory, a service that only speaks the SPARQL Protocol. A server can answer their queries if it can read
the data. It is then a reader like Bob, and not a server that sees only ciphertext. NextGraph
#cite("NEXTGRAPH") does the same when it lets a server run the part of the client that decrypts.

End-to-end encryption then ends at this server. It still protects the data from the storage host or relay
and from the network, as long as the query server is run by somebody else.

#req("QS-1", queryd)[
  A query server of Profile BR #must refuse a capability with which it could publish or administer the
  branch.
]

#req("QS-2", "proposal")[
  Before an administrator or owner admits a query server, the client #must show this text, or one that
  discloses no less: "Whoever runs this server can read everything that it is given access to, every query
  and every answer, and can see who asks and when. Encryption does not protect the data from them. Ending
  the access of the server does not take back what it has read." The other members #should be told, because
  nothing in the data shows them who can read it.
]

#req("QS-3", queryd)[
  A query server #must answer only callers that present a credential for it, unless its operator chose to
  let everyone who can connect read the data. It #must refuse requests that would change the data.
]

#req("QS-4", queryd)[
  A query server of Profile BR #must stop answering when it learns that an epoch began to which it has no
  access, and #must give no answers before it has synchronised for the first time after it started. An
  answer #must name the epoch. It #should name the frontier, the time of the last complete
  synchronisation, and how many commits are known to be missing or were skipped.
]

#req("QS-5", "proposal")[
  In Profile CS a query server #must be a recipient, and #mustnot be the owner or an admitted writer. It
  #must stop answering when the epoch in the key document is one that it cannot open. An answer #must name
  the epoch, and #should name the sequence number of the manifest.
]

A caller has to believe the answers. The server can leave out, invent or delay data, and the caller has no
signatures to check it with. A caller that needs to rely on an answer has to become a reader and query a
replica of its own.

To limit what the server can read, put what it is meant to answer from into a collection or branch of
its own, and admit it only there. To end its access, begin an epoch without it.

Bob's practice wants a web page that shows the readings as a chart. Alice can run a query server herself, or
admit one that the practice runs. In the second case the practice can read the whole log, not only the chart.

= Encrypted SPARQL-CRDT deltas <sec-delta>

SPARQL-CRDT #cite("SPARQL-CRDT") defines the merge of replicated datasets and leaves authentication and
confidentiality to its deployment. This section supplies both for one branch, whose content is one
SPARQL-CRDT dataset. The encryption layer moves exact octets and never looks inside the algebra.

== Boundary <sec-boundary>

#req("ED-1", ng)[
  The plaintext of an operation object (kind 2) #must be the exact canonical octets of one
  `sparq-crdt-delta/1` envelope. A client #mustnot re-encode, reorder or normalise them, and #must
  pass the decrypted octets unchanged to the SPARQL-CRDT validation. It #mustnot use another merge rule.
]

#req("ED-2", ng)[
  Field 8 of a commit that is not a transition commit #must be `sparq-crdt-delta/1`. The commit #must name
  one operation object, or none if it only merges its parents, publishes a snapshot or is the first commit
  of the branch. A client can check this number before it fetches an operation object, and the size of the
  object while it fetches it (`ED-5`). The `dataset` of every envelope and snapshot #must be the IRI formed from
  `urn:jeswr:w3id:e2ee-ng:draft:2026-07:dataset:`, the unpadded base64url form of the repository
  identifier, a colon, and the unpadded base64url form of the branch identifier. This IRI #mustnot appear
  in clear in a message to a relay.
]

#req("ED-3", ng)[
  The epoch of the branch and the membership epoch of SPARQL-CRDT are one counter. The `epoch` of an
  envelope or snapshot #must equal the epoch of the commit that names it. For the epoch check of
  `CRDT-WIRE-4`, the current membership epoch #must be the epoch of the commit being replayed.
]

This table shows what protects each part of Alice's delta:

#table(
  columns: 3,
  align: (left, left, left),
  table.header[Element][Protected by][Visible to the relay],
  [quads, dots, causal context, origin, sequence, `dataset`, `epoch` in the envelope],
    [encryption; author signature through the root digest], [no],
  [repository and branch identifiers], [associated data], [no],
  [parents, clock, content token], [encryption and author signature], [no],
  [author], [encryption and author signature], [yes, as the publisher key of the announcement],
  [kind of object], [associated data], [partly: announcements name the root blocks of commits, and epoch
    advances name transition commits],
  [epoch], [associated data], [yes, in announcements],
  [object and block identifiers, block position and count, padding class, suite, nonce, key commitment],
    [associated data; nonce by use], [yes],
  [topic, commit identifier, publisher key and signature, cursor], [publisher signature, except
    the cursor], [yes],
)

== Replay and admission <sec-admission>

#req("ED-4", ng)[
  The dataset #must be a function of the set of valid commits received. Duplicates, delivery order and
  replays #mustnot change it. Valid commits with the same content digest (@sec-annex-a) are one commit,
  and the same envelope named by two commits is one envelope.
]

#req("ED-5", ng)[
  A client #must skip an envelope that `CRDT-WIRE-4` or `CRDT-UPD-RETRY-1` requires to be rejected, that
  breaks `ED-2` or `ED-3`, or that exceeds a limit of @sec-annex-a. If it has no room for a valid
  envelope, `CORE-4` applies: it #must stop the replay there and report it, and #mustnot skip the
  envelope.

  The client #must skip an operation object that fails a check of @sec-objects. It #must make the checks
  of a block, and of the links in it, as soon as it holds the block with the right digest, and #must skip the object at the
  first failure, without waiting for other blocks. Only the exact number of blocks and the sums in field 4
  of the nodes are checked when it holds all blocks. Three limits are checked at once: the links seen so far
  #mustnot name more blocks than the root declares, no node may declare more octets than the limit for
  the object, and the padding classes of the root and of the blocks that were found by these links #mustnot
  add up to more than the limit for the object.

  The right read secret for these checks is the one whose digest is in the transition record
  of the commit's epoch root or, if the commit has no epoch root, in the grants for epoch 0. A commit that
  opens under another secret is invalid, for that commit identifier only (`BR-6`).

  Skipping happens at the
  commit's place in the replay order. It does not affect which commits count, and the client #must report
  it. A commit that names no operation object, for whatever reason, counts like any other and changes
  nothing.
]

Anyone who can read a commit can seal its signed record again under another secret. The copy has its own
commit identifier and does not replace the original. It is a copy under the wrong secret, not a commit with
an unreadable operation object.

A snapshot object that matches its root digest but fails a check of @sec-objects does not affect whether its
commit counts, but no client can start from it. An object of which a block is missing or does not match its
digest has not been received yet (`BR-6`). A transition record is never skipped: if its object fails a check,
its commit is invalid (@sec-annex-a).

A new epoch begins with a transition commit. The administrator signs it. It carries the
transition record, belongs to the new epoch and is sealed under the new read secret. Its parents belong
to the old epoch and mark the point at which that epoch is closed.

#req("ED-6", ng)[
  All parents of a commit #must have the same epoch root, or all have none, and a commit that is not a
  transition commit #must belong to the epoch of its parents. Only commits of epoch 0, and a transition out
  of an empty epoch 0, #may have no parents. Once a client holds a transition commit that counts,
  every commit with the same epoch root as the parents of that transition commit counts if and only if it
  is an ancestor of it. If the transition commit has no parents, this applies to every commit without an
  epoch root.
]

#req("ED-7", ng)[
  Two valid transition commits compete exactly if their parents have the same epoch root, or if neither
  has a parent with an epoch root. Of competing transition commits, the one with the smallest content
  digest counts; the others and all their descendants do not. A client #must decide this for the oldest
  epoch first, and then only among transition commits that still count. It #must report the competition.
  The administrator #must then give every remaining member a capability for the epoch of the counted
  transition and for each later epoch.
]

A member who holds only the read secret of the other transition cannot open the counted one or anything after
it. The administrator should also start another epoch, because the other transition may have been meant to
remove someone.

#req("ED-8", ng)[
  When commits that a client has counted no longer count, the client #must compute the dataset again from
  those that do. If it has deleted data that it needs for this, it #must rebuild the branch from a
  snapshot or the full history, and report that. A client that deletes earlier epochs, or starts from a
  snapshot, #must therefore keep the list of transition commits in field 8 of the snapshot record
  (@sec-annex-a). It #must compare a transition commit that arrives later with the entry for the epoch that
  this one closes. If the entry has another topic, or there is none, the two do not compete.
]

This replaces the replica's state, unlike the epoch change of SPARQL-CRDT.

#req("ED-9", client)[
  A writer #must publish its effects again in the current epoch if its own envelope no longer counts
  because of `ED-6` or `ED-7`, or was not published before its epoch ended. It uses a new envelope with
  the current epoch, the next unused sequence number, and the same `basis`, `adds` and `removes`, including
  the #emph[same dots]. If the cause is `ED-7`, or the envelope had already counted at this client,
  the client #must first ask the user to confirm, because the administrator key may have been stolen. A writer that is not a publisher of the
  current epoch cannot do this, and its client #must say so. A new epoch #mustnot change the dot of an
  existing quad or reuse a dot for another quad. If the replica identifier of the old envelope is in use by
  another store (`ED-13`), or one of its dots is live for a quad that the envelope did not add with it,
  its dots can already stand for other quads. The writer #must then use its new
  replica identifier and a fresh dot for each entry of `adds`.

  A writer can make an edit again more than once, and an earlier envelope, or a dot that was not live,
  can count again when another transition wins. Therefore `removes` #must always name the dots that any
  earlier envelope of the same edit removed, and every dot that has stood for the same addition of the
  same quad. From these the writer #must omit a dot of its own replica identifiers that is live for
  another quad, and one that is live for no quad if the replica identifier is in such use. It #must put
  every dot it names in `basis`. It #must keep dots of other replica identifiers unchanged.
  It #must omit entries of `removes` that have no dots left. If the edit is empty, it #mustnot publish
  an envelope or list the edit as lost again. A writer #mustnot report an edit as made again if its
  own dataset skips the new envelope.
]

If Bob adds a reading while Alice removes him, the reading does not count unless the transition commit
descends from it, even for members who had already shown it. A reading of Alice's own that missed the
transition is published again, after she confirms if `ED-9` requires it, with the same dot, so no replica
sees a second addition.

== Snapshots

#req("ED-10", client)[
  The plaintext of a snapshot object (kind 3) #must be the snapshot record of @sec-annex-a. Its field 7
  #must be the exact octets of a SPARQL-CRDT snapshot of the join of all envelopes, except those skipped
  by `ED-5`, of the commits that count at the parents of the commit naming it, with all dots and the
  complete causal context. The object #must be sealed under that commit's epoch.

  A client that did not start at a transition commit, and did not make it, #should compare its snapshot
  record, once the transition commit counts, with the record that its own history gives. It #must report
  a difference in any field, and a snapshot object that no client can start from. Neither changes which
  commits count, or the client's own dataset. A client that started at a transition commit #should let its
  user compare the identifier of that commit with those that another member's client has compared.
]

A client that starts from a snapshot takes over all that it says, and has nothing to compare it with. It
cannot check the writers' keys either, as they come from the administrator, too. So it takes a member who
has the history, and whom the new member trusts, to say that the comparison for exactly this commit found no
difference. They have to talk over a channel that neither the administrator nor the relay controls, as for
`SEC-1`.

A client that itself started from a snapshot, or that deleted earlier commits, can only compare what changed
since. If it reports a difference, the snapshot that it started from can be the false one. If a member has
given one identity to two envelopes, such a client can also report a difference for which the administrator
is not to blame.

== Deleting history

#req("ED-14", client)[
  A client #mustnot delete a commit of an epoch as long as it knows no transition commit that counts and
  closes this epoch. It #may delete the commits of the epochs before a transition commit that counts, if it
  made the snapshot object that this commit names, or compared it (`ED-10`) and found no difference, and if
  it knows of no transition commit that it could not judge yet. It #must first store that snapshot
  object. It #must keep the transition commits, its own envelopes, and which of these count.
]

Until its epoch is closed, every commit can become the parent of another one, and none is certain to count,
however many members have it. After it, the client has what a member has who joins at that transition
commit. The client also knows that the snapshot is right, which the new member does not. If a competing
transition commit wins later, `ED-8` applies: the client starts from the snapshot of that one or of one
after it, and cannot compare it.

== Padding and batching

Padding hides the exact size of one delta, not the number of blocks or the time.

#req("ED-11", "proposal")[
  A client #should offer to delay local updates and combine them into one envelope. It #must state the
  default delay in its disclosure statement. It #mustnot claim that padding or batching hides activity.
]

== Replica identifiers <sec-replica-id>

A replica identifier is a stable pseudonym, in practice of one device. Every envelope carries, in its
causal context, the identifiers of all replicas whose additions its author has seen, each with a
counter. The relay does not see them. Everyone who can read the branch does.

#req("ED-12", "proposal")[
  The disclosure statement of a BR client #must contain this text, or one that discloses no less:
  "Everyone who can read a branch, including a member who joins later, can see a persistent
  pseudonym for every replica (in practice, every device) that has written to it, and can work out
  which writes came from the same replica, their causal order and how much each replica wrote,
  including from before that member joined. Query results and exports that contain Skolem IRIs carry the
  pseudonym of the replica that created each such node to whoever receives them, whether or not they can
  read the branch."
]

This holds for Carol even under `history-rekeyed`, because the snapshot must keep the dots and the causal
context. A Skolem IRI also contains the dataset IRI, and so the repository and branch identifiers, and the
sequence number of the envelope. Looking one up on the web sends all of them to a server.

#req("ED-13", client)[
  Replica identifiers and dots #mustnot be derived from a read secret, a publisher key or an
  administrator key. A client that replaces its replica identifier #must draw the new one at random, #must
  start a new counter lineage with it, #mustnot make a new update under the old one, and #mustnot describe
  the change as anonymity. It can still publish what it has made under the old one, including the envelopes
  of `ED-9`. A client that learns of an envelope or dot under its own replica identifier that it did not
  make #must replace the identifier before it makes another envelope, and #mustnot make any under the old
  one, those of `ED-9` included: its state was copied, or restored from an old copy.
]

= Security considerations <sec-security>

== Assumptions

The design relies on the suite's primitives, on correct random numbers, on uncompromised client
devices, and on authentic owner, administrator and recipient keys.

== What each party learns <sec-leakage>

#table(
  columns: 3,
  align: (left, left, left),
  table.header[Observer][Profile CS][Profile BR],
  [Storage host or relay],
    [Collection identifier, epoch and history policy; owner and writer keys; hashes of recipient keys;
     number of files, blocks per file and last-block size class; manifest size, which grows with the
     number of resources; times of storing and deleting, and so which new file replaces which old one; who
     fetches and stores; with selective fetching, which files each query touched],
    [Topics and epochs; who publishes and subscribes, and how far each subscriber has read; a member's
     connected devices; time and order of commits, and the number of objects, blocks and size classes of
     each; blocks fetched; publisher and administrator public keys; that two topics are consecutive epochs
     of one branch, and whether old ciphertext is to be deleted],
  [Solid pod in the place of a relay (@sec-pod), its owner, and whoever runs the server],
    [As above, with the WebID of everyone who has access, and the access rules],
    [What a relay sees, and also: the WebID of every member, with the publisher key and all requests that
     belong to it; the access rules, and so who may read and who may publish, whether or not they ever do;
     which member reads which upload, and when; who listens for changes. The names of topics are in the
     addresses of all requests, and so in the logs of the server],
  [Observer of the network, with TLS],
    [Endpoints, times and traffic volume], [As CS],
  [Authorised reader],
    [All current resources; under `forward-only`, all earlier versions still stored],
    [The whole branch in the epochs they hold; authors; replica pseudonyms and counters],
  [Query server that was admitted as a reader (@sec-query-server), and whoever runs it],
    [As an authorised reader; and all queries and answers, who asks, and when], [As CS],
  [Future joiner],
    [As an authorised reader, including resources written before joining],
    [The state at the snapshot or, with old capabilities, all history; pseudonyms and counters of
     all replicas since the branch began],
  [Removed member],
    [Everything they saw; under `forward-only`, resources not rewritten since the removal; every file of
     their epochs that they can still obtain],
    [Everything they saw; old-epoch ciphertext if they can obtain it],
  [Host or relay together with a removed member],
    [Old files that the host kept, under either policy; new content of clients from which the host
     withholds the new key document],
    [Old ciphertext that the relay kept, under either policy; new content of clients from which the relay
     withholds the end of the epoch],
  [Host or relay together with a reader],
    [All content the reader has, linked to accounts, connections and times],
    [The same, with authors and replica pseudonyms],
)

== What a storage host or relay can still do

Encryption and signatures do not make a server honest. A host or relay can delete or withhold data
and can serve an old state. All that is said here about a relay also holds for a pod in its place. A client detects an older state than one it has already accepted
(`CS-KEY-4`, `CS-MAN-2`). A new client has nothing to compare with. A server can also show different
clients different valid histories, which one client alone cannot detect.

#req("SEC-1", "proposal")[
  A client #should let its user compare the digest of the signed octets of the accepted manifest, or the
  frontier as content digests, with that of another client through a channel that the server does not
  control.
]

== Readers, writers and administrators

An admitted writer is trusted. In Profile CS it can change any resource, and the manifest shows only who
wrote last. In Profile BR it can add false data, remove any data, suppress data that another replica has
not written yet by naming its future dots, and mint dots or sequence numbers that belong to another
replica, which can stop replicas from converging. The author signature identifies the key that did it.
SPARQL-CRDT assumes honest replicas, and encryption does not remove that assumption.

The signed digests of `BR-4` show that the administrator chose a read secret for this branch and epoch.
Whoever delivers a capability, and any other member, cannot replace the secret with one of their own. The
digests do not show who else knows the secret or that it is random, and they give no protection against a
stolen administrator key, whose holder can sign the digest of any secret. Someone who holds a digest can test
a guess, which is useless against a random 256-bit secret (`CORE-2`).

== Key commitments

Common authenticated ciphers, including XChaCha20-Poly1305, do not by themselves stop someone from making
one ciphertext that opens under two keys, and there are practical attacks that use this #cite("ADGKLS22").
This specification uses the general remedy from the same work: the encryption key and a commitment are
derived from one input key by two separate functions, and the commitment is sent with the ciphertext.

By `CORE-6`, a sealed block or wrapped secret opens under one key only, and so has one plaintext. Even its
author cannot make a block that shows different content to the holders of different read secrets. This
rests on the collision resistance of SHA-256. A key commitment does not show who sealed a block or who chose
the key; signatures do that. It also does not stop anyone who can read a commit from sealing its record
again as a new block under another secret, which is why `ED-5` names the right one.

A storage host or relay sees the key commitment of every block. To anyone without the key it looks random.
It depends on the block identifier, so it does not show which blocks share a read secret. Two different
blocks with the same object identifier, block identifier and position do show whether they have the same key,
but identifiers are random (`CORE-2`).

== Compromise of a key <sec-compromise>

#table(
  columns: 3,
  align: (left, left, left),
  table.header[Compromised key][Consequence][Response],
  [Read secret], [All content of that collection or branch in that epoch, past and future, can be read
    by anyone who obtains the ciphertext; in Profile CS also the former secrets in the manifest],
    [new epoch],
  [Recipient private key], [Everything ever wrapped to it: the read secrets, and so the content of those
    epochs, and in Profile BR also any publisher or administrator key in a capability. Wrapping has no
    forward secrecy], [replace the key, start a new epoch, and respond as for each key that was wrapped],
  [Writer or publisher key], [An attacker who also has a read secret can write as that writer; without
    one, a publisher key only allows junk announcements], [new epoch without that key],
  [Owner key (CS)], [With write access to the container, the attacker can admit recipients and writers and
    start new epochs with a read secret of its choice, and it reads what is sealed after that. If an
    owner's client completed such an epoch, the manifest would give the attacker all former read secrets;
    `CS-REVOKE-3` forbids this],
    [new collection with a new key, distributed as in `CS-KEY-2`],
  [Administrator key (BR)], [Total for the branch from an epoch of the attacker's choice on. By `ED-7` the
    attacker can replace the transition out of that epoch, trying variants until its digest is the
    smallest, discard all later history, and choose the next read secret and publishers. It then reads
    everything written after that, including discarded content that writers publish again under
    `ED-9`. Other existing ciphertext stays sealed],
    [new repository with a new key, started from a state that members agree on],
  [Client device], [All of the above for the keys and plaintext on it], [all of the above],
)

= Privacy considerations and disclosure statement <sec-privacy>

A recipient key identifier is a hash of a public key. A host that can find a person's public key, for
example in a WebID profile document, can test whether that person is a recipient. A relay links a
member's topics through the connection, account, administrator key and publisher key.

#req("PRIV-1", "proposal")[
  A client #should use a separate recipient key for each device. It #may use a separate recipient key
  for each collection, which prevents the test above, and separate publisher and administrator keys for
  each branch. Capabilities #should travel outside the relay, even when they are wrapped.
]

== Disclosure statement <sec-statement>

#req("STMT-1", "proposal")[
  An implementation #must publish, for each profile it implements, a statement that contains:

  - the profile, suite, and fetching mode or batching delay used by default;
  - the content of the matching column of the table in @sec-leakage, for every observer, in language
    a user can follow;
  - the available history policies, and these facts: a removed member keeps the plaintext, ciphertext and
    keys it holds; a new epoch protects only content from members who know of it; and a read secret that
    leaks later opens all recorded ciphertext of its epoch;
  - for Profile BR, the text of `ED-12`, and that a relay learns more than a storage host does under
    Profile CS;
  - if it can admit a query server, the text of `QS-2`; and
  - the fact that no external cryptographic review exists, for as long as that is so.

  It #mustnot claim proven security, forward secrecy or recovery from compromise.
]

The statement for sparq is at #link("https://sparq.jeswr.org/surface/encrypted-sync/#disclosure").

= Rationale <sec-rationale>

#emph[This section is informative.]

- #strong[Local evaluation.] Leakage-abuse attacks recover queries or plaintext from searchable,
  property-preserving and order-revealing encryption in realistic settings #cite("CGPR15")
  #cite("NKW15") #cite("GSBNR17"). RDF makes them easier, because vocabularies are public and small.
  Homomorphic evaluation has to touch the whole dataset and is impractical for joins.
- #strong[No sealed literals in readable graphs.] Sealing only literal values would let a server match
  structure. This is left out because the part that is ready to specify does not survive updates or a
  change of epoch, and readers could not check that results are complete and current. Sealed literals are
  also random terms, so two replicas that add the same value would add two different quads.
- #strong[A server that answers queries is a reader.] The other known ways have the costs above, or ask for
  trust in the maker of special hardware. That a server can read the data is simple to understand and to
  consent to, and all of SPARQL works (@sec-query-server).
- #strong[No new replica identifier for each epoch.] It would hide little, because the old identifiers stay in
  every causal context and commits still name their authors.
- #strong[Random identifiers and keys.] Content-derived keys would allow deduplication but show the
  server which blocks are equal.
- #strong[Relation to NextGraph.] Profile BR follows the architecture of NextGraph #cite("NEXTGRAPH") but
  is not wire compatible with it.

#counter(heading).update(0)
#set heading(numbering: "A.", supplement: [Annex])

= E2EE-NG wire binding <sec-annex-a>

This annex is normative for the core and for Profile BR. Its encodings are those of version 0 of
`sparq-e2ee-ng`, whose golden vectors are in `crates/sparq-e2ee-ng/tests/vectors.rs`. The crate implements
the annex; the limits on an envelope need its feature `crdt`.

== Encoding

Structures use the core deterministic encoding of CBOR #cite("RFC8949"), section 4.2.1, restricted to
unsigned integers, byte strings, text strings, arrays and maps with integer keys. Keys are ordered by the
length of their encoding and then by its octets (section 4.2.3), which is the same order for all keys
defined here. A decoder #must reject duplicate or unordered keys, longer-than-necessary integers,
indefinite lengths, trailing octets and unknown non-negative keys. It #must ignore unknown negative
keys, and digests and signatures do not cover them. The same rules hold inside ignored values, except that
any integer key and negative integers are allowed there, and text strings #mustnot be checked for valid
UTF-8.

== Fixed limits

A commit or transition record is invalid if it is longer than 262144 octets, names more than 1024
parents, 1 operation object or 4096 publishers, has more than 64 entries in one map, including
ignored ones, more than 4096 elements in one array, including ignored ones, or an item more than 16 levels
inside an ignored value. The limits on maps, arrays and levels also hold for blocks and nodes, and an ignored
string in a node has at most 262144 octets.

An envelope is skipped (`ED-5`) if it is longer than 1048576 octets, has more than 65536 entries in
`adds` or in `removes`, more than 1024 dots in one entry of `removes`, a quad longer than 16384 octets,
a replica identifier that is empty or longer than 64 octets, or a `basis` with more than 4096 entries in
`clock` or 65536 dots in `cloud`. A commit object or operation
object has at most 512 blocks, whose padding classes add up to at most 8388608 octets. One that exceeds
either limit has the same consequence as one that is too long, and a sender #mustnot make one. Snapshot
objects have local limits only (`CORE-4`).

== Suite and key schedule

The suite identifier is
`urn:jeswr:w3id:e2ee-ng:draft:2026-07#suite-v0-x25519-xchacha20poly1305-hkdf-sha256-ed25519`. It selects
XChaCha20-Poly1305 #cite("XCHACHA") with 24-octet nonces, HKDF with SHA-256 #cite("RFC5869"), Ed25519
#cite("RFC8032") and X25519 #cite("RFC7748"). The name is a placeholder until a suite has been reviewed.

A signature (R, S) by public key A is valid exactly if S is less than the group order, R and A decode to
points that are not of small order, and the encoding of [S]B - [k]A equals the octets of R, where k is the
hash of RFC 8032 reduced modulo the group order. The equation multiplied by the cofactor #mustnot be used. For
example, this signature of the ASCII string `E2EE-SPARQL` #must be rejected, although it satisfies the
equation:

```text
A  ca93ac1705187071d67b83c7ff0efe8108e8ec4530575d7726879333dbdabe7c
R  0100000000000000000000000000000000000000000000000000000000000000
S  f01fb8fcbb5f4c03492d85a9e6d530f9a35a3aa59f0d1ab62b66b5398e3cd403
```

Each derived key is `HKDF(salt, input key, info)` with 32 octets of output. The salt is the label
prefixed by `urn:jeswr:w3id:e2ee-ng:draft:2026-07` and one space. The `info` value is the concatenation of its parts, each
preceded by its length as two big-endian octets. Integers in `info` are eight big-endian octets.

#table(
  columns: 4,
  align: (left, left, left, left),
  table.header[Output][Label][Input key][Parts of `info`],
  [object key], [`object-key v0`], [`K_read`], [scope 1, scope 2, epoch, object identifier],
  [block key], [`block-key v0`], [object key], [block identifier, block position],
  [block key commitment], [`block-key-commitment v0`], [object key], [block identifier, block position],
  [wrap key], [`recipient-wrap v0`], [X25519 shared secret],
    [recipient public key, ephemeral public key],
  [wrap key commitment], [`recipient-wrap-commitment v0`], [X25519 shared secret],
    [recipient public key, ephemeral public key],
  [read-secret digest], [`read-secret-digest v0`], [`K_read`], [repository, branch, epoch],
)

The commitments and the read-secret digest are not keys. A key commitment has the input key and the `info`
of the key it commits to, under another label. As the object key depends on the read secret, the scopes, the
epoch and the object, so does the commitment of a block. Grants and transition records carry the read-secret
digest to name a read secret.

== Blocks and objects <sec-objects>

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
  9: uint,               ; padding class in octets
  10: bstr .size 32      ; block key commitment
}
associated-data = {      ; not transmitted
  1: 0, 2: tstr,         ; version, suite
  3: id, 4: id,          ; scope 1 and 2: repository and branch in Profile BR
  5: uint,               ; epoch
  6: id, 7: id,          ; object identifier, block identifier
  8: uint, 9: uint,      ; position, count
  10: 1 / 2 / 3,         ; kind: commit, operation, snapshot or resource
  11: uint,              ; padding class
  12: bstr .size 32      ; block key commitment, field 10 of the block
}
node = {                 ; plaintext of an inner block
  1: 0, 2: uint,         ; version, level (1 = children are leaves)
  3: [+ {1: id, 2: uint, 3: bstr .size 32}],
                         ; child: block identifier, position, digest
  4: uint                ; plaintext octets below this node
}
```

A receiver takes fields 3, 4, 5 and 10 of the associated data from its own context, because the block
does not carry scopes, epoch or kind. It compares the key commitment before it decrypts (`CORE-6`).

The padded plaintext is the plaintext length as four big-endian octets, the plaintext, and filler up to the
padding class: 256, 1024, 4096, 16384, 65536, 262144, 1048576 or 4194304 octets. A child digest is the
SHA-256 digest of the child's canonical block. The root digest is that digest for the root block.

Octets count as a `block` only if they satisfy the CDDL above, the rules of encoding and the fixed limits on
maps, arrays and levels, name the suite of this annex, and contain no string longer than 4194320 octets. Any
other octets match no digest, so that block has not been received (`BR-6`). A sender #mustnot put negative
keys into a block. A receiver ignores them, but a relay may refuse the block.

An object is a tree of blocks. The root is an inner block, and the leaves, taken in the order in which
the nodes list them, hold consecutive parts of the plaintext. A receiver #must check that

- every block opens: its key commitment (`CORE-6`) and tag match, its decrypted length equals its field 9 and
  is one of the classes, and the plaintext length fits in it;
- the root has position 0 and declares at least two blocks;
- every other block has the object identifier and the number of blocks of the root, and the identifier,
  position and digest that its parent names;
- no identifier or position occurs twice, every position is below the number of blocks, and the tree has
  exactly that number of blocks;
- every inner block holds a `node` with at least one child, within the fixed limits;
- the level of the root is at least 1, and that of any other node is one below its parent's;
- field 4 of every node is the number of plaintext octets below it; and
- the root of a commit object or operation object has a level of at most 64, and the object is within the
  fixed limits for its length, its number of blocks and the sum of their padding classes.

A receiver #must accept every other object, apart from local limits (`CORE-4`). The sender #must choose the
smallest class that is large enough, fill with zero octets, and give positions from 1 to the leaves and then
to the inner blocks level by level. These are rules for the sender only.

== Wrapped secrets

```cddl
wrapped-secret = {
  1: 0,                  ; version
  2: bstr .size 32,      ; ephemeral X25519 public key
  3: bstr .size 24,      ; nonce
  4: bstr,               ; ciphertext and tag
  5: bstr .size 32       ; wrap key commitment
}
```

The associated data names the purpose and does not contain the key commitment, which is compared before
decryption (`CORE-6`). For capabilities it is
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
  9: [? bstr .size 32],  ; root digest of the operation object, if any
  ? 10: bstr .size 32,   ; root digest of a snapshot object
  11: bstr .size 64      ; author signature over fields 1 to 10
}
```

The commit identifier is the root digest of the sealed commit. Sealing is random, so one signed commit
can have several commit identifiers. Its #dfn[content digest] is unique: the SHA-256 digest of the
octets of `urn:jeswr:w3id:e2ee-ng:draft:2026-07 commit-content v0` followed by the signed octets.

The logical clock of a commit #must be 1 if it has no parents, and otherwise one
more than the largest clock of its parents. Clients replay commits in ascending order of clock, then
content digest.

The content token is `sparq-crdt-delta/1`, or
`urn:jeswr:w3id:e2ee-ng:draft:2026-07#epoch-transition-v0` for a transition commit. A commit with any other
content token is invalid, and so is one whose repository, branch or epoch is not the one with which its
object was opened. A transition commit is valid only if:

- its author is the administrator key, and that key also signed the transition record;
- its field 9 names exactly one object, whose plaintext is that record;
- the record has the repository and branch of the commit, and its new epoch is field 4 of the commit;
- the old epoch and old topic in the record are those of the epoch of the commit's parents; and
- field 10 is present if the record says `history-rekeyed`.

== Snapshots

```cddl
snapshot = {
  1: 0, 2: id, 3: id,    ; version, repository, branch
  4: uint,               ; epoch of the commit that names the snapshot
  5: bstr,               ; content digests of that commit's parents, ascending
  6: bstr,               ; covered commits, ascending by commit identifier
  7: bstr,               ; SPARQL-CRDT snapshot
  8: bstr                ; closed epochs, ascending
}
```

Fields 5, 6 and 8 are concatenations without separators. An entry of field 6 has 72 octets: a commit
identifier, its content digest, and its clock as eight big-endian octets. The covered commits are all ancestors, in
the same epoch, of the commit that names the snapshot, so a client that starts from the snapshot can
check the parents and clocks of later commits. Field 6 is empty in the snapshot of a transition commit.

An entry of field 8 also has 72 octets: a closed epoch as eight big-endian octets, the SHA-256 digest of the
octets of `urn:jeswr:w3id:e2ee-ng:draft:2026-07 epoch-topic v0` followed by the topic of that epoch, and the
content digest of the transition commit that closed it. There is one entry for each epoch of the branch before
field 4, starting with epoch 0. The snapshot of a transition commit has none for the epoch that this commit
closes. Field 8 has no fixed limit, because only the administrator can close an epoch.

== Capabilities

A capability is a signed public grant with the secret fields 10, 11, 12 and 19 added. A decoder of a
public grant #must reject these fields.

```cddl
capability = {
  1: 0, 2: id, 3: id,    ; version, repository, primary branch
  4: uint, 5: id,        ; epoch, topic of the primary branch
  6: [* authority],      ; in the order read, publish, admin
  7: {1: uint, 2: uint}, ; not before, not after, in Unix seconds
  8: [* tstr],           ; relay locators
  9: tstr,               ; suite
  ? 10: bstr .size 32,   ; read secret of the primary branch (secret)
  ? 11: bstr .size 32,   ; publisher private key (secret)
  ? 12: bstr .size 32,   ; administrator private key (secret)
  13: bstr .size 32,     ; random nonce
  14: bstr .size 64,     ; administrator signature
  ? 15: bstr .size 32,   ; publisher public key
  ? 16: bstr .size 32,   ; parent capability identifier
  ? 17: uint,            ; last epoch in which the grant may be used
  ? 18: [+ {1: id, 2: id}],   ; further branches with their topics
  ? 19: [+ {1: id, 2: bstr .size 32}],
                         ; read secrets of the branches in field 18 (secret)
  ? 20: [+ bstr .size 32]     ; read-secret digests
}
authority = "read" / "publish" / "admin"
```

The signature covers all public fields except field 14. The capability identifier is the SHA-256 digest
of the same octets. The following also #must hold:

- Field 10 is present exactly when `read` is granted, fields 11 and 15 exactly when `publish` is granted,
  and field 12 exactly when `admin` is granted. Fields 11 and 12 are never both present. Field 11 is the
  private key of field 15, and field 12 is the private key of the key that verifies field 14.
- Field 19 is present exactly when `read` is granted and field 18 is present. It then names exactly the
  branches of field 18. No two read secrets are equal.
- Field 20 is present exactly when `read` is granted. It has one digest for each branch: first that of the
  primary branch, then those of the branches of field 18 in their order. Each is computed with fields 2 and
  4 and its own branch, and is the digest of the read secret that the capability carries for that branch.
- Fields 18 and 19 are ascending by branch identifier, the primary branch has the lowest identifier, and
  no two branches share a topic.
- In field 7, not before is not later than not after. Field 17 is not less than field 4.
- A delegated grant has field 16. Its parent is a valid grant signed by the same administrator key, and the
  digests of the branches that it keeps are those of the parent if it grants `read`. It does not widen the
  branches, authorities, validity or last epoch of its parent. The signer #must check this against the parent,
  which the recipient does not have. The capability delivered with it contains no secret that the grant does
  not cover.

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
  10: bstr .size 64,     ; administrator signature over fields 1 to 9 and 11
  11: bstr .size 32      ; digest of the new read secret, computed with fields 2, 3 and 5
}
```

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
  ("SPARQL-CRDT", [Wright, J. #emph[SPARQL-CRDT: Conflict-Free Replicated RDF Datasets under SPARQL
    Update]. Unofficial Proposal Draft, the sparq project. `site/specs/sparql-crdt.typ`.]),
  ("NEXTGRAPH", [NextGraph. #emph[Sync Protocol] and #emph[Encryption].
    https://docs.nextgraph.org/en/protocol/, https://docs.nextgraph.org/en/encryption/. Consulted
    July 2026.]),
  ("ADGKLS22", [Albertini, A.; Duong, T.; Gueron, S.; Kölbl, S.; Luykx, A.; Schmieg, S. #emph[How to
    Abuse and Fix Authenticated Encryption Without Key Commitment]. USENIX Security 2022.
    https://eprint.iacr.org/2020/1456.]),
  ("CGPR15", [Cash, D.; Grubbs, P.; Perry, J.; Ristenpart, T. #emph[Leakage-Abuse Attacks Against
    Searchable Encryption]. ACM CCS 2015. https://doi.org/10.1145/2810103.2813700.]),
  ("NKW15", [Naveed, M.; Kamara, S.; Wright, C. V. #emph[Inference Attacks on Property-Preserving
    Encrypted Databases]. ACM CCS 2015. https://doi.org/10.1145/2810103.2813651.]),
  ("GSBNR17", [Grubbs, P.; Sekniqi, K.; Bindschaedler, V.; Naveed, M.; Ristenpart, T.
    #emph[Leakage-Abuse Attacks against Order-Revealing Encryption]. IEEE S&P 2017.
    https://doi.org/10.1109/SP.2017.44.]),
))
