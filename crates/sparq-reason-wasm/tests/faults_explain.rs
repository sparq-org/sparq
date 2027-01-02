#![cfg(feature = "explain")]

use sparq_reason_wasm::Reasoner;

#[test]
fn explain_type_introduced_by_domain() {
    let data = "<urn:p> <http://www.w3.org/2000/01/rdf-schema#domain> <urn:C> .
                <urn:s> <urn:p> <urn:o> .";
    let ty = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";
    for profile in ["rdfs", "owl-rl"] {
        let added = Reasoner::entailed(data, "turtle", profile).unwrap();
        assert!(
            added.contains(&format!("<urn:s> {ty} <urn:C> .")),
            "{added}"
        );
        let proof = Reasoner::why(data, "turtle", profile, "<urn:s>", ty, "<urn:C>").unwrap();
        assert!(proof.contains("\"asserted\""), "{profile}: {proof}");
    }
}

#[test]
fn explain_n3_blank_node() {
    let data = "_:s <urn:p> <urn:o> . { ?s <urn:p> ?o } => { ?s <urn:q> ?o } .";
    let proof = Reasoner::why_n3(data, "_:s", "<urn:q>", "<urn:o>").unwrap();
    assert!(
        proof.contains("n3-rule-0") && proof.contains("_:s"),
        "{proof}"
    );
}
