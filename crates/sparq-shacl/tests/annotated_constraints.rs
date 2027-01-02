//! An annotation on the statement of one constraint, such as
//! `sh:minCount 1 {| sh:severity sh:Info |}`, sets the severity and the message of that
//! constraint, or deactivates it (SHACL 1.2 Core, "Declaring the Severity of a Shape or
//! Constraint" and the two sections after it).

use sparq_core::Graph;
use sparq_shacl::{validate, ValidationReport};
use std::sync::LazyLock;

const PREFIXES: &str = "
    @prefix sh: <http://www.w3.org/ns/shacl#> .
    @prefix ex: <http://example.org/> .
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .";

/// Two focus nodes, so that the ways to check many at once are covered too.
static DATA: LazyLock<Graph> = LazyLock::new(|| {
    graph(
        "ex:a ex:p 10, 20 ; ex:lang 'x'@en, 'y'@en ; ex:list (1 1) ; ex:text 'two\\nlines' .
    ex:b ex:p 10, 20 ; ex:lang 'x'@en, 'y'@en ; ex:list (1 1) ; ex:text 'two\\nlines' ;
      ex:reified 1 ~ ex:r .",
    )
});

const COMPONENTS: &str = r#"
    ex:LongerThan a sh:ConstraintComponent ;
      sh:parameter [ sh:path ex:longerThan ] ;
      sh:validator [ sh:message "too short" ; sh:ask "ASK { FILTER(STRLEN(STR($value)) > $longerThan) }" ] .
    ex:Between a sh:ConstraintComponent ;
      sh:parameter [ sh:path ex:least ], [ sh:path ex:most ; sh:optional true ] ;
      sh:validator [ sh:select "SELECT $this ?value WHERE { $this <http://example.org/p> ?value FILTER(?value < $least) }" ] ."#;

fn graph(text: &str) -> Graph {
    Graph::load_str(&format!("{PREFIXES}{text}"), "turtle").unwrap()
}

fn report(shape: &str) -> ValidationReport {
    let shapes = format!("{COMPONENTS} ex:S sh:targetNode ex:a, ex:b ; {shape}");
    validate(&DATA, &graph(&shapes))
}

fn name(iri: &str) -> &str {
    iri.rsplit(['#', '/']).next().unwrap()
}

/// `shape` has one constraint, whose statement ends at `@`. It is violated by both focus
/// nodes, and all its results come from `component`.
#[track_caller]
fn follows_its_annotation(shape: &str, component: &str) {
    let plain = report(&shape.replace('@', ""));
    assert!(plain.results.len() >= 2, "{shape}: {}", plain.to_text());
    for result in &plain.results {
        assert_eq!(name(&result.source_component), component, "{shape}");
        assert_eq!(name(&result.severity), "Violation", "{shape}");
    }

    let annotation = "{| sh:severity sh:Info ; sh:message 'one'@en, 'uno'@es |}";
    let annotated = report(&shape.replace('@', annotation));
    assert_eq!(annotated.results.len(), plain.results.len(), "{shape}");
    for (result, plain) in annotated.results.iter().zip(&plain.results) {
        assert_eq!(name(&result.severity), "Info", "{shape}");
        let mut messages: Vec<_> = result.messages.iter().map(ToString::to_string).collect();
        messages.sort();
        assert_eq!(messages, ["\"one\"@en", "\"uno\"@es"], "{shape}");
        assert_eq!(result.value, plain.value, "{shape}");
        assert_eq!(result.focus_node, plain.focus_node, "{shape}");
    }

    // Each of the two alone leaves the other as the shape says.
    let one = report(&shape.replace('@', "{| sh:severity sh:Info |}"));
    assert_eq!(one.results.len(), plain.results.len(), "{shape}");
    for (result, plain) in one.results.iter().zip(&plain.results) {
        assert_eq!(name(&result.severity), "Info", "{shape}");
        assert_eq!(result.messages, plain.messages, "{shape}");
    }
    let one = report(&shape.replace('@', "{| sh:message 'one' |}"));
    assert_eq!(one.results.len(), plain.results.len(), "{shape}");
    for result in &one.results {
        assert_eq!(name(&result.severity), "Violation", "{shape}");
        assert_eq!(result.messages.len(), 1, "{shape}");
    }

    let off = report(&shape.replace('@', "{| sh:deactivated true |}"));
    assert!(
        off.conforms && off.results.is_empty(),
        "{shape}: {}",
        off.to_text()
    );
    let on = report(&shape.replace('@', "{| sh:deactivated false |}"));
    assert_eq!(on.results.len(), plain.results.len(), "{shape}");
}

#[test]
fn the_annotation_of_a_constraint_of_a_property_shape_is_used() {
    for (constraint, component) in [
        ("sh:minCount 5", "MinCount"),
        ("sh:maxCount 1", "MaxCount"),
        ("sh:minLength 9", "MinLength"),
        ("sh:maxLength 1", "MaxLength"),
        ("sh:datatype xsd:string", "Datatype"),
        ("sh:datatype (xsd:string xsd:date)", "Datatype"),
        ("sh:nodeKind sh:IRI", "NodeKind"),
        ("sh:nodeKind (sh:IRI sh:BlankNode)", "NodeKind"),
        ("sh:class ex:C", "Class"),
        ("sh:class (ex:C ex:D)", "Class"),
        ("sh:rootClass ex:C", "RootClass"),
        ("sh:minInclusive 100", "MinInclusive"),
        ("sh:minExclusive 100", "MinExclusive"),
        ("sh:maxInclusive 0", "MaxInclusive"),
        ("sh:maxExclusive 0", "MaxExclusive"),
        ("sh:pattern 'zz'", "Pattern"),
        ("sh:pattern 'zz' ; sh:flags 'i'", "Pattern"),
        ("sh:languageIn ('en')", "LanguageIn"),
        ("sh:in (1 2)", "In"),
        ("sh:in ()", "In"),
        ("sh:hasValue 9", "HasValue"),
        ("sh:equals ex:q", "Equals"),
        ("sh:equals (ex:q ex:q)", "Equals"),
        ("sh:disjoint ex:p", "Disjoint"),
        ("sh:subsetOf ex:q", "SubsetOf"),
        ("sh:lessThan ex:p", "LessThan"),
        ("sh:not [ sh:datatype xsd:integer ]", "Not"),
        ("sh:and ([ sh:minLength 9 ])", "And"),
        ("sh:or ([ sh:minLength 9 ] [ sh:minLength 8 ])", "Or"),
        ("sh:xone ()", "Xone"),
        ("sh:node [ sh:minLength 9 ]", "Node"),
        ("sh:someValue [ sh:minLength 9 ]", "SomeValue"),
        ("sh:memberShape [ sh:minLength 9 ]", "MemberShape"),
        ("sh:minListLength 3", "MinListLength"),
        ("sh:maxListLength 1", "MaxListLength"),
        ("sh:uniqueMembers true", "UniqueMembers"),
    ] {
        let shape = format!("sh:property ex:P . ex:P sh:path ex:p ; {constraint} @ .");
        follows_its_annotation(&shape, &format!("{component}ConstraintComponent"));
    }
    for (shape, component) in [
        ("sh:path ex:lang ; sh:uniqueLang true @", "UniqueLang"),
        ("sh:path ex:text ; sh:singleLine true @", "SingleLine"),
        (
            "sh:path ex:p ; sh:lessThanOrEquals ex:text @",
            "LessThanOrEquals",
        ),
        ("sh:path ex:list ; sh:maxListLength 1 @", "MaxListLength"),
        ("sh:path ex:list ; sh:uniqueMembers true @", "UniqueMembers"),
        (
            "sh:path ex:list ; sh:memberShape [ sh:minLength 9 ] @",
            "MemberShape",
        ),
    ] {
        follows_its_annotation(
            &format!("{shape} ."),
            &format!("{component}ConstraintComponent"),
        );
    }
}

/// A constraint with several parameters can carry it on any of them.
#[test]
fn any_parameter_of_a_constraint_can_carry_the_annotation() {
    for shape in [
        "sh:path ex:p ; sh:flags 'i' ; sh:pattern 'zz' @ .",
        "sh:path ex:p ; sh:pattern 'zz' ; sh:flags 'i' @ .",
    ] {
        follows_its_annotation(shape, "PatternConstraintComponent");
    }
    for shape in [
        "sh:closed true @ .",
        "sh:closed sh:ByTypes @ .",
        "sh:closed true @ ; sh:ignoredProperties (ex:p) .",
        "sh:closed true ; sh:ignoredProperties (ex:p) @ .",
    ] {
        follows_its_annotation(shape, "ClosedConstraintComponent");
    }
    for shape in [
        "sh:path ex:p ; sh:reificationRequired true ; sh:reifierShape [] @ .",
        "sh:path ex:p ; sh:reifierShape [] ; sh:reificationRequired true @ .",
    ] {
        follows_its_annotation(shape, "ReifierShapeConstraintComponent");
    }
    for (count, component) in [("Min", "QualifiedMinCount"), ("Max", "QualifiedMaxCount")] {
        let number = if count == "Min" { 5 } else { 0 };
        for parameters in [
            format!("sh:qualified{count}Count {number} @ ; sh:qualifiedValueShape ex:Any"),
            format!("sh:qualified{count}Count {number} ; sh:qualifiedValueShape ex:Any @"),
            format!(
                "sh:qualified{count}Count {number} ; sh:qualifiedValueShape ex:Any ;
                 sh:qualifiedValueShapesDisjoint true @"
            ),
        ] {
            let shape = format!("sh:path ex:p ; {parameters} .");
            follows_its_annotation(&shape, &format!("{component}ConstraintComponent"));
        }
    }
}

#[test]
fn the_annotation_of_a_query_constraint_is_used() {
    let select = "SELECT $this ?value WHERE { $this <http://example.org/p> ?value }";
    for query in [
        format!("[ sh:select '{select}' ]"),
        format!("[ sh:select '{select} ORDER BY ?value LIMIT 1' ]"),
    ] {
        follows_its_annotation(
            &format!("sh:sparql {query} @ ."),
            "SPARQLConstraintComponent",
        );
        let both = format!(
            "sh:sparql {query} @, [ sh:select 'SELECT $this WHERE {{ $this ex:no 1 }}' ] ."
        );
        follows_its_annotation(&both, "SPARQLConstraintComponent");
    }
    // The annotation goes before what the constraint itself says.
    let own = format!("[ sh:select '{select}' ; sh:severity sh:Warning ; sh:message 'own' ]");
    let result = report(&format!(
        "sh:sparql {own} {{| sh:severity sh:Info ; sh:message 'annotation' |}} ."
    ));
    assert_eq!(result.results.len(), 4);
    for result in &result.results {
        assert_eq!(name(&result.severity), "Info");
        assert_eq!(result.messages[0].to_string(), "\"annotation\"");
    }

    follows_its_annotation("sh:path ex:p ; ex:longerThan 5 @ .", "LongerThan");
    follows_its_annotation("ex:least 15 @ .", "Between");
    follows_its_annotation("ex:least 15 ; ex:most 9 @ .", "Between");
}

#[cfg(feature = "shacl-af")]
#[test]
fn the_annotation_of_an_expression_constraint_is_used() {
    follows_its_annotation(
        "sh:path ex:p ; sh:expression false @ .",
        "ExpressionConstraintComponent",
    );
    follows_its_annotation(
        "sh:path ex:p ; sh:nodeByExpression ex:Long @ . ex:Long a sh:NodeShape ; sh:minLength 9 .",
        "NodeByExpressionConstraintComponent",
    );
}

/// The messages of both parameters are used, and one severity.
#[test]
fn two_parameters_can_both_be_annotated() {
    let shape = "sh:path ex:p ; sh:pattern 'zz' {| sh:message 'a' ; sh:severity sh:Info |} ;
                 sh:flags 'i' {| sh:message 'b' |} .";
    let report = report(shape);
    assert_eq!(report.results.len(), 4);
    for result in &report.results {
        let messages: Vec<_> = result.messages.iter().map(ToString::to_string).collect();
        assert_eq!(messages, ["\"a\"", "\"b\""]);
        assert_eq!(name(&result.severity), "Info");
    }
}

/// The examples of the specification: each annotation belongs to its own constraint.
#[test]
fn constraints_of_one_shape_have_annotations_of_their_own() {
    let report = report(
        "sh:property ex:P .
         ex:P sh:path ex:p ;
           sh:minCount 5 {| sh:severity sh:Info |} ;
           sh:maxCount 1 {| sh:deactivated true |} ;
           sh:datatype xsd:string {| sh:severity sh:Warning |} ;
           sh:maxLength 1 ;
           sh:minInclusive 15 {| sh:message 'small' |}, 25 .",
    );
    let mut found: Vec<_> = report
        .results
        .iter()
        .filter(|r| r.focus_node.to_string().ends_with("/a>"))
        .map(|r| {
            let component = name(&r.source_component).trim_end_matches("ConstraintComponent");
            (component, name(&r.severity), r.messages.len())
        })
        .collect();
    found.sort_unstable();
    assert_eq!(
        found,
        [
            ("Datatype", "Warning", 0),
            ("Datatype", "Warning", 0),
            ("MaxLength", "Violation", 0),
            ("MaxLength", "Violation", 0),
            ("MinCount", "Info", 0),
            ("MinInclusive", "Violation", 0),
            ("MinInclusive", "Violation", 0),
            ("MinInclusive", "Violation", 1),
        ]
    );
}
