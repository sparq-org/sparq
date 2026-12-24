// Implementation material of the opened-scans extension of the circuit method
// (zksparql-circuit-opened-scans.typ), moved from the circuit method's part on 16 December
// 2026. Plain Typst body text, included by zksparql-implementation-report.typ.

== Opened Scans: an Extension of the Circuit Proof Method

The passages of this part belong to
#link("../zksparql-circuit-opened-scans/")[Opened Scans: an Extension of the Circuit Proof
Method for Indexed Merkle-Root Credentials], which defines the requirements CIRC-38 to
CIRC-41\; every other requirement CIRC-n is one of the
#link("../zksparql-circuit-method/")[circuit method].

=== Code status of opened scans <impl-os-status>

At sparq revision `941bc2de2` the code has no opened scans and no code of the indexed member
`schnorr-poseidon2-merkle-pos-2026`. Pull request 7536 of the sparq repository, under review,
adds both\; it is the change that the part on the circuit method names at commit
`966c30a83`. At its head commit `fae22ca73` the change uses the provisional method IRI
`urn:sparq:vcq:method:noir-query-pos:v1` for both indexed profiles, `indexed` and
`indexed-presence`, and the IRI of the circuit method for every other profile\; the choice
appears in the stored description of the method (`MethodDescriptor`), in the canonical RDF
of the request and in the declaration that `Circuit::declaration` returns in the Answers
adapter (`proof-methods/answers`). The change has gadget tests of the circuit library and
tests of `crates/sparq-zk-query`\; the vectors of
#link("../zksparql-circuit-opened-scans/#sec-os-vectors")[the extension's appendix] are
not published, and the file `index.json` of the vector location, added after this
revision, lists them as the set "Opened-scan cases" with the status "not yet published".

=== Planned vectors for the circuit method's R1 under the indexed profiles

R1 of Table 12 of the circuit method includes, for this extension, holder binding under
`indexed` and under `indexed-presence`, each for an entry of a configuration with the
indexed member that a revision registers and that the request otherwise admits, and each
refused (credential check) by `Supports` under CIRC-18, since the object capacity of these
profiles is below the length of the Multikey encoding of a key of `S.Holder`. Under the
current registration `Supports` refuses such an entry at its step 2 before it reaches
CIRC-18 (#link("../zksparql-circuit-opened-scans/#sec-os-changes")[Changes to the
circuit method], #link("../zksparql-circuit-method/#req-circ-18")[CIRC-18]).
