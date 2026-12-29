// Implementation report for the ZK-SPARQL specification set: implementation status, code
// differences, repository tests and test-vector plans, one part per specification. The parts
// live in ../report-parts/<slug>.typ. Nothing in this document is normative.

#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#set document(title: "Implementation Report for SPARQL Query Answers over Verifiable Credentials")
#set text(size: 11pt)
#set par(justify: true)
#set heading(numbering: "1.")
#show heading: heading-anchor
#show table: set par(justify: false)
#set table(align: left)

#spec-head()

#intro-section("abstract", "Abstract")[
  This report records, for the specifications of SPARQL query answers over verifiable
  credentials, the status of their implementations, the differences between code and
  specification, the tests in the repository and the plans for test vectors. Nothing in it
  is normative.
]

#sotd()

The short name of this document is `zksparql-implementation-report`. Each part below
belongs to one specification of the set and names, in its headings, the section from which
its text was moved. A statement here about code or tests describes the state of the sparq
repository when the part was written, and the specification that a part belongs to governs
where the two differ.

= Parts by specification <sec-impl-parts>

#include "_impl/zksparql-answers.typ"
#include "_impl/zk-merkle-cryptosuite.typ"
#include "_impl/zksparql-circuit-method.typ"
#include "_impl/zksparql-circuit-opened-scans.typ"
#include "_impl/zksparql-query-plan.typ"
#include "_impl/zksparql-zkvm-method.typ"
#include "_impl/zksparql-zkrdf-method.typ"
#include "_impl/zksparql-disclosure-methods.typ"
#include "_impl/zksparql-exact-method.typ"
#include "_impl/zksparql-exact-pq-method.typ"
#include "_impl/zksparql-tee-method.typ"
