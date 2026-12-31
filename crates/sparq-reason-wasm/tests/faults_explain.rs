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

/// The three terms of each line of N-Triples, for data without spaces inside a term.
fn terms(ntriples: &str) -> Vec<[&str; 3]> {
    ntriples
        .lines()
        .map(|line| {
            let mut terms = line.trim_end_matches(" .").splitn(3, ' ');
            [(); 3].map(|()| terms.next().unwrap())
        })
        .collect()
}

#[test]
fn explains_every_triple_with_an_unnamed_blank_node() {
    // `_:anon1` is taken, and `_:named` stays as it is written.
    let data = r#"
        @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
        <urn:Dog> rdfs:subClassOf <urn:Animal> .
        <urn:Animal> rdfs:subClassOf [ rdfs:label "living" ] , _:named .
        _:anon1 a <urn:Dog> .
        <urn:rex> a <urn:Dog> ; <urn:toys> ( [ a <urn:Dog> ] [] ) .
        <urn:toys> rdfs:subPropertyOf <urn:things> ."#;
    for profile in ["rdfs", "owl-rl"] {
        let added = Reasoner::entailed(data, "turtle", profile).unwrap();
        assert_eq!(added, Reasoner::entailed(data, "turtle", profile).unwrap());
        assert!(added.contains("_:anon2") && added.contains("_:named"), "{added}");
        let blank: Vec<_> = terms(&added)
            .into_iter()
            .filter(|triple| triple.iter().any(|term| term.starts_with("_:")))
            .collect();
        assert!(blank.len() >= 8, "{added}");
        for [s, p, o] in blank {
            let proof = Reasoner::why(data, "turtle", profile, s, p, o).unwrap();
            assert_ne!(proof, "null", "{profile}: {s} {p} {o}");
        }
    }
}
