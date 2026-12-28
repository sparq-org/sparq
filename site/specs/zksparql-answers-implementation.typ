// Retired companion to zksparql-answers.typ. The page stays so that existing links resolve.

#import "_lib/spec.typ": spec-head, sotd, intro-section

#set document(title: "Zero-Knowledge SPARQL Answers: Implementation Status")
#set text(size: 11pt)
#set par(justify: true)
#set heading(numbering: "1.")

#spec-head()

#intro-section("abstract", "Abstract")[
  This document is retired. The table names the document that now holds each part.
]

#sotd()

= Successors <sec-impl>

#table(
  columns: (1.4fr, 2fr),
  align: (left, left),
  table.header[Subject][Current document],
  [Implementation status, code differences, tests and vectors], [#link("../zksparql-implementation-report/")[Implementation Report for SPARQL Query Answers over Verifiable Credentials]],
  [Methods, their queries and issuer checks], [The specification of each method, listed in #link("../zksparql-answers/#sec-method-specs")[SPARQL Query Answers over Verifiable Credentials]],
  [The `noir-query:v1` relation, statement and encodings], [#link("../zksparql-circuit-method/")[Circuit Proof Method for SPARQL Query Answers]],
  [Sources of trusted issuers], [#link("../zksparql-answers-oid4vp/#sec-oid4vp-trust")[Zero-Knowledge SPARQL Answers over OpenID for Verifiable Presentations]],
)
