use super::order_keys::{cmp_joined, term_key_for_test, try_order_ids};
use super::*;

/// Terms of every class and literal kind that has keys, with equal values under different terms, values
/// past the reach of the caches, and texts that share long prefixes.
const POOL: &str = r#"
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
    <urn:p> <urn:q> 0, 3, 17, 18, "3"^^xsd:int, "+3"^^xsd:integer, "-4"^^xsd:integer, "-5"^^xsd:integer,
    9223372036854775807, 9007199254740993, 9007199254740992, 99999999999999999999999999999999999999999999,
    1.5, 1.50, 3.0, -0.25, 0.10000000000000000000000000000000001, 0.1, "0.1"^^xsd:float, "0.1"^^xsd:double,
    1e30, -1e30, -0.0e0, 0.0e0, 5e-324, "NaN"^^xsd:double, "NaN"^^xsd:float, "INF"^^xsd:float, "-INF"^^xsd:double,
    "x"^^xsd:integer, "", "a", "ab", "abcdefgh1", "abcdefgh2", "abcdefg", "b", "é", "z", "\u0000",
    "http://example.org/one", "http://example.org/two", "http://example.org", "http://example.orh",
    "a"@en, "b"@de, "a"@fr, "abcdefgh2"@en,
    "2020-01-01"^^xsd:date, "2020-01-01Z"^^xsd:date, "2020-01-02+14:00"^^xsd:date, "-0044-03-15"^^xsd:date,
    "2020-01-01T00:00:00"^^xsd:dateTime, "2020-01-01T00:00:00.0"^^xsd:dateTime,
    "2020-01-01T00:00:00.25"^^xsd:dateTime, "2020-01-01T00:00:00.125Z"^^xsd:dateTime,
    "2020-01-01T05:00:00+05:00"^^xsd:dateTime, "1969-12-31T23:59:59.5Z"^^xsd:dateTime,
    "99999999999-01-01T00:00:00"^^xsd:dateTime, "2019-13-01"^^xsd:date, "10:00:00"^^xsd:time, "PT1H"^^xsd:duration,
    "z"^^<urn:dt>, "y"^^<urn:dt>, <urn:a>, <urn:b>, <http://example.org/x>, <http://example.org/x/y>,
    <http://example.org/y#z>, <http://example.org/>, <aaa:>, <zzz:>, _:x, _:y .
"#;

struct Pool {
    graph: Graph,
    local: LocalVocab<'static>,
    ids: Vec<Id>,
}

fn pool() -> Pool {
    let graph = Graph::load_str(POOL, "turtle").unwrap();
    let mut local = LocalVocab::default();
    let mut ids: Vec<Id> = graph.iter_ids().map(|t| t[2]).collect();
    for term in [
        Term::Literal(Literal::from(41.25)),
        Literal::new_typed_literal("77777777777", xsd::INTEGER).into(),
        Literal::new_typed_literal("3.00", xsd::DECIMAL).into(),
        Literal::new_typed_literal("0.100000000000000000000000000000000001", xsd::DECIMAL).into(),
        Literal::new_simple_literal("abcdefgh15").into(),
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
                assert!(try_order_ids(&graph, &local, &mut got, order, limit).unwrap());
                let mut want = Bindings::unsorted(vars.clone(), rows);
                order_general(&graph, &local, &mut want, order, limit).unwrap();
                assert!(got.rows == want.rows, "{n} {limit:?}");
            }
        }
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
        for limit in [None, Some(60), Some(20_000)] {
            let mut got = Bindings::unsorted(b.vars.clone(), b.rows.clone());
            assert!(try_order_ids(&graph, &local, &mut got, &order, limit).unwrap());
            let mut want = Bindings::unsorted(b.vars.clone(), b.rows.clone());
            order_general(&graph, &local, &mut want, &order, limit).unwrap();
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
    let run = |b: &mut Bindings, order: &[(bool, CompiledExpr)], limit| try_order_ids(&graph, &local, b, order, limit).unwrap();
    assert!(run(&mut rows(300), &[(false, var())], None));
    assert!(!run(&mut rows(255), &[(false, var())], None));
    assert!(!run(&mut rows(300), &[(false, var())], Some(0)));
    let negated = CompiledExpr::Not(Box::new(var()));
    assert!(!run(&mut rows(300), &[(false, var()), (false, negated)], Some(3)));
    let strict = crate::QueryBudget { strict_numeric_capacity: true, ..Default::default() };
    budget::with_query_budget(&strict, Default::default(), || {
        assert!(!run(&mut rows(300), &[(false, var())], None));
    });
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
    let id = |term: Term| graph.id_of(&term).unwrap();
    let triple = graph.iter_ids().map(|t| t[2]).find(|&o| matches!(term_of(&graph, &local, o), Some(Term::Triple(_))));
    let [one, two] = [1, 2].map(|n| id(Literal::from(n).into()));
    let vars = ["a", "b"].map(Variable::new_unchecked).to_vec();
    let order = [0, 1].map(|c| (false, CompiledExpr::Var(Some(c))));
    for odd in [id(Literal::from(true).into()), computed, triple.unwrap()] {
        // The larger input is keyed on the worker threads.
        for n in [300, 60_000] {
            for at in [0, 17, n - 1] {
                let sorted = |col: usize, tied: bool| {
                    let mut rows = vec![Row::from_slice(&[one, one]); n];
                    rows[at][col] = odd;
                    if !tied {
                        rows[at][0] = two;
                    }
                    let mut b = Bindings::unsorted(vars.clone(), rows.clone());
                    let done = try_order_ids(&graph, &local, &mut b, &order, None).unwrap();
                    assert!(done || b.rows == rows);
                    done
                };
                assert!(!sorted(0, true));
                assert!(!sorted(1, true));
                // The first column settles the row, so nothing compares the second.
                assert!(sorted(1, false));
            }
        }
    }
}
