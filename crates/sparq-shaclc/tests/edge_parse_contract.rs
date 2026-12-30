// Integration contracts for the crate-root SHACL-C parse API.
use sparq_shaclc::{parse_extended, parse_strict, DEFAULT_BASE};

#[test]
fn strict_parse_reports_predeclared_prefixes_and_default_base() {
    let (_, outcome) = parse_strict("shape <http://e/S> {\n}\n", DEFAULT_BASE)
        .expect("strict parser should accept an empty absolute-IRI shape");

    let prefix_names: Vec<&str> = outcome
        .prefixes
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(prefix_names, ["rdf", "rdfs", "sh", "xsd", "owl"]);
    assert_eq!(outcome.base, DEFAULT_BASE);
}

#[test]
fn undeclared_prefix_has_stable_code_and_display_position() {
    let error = parse_strict("shape nope:S {\n}\n", DEFAULT_BASE)
        .expect_err("strict parser should reject an undeclared prefix");

    assert_eq!(error.code, Some("UNDECLARED_PREFIX"));
    assert!(
        error.to_string().contains("line 1"),
        "position missing from {error}"
    );
}

#[test]
fn annotation_list_is_extended_only_and_strict_error_is_positioned() {
    let document = "PREFIX ex: <http://example.org/test#>\nshape ex:S ;\n  ex:myProperty 1\n{\n}\n";

    let strict_error = parse_strict(document, DEFAULT_BASE)
        .expect_err("strict parser should reject the annotation-list extension");
    assert!(
        strict_error.line >= 2,
        "extension error was not positioned: {strict_error}"
    );
    assert!(
        strict_error.code.is_some(),
        "stable error code missing: {strict_error:?}"
    );

    parse_extended(document, DEFAULT_BASE)
        .expect("extended parser should accept the annotation-list extension");
}

/// Each fault is refused, and the same document without it is not.
#[test]
fn malformed_documents_are_refused_with_a_position() {
    for (fault, repaired) in [
        ("shape <http://e/incomplete", "shape <http://e/complete> {}"),
        (
            "shape ex:S { ex:p message=\"oops . }",
            "shape ex:S { ex:p message=\"oops\" . }",
        ),
        (
            "shape ex:S { ex:p message='one\ntwo' . }",
            "shape ex:S { ex:p message='''one\ntwo''' . }",
        ),
        (
            r"shape ex:S { ex:p message='\q' . }",
            r"shape ex:S { ex:p message='\n' . }",
        ),
        (
            "shape ex:S { ex:p message='hi'@ . }",
            "shape ex:S { ex:p message='hi'@en . }",
        ),
        ("shape ex:S { ex:p @123 . }", "shape ex:S { ex:p @ex:a . }"),
        ("PREFIX <http://e/>", "PREFIX e: <http://e/>"),
        ("BASE name", "BASE <http://e/>"),
        ("IMPORTS name", "IMPORTS <http://e/>"),
        ("ex:NotAKeyword", "shape ex:NotAKeyword {}"),
        ("shape ex:S -> {}", "shape ex:S -> ex:C {}"),
        ("shape ex:S {", "shape ex:S {}"),
        ("shape ex:S { ex:p [x..3] . }", "shape ex:S { ex:p [0..3] . }"),
        ("shape ex:S { ex:p [0..x] . }", "shape ex:S { ex:p [0..*] . }"),
        ("shape ex:S { in=[ ex:a . }", "shape ex:S { in=[ ex:a ] . }"),
        ("shape ex:S { closed=true }", "shape ex:S { closed=true . }"),
    ] {
        for parse in [parse_strict, parse_extended] {
            let doc = |body: &str| format!("PREFIX ex: <http://e/>\n{body}");
            let error = parse(&doc(fault), DEFAULT_BASE).expect_err(fault);
            assert!(error.code.is_some() && error.line >= 2, "{fault}: {error:?}");
            parse(&doc(repaired), DEFAULT_BASE).unwrap_or_else(|e| panic!("{repaired}: {e}"));
        }
    }
}

/// SCE-MAP-12: a minimum count without effect is left out, however it is written.
#[test]
fn a_minimum_count_of_zero_or_less_is_not_stated() {
    for (min, stated) in [("0", 0), ("00", 0), ("+0", 0), ("-1", 0), ("01", 1)] {
        let doc = format!("shape <s> {{ <p> [{min}..2] . }}");
        let (graph, _) = parse_strict(&doc, DEFAULT_BASE).expect(&doc);
        let count = |name: &str| {
            let is_named = |t: &&oxrdf::Triple| t.predicate.as_str().ends_with(name);
            graph.iter().filter(is_named).count()
        };
        assert_eq!((count("#minCount"), count("#maxCount")), (stated, 1), "{doc}");
    }
}

/// `DECIMAL` needs a digit after the point, so the point in `1.class=<b>` ends the first
/// constraint.
#[test]
fn a_point_without_a_fraction_ends_the_constraint() {
    let (graph, _) = parse_strict("shape <s> { hasValue=1.class=<b> . }", DEFAULT_BASE)
        .expect("two constraints");
    let one = oxrdf::Literal::new_typed_literal("1", oxrdf::vocab::xsd::INTEGER);
    assert!(graph.iter().any(|t| t.object == one.clone().into()));
    assert!(graph.iter().any(|t| t.predicate.as_str().ends_with("#class")));
}
