// Implementation status of the query plan specification (zksparql-query-plan.typ).
// Plain Typst body text, included by zksparql-implementation-report.typ.

== Query Plans for Zero-Knowledge SPARQL Proofs

=== Code status of query plans <impl-plan-status>

#link("../zksparql-query-plan/")[Query Plans for Zero-Knowledge SPARQL Proofs] specifies
plan format version 18. At `bb405ff04` (24 December 2026) the crate `crates/sparq-zk-query` on main
writes versions 6 and 7. A planner that writes version 18 is under review outside main,
at `259f2d9f5` on the branch `noir`.

=== Comparison with an independent planner

A second planner was written from the document without the source of the crate and corrected
during the comparison. It was compared with the crate at `259f2d9f5` on fixed and random queries.
Each comparison covers the plan bytes, the plan hash and the decision to refuse.
The remaining differences are recorded and lead to corrections of the crate or of the document.
Circuits and proofs are outside this comparison.

=== Vectors

#link("../zksparql-query-plan/#sec-plan-example")[The example] gives the bytes and the hash
of one plan. A published set of plan vectors is planned as part of set R2 of the circuit method.
