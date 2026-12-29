//! Parameter declarations and label templates of SPARQL-based constraint components:
//! SHACL 1.0 §6.2.1 and §6.2.2, and "Parameter Declarations" and "Label Templates" in
//! SHACL 1.2 SPARQL Extensions.

use sparq_core::Graph;
use sparq_shacl::{validate, validate_strict, validate_strict_shacl10, ValidationReport};

const PREFIXES: &str = r#"
@prefix sh: <http://www.w3.org/ns/shacl#> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
@prefix ex: <http://example.org/> .
"#;

fn graph(shapes: &str) -> Graph {
    Graph::load_str(&format!("{PREFIXES}{shapes}"), "turtle").unwrap()
}

fn lenient(shapes: &str) -> ValidationReport {
    let shapes = graph(shapes);
    validate(&shapes, &shapes)
}

/// The value nodes that violate a constraint, sorted.
fn violating(report: &ValidationReport) -> Vec<String> {
    let mut values: Vec<_> = report
        .results
        .iter()
        .map(|r| r.value.as_ref().unwrap().to_string())
        .collect();
    values.sort();
    values
}

#[track_caller]
fn assert_well_formed(shapes: &str) {
    let g = graph(shapes);
    for result in [validate_strict(&g, &g), validate_strict_shacl10(&g, &g)] {
        if let Err(failure) = result {
            panic!("rejected as {:?}", failure.ill_formed);
        }
    }
    assert!(validate(&g, &g).diagnostics.is_empty());
}

/// Strict validation rejects `shapes` for exactly one construct, whose message has
/// `why`, and lenient validation reports the same construct as a diagnostic.
#[track_caller]
fn assert_ill_formed(shapes: &str, why: &str) {
    let g = graph(shapes);
    let failure = validate_strict(&g, &g).expect_err("strict validation must reject");
    let [construct] = failure.ill_formed.as_slice() else {
        panic!("expected one construct, got {:?}", failure.ill_formed);
    };
    assert!(construct.message.contains(why), "{}", construct.message);
    let diagnostics = validate(&g, &g).diagnostics;
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0].message, construct.message);
}

/// A component with the given parameter declarations, and a shape that uses it.
fn component(parameters: &str, ask: &str, usage: &str) -> String {
    format!(
        r#"ex:C a sh:ConstraintComponent ; {parameters}
             sh:validator [ a sh:SPARQLAskValidator ; sh:ask "{ask}" ] .
           ex:S a sh:NodeShape ; sh:targetNode "a", "b", "c" ; {usage} ."#
    )
}

#[test]
fn each_value_of_a_sole_parameter_declares_a_constraint() {
    let not = component(
        "sh:parameter [ sh:path ex:not ] ;",
        "ASK { FILTER ($value != $not) }",
        r#"ex:not "a", "b""#,
    );
    assert_well_formed(&not);
    assert_eq!(violating(&lenient(&not)), [r#""a""#, r#""b""#]);

    // The same through `$PATH` on a property shape.
    let absent = r#"
        ex:C a sh:ConstraintComponent ; sh:parameter [ sh:path ex:absent ] ;
          sh:propertyValidator [ a sh:SPARQLSelectValidator ;
            sh:select "SELECT $this ?value WHERE { $this $PATH ?value . FILTER (?value = $absent) }" ] .
        ex:S a sh:PropertyShape ; sh:path ex:p ; sh:targetNode ex:x ; ex:absent 1, 2, 3 .
        ex:x ex:p 1, 2, 4 .
    "#;
    assert_eq!(lenient(absent).results.len(), 2);
}

#[test]
fn a_parameter_of_a_larger_component_has_one_value_per_shape() {
    let two = |usage| {
        component(
            "sh:parameter [ sh:path ex:not ] , [ sh:path ex:or ; sh:optional true ] ;",
            "ASK { FILTER ($value != $not && $value != COALESCE($or, 'z')) }",
            usage,
        )
    };
    let valid = two(r#"ex:not "a" ; ex:or "b""#);
    assert_well_formed(&valid);
    assert_eq!(violating(&lenient(&valid)), [r#""a""#, r#""b""#]);
    let why = "more than one value for a parameter";
    assert_ill_formed(&two(r#"ex:not "a", "b""#), why);
    assert_ill_formed(&two(r#"ex:not "a" ; ex:or "b", "c""#), why);
    // The rule covers the shape even when the component does not apply to it.
    assert_ill_formed(&two(r#"ex:or "b", "c""#), why);
}

/// Whichever parameters a shape uses, each value binds the variable of its own parameter.
#[test]
fn an_unused_optional_parameter_shifts_no_other() {
    let using = |usage: &str| {
        component(
            "sh:parameter [ sh:path ex:not ] , [ sh:path ex:nor ; sh:optional true ] ,
               [ sh:path ex:only ; sh:optional true ] ;",
            "ASK { FILTER ($value != $not && COALESCE($value != $nor, true)
               && COALESCE($value = $only, true)) }",
            usage,
        )
        .replace('\n', " ")
    };
    for (usage, expected) in [
        (r#"ex:not "a""#, &[r#""a""#][..]),
        (r#"ex:not "a" ; ex:nor "b""#, &[r#""a""#, r#""b""#]),
        (r#"ex:not "a" ; ex:only "b""#, &[r#""a""#, r#""c""#]),
        // Without the mandatory parameter there is no constraint.
        (r#"ex:nor "b" ; ex:only "c""#, &[]),
    ] {
        assert_eq!(violating(&lenient(&using(usage))), expected, "{usage}");
    }
}

#[test]
fn optional_is_an_xsd_boolean() {
    let with = |optional: &str| {
        component(
            &format!("sh:parameter [ sh:path ex:not ] , [ sh:path ex:or ; {optional} ] ;"),
            "ASK { FILTER ($value != $not) }",
            r#"ex:not "a""#,
        )
    };
    for on in ["true", r#""1"^^xsd:boolean"#] {
        let shapes = with(&format!("sh:optional {on}"));
        assert_well_formed(&shapes);
        assert_eq!(violating(&lenient(&shapes)), [r#""a""#], "{on}");
    }
    for off in ["false", r#""0"^^xsd:boolean"#] {
        let shapes = with(&format!("sh:optional {off}"));
        assert_well_formed(&shapes);
        assert!(lenient(&shapes).conforms, "{off}: ex:or is mandatory");
    }
    for bad in [r#""true""#, "1", "ex:yes", r#""yes"^^xsd:boolean"#] {
        assert_ill_formed(&with(&format!("sh:optional {bad}")), "sh:optional");
    }
    assert_ill_formed(&with("sh:optional true, false"), "sh:optional");
}

#[test]
fn a_component_needs_a_mandatory_parameter() {
    let optional = component(
        "sh:parameter [ sh:path ex:not ; sh:optional true ] , [ sh:path ex:nor ; sh:optional true ] ;",
        "ASK { FILTER ($value != $not) }",
        r#"ex:not "a""#,
    );
    // A shape that uses none of the parameters declares no constraint.
    let shapes = format!(r#"{optional} ex:T a sh:NodeShape ; sh:targetNode "t" ."#);
    assert_ill_formed(&shapes, "at least one non-optional parameter");
    assert_eq!(violating(&lenient(&shapes)), [r#""a""#]);

    let none = component("", "ASK { FILTER (false) }", r#"ex:not "a""#);
    assert_ill_formed(&none, "at least one non-optional parameter");
    assert!(lenient(&none).conforms);
}

#[test]
fn a_parameter_has_one_iri_path() {
    let ask = "ASK { FILTER ($value != $not) }";
    for declaration in [
        "sh:name \"no path\"",
        "sh:path \"q\"",
        "sh:path ( ex:q ex:r )",
    ] {
        let why = "exactly one sh:path, which must be an IRI";
        let parameters = format!("sh:parameter [ sh:path ex:not ] , [ {declaration} ] ;");
        let shapes = component(&parameters, ask, r#"ex:not "a""#);
        assert_ill_formed(&shapes, why);
        // The component runs with its other parameter.
        assert_eq!(violating(&lenient(&shapes)), [r#""a""#], "{declaration}");
        let shapes = component(&format!("sh:parameter [ {declaration} ] ;"), ask, "ex:q 1");
        assert_ill_formed(&shapes, why);
        assert!(lenient(&shapes).conforms, "{declaration}");
    }
    // An IRI among several paths still activates the component.
    for paths in ["ex:not, 1", "ex:not, ex:nor"] {
        let parameters = format!("sh:parameter [ sh:path {paths} ] ;");
        let usage = r#"ex:not "a" ; ex:nor "a""#;
        let shapes = component(&parameters, "ASK { FILTER ($value != 'a') }", usage);
        assert_ill_formed(&shapes, "exactly one sh:path");
        assert_eq!(violating(&lenient(&shapes)), [r#""a""#], "{paths}");
    }
}

#[test]
fn a_parameter_name_is_the_ncname_that_ends_its_path() {
    for (path, name) in [
        ("http://example.org/ns#max", "max"),
        ("http://example.org/ns/max", "max"),
        ("urn:example:max", "max"),
        ("http://example.org/ns/2max", "max"),
        ("http://example.org/ns/max%20len", "len"),
        ("http://example.org/ns/größe", "größe"),
        ("http://example.org/ns/_x1", "_x1"),
        // The character after the first colon cannot start a local name.
        ("urn:max", "ax"),
    ] {
        let shapes = component(
            &format!("sh:parameter [ sh:path <{path}> ] ;"),
            &format!("ASK {{ FILTER ($value != ${name}) }}"),
            &format!(r#"<{path}> "a""#),
        );
        assert_well_formed(&shapes);
        assert_eq!(violating(&lenient(&shapes)), [r#""a""#], "{path}");
    }
    for path in [
        "http://example.org/max-len",
        "http://example.org/max.len",
        "http://example.org/12",
        "http://example.org/",
    ] {
        let shapes = component(
            &format!("sh:parameter [ sh:path <{path}> ] ;"),
            "ASK { FILTER ($value != 'a') }",
            &format!("<{path}> true"),
        );
        assert_ill_formed(&shapes, "SPARQL variable name");
        // The validator can still run, because it cannot mention the parameter.
        assert_eq!(violating(&lenient(&shapes)), [r#""a""#], "{path}");
    }
}

#[test]
fn reserved_parameter_names_follow_the_shacl_version() {
    let named = |name: &str| {
        component(
            &format!("sh:parameter [ sh:path ex:{name} ] ;"),
            "ASK { FILTER ($value != 'a') }",
            &format!("ex:{name} \"b\""),
        )
    };
    let rejected = |name: &str| {
        let g = graph(&named(name));
        [
            validate_strict_shacl10(&g, &g).is_err(),
            validate_strict(&g, &g).is_err(),
        ]
    };
    for name in ["this", "value", "path", "PATH"] {
        assert_eq!(rejected(name), [true, true], "{name}");
        assert_ill_formed(&named(name), "reserved");
    }
    for name in ["shapesGraph", "currentShape"] {
        assert_eq!(rejected(name), [true, false], "{name}");
    }
    for name in ["message", "failure"] {
        assert_eq!(rejected(name), [false, true], "{name}");
        assert_eq!(violating(&lenient(&named(name))), [r#""a""#], "{name}");
    }
    assert_eq!(rejected("Path"), [false, false], "names are case-sensitive");
}

/// Colliding names leave open which value a variable has, but the component must not turn
/// into one that every node satisfies.
#[test]
fn a_component_whose_parameters_collide_still_applies() {
    for (parameters, usage) in [
        (
            "[ sh:path ex:not ] , [ sh:path <http://example.com/not> ]",
            r#"ex:not "a" ; <http://example.com/not> "b""#,
        ),
        ("[ sh:path ex:value ]", r#"ex:value "a""#),
        ("[ sh:path ex:this ]", r#"ex:this "a""#),
    ] {
        let parameters = format!("sh:parameter {parameters} ;");
        let shapes = component(&parameters, "ASK { FILTER (false) }", usage);
        assert!(validate_strict(&graph(&shapes), &graph(&shapes)).is_err());
        let report = lenient(&shapes);
        assert_eq!(report.diagnostics.len(), 1, "{parameters}");
        assert_eq!(report.results.len(), 3, "{parameters}");
    }
}

/// Two copies of a document give a component the same blank parameter twice. That leaves
/// no doubt about the value, so the component still applies.
#[test]
fn a_parameter_declared_twice_applies_once() {
    let twice = |first: &str, second: &str| {
        component(
            &format!("sh:parameter [ sh:path ex:not {first} ] , [ sh:path ex:not {second} ] ;"),
            "ASK { FILTER ($value != $not) }",
            r#"ex:not "a""#,
        )
    };
    assert_ill_formed(&twice("", ""), "same parameter name");
    assert_eq!(violating(&lenient(&twice("", ""))), [r#""a""#]);
    // The constraints of both declarations count.
    for shapes in [twice("; sh:in ()", ""), twice("", "; sh:in ()")] {
        let diagnostics = lenient(&shapes).diagnostics;
        assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
    }
    // One optional copy does not make the parameter optional.
    let missing = component(
        "sh:parameter [ sh:path ex:not ; sh:optional true ] , [ sh:path ex:not ] , [ sh:path ex:nor ] ;",
        "ASK { FILTER (false) }",
        r#"ex:nor "a""#,
    );
    assert!(lenient(&missing).conforms);
}

/// The syntax rules for constraints hold in a declaration too, whether or not it is also
/// found as a shape.
#[test]
fn the_constraints_of_a_declaration_are_well_formed() {
    for class in ["sh:Parameter", "sh:PropertyShape"] {
        assert_ill_formed(
            &constrained(&format!("a {class} ; sh:minLength ex:two"), "ex:max 2"),
            "integer-typed literal",
        );
    }
}

#[test]
fn a_constraint_component_is_an_iri() {
    let blank = component(
        "sh:parameter [ sh:path ex:not ] ;",
        "ASK { FILTER ($value != $not) }",
        r#"ex:not "a""#,
    )
    .replace("ex:C a", "_:c a");
    assert_ill_formed(&blank, "must be an IRI");
    assert_eq!(violating(&lenient(&blank)), [r#""a""#]);
}

/// The component `ex:C`, whose sole parameter `ex:max` has the given constraints.
fn constrained(constraints: &str, usage: &str) -> String {
    component(
        &format!("sh:parameter [ a sh:Parameter ; sh:path ex:max ; {constraints} ] ;"),
        "ASK { FILTER (strlen($value) < $max) }",
        usage,
    )
}

/// `sh:Parameter` is a subclass of `sh:PropertyShape`, so a declaration can constrain
/// its values. A shape that breaks such a constraint is ill-formed.
#[test]
fn parameter_values_meet_the_constraints_of_their_declaration() {
    let why = "constraints that its parameter declares";
    for (constraints, good, bad) in [
        ("sh:datatype xsd:integer", "2", "\"2\""),
        ("sh:nodeKind sh:IRI", "ex:a", "2"),
        ("sh:minInclusive 1 ; sh:name \"limit\"", "1", "0"),
        ("sh:minExclusive 1", "2", "1"),
        ("sh:maxInclusive 5", "5", "6"),
        ("sh:maxExclusive 5", "4", "5"),
        ("sh:minLength 2", "10", "9"),
        ("sh:maxLength 1", "9", "10"),
        ("sh:pattern \"^[1-4]\"", "4", "5"),
        ("sh:languageIn ( \"en\" )", "\"a\"@en", "\"a\"@fr"),
        ("sh:singleLine true", "\"a\"", "\"a\\nb\""),
        ("sh:hasValue 3", "3", "4"),
        ("sh:in ( 2 3 )", "3", "4"),
    ] {
        assert_well_formed(&constrained(constraints, &format!("ex:max {good}")));
        assert_ill_formed(&constrained(constraints, &format!("ex:max {bad}")), why);
    }
    // Neither a deactivated constraint or declaration nor an unused component
    // constrains anything.
    for deactivated in [
        "sh:nodeKind sh:IRI ; sh:deactivated true",
        "sh:nodeKind sh:IRI {| sh:deactivated true |}",
    ] {
        assert_well_formed(&constrained(deactivated, "ex:max 0"));
    }
    assert_well_formed(&constrained("sh:hasValue 1", "ex:other 0"));
    // The implementation-defined option to skip the component is not taken.
    assert_eq!(
        lenient(&constrained("sh:minInclusive 1", "ex:max 0"))
            .results
            .len(),
        3
    );
}

/// Constraints that need data, other shapes or queries are not checked, so a value that
/// seems to violate them does not make the shape ill-formed.
#[test]
fn only_constraints_on_the_value_alone_are_checked() {
    for constraint in [
        "sh:class ex:Size",
        "sh:node [ sh:minInclusive 1 ]",
        "sh:property [ sh:path ex:unit ; sh:minCount 1 ]",
        "sh:not [ sh:in ( 0 ) ]",
        "sh:or ( [ sh:in ( 1 ) ] [ sh:in ( 2 ) ] )",
        "sh:qualifiedValueShape [ sh:in ( 1 ) ] ; sh:qualifiedMinCount 1",
        "sh:sparql [ sh:select \"SELECT $this WHERE { }\" ]",
        "ex:max -1",
    ] {
        assert_well_formed(&constrained(constraint, "ex:max 0"));
    }
    assert_well_formed(&constrained("sh:maxCount 1", "ex:max 0, 1"));
}

/// The pattern of a library of components whose declarations use a component that looks
/// up its list in the shapes graph, which only exists during validation.
#[test]
fn a_declaration_can_use_a_component_that_reads_the_shapes_graph() {
    assert_well_formed(
        r#"
        ex:IsIn a sh:ConstraintComponent ;
          sh:parameter [ a sh:Parameter ; sh:path ex:isIn ] ;
          sh:validator [ a sh:SPARQLAskValidator ;
            sh:prefixes [ sh:declare [ sh:prefix "rdf" ;
              sh:namespace "http://www.w3.org/1999/02/22-rdf-syntax-ns#"^^xsd:anyURI ] ] ;
            sh:ask "ASK { GRAPH $shapesGraph { $isIn rdf:rest*/rdf:first $value } }" ] .
        ex:Stem a sh:ConstraintComponent ;
          sh:parameter [ a sh:Parameter ; sh:path ex:stem ; ex:isIn ( "a" "b" ) ] ;
          sh:validator [ a sh:SPARQLAskValidator ;
            sh:ask "ASK { FILTER (STRSTARTS(STR($value), $stem)) }" ] .
        ex:S a sh:NodeShape ; sh:targetNode "abc" ; ex:stem "a" .
        "#,
    );
}

/// Every shape that breaks a declaration is named once, whatever the number of values.
#[test]
fn a_parameter_violation_names_the_shape_and_predicate() {
    let shapes = component(
        "sh:parameter [ sh:path ex:not ; sh:nodeKind sh:Literal ] ;",
        "ASK { FILTER ($value != $not) }",
        "ex:not ex:x, ex:y",
    ) + r#" ex:T a sh:NodeShape ; ex:not ex:z . ex:U a sh:NodeShape ; ex:not "u" . "#;
    let g = graph(&shapes);
    let mut found: Vec<_> = validate_strict(&g, &g)
        .unwrap_err()
        .ill_formed
        .into_iter()
        .map(|c| (c.node.to_string(), c.predicate))
        .collect();
    found.sort();
    let not = || "http://example.org/not".to_string();
    assert_eq!(
        found,
        [
            ("<http://example.org/S>".to_string(), not()),
            ("<http://example.org/T>".to_string(), not()),
        ]
    );
}

/// A vocabulary that declares the parameters of the built-in components may allow fewer
/// values than SHACL does, such as no list of node kinds.
#[test]
fn declarations_of_built_in_parameters_do_not_constrain_shapes() {
    assert_well_formed(
        r#"
        sh:NodeKindConstraintComponent a sh:ConstraintComponent ;
          sh:parameter [ a sh:Parameter ; sh:path sh:nodeKind ; sh:in ( sh:IRI sh:Literal ) ] ;
          sh:validator [ a sh:SPARQLAskValidator ; sh:ask "ASK { }" ] .
        sh:ClassConstraintComponent a sh:ConstraintComponent ;
          sh:parameter [ a sh:Parameter ; sh:path sh:class ; sh:nodeKind sh:IRI ] ;
          sh:validator [ a sh:SPARQLAskValidator ; sh:ask "ASK { }" ] .
        ex:S a sh:NodeShape ; sh:nodeKind ( sh:Literal sh:IRI ) ; sh:class ( ex:A ex:B ) .
        "#,
    );
}

/// An ill-formed declaration says nothing about the shapes that a node expression names.
#[test]
fn a_function_body_checks_shapes_beside_an_ill_formed_declaration() {
    let beside = |name: &str| {
        let parameter = format!("sh:parameter [ sh:path ex:{name} ] ;");
        let shapes = component(&parameter, "ASK { }", "sh:deactivated true")
            + r#"
        @prefix shnex: <http://www.w3.org/ns/shacl-node-expr#> .
        ex:positive a sh:ListParameterExpressionFunction ;
          sh:bodyExpression [ shnex:conformsToShape ( [ shnex:arg 0 ] ex:Positive ) ] .
        ex:Positive a sh:NodeShape ; sh:minInclusive 0 .
        ex:T a sh:NodeShape ; sh:targetNode -1, 1 ;
          sh:sparql [ sh:select "SELECT $this WHERE { FILTER (!<http://example.org/positive>($this)) }" ] .
    "#;
        graph(&shapes)
    };
    // `message` is reserved in SHACL 1.2 only, and `value` collides with `$value`.
    let [message, value] = ["message", "value"].map(beside);
    for report in [
        validate_strict_shacl10(&message, &message).unwrap(),
        validate(&message, &message),
        validate(&value, &value),
    ] {
        let focus: Vec<_> = report.results.iter().map(|r| &r.focus_node).collect();
        assert_eq!(focus, [&oxrdf::Literal::from(-1).into()]);
    }
}

/// Label templates describe a constraint to people. They have a syntax rule, and never
/// supply a result message.
#[test]
fn label_templates_are_strings_and_not_messages() {
    let with = |template: &str| {
        component(
            &format!("sh:labelTemplate {template} ; sh:parameter [ sh:path ex:not ] ;"),
            "ASK { FILTER ($value != $not) }",
            r#"ex:not "a""#,
        )
    };
    for template in [
        r#""Is not {$not}""#,
        r#""Is not {?not}"@en, "N'est pas {$not}"@fr"#,
        r#""Is not {$not}"@en--ltr"#,
        r#""Names an {$undeclared} variable""#,
    ] {
        let shapes = with(template);
        assert_well_formed(&shapes);
        let report = lenient(&shapes);
        assert_eq!(report.results.len(), 1);
        assert!(report.results[0].messages.is_empty());
        assert!(!report.to_turtle().contains("Is not"));
    }
    for template in ["ex:label", "1", "[]", r#""<b>x</b>"^^rdf:HTML"#] {
        assert_ill_formed(&with(template), "sh:labelTemplate");
    }
    assert_eq!(lenient(&with("1")).results.len(), 1);
}

/// A `sh:hasValue` needs one of the values, and any other constraint all of them.
#[test]
fn each_of_several_values_meets_the_constraints_of_the_declaration() {
    let several = |values: &str| {
        component(
            "sh:parameter [ sh:path ex:not ; sh:hasValue 3 ; sh:minInclusive 1 ] ;",
            "ASK { FILTER ($value != $not) }",
            &format!("ex:not {values}"),
        )
    };
    assert_well_formed(&several("1, 2, 3"));
    assert_ill_formed(&several("1, 2"), "violates the constraints");
    assert_ill_formed(&several("3, 2, 0"), "violates the constraints");
}

/// Components that share a parameter each get a constraint per value, up to a limit that
/// is reported.
#[test]
fn many_values_of_a_shared_parameter_are_limited() {
    let shapes = |n: usize| {
        let components: String = (0..n)
            .map(|i| {
                format!(
                    r#"ex:C{i} a sh:ConstraintComponent ; sh:parameter [ sh:path ex:not ] ;
                         sh:validator [ sh:ask "ASK {{ FILTER ($value != $not) }}" ] ."#
                )
            })
            .collect();
        let values: Vec<String> = (0..n).map(|i| i.to_string()).collect();
        let values = values.join(", ");
        // The limit is not one for paths.
        let path = "ex:P a sh:PropertyShape ; sh:path [ sh:inversePath ex:p ] ; \
                      sh:minCount 1 ; sh:targetNode ex:x .";
        graph(&format!(
            "{components} ex:S a sh:NodeShape ; ex:not {values} . {path}"
        ))
    };
    let small = shapes(20);
    assert_eq!(validate_strict(&small, &small).unwrap().results.len(), 1);
    let large = shapes(400);
    let failure = validate_strict(&large, &large).expect_err("too many constraints");
    assert!(failure.ill_formed[0].message.contains("too many values"));
    let report = validate(&large, &large);
    assert!(!report.diagnostics.is_empty());
    assert_eq!(report.results.len(), 1);
}

/// Declarations that share one list are checked up to a limit that is reported, wherever
/// the declaration is and also if it is a shape in its own right.
#[test]
fn many_uses_of_a_shared_list_are_limited() {
    let shapes = |n: usize| {
        let parameters: String = (0..n)
            .map(|i| {
                let optional = i > 0;
                // The limit is reached at one of these.
                let shape = if i >= 300 { "a sh:PropertyShape ;" } else { "" };
                format!(
                    "sh:parameter [ {shape} sh:path ex:p{i} ; sh:in _:l0 ; \
                       sh:optional {optional} ] ;"
                )
            })
            .collect();
        let list: String = (0..n)
            .map(|i| {
                let next = match i + 1 {
                    next if next == n => "rdf:nil".to_string(),
                    next => format!("_:l{next}"),
                };
                format!("_:l{i} rdf:first {i} ; rdf:rest {next} .\n")
            })
            .collect();
        let usage = "ex:p0 0";
        graph(&format!(
            "{list} {}",
            component(&parameters, "ASK {}", usage)
        ))
    };
    let small = shapes(20);
    assert!(validate_strict(&small, &small).is_ok());
    let large = shapes(330);
    let failure = validate_strict(&large, &large).expect_err("too many members");
    let message = "too many values to check";
    assert!(failure
        .ill_formed
        .iter()
        .any(|c| c.message.contains(message)));
}

/// A shape can reach itself through a property while it uses a component. That ends, and
/// gives the answers of a Core constraint in place of the component.
#[test]
fn a_component_in_a_recursive_shape_is_checked_like_a_core_constraint() {
    let results = |target: &str, constraint: &str| {
        let shapes = format!(
            r#"ex:C a sh:ConstraintComponent ; sh:parameter [ sh:path ex:not ] ;
                 sh:validator [ a sh:SPARQLAskValidator ; sh:ask "ASK {{ FILTER ($value != $not) }}" ] .
               ex:S a sh:NodeShape ; sh:targetNode {target} ; {constraint} ;
                 sh:property [ sh:path ex:knows ; sh:node ex:S ] .
               ex:a ex:knows ex:b . ex:b ex:knows ex:c . ex:c ex:knows ex:a . ex:d ex:knows ex:e ."#
        );
        assert_well_formed(&shapes);
        let report = lenient(&shapes);
        let mut found: Vec<_> = report
            .results
            .iter()
            .map(|r| {
                let node = r.focus_node.to_string();
                let nested = r.source_component.ends_with("#NodeConstraintComponent");
                (node, if nested { "through ex:knows" } else { "itself" })
            })
            .collect();
        found.sort();
        found
    };
    let iri = |name: &str| format!("<http://example.org/{name}>");
    for (forbidden, others) in [
        ("ex:a", "ex:b ex:c ex:d ex:e"),
        ("ex:b", "ex:a ex:c ex:d ex:e"),
        ("ex:c", "ex:a ex:b ex:d ex:e"),
        ("ex:e", "ex:a ex:b ex:c ex:d"),
    ] {
        for target in ["ex:a", "ex:a , ex:b , ex:c , ex:d"] {
            let found = results(target, &format!("ex:not {forbidden}"));
            let core = results(target, &format!("sh:in ( {others} )"));
            assert_eq!(found, core, "{forbidden} from {target}");
            let through = (iri("a"), "through ex:knows");
            assert_eq!(found.contains(&through), forbidden != "ex:e");
            assert_eq!(
                found.contains(&(iri("a"), "itself")),
                forbidden == "ex:a",
                "{forbidden} from {target}"
            );
        }
    }
    assert_eq!(results("ex:a", "ex:not ex:e"), []);
    let found = results("ex:d", "ex:not ex:e");
    assert_eq!(found, [(iri("d"), "through ex:knows")]);
}

/// The declaration of a parameter can use the component that it belongs to.
#[test]
fn a_declaration_can_use_its_own_component() {
    let shapes = component(
        r#"sh:parameter [ a sh:PropertyShape ; sh:path ex:not ; ex:not "c" ] ;"#,
        "ASK { FILTER ($value != $not) }",
        r#"ex:not "a""#,
    );
    assert_well_formed(&shapes);
    assert_eq!(violating(&lenient(&shapes)), [r#""a""#]);
}
