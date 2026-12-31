//! (sq-lsp7k.2.3) Validation results as rows of `SERVICE <urn:sparq:shacl:validate>`.
#![cfg(feature = "validate-service")]

use oxrdf::Term;
use sparq_core::Graph;
use sparq_engine::{query, with_local_services, LocalServiceRegistry, QueryBudget};
use sparq_shacl::service::ValidateService;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

const PREFIXES: &str = "PREFIX sh: <http://www.w3.org/ns/shacl#> PREFIX ex: <http://ex.org/> ";
const TTL: &str = "@prefix sh: <http://www.w3.org/ns/shacl#> . @prefix ex: <http://ex.org/> .
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> . ";

const DATA: &str = r#"
    ex:ann a ex:Person ; ex:team ex:red ; ex:name "Ann" ; ex:age 30 .
    ex:bob a ex:Person ; ex:team ex:red ; ex:age "old" .
    ex:cat a ex:Person ; ex:team ex:blue ; ex:age 20 , "young" ; ex:name "Cat" .
    ex:dan a ex:Robot .
"#;

/// Violations: bob has no name (Violation); bob's and cat's ages (Warning, two
/// messages); dan is a robot (node shape, so no path).
const SHAPES: &str = r#"
    ex:PersonShape sh:targetClass ex:Person ; sh:property ex:NameShape , ex:AgeShape .
    ex:NameShape sh:path ex:name ; sh:minCount 1 .
    ex:AgeShape sh:path ex:age ; sh:datatype xsd:integer ; sh:severity sh:Warning ;
        sh:message "not a number"@en , "keine Zahl"@de .
    ex:RobotShape sh:targetClass ex:Robot ; sh:class ex:Person .
"#;

fn ttl(body: &str) -> Arc<Graph> {
    Arc::new(Graph::load_str(&format!("{TTL}{body}"), "turtle").unwrap())
}

fn run(data: &Graph, service: ValidateService, select: &str) -> Result<Vec<String>, String> {
    let mut services = LocalServiceRegistry::new();
    service.register(&mut services);
    let result = with_local_services(&services, || query(data, &format!("{PREFIXES}{select}")))?;
    let cell = |t: &Option<Term>| {
        t.as_ref()
            .map_or("-".into(), |t| t.to_string().replace("http://ex.org/", ""))
    };
    let mut rows: Vec<String> = result
        .rows
        .iter()
        .map(|r| r.iter().map(cell).collect::<Vec<_>>().join(" "))
        .collect();
    rows.sort();
    Ok(rows)
}

fn ask(select: &str) -> Vec<String> {
    let data = ttl(DATA);
    let service = ValidateService::new(data.clone()).with_shapes(ttl(SHAPES));
    run(&data, service, select).unwrap()
}

fn refused(group: &str) -> String {
    let data = ttl(DATA);
    let service = ValidateService::new(data.clone()).with_shapes(ttl(SHAPES));
    let select = format!("SELECT * {{ SERVICE <urn:sparq:shacl:validate> {{ {group} }} }}");
    run(&data, service, &select).unwrap_err()
}

#[test]
fn one_row_per_result_with_absent_cells_unbound() {
    let rows = ask(
        "SELECT ?f ?p ?c ?val ?s { SERVICE <urn:sparq:shacl:validate> {
        ?v a sh:ValidationResult ; sh:focusNode ?f ; sh:resultPath ?p ; sh:value ?val ;
           sh:sourceConstraintComponent ?c ; sh:sourceShape ?s } }",
    );
    let sh = |c: &str| format!("<http://www.w3.org/ns/shacl#{c}ConstraintComponent>");
    assert_eq!(
        rows,
        [
            format!("<bob> <age> {} \"old\" <AgeShape>", sh("Datatype")),
            format!("<bob> <name> {} - <NameShape>", sh("MinCount")),
            format!("<cat> <age> {} \"young\" <AgeShape>", sh("Datatype")),
            format!("<dan> - {} <dan> <RobotShape>", sh("Class")),
        ]
    );
}

#[test]
fn results_join_filter_and_aggregate() {
    assert_eq!(
        ask("SELECT ?t (COUNT(?v) AS ?n) {
            SERVICE <urn:sparq:shacl:validate> { ?v sh:focusNode ?f } ?f ex:team ?t } GROUP BY ?t"),
        [
            "<blue> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer>",
            "<red> \"2\"^^<http://www.w3.org/2001/XMLSchema#integer>"
        ]
    );
    assert_eq!(
        ask("SELECT ?s (COUNT(?v) AS ?n) {
            SERVICE <urn:sparq:shacl:validate> { ?v sh:resultSeverity ?s } } GROUP BY ?s"),
        [
            "<http://www.w3.org/ns/shacl#Violation> \"2\"^^<http://www.w3.org/2001/XMLSchema#integer>",
            "<http://www.w3.org/ns/shacl#Warning> \"2\"^^<http://www.w3.org/2001/XMLSchema#integer>"
        ]
    );
    assert_eq!(
        ask(
            "SELECT ?f { SERVICE <urn:sparq:shacl:validate> { ?v sh:focusNode ?f ; sh:value ?x }
            FILTER(isLiteral(?x) && STRLEN(?x) > 3) }"
        ),
        ["<cat>"]
    );
    // People without any result.
    assert_eq!(
        ask("SELECT ?f { ?f a ex:Person FILTER NOT EXISTS {
            SERVICE <urn:sparq:shacl:validate> { ?v sh:focusNode ?f } } }"),
        ["<ann>"]
    );
}

#[test]
fn constants_blank_nodes_and_repeated_variables_are_tests() {
    let focus = |rest: &str| {
        ask(&format!(
            "SELECT ?f {{ SERVICE <urn:sparq:shacl:validate> {{ ?v sh:focusNode ?f ; {rest} }} }}"
        ))
    };
    assert_eq!(focus("sh:resultSeverity sh:Warning"), ["<bob>", "<cat>"]);
    assert_eq!(focus("sh:resultPath ex:name"), ["<bob>"]);
    assert_eq!(focus("sh:value \"young\""), ["<cat>"]);
    assert_eq!(
        focus("sh:resultMessage \"keine Zahl\"@de"),
        ["<bob>", "<cat>"]
    );
    assert_eq!(focus("sh:resultMessage \"keine Zahl\""), [""; 0]);
    assert_eq!(focus("a sh:ValidationReport"), [""; 0]);
    assert_eq!(focus("sh:resultPath []"), ["<bob>", "<bob>", "<cat>"]);
    // An absent value fails the test. It is not compatible with the focus node.
    assert_eq!(focus("sh:value ?f"), ["<dan>"]);
    assert_eq!(focus("sh:value _:b ; sh:focusNode _:b"), ["<dan>"]);
    // A group without variables still matches once for each result.
    let rows = ask("SELECT ?x { VALUES ?x { ex:x } SERVICE <urn:sparq:shacl:validate> { [] sh:focusNode ex:bob } }");
    assert_eq!(rows, ["<x>", "<x>"]);
}

#[test]
fn a_group_that_is_not_understood_is_an_error() {
    let predicate = refused("?v sh:focusNode ?f ; sh:resultpath ?p");
    assert!(
        predicate.contains("shacl#resultpath> is not supported"),
        "{predicate}"
    );
    for (group, why) in [
        (
            "?v sh:focusNode ?f OPTIONAL { ?v sh:value ?x }",
            "flat list",
        ),
        ("?v sh:focusNode ?f FILTER(?f = ex:bob)", "flat list"),
        ("?v sh:focusNode|sh:value ?f", "flat list"),
        ("", "the group is empty"),
        ("?v ?p ?o", "?p is not an IRI"),
        ("?v sh:focusNode/ex:name ?n", "differ"),
        (
            "?v sh:focusNode ?f . ?w sh:focusNode ?f",
            "?v and ?w differ",
        ),
        ("ex:bob sh:value ?x", "is not a variable"),
        ("?v sh:shapesGraph ?g", "needs the IRI of a graph"),
        ("?v sh:shapesGraph ex:a , ex:b", "two shapes graphs"),
        (
            "?v sh:shapesGraph ex:none",
            "no shapes graph <http://ex.org/none>",
        ),
    ] {
        let error = refused(group);
        assert!(error.contains(why), "{group}: {error}");
    }
    assert_eq!(
        ask("SELECT ?x { VALUES ?x { 1 } SERVICE SILENT <urn:sparq:shacl:validate> { ?v ex:p ?o } }").len(),
        1
    );
}

#[test]
fn conforming_data_gives_no_rows() {
    let data = ttl("ex:ann a ex:Person ; ex:name \"Ann\" .");
    let service = || ValidateService::new(data.clone()).with_shapes(ttl(SHAPES));
    let group = "SERVICE <urn:sparq:shacl:validate> { ?v sh:focusNode ?f }";
    assert!(run(&data, service(), &format!("SELECT * {{ {group} }}"))
        .unwrap()
        .is_empty());
    let count = run(
        &data,
        service(),
        &format!("SELECT (COUNT(*) AS ?n) {{ {group} }}"),
    )
    .unwrap();
    assert_eq!(count, ["\"0\"^^<http://www.w3.org/2001/XMLSchema#integer>"]);
}

#[test]
fn messages_give_one_row_each_and_the_result_node_identifies_the_result() {
    let rows = ask("SELECT ?f ?m { SERVICE <urn:sparq:shacl:validate> {
        ?v sh:focusNode ?f ; sh:resultMessage ?m } FILTER(LANG(?m) != '') }");
    assert_eq!(
        rows,
        [
            "<bob> \"keine Zahl\"@de",
            "<bob> \"not a number\"@en",
            "<cat> \"keine Zahl\"@de",
            "<cat> \"not a number\"@en"
        ]
    );
    let counts = ask(
        "SELECT (COUNT(?m) AS ?rows) (COUNT(DISTINCT ?v) AS ?results) {
        SERVICE <urn:sparq:shacl:validate> { ?v sh:resultMessage ?m } }",
    );
    assert!(
        counts[0].starts_with("\"6\"") && counts[0].contains(" \"4\""),
        "{counts:?}"
    );
    // Two groups agree on the result node, so they join result by result.
    let joined = ask(
        "SELECT ?f ?s { SERVICE <urn:sparq:shacl:validate> { ?v sh:focusNode ?f }
        SERVICE <urn:sparq:shacl:validate> { ?v sh:sourceShape ?s } }",
    );
    assert_eq!(
        joined,
        [
            "<bob> <AgeShape>",
            "<bob> <NameShape>",
            "<cat> <AgeShape>",
            "<dan> <RobotShape>"
        ]
    );
}

#[test]
fn shapes_come_from_a_named_graph_and_paths_are_its_nodes() {
    let trig = format!(
        "{TTL} ex:a ex:knows ex:b . ex:b ex:knows ex:c . ex:c a ex:Bad .
        ex:shapes {{ ex:S sh:targetNode ex:a ; sh:property _:prop .
            _:prop sh:path _:path ; sh:not [ sh:class ex:Bad ] .
            _:path sh:oneOrMorePath ex:knows . }}
        ex:open {{ ex:T sh:targetNode ex:b ; sh:property [
            sh:path [ sh:inversePath ex:knows ] ; sh:minCount 2 ] . }}"
    );
    let data = Arc::new(Graph::load_dataset(&trig, "trig").unwrap());
    let run = |select: &str| run(&data, ValidateService::new(data.clone()), select);
    let rows = run("SELECT ?f ?x ?step (isBlank(?p) AS ?blank) {
        SERVICE <urn:sparq:shacl:validate> {
            ?v sh:shapesGraph ex:shapes ; sh:focusNode ?f ; sh:value ?x ; sh:resultPath ?p ;
               sh:sourceShape ?s }
        GRAPH ex:shapes { ?s sh:path ?p . ?p sh:oneOrMorePath ?step } }")
    .unwrap();
    assert_eq!(
        rows,
        ["<a> <c> <knows> \"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>"]
    );
    // Each group uses the shapes it names.
    let both = run("SELECT ?f ?g { SERVICE <urn:sparq:shacl:validate> { ?v sh:shapesGraph ex:shapes ; sh:focusNode ?f }
        SERVICE <urn:sparq:shacl:validate> { ?w sh:shapesGraph ex:open ; sh:focusNode ?g } }").unwrap();
    assert_eq!(both, ["<a> <b>"]);
    let error =
        run("SELECT * { SERVICE <urn:sparq:shacl:validate> { ?v sh:focusNode ?f } }").unwrap_err();
    assert!(error.contains("no shapes"), "{error}");
}

#[test]
fn blank_nodes_of_a_separate_shapes_document_are_not_data_nodes() {
    let data = ttl("ex:a ex:p _:x . _:x ex:label \"data\" .");
    let shapes = ttl(
        "_:x sh:targetNode ex:a ; sh:property _:y . _:y sh:path _:z ; sh:minCount 1 .
        _:z sh:inversePath ex:p .",
    );
    let service = || ValidateService::new(data.clone()).with_shapes(shapes.clone());
    let group = "SERVICE <urn:sparq:shacl:validate> { ?v sh:sourceShape ?s ; sh:resultPath ?p }";
    let nodes = run(&data, service(), &format!("SELECT ?s ?p {{ {group} }}")).unwrap();
    assert_eq!(nodes.len(), 1);
    assert!(
        !nodes[0].contains("_:y") && !nodes[0].contains("_:z"),
        "{nodes:?}"
    );
}

#[test]
fn shapes_that_cannot_be_evaluated_are_an_error() {
    let data = ttl(DATA);
    for (shapes, why) in [
        ("ex:S sh:targetClass ex:Person ; sh:property [ sh:path ex:age ; sh:minCount \"x\" ] .", "minCount"),
        ("ex:S sh:targetClass ex:Person ; sh:property [ sh:path ex:name ; sh:pattern \"(?!A)\" ] .", "pattern"),
    ] {
        let service = ValidateService::new(data.clone()).with_shapes(ttl(shapes));
        let error = run(&data, service, "SELECT * { SERVICE <urn:sparq:shacl:validate> { ?v sh:focusNode ?f } }")
            .unwrap_err();
        assert!(error.contains(why), "{error}");
    }
}

fn limited(shapes: &str, nodes: usize, budget: QueryBudget) -> Result<Vec<String>, String> {
    let body: String = (0..nodes)
        .map(|i| format!("ex:n{i} a ex:T ; ex:p {i} . "))
        .collect();
    let data = ttl(&body);
    let service = ValidateService::new(data.clone())
        .with_shapes(ttl(shapes))
        .with_budget(budget);
    run(
        &data,
        service,
        "SELECT ?f { SERVICE <urn:sparq:shacl:validate> { ?v sh:focusNode ?f } }",
    )
}

/// One shape for each way the validator walks its focus nodes.
const WALKS: [&str; 5] = [
    // Indexed Core checks.
    "ex:S sh:targetClass ex:T ; sh:property [ sh:path ex:p ; sh:maxCount 0 ] .",
    // The general walk.
    "ex:S sh:targetClass ex:T ; sh:not [ sh:class ex:T ] .",
    // An indexed SELECT, with and without a join.
    "ex:S sh:targetClass ex:T ; sh:sparql [ sh:select \"SELECT $this ?value { $this <http://ex.org/p> ?value }\" ] .",
    "ex:S sh:targetClass ex:T ; sh:sparql [ sh:select \"SELECT $this { $this <http://ex.org/p> ?x . ?y <http://ex.org/p> ?x }\" ] .",
    // Target selection by conformance.
    "ex:S a sh:NodeShape ; sh:targetWhere [ a sh:NodeShape ; sh:class ex:T ] ; sh:class ex:None .",
];

#[test]
fn a_budget_stops_validation_and_gives_no_partial_answer() {
    for shapes in WALKS {
        assert_eq!(
            limited(shapes, 3000, QueryBudget::unlimited())
                .unwrap()
                .len(),
            3000,
            "{shapes}"
        );
        let expired = QueryBudget {
            deadline: Some(Instant::now()),
            ..QueryBudget::unlimited()
        };
        let error = limited(shapes, 3000, expired).unwrap_err();
        assert_eq!(error, "query budget exceeded (timeout)", "{shapes}");
        let cancelled = QueryBudget::cancelled_by(Arc::new(AtomicBool::new(true)));
        let error = limited(shapes, 3000, cancelled).unwrap_err();
        assert_eq!(error, "query budget exceeded (cancelled)", "{shapes}");
        let capped = QueryBudget {
            max_rows: Some(2999),
            ..QueryBudget::unlimited()
        };
        let error = limited(shapes, 3000, capped).unwrap_err();
        assert_eq!(error, "query budget exceeded (max-rows)", "{shapes}");
    }
}

#[test]
fn the_callers_cap_reaches_hidden_results_on_the_service_pool() {
    // Neither violation inside sh:not appears in the service rows.
    let shapes =
        "ex:S sh:targetNode ex:n0 ; sh:not [ sh:class ex:Missing ; sh:nodeKind sh:Literal ] .";
    assert!(limited(shapes, 1, QueryBudget::unlimited())
        .unwrap()
        .is_empty());
    let cap = QueryBudget {
        max_rows: Some(1),
        ..QueryBudget::default()
    };
    let result = sparq_shacl::with_query_budget(cap, |_| {
        let _ = limited(shapes, 1, QueryBudget::unlimited());
    });
    assert_eq!(result.unwrap_err(), "query budget exceeded (max-rows)");
}

#[test]
fn a_deadline_interrupts_a_query_inside_a_shape() {
    // A cross product that would run for minutes.
    let shapes = "ex:S sh:targetNode ex:n0 ; sh:sparql [ sh:select \"SELECT $this { \
        ?a <http://ex.org/p> ?x . ?b <http://ex.org/p> ?y . ?c <http://ex.org/p> ?z \
        FILTER(?x + ?y + ?z < 0) }\" ] .";
    let start = Instant::now();
    let deadline = Some(start + Duration::from_millis(300));
    let error = limited(
        shapes,
        5000,
        QueryBudget {
            deadline,
            ..QueryBudget::unlimited()
        },
    )
    .unwrap_err();
    assert_eq!(error, "query budget exceeded (timeout)");
    assert!(
        start.elapsed() < Duration::from_secs(30),
        "{:?}",
        start.elapsed()
    );
}

/// Property shapes nested far deeper than the call stack goes, on a graph where each
/// level doubles the number of value nodes. Only a check at each nested shape ends this.
#[test]
fn a_deadline_interrupts_deeply_nested_shapes() {
    const LEVELS: usize = 60;
    let data = ttl("ex:a ex:p ex:a , ex:b . ex:b ex:p ex:a , ex:b .");
    let mut shapes = String::from("ex:S0 sh:targetNode ex:a ; sh:property ex:S1 . ");
    for level in 1..LEVELS {
        shapes += &format!(
            "ex:S{level} sh:path ex:p ; sh:property ex:S{} . ",
            level + 1
        );
    }
    shapes += &format!("ex:S{LEVELS} sh:path ex:p ; sh:class ex:None . ");
    let start = Instant::now();
    let budget = QueryBudget {
        deadline: Some(start + Duration::from_millis(300)),
        ..QueryBudget::unlimited()
    };
    let service = ValidateService::new(data.clone())
        .with_shapes(ttl(&shapes))
        .with_budget(budget);
    let select = "SELECT ?v { SERVICE <urn:sparq:shacl:validate> { ?v sh:focusNode ?f } }";
    let error = run(&data, service, select).unwrap_err();
    assert_eq!(error, "query budget exceeded (timeout)");
    assert!(
        start.elapsed() < Duration::from_secs(30),
        "{:?}",
        start.elapsed()
    );
}

/// The parameter `subClassOfInShapesGraph` of SHACL 1.2 Core.
#[test]
fn classes_of_the_shapes_graph_count_on_request() {
    let data = ttl("ex:a a ex:Sub . ex:b a ex:T .");
    let shapes = ttl(
        "ex:Sub <http://www.w3.org/2000/01/rdf-schema#subClassOf> ex:T .
         ex:S sh:targetClass ex:T ; sh:property [ sh:path ex:p ; sh:minCount 1 ] .",
    );
    let select = "SELECT ?f { SERVICE <urn:sparq:shacl:validate> { ?v sh:focusNode ?f } }";
    let service = || ValidateService::new(data.clone()).with_shapes(shapes.clone());
    assert_eq!(run(&data, service(), select).unwrap(), ["<b>"]);
    let service = service().with_sub_class_of_in_shapes_graph(true);
    assert_eq!(run(&data, service, select).unwrap(), ["<a>", "<b>"]);
}

#[cfg(feature = "shacl-af")]
#[test]
fn rules_apply_in_the_inferred_domain_and_under_the_budget() {
    use sparq_shacl::FactDomain;
    let rule = "ex:S sh:targetClass ex:T ; sh:rule [ a sh:TripleRule ; sh:subject sh:this ;
        sh:predicate ex:q ; sh:object ex:o ] ; sh:property [ sh:path ex:q ; sh:maxCount 0 ] .";
    let sparql_rule = "ex:S sh:targetClass ex:T ; sh:rule [ a sh:SPARQLRule ;
        sh:construct \"CONSTRUCT { $this <http://ex.org/q> 1 } WHERE { $this <http://ex.org/p> ?x }\" ] ;
        sh:property [ sh:path ex:q ; sh:maxCount 0 ] .";
    let entailment = "ex:G sh:entailment sh:RulesEntailment . ex:S sh:targetClass ex:T ;
        sh:rule [ a sh:TripleRule ; sh:subject sh:this ; sh:predicate ex:q ; sh:object ex:o ] ;
        sh:property [ sh:path ex:q ; sh:maxCount 0 ] .";
    let data = ttl("ex:a a ex:T ; ex:p 1 . ex:b a ex:T ; ex:p 2 .");
    let rows = |shapes: &str, domain, budget| {
        let service = ValidateService::new(data.clone())
            .with_shapes(ttl(shapes))
            .with_domain(domain)
            .with_budget(budget);
        run(
            &data,
            service,
            "SELECT ?f { SERVICE <urn:sparq:shacl:validate> { ?v sh:focusNode ?f } }",
        )
    };
    let expired = || QueryBudget {
        deadline: Some(Instant::now()),
        ..QueryBudget::unlimited()
    };
    for shapes in [rule, sparql_rule] {
        assert!(rows(shapes, FactDomain::Asserted, QueryBudget::unlimited())
            .unwrap()
            .is_empty());
        let inferred = FactDomain::AssertedPlusInferred;
        assert_eq!(
            rows(shapes, inferred, QueryBudget::unlimited()).unwrap(),
            ["<a>", "<b>"]
        );
        assert_eq!(
            rows(shapes, inferred, expired()).unwrap_err(),
            "query budget exceeded (timeout)"
        );
    }
    let asserted = FactDomain::Asserted;
    assert_eq!(
        rows(entailment, asserted, QueryBudget::unlimited()).unwrap(),
        ["<a>", "<b>"]
    );
    assert_eq!(
        rows(entailment, asserted, expired()).unwrap_err(),
        "query budget exceeded (timeout)"
    );
}

/// Every blank node of the group stands for a value of its own.
#[test]
fn several_blank_nodes_are_separate_tests() {
    let rows = ask("SELECT ?f { SERVICE <urn:sparq:shacl:validate> {
        ?v sh:focusNode ?f ; sh:resultPath [] ; sh:value [] } }");
    assert_eq!(rows, ["<bob>", "<cat>"]);
    let rows = ask("SELECT ?s { SERVICE <urn:sparq:shacl:validate> {
        [] sh:focusNode _:f ; sh:value _:value ; sh:resultPath _:path ; sh:sourceShape ?s } }");
    assert_eq!(rows, ["<AgeShape>", "<AgeShape>"]);
    let rows = ask("SELECT ?f { SERVICE <urn:sparq:shacl:validate> {
        ?v sh:focusNode ?f ; sh:value _:same ; sh:focusNode _:same } }");
    assert_eq!(rows, ["<dan>"]);
}

#[test]
fn the_query_behind_a_result_is_named() {
    let data = ttl(DATA);
    let shapes = ttl(
        "ex:S sh:targetNode ex:ann ; sh:class ex:Robot ; sh:sparql ex:Constraint .
        ex:Constraint sh:select 'SELECT $this { $this ?p ?o } LIMIT 1' .",
    );
    let service = ValidateService::new(data.clone()).with_shapes(shapes);
    let rows = run(
        &data,
        service,
        "SELECT ?c ?component { SERVICE <urn:sparq:shacl:validate> {
        ?v sh:sourceConstraint ?c ; sh:sourceConstraintComponent ?component } }",
    );
    let sh = |c: &str| format!("<http://www.w3.org/ns/shacl#{c}ConstraintComponent>");
    assert_eq!(
        rows.unwrap(),
        [
            format!("- {}", sh("Class")),
            format!("<Constraint> {}", sh("SPARQL"))
        ]
    );
}
