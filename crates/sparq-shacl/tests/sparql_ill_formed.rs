//! The syntax rules of SHACL 1.2 SPARQL Extensions for queries and prefix declarations: a
//! query that breaks one is on record, so that no constraint goes missing without a word.

use sparq_core::Graph;
use sparq_shacl::{validate, validate_strict};

fn graph(text: &str) -> Graph {
    let prefixes = "@prefix sh: <http://www.w3.org/ns/shacl#> .
        @prefix owl: <http://www.w3.org/2002/07/owl#> .
        @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
        @prefix ex: <http://example.org/> .\n";
    Graph::load_str(&format!("{prefixes}{text}"), "turtle").unwrap()
}

/// How many results `ex:x` gets, and what is on record: `predicate: message`.
fn checked(shapes: &str) -> (usize, Vec<String>) {
    let data = graph("ex:x ex:p 1, 2; ex:q 3 .");
    let shapes = graph(shapes);
    let report = validate(&data, &shapes);
    let recorded: Vec<_> = match validate_strict(&data, &shapes) {
        Ok(_) => Vec::new(),
        Err(failure) => {
            assert!(failure.pre_binding.is_empty(), "{:?}", failure.pre_binding);
            let local = |iri: &str| iri.rsplit('#').next().unwrap().to_owned();
            let line = |i: &sparq_shacl::IllFormedConstruct| {
                format!("{}: {}", local(&i.predicate), i.message)
            };
            failure.ill_formed.iter().map(line).collect()
        }
    };
    assert_eq!(report.diagnostics.len(), recorded.len());
    (report.results.len(), recorded)
}

/// The one record of `shapes`, and the number of results.
#[track_caller]
fn one(shapes: &str) -> (usize, String) {
    let (results, mut recorded) = checked(shapes);
    assert_eq!(recorded.len(), 1, "{shapes}\n{recorded:?}");
    (results, recorded.remove(0))
}

/// `ex:S` on the values of `ex:p` with a component that has `validators`.
fn component(validators: &str) -> String {
    format!(
        "ex:S sh:targetNode ex:x; sh:property [sh:path ex:p; ex:limit 1] .
         ex:C a sh:ConstraintComponent; sh:parameter [sh:path ex:limit]; {validators} ."
    )
}

/// A node shape, and a property shape for `ex:p`, with the constraint `sparql`.
fn constraint(on_property: bool, sparql: &str) -> String {
    let path = if on_property { "sh:path ex:p;" } else { "" };
    format!("ex:S sh:targetNode ex:x; {path} sh:sparql [{sparql}] .")
}

const ASK: &str = "sh:ask 'ASK { FILTER($value <= $limit) }'";
const SELECT: &str =
    "sh:select 'SELECT $this ?value { $this $PATH ?value FILTER(?value > $limit) }'";

#[test]
fn a_well_formed_component_has_no_record() {
    for validators in [
        format!("sh:validator [{ASK}]"),
        format!("sh:propertyValidator [{SELECT}]"),
        // A validator can serve both kinds of shapes.
        format!("sh:validator ex:v; sh:propertyValidator ex:v . ex:v {ASK}; {SELECT}"),
        // Any of the values can be used.
        format!("sh:validator [{ASK}], [{ASK}; sh:message 'other']"),
    ] {
        let found = checked(&component(&validators));
        assert_eq!(found, (1, vec![]), "{validators}");
    }
    // Without a validator for a kind of shape, its constraints are ignored.
    let none = component(&format!("sh:nodeValidator [{SELECT}]"));
    assert_eq!(checked(&none), (0, vec![]));
}

#[test]
fn a_validator_that_cannot_run_is_on_record() {
    let query = "the query of a validator must parse as the ASK or SELECT query it is given as";
    for (slot, validator, expected) in [
        ("validator", "sh:ask 'ASK { FILTER('", query),
        ("validator", "sh:ask 'SELECT ?value { }'", query),
        (
            "validator",
            "sh:ask 'ASK { FILTER($value <= ex:one) }'",
            query,
        ),
        ("propertyValidator", "sh:select 'ASK { }'", query),
        ("nodeValidator", "sh:select 'SELECT'", query),
        (
            "validator",
            "sh:message 'no query'",
            "a validator must have an sh:ask or sh:select query",
        ),
        (
            "propertyValidator",
            "sh:select ex:query",
            "a validator must have an sh:ask or sh:select query",
        ),
    ] {
        let (results, record) = one(&component(&format!("sh:{slot} [{validator}]")));
        assert_eq!((results, record), (0, format!("{slot}: {expected}")));
    }
    // One that runs does not hide the other, in any order.
    for validators in [
        format!("sh:validator [sh:ask 'no'], [{ASK}]"),
        format!("sh:validator [{ASK}]; sh:propertyValidator [sh:select 'no']"),
    ] {
        assert_eq!(one(&component(&validators)).0, 1, "{validators}");
    }
}

/// A validator that breaks the pre-binding rules is a failure of its component. The others
/// don't run instead of it.
#[test]
fn a_failure_in_one_validator_stops_the_component() {
    let minus = SELECT.replace("FILTER", "MINUS { $this ?none $value } FILTER");
    let shapes = graph(&component(&format!(
        "sh:validator [{ASK}]; sh:propertyValidator [{minus}]"
    )));
    let data = graph("ex:x ex:p 1, 2 .");
    let report = validate(&data, &shapes);
    assert_eq!((report.results.len(), report.diagnostics.len()), (0, 1));
    let failure = validate_strict(&data, &shapes).unwrap_err();
    assert_eq!((failure.ill_formed.len(), failure.pre_binding.len()), (0, 1));
}

#[test]
fn a_validator_of_the_other_kind_runs_but_is_on_record() {
    let kind = "sh:validator is for ASK queries, sh:nodeValidator and sh:propertyValidator are for SELECT queries";
    let select = one(&component(&format!("sh:validator [{SELECT}]")));
    assert_eq!(select, (1, format!("validator: {kind}")));
    let ask = one(&component(&format!("sh:propertyValidator [{ASK}]")));
    assert_eq!(ask, (1, format!("propertyValidator: {kind}")));
}

#[test]
fn a_query_must_be_one_plain_string() {
    let message = "a query must be given as one string without a language tag";
    let query = "SELECT $this { $this ex:q 3 }";
    let prefixes =
        "ex:o a owl:Ontology; sh:declare [sh:prefix 'ex'; sh:namespace 'http://example.org/'] .";
    for value in [
        format!("'{query}'@en"),
        format!("'{query}'^^xsd:token"),
        format!("'{query}', '{query} '"),
    ] {
        let shapes = constraint(false, &format!("sh:select {value}")) + prefixes;
        assert_eq!(one(&shapes), (1, format!("select: {message}")));
        let value = value.replace("$this", "?s");
        let target =
            format!("ex:S sh:targetNode [sh:select {value}]; sh:nodeKind sh:Literal . {prefixes}");
        assert_eq!(one(&target), (1, format!("select: {message}")));
    }
    let ask = one(&component(
        "sh:validator [sh:ask 'ASK { FILTER($value < 2) }'@en]",
    ));
    assert_eq!(ask, (1, format!("ask: {message}")));
}

#[test]
fn a_select_query_must_project_this() {
    let message = "the query must project the variable this";
    let select =
        |vars: &str| format!("sh:select 'SELECT {vars} {{ $this ?p ?value FILTER(?value > 1) }}'");
    for (vars, results) in [("?value", 2), ("DISTINCT ?value", 2), ("(?value AS ?v)", 2)] {
        let found = one(&constraint(false, &select(vars)));
        assert_eq!(found, (results, format!("select: {message}")), "{vars}");
    }
    for vars in ["$this", "*", "DISTINCT $this ?value", "?value ?this"] {
        assert_eq!(
            checked(&constraint(false, &select(vars))).1,
            Vec::<String>::new()
        );
    }
    let limited = "sh:select 'SELECT DISTINCT $this { $this ?p ?o } ORDER BY ?o LIMIT 1'";
    assert_eq!(checked(&constraint(false, limited)), (1, vec![]));
    let (_, record) = one(&component(&format!(
        "sh:propertyValidator [{}]",
        select("?value")
    )));
    assert_eq!(record, format!("propertyValidator: {message}"));
}

#[test]
fn the_variable_path_is_a_predicate_and_nothing_else() {
    let message = "the variable PATH can only be the predicate of a triple pattern";
    for body in [
        "$this $PATH ?v",
        "$this $PATH ?v . ?w ?PATH ?v",
        "$this ?p ?v FILTER EXISTS { $this $PATH ?v }",
        "$this ?PATHS ?PATHS",
        "$this ?p ?v FILTER(?v != \"$PATH_\")",
    ] {
        for on_property in [true, false] {
            let sparql = format!("sh:select '''SELECT $this {{ {body} }}'''");
            assert_eq!(
                checked(&constraint(on_property, &sparql)).1,
                Vec::<String>::new(),
                "{body}"
            );
        }
        let validator = format!("sh:propertyValidator [sh:select '''SELECT * {{ {body} }}''']");
        assert_eq!(
            checked(&component(&validator)).1,
            Vec::<String>::new(),
            "{body}"
        );
    }
    for body in [
        "$PATH ?p ?v",
        "$PATH ?p $PATH",
        "$this ?p $PATH",
        "$this ?p ?v FILTER(?p = $PATH)",
        "$this ?p ?v FILTER EXISTS { ?s ?PATH ?o . $this ?p $PATH }",
        "$this ?p ?v OPTIONAL { $this $PATH ?v FILTER(isIRI($PATH)) }",
        "$this ?p ?v BIND(STR($PATH) AS ?text)",
        "$this ?p ?v FILTER(<<( $PATH ?p ?v )>> != ?v)",
        "$this ?p ?v . ?r ?reifies <<( ?s ?p $PATH )>>",
        "$this <http://example.org/q>+ $PATH",
        "GRAPH $PATH { $this ?p ?v }",
    ] {
        let sparql = format!("sh:select '''SELECT $this {{ {body} }}'''");
        // On a node shape it is a variable, which the rule applies to as well.
        let (_, record) = one(&constraint(false, &sparql));
        assert_eq!(record, format!("select: {message}"), "{body}");
        let (_, record) = one(&component(&format!("sh:propertyValidator [{sparql}]")));
        assert_eq!(record, format!("propertyValidator: {message}"), "{body}");
    }
    // A component can't put the path of a shape there.
    for body in [
        "$this ?p ?v BIND(1 AS ?PATH)",
        "VALUES ?PATH { 1 } $this ?p ?v",
        "$this ?p ?v { SELECT ?s { ?s ?PATH ?o } GROUP BY ?s ?PATH }",
        "$this ?p ?v { SELECT (COUNT(?o) AS ?PATH) { ?s ?p ?o } }",
    ] {
        let sparql = format!("sh:select '''SELECT $this {{ {body} }}'''");
        let (_, record) = one(&constraint(false, &sparql));
        assert_eq!(record, format!("select: {message}"), "{body}");
    }
    for body in [
        "$this ?p $PATH",
        "$this ?p ?v FILTER(?p = $PATH)",
        "$this $PATH/ex:q? ?v",
    ] {
        let prefix =
            "sh:prefixes [sh:declare [sh:prefix 'ex'; sh:namespace 'http://example.org/']]";
        let sparql = format!("{prefix}; sh:select 'SELECT $this {{ {body} }}'");
        let (_, record) = one(&constraint(true, &sparql));
        assert_eq!(record, format!("select: {message}"), "{body}");
    }
}

/// A query that lets the path stand for a term does not parse. Asking about every
/// predicate instead would give wrong results.
#[test]
fn a_component_that_cannot_use_the_path_of_a_shape_is_skipped() {
    let select = "sh:propertyValidator [sh:select 'SELECT $this ?PATH { $this $PATH ?value }']";
    let shapes = component(select).replace("sh:path ex:p", "sh:path (ex:p ex:q)");
    let message = "path: a constraint component cannot use this path in its query";
    assert_eq!(one(&shapes), (0, message.to_owned()));
    // A shape without a path of its own does not need it.
    let node_shape = format!(
        "ex:S sh:targetNode ex:x; ex:limit 1 .
         ex:C a sh:ConstraintComponent; sh:parameter [sh:path ex:limit]; {} .",
        select.replace("propertyValidator", "nodeValidator")
    );
    assert_eq!(checked(&node_shape), (3, vec![]));
}

#[test]
fn a_node_expression_must_project_one_variable() {
    let shape =
        |expression: &str| format!("ex:S sh:targetNode [{expression}]; sh:nodeKind sh:Literal .");
    let message = "the sh:select of a SPARQL-based node expression must project one variable";
    // The first one is used.
    let two = one(&shape("sh:select 'SELECT ?s ?o { ?s ?p ?o }'"));
    assert_eq!(two, (1, format!("select: {message}")));
    let all = one(&shape("sh:select 'SELECT DISTINCT * { ?s ?p ?o }'"));
    assert_eq!(all.1, format!("select: {message}"));
    let both = one(&shape(
        "sh:select 'SELECT ?s { ?s ?p ?o }'; sh:sparqlExpr '1'",
    ));
    let message = "a node expression has sh:select or sh:sparqlExpr, not both";
    assert_eq!(both, (1, format!("sparqlExpr: {message}")));
    assert_eq!(
        checked(&shape("sh:select 'SELECT ?s { ?s ?p ?o }'")),
        (1, vec![])
    );
}

const USE_EX: &str = "sh:select 'SELECT $this { $this ex:q 3 }'";

#[test]
fn a_prefix_has_one_namespace() {
    let declare =
        |namespace: &str| format!("sh:declare [sh:prefix 'ex'; sh:namespace {namespace}]");
    let right = declare("'http://example.org/'^^xsd:anyURI");
    let other = declare("'http://example.org/other#'");
    let message = "prefix: the prefix of this declaration also has another namespace";
    // Reached from one constraint, directly and through an import.
    for declarations in [
        format!("ex:one {right}, [sh:prefix 'ex'; sh:namespace 'http://example.org/other#'] ."),
        format!("ex:one {right}; owl:imports ex:two . ex:two {other} ."),
    ] {
        let shapes = constraint(false, &format!("{USE_EX}; sh:prefixes ex:one")) + &declarations;
        assert_eq!(one(&shapes).1, message, "{declarations}");
    }
    let ontologies = format!("ex:one a owl:Ontology; {right} . ex:two a sh:ShapesGraph; {other} .");
    assert_eq!(one(&(constraint(false, USE_EX) + &ontologies)).1, message);

    // The same one twice is fine, and so is another one that no query reaches.
    let twice = format!("ex:one {right}; owl:imports ex:two . ex:two {right} . ex:three {other} .");
    let shapes = constraint(false, &format!("{USE_EX}; sh:prefixes ex:one")) + &twice;
    assert_eq!(checked(&shapes), (1, vec![]));
    // The prefixes of a validator take the place of the default ones.
    let validator = format!("sh:nodeValidator [{USE_EX}; sh:prefixes ex:one]");
    let shapes =
        component(&validator).replace("sh:property [sh:path ex:p; ex:limit 1]", "ex:limit 1");
    assert_eq!(checked(&(shapes.clone() + &ontologies)), (1, vec![]));
    // Those of the component count too.
    let own = shapes.replace("ex:C a", "ex:C sh:prefixes ex:three; a");
    let more =
        format!("{ontologies} ex:three sh:declare [sh:prefix 'three'; sh:namespace 'urn:3'] .");
    assert_eq!(checked(&(own.clone() + &more)), (1, vec![]));
    assert_eq!(
        one(&(own.replace("ex:three", "ex:two") + &ontologies)).1,
        message
    );
}

#[test]
fn a_prefix_declaration_has_one_prefix_and_one_namespace() {
    let message = "declare: a prefix declaration must have one sh:prefix string and one sh:namespace string or xsd:anyURI";
    let right = "[sh:prefix 'ex'; sh:namespace 'http://example.org/']";
    for (declaration, results) in [
        // The query does not need these.
        ("[sh:prefix 'a']", 1),
        ("[sh:namespace 'http://example.org/']", 1),
        ("[sh:prefix ex:a; sh:namespace 'http://example.org/']", 1),
        (
            "[sh:prefix 'a', 'b'; sh:namespace 'http://example.org/']",
            1,
        ),
        (
            "[sh:prefix 'a'; sh:namespace 'http://example.org/', 'http://example.org/b']",
            1,
        ),
        ("[sh:prefix 'a'@en; sh:namespace 'http://example.org/']", 1),
        ("[sh:prefix 'a'; sh:namespace 'http://example.org/'@en]", 1),
        // An IRI is used as if it were a string.
        ("[sh:prefix 'a'; sh:namespace ex:]", 1),
    ] {
        let shapes = constraint(false, &format!("{USE_EX}; sh:prefixes ex:one"));
        let found = one(&format!(
            "{shapes} ex:one sh:declare {right}, {declaration} ."
        ));
        assert_eq!(found, (results, message.to_owned()), "{declaration}");
    }
}

/// A shape inside a node expression is read when the expression is evaluated.
#[test]
fn a_shape_inside_a_node_expression_is_checked_too() {
    use sparq_shacl::{eval_node_expression_result, Scope};
    let conforming = |select: &str| {
        let shapes = graph(&format!(
            "ex:E ex:is [ sh:nodes ex:x; sh:filterShape [
                sh:property [ sh:path ex:none; sh:values [ sh:select '{select}' ]; sh:in (1) ] ] ] ."
        ));
        let ex = |name: &str| oxrdf::NamedNode::new_unchecked(format!("http://example.org/{name}"));
        let expression = sparq_shacl::view::GraphView::new(&shapes)
            .object(&ex("E").into(), ex("is").as_str())
            .unwrap();
        let focus = ex("x").into();
        eval_node_expression_result(&graph(""), &shapes, &expression, &focus, &Scope::default())
    };
    assert_eq!(conforming("SELECT (1 AS ?one) { }").unwrap().len(), 1);
    assert_eq!(conforming("SELECT (2 AS ?two) { }").unwrap().len(), 0);
    assert!(conforming("SELECT (1 AS ?one) {").is_err());
    assert!(conforming("SELECT (1 AS ?one) (2 AS ?two) { }").is_err());
}
