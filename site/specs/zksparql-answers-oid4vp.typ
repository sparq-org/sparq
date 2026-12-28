// Informative companion to zksparql-answers.typ: carrying the request and presentation over
// OpenID for Verifiable Presentations 1.0.

#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite

#set document(title: "Zero-Knowledge SPARQL Answers over OpenID for Verifiable Presentations")
#set text(size: 11pt)
#set par(justify: true)
#set heading(numbering: "1.")

#let mreq(id) = link("../zksparql-answers/#req-" + lower(id))[#id]
#let msec(id, body) = link("../zksparql-answers/#" + id)[#body]

#spec-head()

#intro-section("abstract", "Abstract")[
  OpenID for Verifiable Presentations 1.0 carries the query request and answer presentation of
  #cite("ZKSPARQL-ANSWERS") under one deployment-defined credential format. Neither document changes.
]

#sotd()

This document is informative.

= Credential format <sec-oid4vp>

OpenID for Verifiable Presentations 1.0 (OpenID4VP) #cite("OPENID4VP") lets parties agree on a credential
format with its own `meta` parameters in a credential query of the Digital Credentials Query Language (DCQL) and its own
presentation encoding. `sparql_answer` is such a format. The verifier service sends a #msec("sec-request")[query request] (QR) and the holder
service returns an #msec("sec-presentation")[answer presentation] (AP).

#table(
  columns: (1fr, 2fr),
  align: (left, left),
  table.header[OpenID4VP element][Content],
  [`dcql_query`], [One credential query with `"format": "sparql_answer"` and `"multiple": false`.
    `meta.request` holds QR without `challenge` and `domain`, as a JSON object.],
  [`require_cryptographic_holder_binding`], [`true` exactly when QR has `holderBinding`. The holder signature inside
    the method proof covers the request digest (#mreq("VCQ-CHK-3")). Binding covers the credentials selected by #mreq("VCQ-REQ-21").],
  [`nonce`], [The value of `challenge` (#mreq("VCQ-REQ-17")).],
  [`client_id`], [Outside the Digital Credentials API, its full value, including any prefix, is `domain`
    (#mreq("VCQ-REQ-18")). Over the Digital Credentials API, `domain` is `origin:` followed by the origin that the API
    reports, such as `origin:https://venue.example`. A web origin has the ASCII serialization of #cite("RFC6454") §6.2,
    without a trailing slash. `client_id` is then absent from unsigned requests and does not affect `domain`.],
  [`state`], [Present when `require_cryptographic_holder_binding` is `false` and the request does not use the Digital Credentials API, as
    OpenID4VP requires.],
  [`claims`, `claim_sets`, `transaction_data`], [Absent. AP has no member that represents transaction data.],
  [`vp_formats_supported`], [`{"sparql_answer": {"proofMethods": […]}}`, with the proof method IRIs that the party supports.],
  [`vp_token`], [`{"<credential query id>": [AP]}`, with AP as a JSON object. The AP bytes that
    `maxPresentationBytes` bounds are its JSON Canonicalization Scheme (JCS) serialization #cite("RFC8785"). The verifier
    service passes them to #msec("sec-alg-verify")[Verify] with the media type `application/vp`.],
  [`response_mode`], [`direct_post` or `direct_post.jwt`, or over the Digital Credentials API `dc_api` or
    `dc_api.jwt`. The size of a proof rules out the `fragment` and `query` modes.],
)

Each service adds `challenge` and `domain` to `meta.request`. The stored request is the JCS serialization of the
completed object, from which both services compute the request digest (#msec("sec-alg-digest")[Compute Request Digest]).

A wallet without support for `sparql_answer` returns `access_denied` or `vp_formats_not_supported`. The query belongs in this
format's `meta` because DCQL processors ignore unknown members: an ordinary credential query with an added
query member can release a whole credential.

= Trusted issuers <sec-oid4vp-trust>

When the accepted issuers come from an ETSI trusted list or a federation, the DCQL member `trusted_authorities` can
name that source to help a wallet select credentials. It cannot express listed keys. A verifier that relies on one
of the following sources resolves it to issuer keys, or publishes the resolved list and refers to it by URL and digest (#msec("sec-trust")[trust requirements]).

#table(
  columns: (1.3fr, 3fr),
  align: (left, left),
  table.header[Source][Entries that resolve to issuer keys],
  [ETSI trusted lists (`etsi_tl`)], [Services of a given type in a national trusted list #cite("ETSI-TS-119-612").],
  [ETSI lists of trusted entities (no OpenID4VP type)], [Entities in a list under #cite("ETSI-TS-119-602").],
  [OpenID Federation (`openid_federation`)], [Entities with a trust chain to a given trust anchor #cite("OPENID-FEDERATION").],
  [Recognized entity credentials (no OpenID4VP type)], [Entities that an authority recognizes for a given action in a signed credential #cite("VC-RECOGNIZED-ENTITIES").],
)

= Points for a carrying protocol to settle <sec-oid4vp-gaps>

- *Several credentials.* OpenID4VP derives a presentation from one credential. An AP can draw on several, so
  consent screens show the query, the answer and the issuers.
- *Agreed commitment.* QR can name an `inputCommitment` that both services fixed earlier
  (#mreq("VCQ-REQ-20")). OpenID4VP has no message for that agreement.

= References <sec-refs>

#references((
  ("ETSI-TS-119-602", [ETSI. #emph[Electronic Signatures and Trust Infrastructures (ESI);
    Lists of Trusted Entities; Data model]. ETSI TS 119 602 V1.1.1, November 2025.]),
  ("ETSI-TS-119-612", [ETSI. #emph[Electronic Signatures and Infrastructures (ESI);
    Trusted Lists]. ETSI TS 119 612 V2.1.1, 2015.]),
  ("OPENID4VP", [Terbu, O.; Lodderstedt, T.; Yasuda, K.; Fett, D.; Heenan, J. #emph[OpenID for
    Verifiable Presentations 1.0]. OpenID Foundation, Final Specification, 9 July 2025.
    https://openid.net/specs/openid-4-verifiable-presentations-1_0.html.]),
  ("OPENID-FEDERATION", [Hedberg, R.; Jones, M. B.; Solberg, A. Å.; Bradley, J.; De Marco, G.;
    Dzhuvinov, V. #emph[OpenID Federation 1.0]. OpenID Foundation, Final Specification, February
    2026.]),
  ("RFC6454", [Barth, A. #emph[The Web Origin Concept]. RFC 6454, IETF, December 2011. https://www.rfc-editor.org/rfc/rfc6454.]),
  ("RFC8785", [Rundgren, A.; Jordan, B.; Erdtman, S. #emph[JSON Canonicalization Scheme (JCS)]. RFC 8785, June 2020.]),
  ("VC-RECOGNIZED-ENTITIES", [Sporny, M. (ed). #emph[Recognized Entities v1.0]. W3C Candidate
    Recommendation Snapshot, 17 December 2026.
    https://www.w3.org/TR/2026/CR-vc-recognized-entities-1.0-20261217/.]),
  ("ZKSPARQL-ANSWERS", [The sparq project. #link("../zksparql-answers/")[#emph[SPARQL Query Answers over Verifiable Credentials]].]),
))
