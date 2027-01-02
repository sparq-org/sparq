use super::*;
use crate::{EbvSemantics, FunctionRegistry, QueryBudget};
use proptest::prelude::*;
use std::cell::Cell;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

thread_local! {
    pub(super) static DISABLED: Cell<bool> = const { Cell::new(false) };
    pub(super) static COMPILES: Cell<usize> = const { Cell::new(0) };
    pub(super) static RUNS: Cell<usize> = const { Cell::new(0) };
    static DICTIONARY_PROBES: Cell<usize> = const { Cell::new(0) };
}

pub(super) fn record_dictionary_probe() {
    DICTIONARY_PROBES.set(DICTIONARY_PROBES.get() + 1);
}

// Compare the actual operator paths, including column order, duplicates,
// unbound cells and RDF lexical forms. Pin engagement as well as equivalence.
fn differential(graph: &Graph, query: &str, expected_runs: usize) -> QueryResult {
    RUNS.set(0);
    DICTIONARY_PROBES.set(0);
    DISABLED.set(true);
    let tree = crate::query(graph, query);
    DISABLED.set(false);
    assert_eq!(RUNS.get(), 0);
    let flat = crate::query(graph, query).unwrap();
    let tree = tree.unwrap();
    assert_eq!(RUNS.get(), expected_runs, "{query}");
    assert_eq!(flat.vars, tree.vars);
    assert_eq!(flat.rows, tree.rows, "{query}");
    flat
}

#[test]
fn filter_string_probes_and_iri_membership_keep_term_identity() {
    let g = Graph::load_str(
        r#"<urn:a> <urn:p> "apple", "pear", "apple"@en .
           <urn:b> <urn:p> "apple" .
           <urn:c> <urn:p> 123 ."#,
        "turtle",
    )
    .unwrap();
    for test in [
        "CONTAINS(?x, 'pp')",
        "STRSTARTS(?x, 'ap')",
        "STRENDS(?x, 'le')",
        #[cfg(feature = "regex")]
        "REGEX(?x, '^ap')",
    ] {
        let result = differential(
            &g,
            &format!("SELECT ?s ?x WHERE {{ ?s <urn:p> ?x FILTER({test}) }}"),
            5,
        );
        // Only the three plain strings can bypass the generic call.
        assert_eq!(DICTIONARY_PROBES.get(), 3, "{test}");
        assert_eq!(result.rows.len(), 3);
    }
    let result = differential(
        &g,
        "SELECT ?s WHERE { ?s <urn:p> ?x FILTER(?s IN (<urn:a>, <urn:absent>, <urn:a>)) }",
        5,
    );
    assert_eq!(DICTIONARY_PROBES.get(), 5, "IRI membership by graph id");
    assert_eq!(result.rows.len(), 3);
    differential(
        &g,
        "SELECT ?x WHERE { ?s <urn:p> ?x FILTER(?s != <urn:a>) }",
        5,
    );
    let result = differential(
        &g,
        "SELECT ?x (?x IN (<urn:absent>, <urn:b>) AS ?hit)
         WHERE { VALUES ?x { <urn:absent> <urn:c> UNDEF } }",
        3,
    );
    assert_eq!(result.rows[0][1], Some(Term::Literal(true.into())));
    assert_eq!(result.rows[1][1], Some(Term::Literal(false.into())));
    assert_eq!(result.rows[2][1], None);
}

// Keep the original flat-program coverage, then check exactly which rows
// BIND can now resolve before the program runs.
fn bind_differential(graph: &Graph, query: &str, runs: usize, resolved: usize) -> QueryResult {
    #[cfg(not(target_arch = "wasm32"))]
    borrowed::DISABLED.set(true);
    let result = differential(graph, query, runs);
    #[cfg(not(target_arch = "wasm32"))]
    {
        borrowed::DISABLED.set(false);
        let direct = differential(graph, query, runs - resolved);
        assert_eq!(direct.vars, result.vars);
        assert_eq!(direct.rows, result.rows);
    }
    #[cfg(target_arch = "wasm32")]
    let _ = resolved;
    result
}

#[test]
fn bind_preserves_lexicals_and_exact_cached_comparisons() {
    let g = Graph::new();
    let result = bind_differential(
        &g,
        r#"
        PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
        SELECT ?x (?x AS ?copy) (STR(?x) AS ?lex) (sameTerm(?x, 1) AS ?same)
               (?x = 1 AS ?equal) (?x > 9007199254740992 AS ?larger)
        WHERE { VALUES ?x { "01"^^xsd:integer 1 9007199254740993 "NaN"^^xsd:double UNDEF } }
    "#,
        25,
        2, // Copy and STR of the inline integer.
    );
    assert_eq!(result.rows[0][0], result.rows[0][1]);
    assert_eq!(
        result.rows[0][2],
        Some(Term::Literal(Literal::new_simple_literal("01")))
    );
    assert_eq!(result.rows[0][3], Some(Term::Literal(false.into())));
    assert_eq!(result.rows[0][4], Some(Term::Literal(true.into())));
    assert_eq!(result.rows[2][5], Some(Term::Literal(true.into())));
    assert!(result.rows[4].iter().all(Option::is_none));
}

#[test]
fn lazy_jumps_skip_hard_errors_and_propagate_required_errors() {
    let g = Graph::new();
    for expr in [
        "false && <urn:fail>()",
        "true || <urn:fail>()",
        "IF(?missing, <urn:fail>(), <urn:fail>())",
        "IF(BOUND(?x), ?x, <urn:fail>())",
        "IF(false, <urn:fail>(), ?x)",
        "COALESCE(?missing, 1 / 0, ?x, <urn:fail>())",
        "?x IN (?missing, 3, ?x, <urn:fail>())",
        "?x NOT IN (?missing, 3, 4)",
        "?missing && false",
        "?missing && true",
        "?missing || true",
        "?missing || false",
        "BOUND(?missing)",
        "IF(BOUND(?missing), <urn:no>, <urn:yes>)",
        "FLOOR((+?x + 1) / 2) * (-?x)",
        "STRLANGDIR('a', 'en', 'rtl')",
        "hasLANG(STRLANG(STR(?x), 'en'))",
        "isNumeric(OBJECT(TRIPLE(<urn:s>, <urn:p>, ?x)))",
        "YEAR('2024-01-01T00:00:00Z'^^<http://www.w3.org/2001/XMLSchema#dateTime>)",
        "sameTerm(NOW(), NOW())",
        #[cfg(feature = "digest")]
        "SHA256(STR(?x))",
        #[cfg(feature = "regex")]
        "REPLACE(STR(?x), '1', 'abc')",
    ] {
        differential(
            &g,
            &format!("SELECT ({expr} AS ?v) WHERE {{ VALUES ?x {{ 1 2 }} }}"),
            2,
        );
    }
    RUNS.set(0);
    let err = crate::query(
        &g,
        "SELECT (?missing || <urn:fail>() AS ?v) WHERE { VALUES ?x { 1 2 } }",
    )
    .unwrap_err();
    assert!(err.contains("urn:fail"), "{err}");
    assert_eq!(RUNS.get(), 1);
}

#[test]
fn correlated_exists_reenters_with_captured_outer_variables() {
    let g = Graph::load_str(r#"<urn:s> <urn:p> "a", "b", "c" ."#, "turtle").unwrap();
    let result = differential(
        &g,
        r#"
        SELECT ?x WHERE {
            VALUES ?x { "a" "d" "a" }
            FILTER (EXISTS { ?s <urn:p> ?y FILTER(BOUND(?x) && sameTerm(?x, ?y)) } || ?x = "e")
        }
    "#,
        12,
    );
    assert_eq!(
        result.rows,
        vec![vec![Some(Term::Literal(Literal::new_simple_literal("a")))]; 2]
    );
}

#[test]
fn exists_captures_blank_nodes_and_respects_column_scopes() {
    let g = Graph::load_str("_:a <urn:p> 1, 2 . _:b <urn:p> 3 .", "turtle").unwrap();
    let result = differential(
        &g,
        r#"
        SELECT ?n (EXISTS {
            ?other <urn:p> ?m FILTER (sameTerm(?s, ?other) && ?m != ?n)
        } AS ?hasPeer) WHERE { ?s <urn:p> ?n } ORDER BY ?n
    "#,
        12,
    );
    let hits: Vec<_> = result.rows.iter().map(|row| row[1].clone()).collect();
    assert_eq!(
        hits,
        [true, true, false].map(|v| Some(Term::Literal(v.into())))
    );
}

fn tick_registry() -> (FunctionRegistry, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let mut registry = FunctionRegistry::new();
    registry.register("urn:tick", move |args| {
        seen.fetch_add(1, Ordering::Relaxed);
        Ok(args[0].clone())
    });
    (registry, calls)
}

#[cfg(not(feature = "sep-0002"))]
#[test]
fn unsupported_function_declines_without_evaluating_arguments() {
    let g = Graph::new();
    let (registry, calls) = tick_registry();
    for arg in ["<urn:tick>(?x)", "<urn:missing>(?x)", "?x"] {
        let query = format!("SELECT (ADJUST({arg}, 0) AS ?v) WHERE {{ VALUES ?x {{ 1 2 }} }}");
        RUNS.set(0);
        let err = crate::query_with_functions(&g, &query, &registry).unwrap_err();
        assert_eq!(err, "unsupported SPARQL function: Adjust", "{query}");
        assert_eq!(calls.load(Ordering::Relaxed), 0, "{query}");
        assert_eq!(RUNS.get(), 0, "{query}");
    }
}

#[test]
fn volatile_in_needle_runs_once_and_skipped_items_never_run() {
    let (registry, calls) = tick_registry();
    let result = crate::with_functions(&registry, || {
        differential(
            &Graph::new(),
            "SELECT (<urn:tick>(?x) IN (?missing, 0, ?x, <urn:tick>(3)) AS ?hit)
         WHERE { VALUES ?x { 1 2 } }",
            2,
        )
    });
    assert_eq!(calls.load(Ordering::Relaxed), 4);
    assert_eq!(result.rows, vec![vec![Some(Term::Literal(true.into()))]; 2]);
}

#[cfg(feature = "parallel")]
#[test]
fn parallel_filter_and_bind_share_one_program_per_operator() {
    let g = Graph::new();
    let mut local = LocalVocab::default();
    let x = Variable::new_unchecked("x");
    let y = Variable::new_unchecked("y");
    let ids = [NO_ID, dict::inline_id_of_int(7).unwrap()];
    let rows = (0..PAR_THRESHOLD * 2)
        .map(|i| Row::from_slice(&[ids[i % 2]]))
        .collect();
    let mut b = Bindings::unsorted(vec![x.clone()], rows);
    COMPILES.set(0);
    apply_filter_scalar(&g, &local, &mut b, &Expression::Bound(x.clone())).unwrap();
    assert_eq!(COMPILES.get(), 1);
    let expr = Expression::FunctionCall(Function::Str, vec![Expression::Variable(x)]);
    let output = extend_bindings(&g, &mut local, b, &y, &expr).unwrap();
    assert_eq!(COMPILES.get(), 2);
    let seven = local.intern(Term::Literal(Literal::new_simple_literal("7")));
    assert_eq!(
        output.rows,
        vec![Row::from_slice(&[ids[1], seven]); PAR_THRESHOLD]
    );
}

#[test]
fn decline_before_evaluating_any_row() {
    let g = Graph::new();
    bind_differential(&g, "SELECT (STR(?x) AS ?v) WHERE { VALUES ?x { 1 2 } }", 2, 2);
    for expr in [
        "CONCAT(1, <urn:must-not-run>())",
        "SUBSTR(1, <urn:must-not-run>())",
        "(?x + 0.2) = 0.3",
        "CONCAT('a','b','c','d','e','f','g','h','i')",
    ] {
        differential(
            &g,
            &format!("SELECT ({expr} AS ?v) WHERE {{ VALUES ?x {{ 0.1 0.2 }} }}"),
            0,
        );
    }
    differential(&g, "SELECT (STR(?x) AS ?v) WHERE { VALUES ?x { 1 } }", 0);
    for budget in [
        QueryBudget {
            strict_numeric_capacity: true,
            ..QueryBudget::default()
        },
        QueryBudget {
            temporal_year_range: Some((1900, 2200)),
            ..QueryBudget::default()
        },
    ] {
        RUNS.set(0);
        let result = crate::query_with_budget(
            &g,
            "SELECT (?x = 1 AS ?v) WHERE { VALUES ?x { 1 2 } }",
            &budget,
        )
        .unwrap();
        assert_eq!(result.rows[0][0], Some(Term::Literal(true.into())));
        assert_eq!(result.rows[1][0], Some(Term::Literal(false.into())));
        assert_eq!(RUNS.get(), 0);
    }
}

fn expressions() -> impl Strategy<Value = Expression> {
    use Expression as E;
    let x = oxrdf::Variable::new_unchecked("x");
    prop::sample::select(vec![
        E::Variable(x.clone()),
        E::Variable(oxrdf::Variable::new_unchecked("y")),
        E::Bound(x),
        E::Variable(oxrdf::Variable::new_unchecked("absent")),
        E::Literal(Literal::new_simple_literal("ab")),
        E::Literal(1.into()),
        E::Literal(true.into()),
        E::Literal(false.into()),
    ])
    .prop_recursive(3, 48, 3, |inner| {
        (0..17u8, inner.clone(), inner.clone(), inner).prop_map(|(kind, a, b, c)| {
            let (a, b) = (Box::new(a), Box::new(b));
            match kind {
                0 => E::And(a, b),
                1 => E::Or(a, b),
                2 => E::Not(a),
                3 => E::Equal(a, b),
                4 => E::SameTerm(a, b),
                5 => E::Less(a, b),
                6 => E::LessOrEqual(a, b),
                7 => E::Greater(a, b),
                8 => E::GreaterOrEqual(a, b),
                9 => E::If(a, b, Box::new(c)),
                10 => E::Coalesce(vec![*a, *b, c]),
                11 => E::In(a, vec![*b, c]),
                12 => E::FunctionCall(Function::Str, vec![*a]),
                13 => E::FunctionCall(Function::Contains, vec![*a, *b]),
                14 => E::FunctionCall(Function::UCase, vec![*a]),
                15 => E::FunctionCall(Function::Abs, vec![E::Subtract(a, b)]),
                _ => E::FunctionCall(Function::StrLen, vec![*a]),
            }
        })
    })
}

proptest! {
    #[test]
    fn random_programs_match_naive_evaluation(
        expr in expressions(),
        pairs in prop::collection::vec((0..14usize, 0..14usize), 2..32),
        draft in any::<bool>(),
    ) {
        let graph = Graph::load_str(r#"<urn:stored> <urn:p> "abc" ."#, "turtle").unwrap();
        let stored = oxrdf::NamedNode::new_unchecked("urn:stored");
        let mut local = LocalVocab {
            ebv_semantics: if draft { EbvSemantics::Draft20260912 } else { EbvSemantics::Rec2013 },
            ..Default::default()
        };
        let ids = [
            NO_ID,
            dict::inline_id_of_int(1).unwrap(),
            local.intern(Term::NamedNode(oxrdf::NamedNode::new_unchecked("urn:i"))),
            local.intern(Term::BlankNode(BlankNode::new_unchecked("b"))),
            local.intern(Term::Literal(Literal::new_simple_literal("ab"))),
            local.intern(Term::Literal(Literal::new_language_tagged_literal("éab", "fr").unwrap())),
            local.intern(Term::Literal(Literal::new_typed_literal("01", xsd::INTEGER))),
            local.intern(Term::Literal(Literal::new_typed_literal("9007199254740993", xsd::INTEGER))),
            local.intern(Term::Literal(Literal::new_typed_literal("NaN", xsd::DOUBLE))),
            local.intern(Term::Literal(Literal::new_typed_literal("bad", xsd::BOOLEAN))),
            local.intern(Term::Literal(Literal::new_typed_literal("2020-03-04", xsd::DATE))),
            local.intern(Term::Literal(false.into())),
            graph.id_of(&Term::NamedNode(stored.clone())).unwrap(),
            graph.id_of(&Term::Literal(Literal::new_simple_literal("abc"))).unwrap(),
        ];
        let b = Bindings::unsorted(
            vec![Variable::new_unchecked("y"), Variable::new_unchecked("x")],
            pairs.iter().map(|&(y, x)| Row::from_slice(&[ids[y], ids[x]])).collect(),
        );
        // Always exercise the two dictionary probes on the same mixed rows.
        let x = Expression::Variable(Variable::new_unchecked("x"));
        let iris = vec![Expression::NamedNode(stored),
                        Expression::NamedNode(oxrdf::NamedNode::new_unchecked("urn:i"))];
        let pattern = Expression::Literal(Literal::new_simple_literal("ab"));
        for expr in [
            expr,
            Expression::In(Box::new(x.clone()), iris),
            Expression::FunctionCall(Function::Contains, vec![x, pattern]),
        ] {
            let tree = compile_expr(&expr, &b, &local);
            let program = compile(&graph, &tree, b.rows.len());
            prop_assert!(matches!(program, Scalar::Flat(_)));
            for row in &b.rows {
                let expected = eval_expr(&graph, &local, &b, row, &expr).unwrap();
                let actual = eval_scalar(&graph, &local, &b, row, &program).unwrap();
                prop_assert_eq!(std::mem::discriminant(&actual), std::mem::discriminant(&expected));
                prop_assert_eq!(value_as_term(&actual), value_as_term(&expected));
                prop_assert_eq!(ebv3(&actual, local.ebv_semantics), ebv3(&expected, local.ebv_semantics));
            }
        }
    }
}
