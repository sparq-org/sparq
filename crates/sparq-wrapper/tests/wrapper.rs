// sq-1rg2q M1: behavior witnesses over real sparq-core mutation paths.

use oxrdf::vocab::xsd;
use oxrdf::{BaseDirection, BlankNode, Literal, NamedNode, Term, Triple};
use sparq_core::Graph;
use sparq_wrapper::{AccessError, Store, StoreError, TermKind};

fn iri(local: &str) -> NamedNode {
    NamedNode::new(format!("http://example.org/{local}")).unwrap()
}

#[test]
fn out_in_values_and_dataset_follow_the_real_graph() {
    let graph = Graph::load_str(
        "@prefix ex: <http://example.org/> . ex:alice ex:knows ex:bob . ex:bob ex:name \"Bob\" .",
        "turtle",
    )
    .unwrap();
    let store = Store::borrowed(&graph);

    let alice = store.node(iri("alice"));
    let bob = alice.out(&iri("knows")).next().unwrap();
    assert_eq!(bob.focus(), &Term::from(iri("bob")));
    assert_eq!(
        bob.out(&iri("name")).values().collect::<Vec<_>>(),
        vec![Term::from(Literal::new_simple_literal("Bob"))]
    );
    assert_eq!(
        bob.r#in(&iri("knows")).next().unwrap().focus(),
        &Term::from(iri("alice"))
    );
    assert_eq!(bob.dataset().graph().len(), 2);
}

#[test]
fn typed_accessors_check_datatype_and_lexical_form() {
    let store = Store::new();
    let string = store.node(Literal::new_simple_literal("hello"));
    assert_eq!(string.as_str().unwrap(), "hello");

    let integer = store.node(Literal::new_typed_literal("-42", xsd::INTEGER));
    assert_eq!(integer.as_i64().unwrap(), -42);
    let boolean = store.node(Literal::new_typed_literal("1", xsd::BOOLEAN));
    assert!(boolean.as_bool().unwrap());

    let typed = integer.as_typed_literal().unwrap();
    assert_eq!(typed.lexical_form, "-42");
    assert_eq!(typed.datatype, xsd::INTEGER);
    assert_eq!(typed.language, None);

    assert_eq!(
        store.node(iri("alice")).as_bool(),
        Err(AccessError::ExpectedLiteral {
            found: TermKind::NamedNode
        })
    );
    assert!(matches!(
        store
            .node(Literal::new_typed_literal("maybe", xsd::BOOLEAN))
            .as_bool(),
        Err(AccessError::InvalidLexical { .. })
    ));
    assert!(matches!(
        store
            .node(Literal::new_typed_literal("-1", xsd::UNSIGNED_INT))
            .as_i64(),
        Err(AccessError::InvalidLexical { .. })
    ));
}

#[test]
fn bounded_integer_accessors_accept_boundaries_and_reject_one_past() {
    let store = Store::new();
    let signed = [
        (xsd::LONG, i64::MIN, i64::MAX),
        (xsd::INT, i64::from(i32::MIN), i64::from(i32::MAX)),
        (xsd::SHORT, i64::from(i16::MIN), i64::from(i16::MAX)),
        (xsd::BYTE, i64::from(i8::MIN), i64::from(i8::MAX)),
    ];
    for (datatype, min, max) in signed {
        assert_eq!(
            store
                .node(Literal::new_typed_literal(min.to_string(), datatype))
                .as_i64(),
            Ok(min)
        );
        assert_eq!(
            store
                .node(Literal::new_typed_literal(max.to_string(), datatype))
                .as_i64(),
            Ok(max)
        );
        assert!(matches!(
            store
                .node(Literal::new_typed_literal(
                    (i128::from(min) - 1).to_string(),
                    datatype
                ))
                .as_i64(),
            Err(AccessError::InvalidLexical { .. })
        ));
        assert!(matches!(
            store
                .node(Literal::new_typed_literal(
                    (i128::from(max) + 1).to_string(),
                    datatype
                ))
                .as_i64(),
            Err(AccessError::InvalidLexical { .. })
        ));
    }

    let unsigned = [
        (xsd::UNSIGNED_INT, i64::from(u32::MAX)),
        (xsd::UNSIGNED_SHORT, i64::from(u16::MAX)),
        (xsd::UNSIGNED_BYTE, i64::from(u8::MAX)),
    ];
    for (datatype, max) in unsigned {
        assert_eq!(
            store
                .node(Literal::new_typed_literal("0", datatype))
                .as_i64(),
            Ok(0)
        );
        assert_eq!(
            store
                .node(Literal::new_typed_literal(max.to_string(), datatype))
                .as_i64(),
            Ok(max)
        );
        assert!(matches!(
            store
                .node(Literal::new_typed_literal("-1", datatype))
                .as_i64(),
            Err(AccessError::InvalidLexical { .. })
        ));
        assert!(matches!(
            store
                .node(Literal::new_typed_literal(
                    (i128::from(max) + 1).to_string(),
                    datatype
                ))
                .as_i64(),
            Err(AccessError::InvalidLexical { .. })
        ));
    }

    assert_eq!(
        store
            .node(Literal::new_typed_literal("0", xsd::UNSIGNED_LONG))
            .as_i64(),
        Ok(0)
    );
    assert!(matches!(
        store
            .node(Literal::new_typed_literal(
                u64::MAX.to_string(),
                xsd::UNSIGNED_LONG
            ))
            .as_i64(),
        Err(AccessError::InvalidLexical { .. })
    ));
    assert!(matches!(
        store
            .node(Literal::new_typed_literal(
                (i128::from(u64::MAX) + 1).to_string(),
                xsd::UNSIGNED_LONG
            ))
            .as_i64(),
        Err(AccessError::InvalidLexical { .. })
    ));
}

#[test]
fn owned_store_mutation_changes_reacquired_traversal() {
    let mut store = Store::new();
    let alice = iri("alice");
    let knows = iri("knows");
    let bob = iri("bob");

    assert_eq!(store.node(alice.clone()).out(&knows).count(), 0);
    store
        .insert(alice.clone(), knows.clone(), bob.clone())
        .unwrap();
    assert_eq!(
        store
            .node(alice.clone())
            .out(&knows)
            .values()
            .collect::<Vec<_>>(),
        vec![Term::from(bob.clone())]
    );
    store.remove(alice.clone(), knows.clone(), bob).unwrap();
    assert_eq!(store.node(alice).out(&knows).count(), 0);
}

#[test]
fn borrowed_store_rejects_mutation_and_literal_subjects() {
    let graph = Graph::new();
    let mut borrowed = Store::borrowed(&graph);
    assert_eq!(
        borrowed.insert(iri("s"), iri("p"), iri("o")),
        Err(StoreError::Borrowed)
    );

    let mut owned = Store::new();
    assert_eq!(
        owned.insert(
            Literal::new_simple_literal("not a subject"),
            iri("p"),
            iri("o")
        ),
        Err(StoreError::LiteralSubject)
    );
}

// #2874: a graph on disk refuses such a record and then every later write.
#[test]
fn a_triple_term_is_refused_as_a_subject_before_the_graph_sees_it() {
    let mut store = Store::new();
    let statement = Term::from(Triple::new(iri("s"), iri("p"), iri("o")));

    assert_eq!(
        store.insert(statement.clone(), iri("p"), iri("o")),
        Err(StoreError::TripleSubject)
    );
    assert!(store.graph().is_empty());
    assert_eq!(
        store.remove(statement.clone(), iri("p"), iri("o")),
        Err(StoreError::TripleSubject)
    );
    assert_eq!(
        StoreError::TripleSubject.to_string(),
        "an RDF triple term cannot be a triple subject"
    );

    // As an object it is as good as any other term.
    store
        .insert(iri("reifier"), iri("reifies"), statement.clone())
        .unwrap();
    let objects: Vec<_> = store.node(iri("reifier")).out(&iri("reifies")).collect();
    assert_eq!(objects.len(), 1);
    assert_eq!(objects[0].focus(), &statement);
}

// #2874: `as_str` refused them, and `as_typed_literal` lost the direction.
#[test]
fn language_tagged_strings_are_strings_with_and_without_a_base_direction() {
    let store = Store::new();
    let tagged = |direction: Option<BaseDirection>| match direction {
        None => Literal::new_language_tagged_literal("salaam", "ar").unwrap(),
        Some(direction) => {
            Literal::new_directional_language_tagged_literal("salaam", "ar", direction).unwrap()
        }
    };
    for direction in [None, Some(BaseDirection::Ltr), Some(BaseDirection::Rtl)] {
        let node = store.node(tagged(direction));
        assert_eq!(node.as_str(), Ok("salaam"));
        let typed = node.as_typed_literal().unwrap();
        assert_eq!(typed.lexical_form, "salaam");
        assert_eq!(typed.language, Some("ar"));
        assert_eq!(typed.direction, direction);
    }

    let number = store.node(Literal::new_typed_literal("1", xsd::INTEGER));
    assert_eq!(
        number.as_str().unwrap_err().to_string(),
        "expected xsd:string, rdf:langString or rdf:dirLangString, found datatype \
         <http://www.w3.org/2001/XMLSchema#integer>"
    );
}

#[test]
fn an_owned_store_gives_its_graph_back_and_a_borrowed_one_does_not() {
    let mut store = Store::default();
    store.insert(iri("s"), iri("p"), iri("o")).unwrap();
    let graph = store.into_graph().unwrap();
    assert_eq!(graph.len(), 1);
    assert_eq!(
        Store::borrowed(&graph).into_graph().err(),
        Some(StoreError::Borrowed)
    );
}

#[test]
fn traversals_know_how_many_items_are_left() {
    let mut store = Store::new();
    for object in ["a", "b", "c"] {
        store.insert(iri("s"), iri("p"), iri(object)).unwrap();
    }
    let mut nodes = store.node(iri("s")).out(&iri("p"));
    let mut values = store.node(iri("s")).out(&iri("p")).values();
    for left in [3, 2, 1, 0] {
        assert_eq!(nodes.size_hint(), (left, Some(left)));
        assert_eq!(values.size_hint(), (left, Some(left)));
        assert_eq!(nodes.next().is_some(), left > 0);
        assert_eq!(values.next().is_some(), left > 0);
    }
}

#[test]
fn booleans_and_integers_accept_only_their_own_datatypes_and_texts() {
    let store = Store::new();
    for (text, value) in [("true", true), ("1", true), ("false", false), ("0", false)] {
        let node = store.node(Literal::new_typed_literal(text, xsd::BOOLEAN));
        assert_eq!(node.as_bool(), Ok(value));
    }
    let decimal = store.node(Literal::new_typed_literal("1", xsd::DECIMAL));
    assert!(matches!(
        decimal.as_i64(),
        Err(AccessError::Datatype { found, .. }) if found == xsd::DECIMAL
    ));
}

#[test]
fn errors_and_debug_output_name_the_term() {
    let store = Store::new();
    assert!(format!("{:?}", store.node(iri("alice"))).contains("http://example.org/alice"));

    for (term, kind) in [
        (Term::from(iri("s")), "named node"),
        (BlankNode::default().into(), "blank node"),
        (
            Triple::new(iri("s"), iri("p"), iri("o")).into(),
            "triple term",
        ),
    ] {
        assert_eq!(
            store.node(term).as_str().unwrap_err().to_string(),
            format!("expected literal, found {kind}")
        );
    }
    assert_eq!(TermKind::Literal.to_string(), "literal");
}

#[cfg(feature = "proposed-distinct")]
#[test]
fn proposed_dataset_helpers_are_distinct_by_term_value() {
    let graph = Graph::load_str(
        "@prefix ex: <http://example.org/> . ex:s ex:p ex:o1, ex:o2 . ex:t ex:p ex:o2 .",
        "turtle",
    )
    .unwrap();
    let store = Store::borrowed(&graph);
    let dataset = store.dataset();
    assert_eq!(
        dataset.subjects_of(&iri("p")).values().collect::<Vec<_>>(),
        vec![Term::from(iri("s")), Term::from(iri("t"))]
    );
    assert_eq!(
        dataset.objects_of(&iri("p")).values().collect::<Vec<_>>(),
        vec![Term::from(iri("o1")), Term::from(iri("o2"))]
    );
}

#[cfg(feature = "proposed-cardinality")]
#[test]
fn proposed_singular_accessors_report_mutation_witnessed_cardinality() {
    use sparq_wrapper::{Cardinality, CardinalityError};

    let mut store = Store::new();
    let alice = iri("alice");
    let name = iri("name");
    let first = Literal::new_simple_literal("Alice");
    let second = Literal::new_simple_literal("Alicia");

    assert_eq!(
        store.node(alice.clone()).required_out(&name).unwrap_err(),
        CardinalityError {
            focus: Term::from(alice.clone()),
            predicate: name.clone(),
            expected: Cardinality::ExactlyOne,
            found: 0,
        }
    );
    store
        .insert(alice.clone(), name.clone(), first.clone())
        .unwrap();
    assert_eq!(
        store
            .node(alice.clone())
            .required_out(&name)
            .unwrap()
            .as_str()
            .unwrap(),
        "Alice"
    );
    store.insert(alice.clone(), name.clone(), second).unwrap();
    let error = store.node(alice).optional_out(&name).unwrap_err();
    assert_eq!(error.expected, Cardinality::AtMostOne);
    assert_eq!(error.found, 2);
}

/// Generated types and the proposals add nothing to what every user of the crate builds.
#[test]
fn the_crate_depends_on_sparq_core_and_oxrdf_only() {
    let manifest = include_str!("../Cargo.toml");
    let (_, dependencies) = manifest.split_once("[dependencies]\n").unwrap();
    let section = dependencies.split("\n[").next().unwrap();
    let names: Vec<_> = section
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .map(|line| line.split(['.', ' ', '=']).next().unwrap())
        .collect();
    assert_eq!(names, ["sparq-core", "oxrdf"]);
    assert!(!dependencies.contains("dependencies]"), "{dependencies}");
}
