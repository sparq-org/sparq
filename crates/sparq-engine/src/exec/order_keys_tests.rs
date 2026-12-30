use super::order_keys::{cmp_joined, shared_prefix, term_key_for_test, try_order_ids, sort_polled, COMPARISONS, READS};
use super::*;

/// Terms of every class and literal kind that has keys, with equal values under different terms, values
/// past the reach of the caches, and texts that share long prefixes.
const POOL: &str = r#"
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
    <urn:p> <urn:q> 0, 3, 17, 18, "3"^^xsd:int, "+3"^^xsd:integer, "-4"^^xsd:integer, "-5"^^xsd:integer,
    9223372036854775807, 9007199254740993, 9007199254740992, 99999999999999999999999999999999999999999999,
    1701411834604692317316873037158841057.27, 1701411834604692352734621658681180161,
    1.5, 1.50, 3.0, -0.25, 0.10000000000000000000000000000000001, 0.1, "0.1"^^xsd:float, "0.1"^^xsd:double,
    1e30, -1e30, -0.0e0, 0.0e0, 5e-324, "NaN"^^xsd:double, "NaN"^^xsd:float, "INF"^^xsd:float, "-INF"^^xsd:double,
    "x"^^xsd:integer, "", "a", "ab", "abcdefgh1", "abcdefgh2", "abcdefg", "b", "é", "z", "\u0000",
    "http://example.org/one", "http://example.org/two", "http://example.org", "http://example.orh",
    "a"@en, "b"@de, "a"@fr, "abcdefgh2"@en,
    "2020-01-01"^^xsd:date, "2020-01-01Z"^^xsd:date, "2020-01-02+14:00"^^xsd:date, "-0044-03-15"^^xsd:date,
    "2020-01-01T00:00:00"^^xsd:dateTime, "2020-01-01T00:00:00.0"^^xsd:dateTime,
    "2020-01-01T00:00:00.25"^^xsd:dateTime, "2020-01-01T00:00:00.125Z"^^xsd:dateTime,
    "2020-01-01T00:00:00Z"^^xsd:dateTime, "2020-01-01T05:00:00+05:00"^^xsd:dateTime, "1969-12-31T23:59:59.5Z"^^xsd:dateTime,
    "99999999999-01-01T00:00:00"^^xsd:dateTime, "-99999999999-01-01T00:00:00"^^xsd:dateTime,
    "19000-01-01T00:00:00"^^xsd:dateTime, "292277026596-01-01T00:00:00"^^xsd:dateTime, "2019-13-01"^^xsd:date, "10:00:00"^^xsd:time, "PT1H"^^xsd:duration,
    "z"^^<urn:dt>, "y"^^<urn:dt>, <urn:a>, <urn:b>, <http://example.org/x>, <http://example.org/x/y>,
    <http://example.org/y#z>, <http://example.org/>, <aaa:>, <zzz:>, _:x, _:y .
"#;

struct Pool {
    graph: Graph,
    local: LocalVocab<'static>,
    ids: Vec<Id>,
}

fn pool() -> Pool {
    // Integers past the range of a double, which round to infinity.
    let huge = "9".repeat(400);
    let graph = Graph::load_str(&format!("{POOL} <urn:p> <urn:q> {huge}, {huge}1, -{huge} ."), "turtle").unwrap();
    let mut local = LocalVocab::default();
    let mut ids: Vec<Id> = graph.iter_ids().map(|t| t[2]).collect();
    for term in [
        Term::Literal(Literal::from(41.25)),
        Literal::new_typed_literal("77777777777", xsd::INTEGER).into(),
        Literal::new_typed_literal("3.00", xsd::DECIMAL).into(),
        Literal::new_typed_literal("0.100000000000000000000000000000000001", xsd::DECIMAL).into(),
        Literal::new_typed_literal("9".repeat(401), xsd::INTEGER).into(),
        Literal::new_typed_literal("INF", xsd::DOUBLE).into(),
        Literal::new_simple_literal("abcdefgh15").into(),
        Literal::new_language_tagged_literal_unchecked("abcdefgh15", "en").into(),
        Literal::new_directional_language_tagged_literal_unchecked(
            "abcdefgh15",
            "en",
            oxrdf::BaseDirection::Rtl,
        )
        .into(),
        Literal::new_simple_literal("http://example.org/p").into(),
        Literal::new_typed_literal("2020-01-01+00:00", xsd::DATE).into(),
        Literal::new_typed_literal("2020-01-01T00:00:00.2", xsd::DATE_TIME).into(),
        oxrdf::NamedNode::new_unchecked("http://example.org/x/a").into(),
        oxrdf::BlankNode::new_unchecked("xx").into(),
    ] {
        let id = local.intern(term);
        assert!(is_local(id));
        ids.push(id);
    }
    ids.push(NO_ID);
    Pool { graph, local, ids }
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) as usize) % n
    }
}

#[test]
fn keys_never_contradict_the_comparison() {
    let Pool { graph, local, ids } = pool();
    // Column samples that share a prefix, share nothing, or hold no text at all.
    let samples: Vec<Vec<Id>> = vec![
        ids.clone(),
        vec![],
        ids.iter().copied().filter(|&id| term_of(&graph, &local, id).is_some_and(|t| t.to_string().contains("example.org/"))).collect(),
        ids.iter().copied().filter(|&id| term_of(&graph, &local, id).is_some_and(|t| t.to_string().contains("abcdefgh"))).collect(),
    ];
    assert!(samples.iter().skip(2).all(|s| s.len() > 2));
    let mut told_apart = 0;
    for sample in &samples {
        let rows: Vec<Row> = sample.iter().map(|&id| Row::from_slice(&[id])).collect();
        let keys: Vec<u64> = ids.iter().map(|&id| term_key_for_test(&graph, &local, &rows, id).unwrap()).collect();
        for (i, &a) in ids.iter().enumerate() {
            for (j, &b) in ids.iter().enumerate() {
                let (x, y) = (id_sort_cell(&graph, &local, a), id_sort_cell(&graph, &local, b));
                match cmp_sort_cells(&graph, &local, &x, &y) {
                    Ordering::Less => {
                        assert!(keys[i] <= keys[j], "{:?} {:?}", term_of(&graph, &local, a), term_of(&graph, &local, b));
                        told_apart += usize::from(keys[i] < keys[j]);
                    }
                    Ordering::Equal => assert_eq!(keys[i], keys[j], "{:?} {:?}", term_of(&graph, &local, a), term_of(&graph, &local, b)),
                    Ordering::Greater => {}
                }
            }
        }
    }
    // The keys settle nearly every pair without reading the terms.
    assert!(told_apart * 100 > samples.len() * ids.len() * (ids.len() - 1) / 2 * 95);
}

#[test]
fn sorted_rows_match_the_general_path() {
    let Pool { graph, local, ids } = pool();
    let mut rng = Rng(5);
    let kinds: Vec<Vec<Id>> = vec![
        ids.clone(),
        ids.iter().copied().filter(|&id| dict::is_inline(id)).collect(),
        ids.iter().copied().filter(|&id| !is_local(id) && graph.dict().plain_string_value(id).is_some()).collect(),
    ];
    let vars = ["a", "b", "c", "n"].map(Variable::new_unchecked).to_vec();
    let var = |col| CompiledExpr::Var(col);
    let orders = [
        vec![(false, var(Some(0)))],
        vec![(true, var(Some(0)))],
        vec![(true, var(Some(1))), (false, var(Some(0)))],
        vec![(false, var(Some(2))), (true, var(Some(1))), (false, var(Some(0)))],
        vec![(false, var(None)), (true, var(Some(2))), (true, var(Some(2)))],
        vec![],
    ];
    for n in [256, 700, 3000] {
        for order in &orders {
            for limit in [None, Some(1), Some(7), Some(n / 2), Some(n - 1), Some(n), Some(n + 5)] {
                let rows: Vec<Row> = (0..n)
                    .map(|i| {
                        let mut pick = |kind: usize| kinds[kind][rng.below(kinds[kind].len())];
                        [pick(0), pick(2), pick(1), 1 + i as Id].into_iter().collect()
                    })
                    .collect();
                let mut got = Bindings::unsorted(vars.clone(), rows.clone());
                assert!(try_order_ids(&graph, &local, &mut got, order, 1, limit).unwrap());
                let mut want = Bindings::unsorted(vars.clone(), rows);
                order_general(&graph, &local, &mut want, order, 1, limit).unwrap();
                assert!(got.rows == want.rows, "{n} {limit:?}");
            }
        }
    }
}

/// Compile the clause against the same columns as the test data.
fn order_by(clause: &str, b: &Bindings, local: &LocalVocab) -> Vec<(bool, CompiledExpr)> {
    let query = format!(
        "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT * {{ ?a ?b ?n }} ORDER BY {clause}"
    );
    let Ok(spargebra::Query::Select {
        pattern: GraphPattern::Project { inner, .. },
        ..
    }) = spargebra::SparqlParser::new().parse_query(&query)
    else {
        panic!("{query}")
    };
    let GraphPattern::OrderBy { expression, .. } = *inner else {
        panic!("{inner:?}")
    };
    let key = |e: &OrderExpression| match e {
        OrderExpression::Asc(e) => (false, compile_expr(e, b, local)),
        OrderExpression::Desc(e) => (true, compile_expr(e, b, local)),
    };
    expression.iter().map(key).collect()
}

/// Values that the clause computes sort as the general path sorts them.
#[test]
fn computed_keys_match_the_general_path() {
    let Pool { graph, local, ids } = pool();
    let vars = ["a", "b", "n"].map(Variable::new_unchecked).to_vec();
    let mut rng = Rng(9);
    for clause in [
        "(?a * 2)",
        "DESC(?a * 2) ?n",
        "(?a + 0.5) DESC(?b)",
        "DESC(?a / 3)",
        "(-?a) ?b",
        "(?a - ?b)",
        "(+?a)",
        "(?a * 9007199254740993)",
        "(?a * 1e0)",
        "?b (?a * 2)",
        "DESC(STR(?a))",
        "LCASE(STR(?a)) DESC(?b)",
        "UCASE(?a)",
        "STRLEN(STR(?a)) ?b",
        "DESC(LANG(?a)) ?a",
        "DATATYPE(?a) STRLEN(?b)",
        "SUBSTR(STR(?a), 1, 9)",
        "CONCAT(STR(?a), STR(?b))",
        "STRAFTER(STR(?a), \"/\")",
        "STRBEFORE(?a, \"h\") ?a",
        "ENCODE_FOR_URI(?a)",
        "YEAR(?a) MONTH(?b)",
        "DAY(?a)",
        "HOURS(?a) MINUTES(?b)",
        "SECONDS(?a)",
        "ABS(?a)",
        "FLOOR(?a) CEIL(?b)",
        "ROUND(?a)",
        "xsd:integer(?a)",
        "xsd:decimal(?a)",
        "xsd:double(?a) ?n",
        "xsd:float(?a) ?b",
        "xsd:string(?a)",
        "xsd:date(?a)",
        "xsd:dateTime(?a) DESC(?n)",
    ] {
        for n in [300, 1100] {
            let rows: Vec<Row> = (0..n)
                .map(|i| {
                    Row::from_slice(&[
                        ids[rng.below(ids.len())],
                        ids[rng.below(ids.len())],
                        dict::INLINE_BASE + i,
                    ])
                })
                .collect();
            let order = order_by(
                clause,
                &Bindings::unsorted(vars.clone(), Vec::new()),
                &local,
            );
            for limit in [None, Some(1), Some(40), Some(n as usize - 1)] {
                let mut got = Bindings::unsorted(vars.clone(), rows.clone());
                assert!(
                    try_order_ids(&graph, &local, &mut got, &order, 1, limit).unwrap(),
                    "{clause}"
                );
                let mut want = Bindings::unsorted(vars.clone(), rows.clone());
                order_general(&graph, &local, &mut want, &order, 1, limit).unwrap();
                assert!(got.rows == want.rows, "{clause} {n} {limit:?}");
            }
        }
    }
}

/// A stable outer call cannot make volatile inputs safe to evaluate once.
#[test]
fn computed_keys_require_stable_inputs_and_a_key_for_the_result() {
    let graph = Graph::load_str("<urn:s> <urn:p> 1 .", "turtle").unwrap();
    let local = LocalVocab::for_dataset(&graph);
    let vars = ["a", "b", "n"].map(Variable::new_unchecked).to_vec();
    let rows: Vec<Row> = (0..300)
        .rev()
        .map(|i| Row::from_slice(&[dict::INLINE_BASE + i, NO_ID, NO_ID]))
        .collect();
    let check = |clause: &str, expected: bool| {
        let mut b = Bindings::unsorted(vars.clone(), rows.clone());
        let order = order_by(clause, &b, &local);
        // The runtime check would also decline a boolean. Check the decision before evaluation.
        let eligible = order
            .iter()
            .all(|(_, e)| matches!(e, CompiledExpr::Var(_)) || computed::order_key(e));
        assert_eq!(eligible, expected, "{clause}");
        let taken = try_order_ids(&graph, &local, &mut b, &order, 1, Some(1)).unwrap();
        assert_eq!(taken, expected, "{clause}");
        assert!(taken || b.rows == rows, "{clause}");
    };
    for clause in [
        "(?a = ?b)",
        "(!?a)",
        "BOUND(?a)",
        "COALESCE(?a, true)",
        "isIRI(?a)",
        "?a (?b < 3)",
        "CONTAINS(STR(?a), '1')",
        "xsd:boolean(?a)",
        "IF(true, ?a, ?b)",
        "STR(<urn:f>(?a))",
        "TRIPLE(<urn:s>, <urn:p>, ?a)",
        "xsd:integer(?a, ?b)",
        "RAND()",
        "UUID()",
        "STRUUID()",
        "BNODE()",
        "(RAND() + ?a)",
        "(?a * RAND())",
        "(-RAND())",
        "STR(!(RAND() = 0))",
        "STR(IF(true, ?a, UUID()))",
        "STR(IF(true, UUID(), ?a))",
        "STR(IF(RAND() < 1, ?a, ?b))",
        "STR(RAND() IN (1, 2))",
        "STR(COALESCE(?a, STRUUID()))",
        "STR((?a = 1) || (RAND() > 1))",
        "STR(1 IN (2, RAND()))",
        "STR(EXISTS { ?a ?b ?n })",
        "NOW()",
        "YEAR(NOW())",
    ] {
        check(clause, false);
    }
    for clause in [
        "STR(!BOUND(?a))",
        "STR(?a = 1 && ?a <= 5)",
        "STR(?a >= 1 || ?a < 4)",
        "STR(SAMETERM(?a, 1))",
        "STR(IF(BOUND(?a), ?a, ?b))",
        "STR(COALESCE(?b, ?a))",
        "STR(?a IN (1, 2))",
        "STR(xsd:boolean(?a))",
    ] {
        check(clause, true);
    }
    check("REPLACE(STR(?a), 'a', 'b')", cfg!(feature = "regex"));
    check("STR(REGEX(STR(?a), 'a'))", cfg!(feature = "regex"));
    check("REGEX(STR(?a), 'a')", false);
    computed_tests::with_registered_calls(&graph, || {
        check("STR(<urn:registered>(?a))", false);
        check("xsd:integer(?a, ?a)", false);
        check("xsd:integer(?a)", true);
    });
    #[cfg(not(target_os = "zkvm"))]
    {
        let _instant = query_now::scope();
        check("NOW() YEAR(NOW())", true);
    }
}

/// Every stored column must pass before the first call, even if it would break no ties.
#[test]
fn computed_keys_wait_for_the_stored_columns() {
    let graph = Graph::load_str(r#"<urn:s> <urn:p> true, "abc" ."#, "turtle").unwrap();
    let local = LocalVocab::for_dataset(&graph);
    let text = graph
        .id_of(&Literal::new_simple_literal("abc").into())
        .unwrap();
    let boolean = graph.id_of(&Literal::from(true).into()).unwrap();
    for clause in ["UCASE(?a) ?b", "?b UCASE(?a)", "?n UCASE(?a) ?b"] {
        let vars = ["a", "b", "n"].map(Variable::new_unchecked).to_vec();
        let mut b = Bindings::unsorted(vars, vec![Row::from_slice(&[text, text, text]); 300]);
        let order = order_by(clause, &b, &local);
        b.rows.last_mut().unwrap()[1] = boolean;
        borrowed::CASE_CHANGES.set(0);
        let cancelled = crate::QueryBudget::cancelled_by(std::sync::Arc::new(true.into()));
        budget::with_budget(&cancelled, || {
            assert!(try_order_ids(&graph, &local, &mut b, &order, 1, None).is_err());
            assert_eq!(
                budget::failure(),
                Some(crate::QueryFailure::Budget(
                    crate::BudgetExceeded::Cancelled
                ))
            );
        });
        assert!(!try_order_ids(&graph, &local, &mut b, &order, 1, None).unwrap());
        assert_eq!(borrowed::CASE_CHANGES.take(), 0);
        b.rows.last_mut().unwrap()[1] = text;
        assert!(try_order_ids(&graph, &local, &mut b, &order, 1, Some(5)).unwrap());
        assert_eq!(borrowed::CASE_CHANGES.take(), 300);
    }
}

/// Direction does not break a lexical tie, and a plain string ranks before a tagged one.
#[test]
fn computed_tags_keep_their_rank_and_input_order() {
    let Pool { graph, local, ids } = pool();
    let mut by_kind = [NO_ID; 3];
    for id in ids.into_iter().filter(|&id| is_local(id)) {
        if let Term::Literal(l) = local.term(id) {
            if l.value() == "abcdefgh15" {
                let kind =
                    usize::from(l.language().is_some()) + usize::from(l.direction().is_some());
                by_kind[kind] = id;
            }
        }
    }
    assert!(!by_kind.contains(&NO_ID));
    let [plain, language, direction] = by_kind;
    let rows: Vec<Row> = [direction, plain, language]
        .into_iter()
        .cycle()
        .take(300)
        .map(|id| Row::from_slice(&[id]))
        .collect();
    let mut b = Bindings::unsorted(vec![Variable::new_unchecked("a")], rows);
    let order = order_by("UCASE(?a)", &b, &local);
    assert!(try_order_ids(&graph, &local, &mut b, &order, 1, Some(102)).unwrap());
    let ids: Vec<_> = b.rows.iter().map(|row| row[0]).collect();
    assert_eq!(ids, [vec![plain; 100], vec![direction, language]].concat());
}

#[cfg(feature = "parallel")]
#[test]
fn computed_columns_on_workers_match_the_general_sort() {
    let Pool { graph, local, ids } = pool();
    let mut rng = Rng(99);
    let _instant = query_now::worker_install(Some(1_000_000));
    let rows = (0..PAR_THRESHOLD + 909)
        .map(|i| {
            Row::from_slice(&[
                ids[rng.below(ids.len())],
                ids[rng.below(ids.len())],
                dict::INLINE_BASE + i as Id,
            ])
        })
        .collect::<Vec<_>>();
    let vars = ["a", "b", "n"].map(Variable::new_unchecked).to_vec();
    for limit in [Some(51), None] {
        let mut got = Bindings::unsorted(vars.clone(), rows.clone());
        let mut want = Bindings::unsorted(vars.clone(), rows.clone());
        // The pinned instant decides which rows come first. The general path gets the year as a
        // constant, because its workers would lose the instant in the same way.
        let keys = |year: &str| {
            let clause = format!("STR(?n < {year} * 10) (?a * 3) DATATYPE(?b) DESC(UCASE(STR(?b))) ?n");
            order_by(&clause, &want, &local)
        };
        let (computed, constant) = (keys("YEAR(NOW())"), keys("1970"));
        assert!(try_order_ids(&graph, &local, &mut got, &computed, 1, limit).unwrap());
        order_general(&graph, &local, &mut want, &constant, 1, limit).unwrap();
        assert!(got.rows == want.rows);
    }
}

/// The parallel passes give the same order as the general path.
#[cfg(feature = "parallel")]
#[test]
fn large_sorts_match_the_general_path() {
    let mut ttl = String::from("@prefix : <http://example.org/> .\n");
    let mut rng = Rng(3);
    for i in 0..PAR_THRESHOLD + 777 {
        ttl.push_str(&format!(":s{i} :p {} . :s{i} :q \"item {}\" .\n", rng.below(40), rng.below(9000)));
    }
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    let (_, pattern) = match spargebra::SparqlParser::new()
        .parse_query("PREFIX : <http://example.org/> SELECT * { ?s :p ?p ; :q ?q }")
        .unwrap()
    {
        spargebra::Query::Select { pattern: GraphPattern::Project { inner, variables }, .. } => (variables, *inner),
        other => panic!("{other}"),
    };
    let mut local = LocalVocab::for_dataset(&graph);
    let b = eval_graph_pattern(&graph, &mut local, &pattern).unwrap();
    let col = |name: &str| CompiledExpr::Var(b.col(&Variable::new_unchecked(name)));
    for order in [
        vec![(false, col("p")), (true, col("q")), (false, col("s"))],
        vec![(true, col("q")), (true, col("s"))],
        vec![(true, col("s"))],
    ] {
        for limit in [None, Some(60), Some(20_000), Some(PAR_THRESHOLD + 300)] {
            let mut got = Bindings::unsorted(b.vars.clone(), b.rows.clone());
            assert!(try_order_ids(&graph, &local, &mut got, &order, 1, limit).unwrap());
            let mut want = Bindings::unsorted(b.vars.clone(), b.rows.clone());
            order_general(&graph, &local, &mut want, &order, 1, limit).unwrap();
            assert!(got.rows == want.rows, "{limit:?}");
        }
    }
}

#[test]
fn expressions_small_inputs_and_strict_limits_decline() {
    let Pool { graph, local, ids } = pool();
    let rows = |n: usize| {
        let rows = (0..n).map(|i| Row::from_slice(&[ids[i % ids.len()]])).collect();
        Bindings::unsorted(vec![Variable::new_unchecked("a")], rows)
    };
    let var = || CompiledExpr::Var(Some(0));
    let run = |b: &mut Bindings, order: &[(bool, CompiledExpr)], limit| try_order_ids(&graph, &local, b, order, 1, limit).unwrap();
    assert!(run(&mut rows(300), &[(false, var())], None));
    assert!(!run(&mut rows(255), &[(false, var())], None));
    assert!(!run(&mut rows(300), &[(false, var())], Some(0)));
    let negated = CompiledExpr::Not(Box::new(var()));
    assert!(!run(&mut rows(300), &[(false, var()), (false, negated)], Some(3)));
    // A repeated or unbound column adds nothing to sort by.
    let reads = |order: &[(bool, CompiledExpr)]| {
        READS.set(0);
        assert!(run(&mut rows(300), order, None));
        READS.get()
    };
    let once = reads(&[(true, var())]);
    assert_eq!(reads(&[(false, CompiledExpr::Var(None)), (true, var()), (false, var())]), once);
    let strict = crate::QueryBudget { strict_numeric_capacity: true, ..Default::default() };
    budget::with_query_budget(&strict, Default::default(), true, || {
        assert!(!run(&mut rows(300), &[(false, var())], None));
    });
    let cancelled = crate::QueryBudget::cancelled_by(std::sync::Arc::new(true.into()));
    budget::with_query_budget(&cancelled, Default::default(), true, || {
        assert!(try_order_ids(&graph, &local, &mut rows(300), &[(false, var())], 1, None).is_err());
    });
}

/// A long sort stops between its pieces, on whichever thread sorts them.
#[test]
fn long_sorts_look_at_the_deadline() {
    let cancelled = crate::QueryBudget::cancelled_by(std::sync::Arc::new(true.into()));
    for n in [1000, 40_000, 60_000] {
        let mut items: Vec<u32> = (0..n).rev().collect();
        let limits =
            budget::with_query_budget(&cancelled, Default::default(), true, budget::snapshot);
        assert_eq!(sort_polled(&mut items, u32::cmp, &limits).is_err(), n > 1000);
        let limits = budget::snapshot();
        assert!(sort_polled(&mut items, u32::cmp, &limits).is_ok());
        assert!(items.is_sorted());
    }
}

#[test]
fn joined_pieces_compare_like_whole_texts() {
    let texts = [&b""[..], b"a", b"b", b"aa", b"ab", b"aab", b"aba", b"abab", b"abb"];
    for x in texts {
        for y in texts {
            for i in 0..=x.len() {
                for j in 0..=y.len() {
                    let got = cmp_joined([&x[..i], &x[i..]], [&y[..j], &y[j..]]);
                    assert_eq!(got, x.cmp(y), "{x:?} at {i}, {y:?} at {j}");
                }
            }
        }
    }
}

#[test]
fn booleans_and_triple_terms_take_the_general_path() {
    let graph = Graph::load_str(
        "<urn:s> <urn:p> true, <<( <urn:a> <urn:b> 3 )>>, 1, 2 .",
        "turtle",
    )
    .unwrap();
    let mut local = LocalVocab::default();
    let computed = local.intern(Literal::from(false).into());
    assert!(is_local(computed));
    let node = || oxrdf::NamedNode::new_unchecked("urn:c");
    let made = local.intern(oxrdf::Triple::new(node(), node(), Literal::from(false)).into());
    let id = |term: Term| graph.id_of(&term).unwrap();
    let triple = graph.iter_ids().map(|t| t[2]).find(|&o| matches!(term_of(&graph, &local, o), Some(Term::Triple(_))));
    let [one, two] = [1, 2].map(|n| id(Literal::from(n).into()));
    let vars = ["a", "b"].map(Variable::new_unchecked).to_vec();
    let order = [0, 1].map(|c| (false, CompiledExpr::Var(Some(c))));
    for odd in [id(Literal::from(true).into()), computed, triple.unwrap(), made] {
        // The larger input is keyed on the worker threads.
        for n in [300, 60_000] {
            for at in [0, 17, n - 1] {
                let sorted = |col: usize, tied: bool| {
                    READS.set(0);
                    let mut rows = vec![Row::from_slice(&[one, one]); n];
                    rows[at][col] = odd;
                    if !tied {
                        rows[at][0] = two;
                    }
                    let mut b = Bindings::unsorted(vars.clone(), rows.clone());
                    let done = try_order_ids(&graph, &local, &mut b, &order, 1, None).unwrap();
                    assert!(done || b.rows == rows);
                    // A later column is checked before the first one is read.
                    assert!(col == 0 || READS.get() == 0);
                    done
                };
                assert!(!sorted(0, true));
                assert!(!sorted(1, true));
                // Even if the first column settles the row.
                assert!(!sorted(1, false));
            }
        }
    }
}

/// Texts, tags and numbers whose keys tie although their terms differ.
fn tied() -> Vec<(Graph, Vec<Id>)> {
    let mut rng = Rng(9);
    let mut graphs = Vec::new();
    let n = 1200;
    let mut objects = |object: &mut dyn FnMut(usize, usize) -> String| {
        let mut ttl = String::new();
        for i in 0..n {
            ttl.push_str(&format!("<urn:s{i:05}> <urn:p> {} .\n", object(i, rng.below(n))));
        }
        let graph = Graph::load_str(&ttl, "turtle").unwrap();
        let ids = graph.iter_ids().map(|t| t[2]).collect();
        graphs.push((graph, ids));
    };
    objects(&mut |_, x| format!("\"Category of {x}\"@{}", ["en", "de"][x % 2]));
    objects(&mut |_, x| format!("\"http://example.org/r/{x}\"^^<urn:dt{}>", x % 3));
    objects(&mut |_, x| format!("0.1000000000000000000000{x:05}"));
    objects(&mut |_, x| format!("0.10000000000000000000000000000000000000000{x:05}"));
    objects(&mut |i, x| if i % 9 == 0 { "0.1e0".into() } else { format!("0.10000000000000000{x}") });
    objects(&mut |_, x| format!("\"2020-01-01T00:00:00.{x:05}\"^^<http://www.w3.org/2001/XMLSchema#dateTime>"));
    // One text in eight does not start like the others, before or after them.
    objects(&mut |i, x| format!("<urn:{}/{x}>", ["a", "zzz"].get(i % 16).unwrap_or(&"some/long/shared/part")));
    objects(&mut |i, x| format!("\"{}{}\"", ["", "zzz"].get(i % 16).unwrap_or(&"some long shared part "), x / 7));
    graphs
}

/// Rows are chosen and sorted by values that are read a fixed number of times.
#[test]
fn values_behind_tied_keys_are_read_once() {
    let vars = ["v", "n"].map(Variable::new_unchecked).to_vec();
    let var = |c| CompiledExpr::Var(Some(c));
    for (graph, ids) in tied() {
        let local = LocalVocab::for_dataset(&graph);
        let rows: Vec<Row> = ids.iter().enumerate().map(|(i, &id)| Row::from_slice(&[id, 1 + i as Id % 50])).collect();
        let n = rows.len();
        for order in [vec![(true, var(0))], vec![(false, var(0))], vec![(false, var(0)), (true, var(1))]] {
            for limit in [Some(12), Some(n / 2), None] {
                let mut got = Bindings::unsorted(vars.clone(), rows.clone());
                COMPARISONS.set(0);
                READS.set(0);
                assert!(try_order_ids(&graph, &local, &mut got, &order, 1, limit).unwrap());
                assert!((n..5 * n).contains(&READS.get()), "{} reads", READS.get());
                if limit == Some(12) {
                    assert!(COMPARISONS.get() < 10 * n, "{} comparisons", COMPARISONS.get());
                }
                let mut want = Bindings::unsorted(vars.clone(), rows.clone());
                order_general(&graph, &local, &mut want, &order, 1, limit).unwrap();
                assert!(got.rows == want.rows, "{limit:?} {:?}", term_of(&graph, &local, ids[1]));
            }
        }
    }
}

/// The columns are walked in a loop, so any number of them fits on a small stack.
#[test]
fn many_tied_columns_need_no_stack() {
    let graph = Graph::load_str("<urn:s> <urn:p> 1, 2 .", "turtle").unwrap();
    let id = |n: i32| graph.id_of(&Literal::from(n).into()).unwrap();
    let (width, n) = (3000, 300);
    let mut rows = vec![Row::from_vec(vec![id(1); width]); n];
    rows[0][width - 1] = id(2);
    let vars: Vec<Variable> = (0..width).map(|i| Variable::new_unchecked(format!("v{i}"))).collect();
    let order: Vec<_> = (0..width).map(|c| (false, CompiledExpr::Var(Some(c)))).collect();
    std::thread::scope(|scope| {
        let sort = || {
            let local = LocalVocab::for_dataset(&graph);
            let mut b = Bindings::unsorted(vars, rows);
            assert!(try_order_ids(&graph, &local, &mut b, &order, 1, None).unwrap());
            assert_eq!(b.rows[n - 1][width - 1], id(2));
        };
        std::thread::Builder::new().stack_size(1 << 18).spawn_scoped(scope, sort).unwrap().join().unwrap();
    });
}

/// Outliers do not cost the other texts their shared prefix.
#[test]
fn a_prefix_need_not_be_shared_by_all() {
    let whole = |text: &'static str| [text.as_bytes(), &[][..]];
    let split = |text: &'static str| <[&[u8]; 2]>::from(text.as_bytes().split_at(3));
    let mut texts = vec![whole("common part 1"), split("common part 2"), whole("common part 3"), whole("common part 4")];
    assert_eq!(shared_prefix(&mut texts), b"common part ");
    texts.extend([whole("a"), whole("z")]);
    assert_eq!(shared_prefix(&mut texts), b"common part ");
    assert_eq!(shared_prefix(&mut []), b"");
}

/// A worker that waits inside another query may sort for this one, under this one's limits.
#[cfg(feature = "parallel")]
#[test]
fn workers_read_dates_under_the_limits_of_their_query() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as Memory};
    let n = PAR_THRESHOLD * 2;
    let mut ttl = String::new();
    for i in 0..n {
        let (year, day) = (1000 + i * 7919 % 2000, 1 + i % 28);
        ttl.push_str(&format!("<urn:s{i}> <urn:day> \"{year}-01-{day:02}\"^^<{}> .\n", xsd::DATE.as_str()));
        let part = i * 7919 % n;
        ttl.push_str(&format!("<urn:s{i}> <urn:time> \"1000-01-01T00:00:00.{part:012}\"^^<{}> .\n", xsd::DATE_TIME.as_str()));
    }
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    let objects = |p: &str| -> Vec<Id> {
        let p = graph.dict().lookup_iri(p);
        graph.iter_ids().filter(|t| t[1] == p).map(|t| t[2]).collect()
    };
    let (days, times) = (objects("urn:day"), objects("urn:time"));
    assert_eq!((days.len(), times.len()), (n, n));
    let rows: Vec<Row> = (0..n).map(|i| Row::from_slice(&[days[i], times[i], days[i % 500]])).collect();
    let vars = ["day", "time", "group"].map(Variable::new_unchecked).to_vec();
    let var = |col| CompiledExpr::Var(Some(col));
    let orders = [
        // Keys tell the days apart. The times share one key, so their values are read as well.
        vec![(false, var(0))],
        vec![(false, var(1))],
        // Workers sort the runs that the first column leaves.
        vec![(false, var(2)), (true, var(0))],
    ];
    let local = LocalVocab::for_dataset(&graph);
    let other = crate::QueryBudget { temporal_year_range: Some((1900, 2100)), ..crate::QueryBudget::unlimited() };
    let pool = rayon::ThreadPoolBuilder::new().num_threads(2).build().unwrap();
    let (waiting, done, helped) = (AtomicBool::new(false), AtomicBool::new(false), AtomicUsize::new(0));
    pool.scope(|scope| {
        scope.spawn(|_| {
            budget::with_budget(&other, || {
                waiting.store(true, Memory::SeqCst);
                while !done.load(Memory::SeqCst) {
                    if rayon::yield_now() == Some(rayon::Yield::Executed) {
                        helped.fetch_add(1, Memory::SeqCst);
                    }
                }
                assert!(budget::failure().is_none());
            });
        });
        // Not a task of its own, or the waiting worker could take all of it.
        // End the other task even if a check here fails.
        struct Done<'a>(&'a AtomicBool);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                self.0.store(true, Memory::SeqCst);
            }
        }
        let _done = Done(&done);
        while !waiting.load(Memory::SeqCst) {
            std::hint::spin_loop();
        }
        for order in &orders {
            let mut want = Bindings::unsorted(vars.clone(), rows.clone());
            order_general(&graph, &local, &mut want, order, 1, None).unwrap();
            let mut got = Bindings::unsorted(vars.clone(), rows.clone());
            assert!(try_order_ids(&graph, &local, &mut got, order, 1, None).unwrap());
            assert!(got.rows == want.rows);
        }
    });
    assert!(helped.into_inner() > 0);
}
