use sparq_reason_ql::TBox;

fn schema(body: &str) -> TBox {
    let doc = format!(
        "@prefix : <urn:ex:> .
         @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
         @prefix owl: <http://www.w3.org/2002/07/owl#> .
         {body}"
    );
    let triples = oxttl::TurtleParser::new()
        .for_slice(doc.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    TBox::extract(&triples)
}

#[test]
fn unsupported_operands_are_counted_once() {
    for predicate in [
        "rdfs:subClassOf",
        "rdfs:subPropertyOf",
        "rdfs:domain",
        "rdfs:range",
        "owl:inverseOf",
        "owl:equivalentProperty",
    ] {
        let t = schema(&format!(":p {predicate} 'text' ."));
        assert_eq!(t.skipped, 1, "{predicate}");
        assert!(!t.fully_captured());
        assert!(t.concept_incl.is_empty() && t.role_incl.is_empty());
    }

    let t = schema(":p owl:propertyDisjointWith [] .");
    assert_eq!((t.consistency_relevant, t.consistency_uncaptured), (1, 1));
    assert!(t.neg_incl.is_empty());
}

#[test]
fn malformed_operands_block_negative_axioms() {
    let t = schema(
        "_:r owl:onProperty :p, :q .
         _:r owl:propertyDisjointWith :a .
         :b owl:complementOf _:r .",
    );
    assert_eq!(t.skipped, 2);
    assert_eq!(t.consistency_relevant, 0);
    assert!(t.neg_incl.is_empty());
}

#[test]
fn a_restriction_cannot_double_as_a_complement() {
    let t = schema(
        ":A rdfs:subClassOf _:c .
         _:c owl:complementOf :B ; owl:onProperty :p .",
    );
    assert_eq!(t.skipped, 1);
    assert_eq!(t.consistency_uncaptured, 1);
    assert!(t.neg_incl.is_empty());
}

#[test]
fn unfamiliar_schema_types_block_full_capture() {
    let t = schema(":x a rdfs:Unknown, owl:Unknown .");
    assert_eq!(t.unrecognised_schema, 2);
    assert!(!t.fully_captured());
}
