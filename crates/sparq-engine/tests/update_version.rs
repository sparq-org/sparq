//! `VERSION "1.2"` in an update selects the rules that it selects in a query (#8252).

use sparq_core::Graph;
use sparq_engine::{EbvSemantics, EqualitySemantics, ExistsSemantics, QueryBudget};

const PREFIXES: &str = "PREFIX : <http://e/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

/// `WHERE` groups with other solutions under SPARQL 1.2: a boolean that is none, for `!`, `||`,
/// `IF` and `FILTER`, a number compared with text, and a `MINUS` inside `EXISTS`. The last ones
/// have the same solutions.
const GROUPS: [&str; 9] = [
    "?s :p ?o FILTER(?o != 'x') BIND(1 AS ?v)",
    "?s :p ?o BIND(!!'z'^^xsd:boolean AS ?v)",
    "?s :p ?o BIND(false || 'z'^^xsd:boolean AS ?v)",
    "?s :p ?o BIND(IF('z'^^xsd:boolean, 1, 2) AS ?v)",
    "?s :p ?o FILTER(!'z'^^xsd:boolean) BIND(1 AS ?v)",
    "?s :p ?o FILTER EXISTS { ?s :p ?x MINUS { ?s :q ?z } } BIND(1 AS ?v)",
    "?s :p ?o BIND(EXISTS { ?s :p ?x MINUS { ?s :q ?z } } AS ?v)",
    "?s :p ?o BIND(EXISTS { ?s :p ?x MINUS { ?x :q ?z } } AS ?v)",
    "?s :p ?o OPTIONAL { ?s :q ?v }",
];
const DIFFERENT: usize = 7;

const DATA: &str = "@prefix : <http://e/> . :a :p 1 ; :q 2 . :b :p :a . :c :p :b . ";

fn graph(turtle: &str) -> Graph {
    Graph::load_str(turtle, "turtle").unwrap()
}

/// The triples in any order. The graphs of these tests have no blank nodes.
fn triples(graph: &Graph) -> Vec<String> {
    let rows = sparq_engine::query(graph, "SELECT ?s ?p ?o { ?s ?p ?o }").unwrap().rows;
    let mut out: Vec<_> = rows.iter().map(|row| format!("{row:?}")).collect();
    out.sort();
    out
}

fn draft() -> QueryBudget {
    QueryBudget {
        ebv_semantics: Some(EbvSemantics::Draft20260912),
        exists_semantics: Some(ExistsSemantics::Draft20261222),
        equality_semantics: Some(EqualitySemantics::Draft20261222),
        ..Default::default()
    }
}

/// `DATA` with the solutions of a query added, which has the version `label`.
fn expected(label: &str, group: &str) -> Vec<String> {
    let store = graph(DATA);
    let select = format!("VERSION '{label}' {PREFIXES} SELECT ?s ?v {{ {group} }}");
    let mut out = triples(&store);
    for row in sparq_engine::query(&store, &select).unwrap().rows {
        if row[1].is_some() {
            let r = Some(oxrdf::Term::from(oxrdf::NamedNode::new("http://e/r").unwrap()));
            out.push(format!("{:?}", vec![row[0].clone(), r, row[1].clone()]));
        }
    }
    out.sort();
    out.dedup();
    out
}

fn insert(group: &str) -> String {
    format!("{PREFIXES} INSERT {{ ?s :r ?v }} WHERE {{ {group} }}")
}

/// The graph after `text`, by each function that takes the text of an update.
fn by_text(text: &str, budget: &QueryBudget) -> Vec<Result<Vec<String>, String>> {
    let store = graph(DATA);
    let in_place = |run: &dyn Fn(&mut Graph) -> Result<(), String>| {
        let mut copy = store.fork();
        let result = run(&mut copy).map(|()| triples(&copy));
        if result.is_err() {
            assert_eq!(triples(&copy), triples(&store), "{text}: changed");
        }
        result
    };
    let mut out = vec![
        sparq_engine::update_with_budget(&store, text, budget).map(|g| triples(&g)),
        in_place(&|g| sparq_engine::update_in_place_with_budget(g, text, budget)),
        in_place(&|g| sparq_engine::update_in_place_atomic_with_budget(g, text, budget)),
        in_place(&|g| sparq_engine::update_in_place_capturing(g, text, budget).map(drop)),
        in_place(&|g| {
            let effects = sparq_engine::update_in_place_capturing(&mut store.fork(), text, budget)?;
            sparq_engine::apply_effects(g, &effects)
        }),
        // The algebra, with the budget that `parse_update` returns.
        in_place(&|g| {
            let (update, budget) = sparq_engine::parse_update(text, budget)?;
            sparq_engine::update_in_place_algebra_with_budget(g, &update, None, None, &budget)
        }),
        in_place(&|g| {
            let (update, budget) = sparq_engine::parse_update(text, budget)?;
            sparq_engine::update_in_place_algebra_capturing(g, &update, None, None, &budget)
                .map(drop)
        }),
        in_place(&|g| {
            let (update, budget) = sparq_engine::parse_update(text, budget)?;
            let effects = sparq_engine::where_update_effects(&store, &update, None, &budget)?;
            sparq_engine::apply_effects(g, &effects.expect("one operation"))
        }),
    ];
    if budget.ebv_semantics.is_none() && budget.exists_semantics.is_none() {
        out.push(sparq_engine::update(&store, text).map(|g| triples(&g)));
        out.push(in_place(&|g| sparq_engine::update_in_place(g, text)));
        out.push(in_place(&|g| sparq_engine::update_in_place_atomic(g, text)));
    }
    #[cfg(feature = "params")]
    {
        use sparq_engine::PreparedUpdate;
        out.push(in_place(&|g| {
            let prepared = PreparedUpdate::parse(text)?;
            sparq_engine::update_in_place_prepared_with_budget(g, &prepared, budget)
        }));
        if budget.ebv_semantics.is_none() && budget.exists_semantics.is_none() {
            out.push(
                PreparedUpdate::parse(text)
                    .and_then(|prepared| sparq_engine::update_prepared(&store, &prepared))
                    .map(|g| triples(&g)),
            );
        }
    }
    out
}

#[test]
fn an_update_follows_its_announcement_as_a_query_does() {
    let none = QueryBudget::unlimited();
    for (i, group) in GROUPS.iter().enumerate() {
        let (old, new) = (expected("1.1", group), expected("1.2", group));
        assert_eq!(old != new, i < DIFFERENT, "{group}");
        let text = insert(group);
        for (announced, want) in [
            ("", &old),
            ("VERSION '1.1' ", &old),
            ("VERSION '1.2' ", &new),
            ("VERSION '1.2-basic' ", &new),
            ("VERSION '1.2' VERSION '1.2-basic' ", &new),
        ] {
            for (n, got) in by_text(&format!("{announced}{text}"), &none).iter().enumerate() {
                assert_eq!(got.as_ref(), Ok(want), "{announced}{group}, function {n}");
            }
        }
        for (n, got) in by_text(&text, &draft()).iter().enumerate() {
            assert_eq!(got.as_ref(), Ok(&new), "{group}, function {n}");
        }
    }
}

#[test]
fn every_operation_follows_the_announcement() {
    // The label can stand before any operation, and holds for the whole request.
    let second = insert("BIND(:a AS ?s) BIND(!!'z'^^xsd:boolean AS ?v)");
    let first = "PREFIX : <http://e/> INSERT DATA { :new :p :new }";
    for (text, added) in [
        (format!("{first} ; {second}"), 2),
        (format!("VERSION '1.2' {first} ; {second}"), 1),
        (format!("{first} ; VERSION '1.2' {second}"), 1),
    ] {
        let updated = sparq_engine::update(&graph(DATA), &text).unwrap();
        assert_eq!(updated.len(), graph(DATA).len() + added, "{text}");
    }
}

#[test]
fn deletes_and_using_follow_the_announcement() {
    // `!` of a boolean that is none is true in SPARQL 1.1 only.
    let delete = format!("{PREFIXES} DELETE WHERE {{ ?s :p ?o }}");
    let filtered = format!("{PREFIXES} DELETE {{ ?s :p ?o }} WHERE {{ ?s :p ?o FILTER(!'z'^^xsd:boolean) }}");
    let using = format!(
        "{PREFIXES} INSERT {{ ?s :r ?o }} USING :g WHERE {{ ?s :p ?o FILTER(!'z'^^xsd:boolean) }}"
    );
    let mut store = graph(DATA);
    let named = format!("{PREFIXES} INSERT {{ GRAPH :g {{ ?s ?p ?o }} }} WHERE {{ ?s ?p ?o }}");
    sparq_engine::update_in_place(&mut store, &named).unwrap();
    for (text, old, new) in [(&delete, 1, 1), (&filtered, 1, 4), (&using, 7, 4)] {
        for (announced, want) in [("", old), ("VERSION '1.2' ", new)] {
            let text = format!("{announced}{text}");
            assert_eq!(sparq_engine::update(&store, &text).unwrap().len(), want, "{text}");
            let mut copy = store.fork();
            sparq_engine::update_in_place(&mut copy, &text).unwrap();
            assert_eq!(copy.len(), want, "{text}");
        }
    }
}

#[test]
fn unknown_and_contradicting_labels_change_nothing() {
    let none = QueryBudget::unlimited();
    let rec = QueryBudget { ebv_semantics: Some(EbvSemantics::Rec2013), ..Default::default() };
    let exists =
        QueryBudget { exists_semantics: Some(ExistsSemantics::Rec2013), ..Default::default() };
    let insert = insert("?s :p ?v");
    for (announced, budget, reason) in [
        ("VERSION '1.3'", &none, "unsupported SPARQL VERSION announcement"),
        ("VERSION '1.2' VERSION 'x'", &none, "unsupported SPARQL VERSION announcement"),
        (
            "VERSION '1.1' VERSION '1.2'",
            &none,
            "SPARQL VERSION announcements require incompatible EBV semantics",
        ),
        ("VERSION '1.2'", &rec, "SPARQL VERSION contradicts explicit EBV semantics"),
        ("VERSION '1.2'", &exists, "SPARQL VERSION contradicts explicit EXISTS semantics"),
        ("VERSION '1.1'", &draft(), "SPARQL VERSION contradicts explicit EBV semantics"),
    ] {
        let text = format!("{announced} {insert}");
        for (n, got) in by_text(&text, budget).into_iter().enumerate() {
            assert_eq!(got.unwrap_err(), reason, "{text}, function {n}");
        }
        let data = format!("{announced} INSERT DATA {{ <http://e/x> <http://e/p> 1 }}");
        assert_eq!(sparq_engine::data_update_effects(&data, budget).unwrap_err(), reason);
    }
    // An update without a WHERE has the same effects under both rules.
    let data = "VERSION '1.2' INSERT DATA { <http://e/x> <http://e/p> 1 }";
    let effects = sparq_engine::data_update_effects(data, &none).unwrap().unwrap();
    assert_eq!(effects.len(), 1);
}

#[test]
fn a_limit_holds_for_an_update_that_returns_a_new_graph() {
    let budget = QueryBudget { max_rows: Some(2), ..Default::default() };
    let text = insert("?s :p ?a . ?t :p ?b . ?u :p ?v");
    let result = sparq_engine::update_with_budget(&graph(DATA), &text, &budget);
    assert_eq!(result.err().as_deref(), Some("query budget exceeded (max-rows)"));
}

#[cfg(feature = "params")]
#[test]
fn a_bound_update_keeps_the_announcement() {
    let store = graph(DATA);
    let text = insert("?s :p ?o BIND(!!?value AS ?v)");
    let value = oxrdf::Literal::new_typed_literal("z", oxrdf::vocab::xsd::BOOLEAN);
    for (announced, added) in [("", 3), ("VERSION '1.1' ", 3), ("VERSION '1.2' ", 0)] {
        let prepared = sparq_engine::PreparedUpdate::parse(&format!("{announced}{text}")).unwrap();
        let bound = prepared.bind("value", value.clone().into()).unwrap();
        assert_eq!(bound.versions(), prepared.versions());
        assert_eq!(bound.versions().len(), usize::from(!announced.is_empty()));
        let updated = sparq_engine::update_prepared(&store, &bound).unwrap();
        assert_eq!(updated.len(), store.len() + added, "{announced}");
    }
}

#[cfg(feature = "txn")]
#[test]
fn a_transaction_follows_the_announcement() {
    use sparq_engine::txn::TransactionManager;
    let text = insert("?s :p ?o BIND(!!'z'^^xsd:boolean AS ?v)");
    for (announced, added) in [("", 3), ("VERSION '1.2' ", 0)] {
        let store = TransactionManager::new(graph(DATA));
        let mut txn = store.begin_write();
        txn.update(&format!("{announced}{text}")).unwrap();
        txn.commit().unwrap();
        assert_eq!(store.snapshot().len(), graph(DATA).len() + added, "{announced}");
    }
}

#[cfg(feature = "templates")]
#[test]
fn a_rendered_template_keeps_the_announcement() {
    use sparq_engine::templates::{ParamType, Template};
    let store = graph(DATA);
    for announced in ["", "VERSION \"1.1\"\n", "VERSION \"1.2\"\nVERSION \"1.2-basic\"\n"] {
        let select = format!("{announced}{PREFIXES} SELECT ?s (!!?value AS ?v) {{ ?s :p ?o }}");
        let bind = |text: &str| {
            let params = [("value".to_string(), ParamType::Auto)].into();
            let template = Template::new("t", text, params, None).unwrap();
            let value = serde_json::json!({ "value": "z" });
            template.bind_json(&value).unwrap().render()
        };
        let text = bind(&select);
        assert!(text.starts_with(&format!("{announced}SELECT")), "{text}");
        assert!(sparq_engine::query(&store, &text).is_ok());
        let text = bind(&format!("{announced}{}", insert("?s :p ?value BIND(1 AS ?v)")));
        assert!(text.starts_with(&format!("{announced}INSERT")), "{text}");
        assert!(sparq_engine::update(&store, &text).is_ok());
    }
}
