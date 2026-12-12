//! (sq-iywur) Result-equivalence for the opt-in `dp-planner` DPccp
//! join-order enumerator.
//!
//! The library builds with greedy GOO by default. Enabling `dp-planner`
//! selects DP for eligible groups. Both planners use sorted scans, bind joins,
//! optional bitmap prefilters and merge/hash joins. DP can also apply a
//! comparison joining several patterns before materializing candidate pairs.
//!
//! The natural-join cases run in both builds against an independent nested
//! loop oracle. With DP compiled, `without_dp_planner` and zero or tiny
//! planning budgets supply explicit greedy controls.
//!
//! That cross-build identity (DP == greedy == brute-force) IS the on-vs-off equivalence
//! proof. Shapes cover: chain, star, snowflake, a disconnected cross-product BGP (the DP
//! declines and greedy handles it), a CYCLIC triangle (routed to LFTJ, never the DP), a
//! pushed-down numeric FILTER (exercises the DP leaf-scan filter), a repeated-variable
//! pattern, an OPTIONAL wrapping a BGP, and an empty result.

use sparq_core::Graph;
use sparq_engine::query;

const PFX: &str = "PREFIX ex: <http://ex/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

type T = (String, String, String);

/// Run `q` and return its solutions as a SORTED bag of `(var, lexical)` rows —
/// order-independent (join order is never observable) but exact on bound terms.
fn result_bag(graph: &Graph, q: &str) -> Vec<Vec<(String, String)>> {
    sorted_bag(query(graph, &format!("{PFX}{q}")).unwrap())
}

fn sorted_bag(r: sparq_engine::QueryResult) -> Vec<Vec<(String, String)>> {
    // Unbound cells are recorded with an explicit NUL-delimited sentinel, NOT the empty
    // string: no `Term::to_string()` can ever produce this marker (every bound RDF term
    // serializes as `<iri>`, `"lex"…`, or `_:b` — even the empty literal renders WITH its
    // surrounding quotes), so an unbound slot can never collide with a legitimately bound
    // value. sq-iywur (addresses Copilot review re: empty-string ambiguity).
    const UNBOUND: &str = "\0\u{1}unbound\u{1}\0";
    let vars: Vec<String> = r.vars.iter().map(|v| v.as_str().to_string()).collect();
    let mut bag: Vec<Vec<(String, String)>> = r
        .rows
        .iter()
        .map(|row| {
            let mut cells: Vec<(String, String)> = vars
                .iter()
                .zip(row.iter())
                .map(|(v, cell)| (v.clone(), cell.as_ref().map(|t| t.to_string()).unwrap_or_else(|| UNBOUND.to_string())))
                .collect();
            cells.sort();
            cells
        })
        .collect();
    bag.sort();
    bag
}

/// Compare the compiled default and scoped overrides as complete sorted bags.
fn run_all(g: &Graph, q: &str) -> Vec<Vec<(String, String)>> {
    let default = result_bag(g, q);
    #[cfg(feature = "dp-planner")]
    {
        let greedy = sparq_engine::without_dp_planner(|| result_bag(g, q));
        assert_eq!(default, greedy, "compiled default must match greedy for: {q}");
        for &budget in &[0usize, 1, 4096, 1 << 16] {
            let dp = sparq_engine::with_dp_planner_budget(budget, || result_bag(g, q));
            assert_eq!(greedy, dp, "DP (budget={}) must match greedy for: {}", budget, q);
        }
        let dp = sparq_engine::with_dp_planner(|| result_bag(g, q));
        assert_eq!(greedy, dp, "DP (default budget) must match greedy for: {}", q);
    }
    default
}

/// Brute-force reference conjunctive-BGP evaluator: a dead-simple nested-loop join sharing
/// NO code with the engine. Each pattern slot is a constant (exact lexical) or a `?var`.
fn brute(triples: &[T], patterns: &[[&str; 3]]) -> Vec<Vec<(String, String)>> {
    let mut partials: Vec<Vec<(String, String)>> = vec![vec![]];
    for pat in patterns {
        let mut next: Vec<Vec<(String, String)>> = vec![];
        for b in &partials {
            for (s, p, o) in triples {
                let cells = [s.as_str(), p.as_str(), o.as_str()];
                let mut nb = b.clone();
                let mut ok = true;
                for (slot, &val) in pat.iter().zip(cells.iter()) {
                    if let Some(var) = slot.strip_prefix('?') {
                        if let Some((_, bound)) = nb.iter().find(|(v, _)| v == var) {
                            if bound != val {
                                ok = false;
                                break;
                            }
                        } else {
                            nb.push((var.to_string(), val.to_string()));
                        }
                    } else if *slot != val {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    next.push(nb);
                }
            }
        }
        partials = next;
    }
    let mut bag: Vec<Vec<(String, String)>> = partials
        .into_iter()
        .map(|mut row| {
            row.sort();
            row
        })
        .collect();
    bag.sort();
    bag
}

fn load(triples: &[T]) -> Graph {
    let mut nt = String::new();
    for (s, p, o) in triples {
        nt.push_str(s);
        nt.push(' ');
        nt.push_str(p);
        nt.push(' ');
        nt.push_str(o);
        nt.push_str(" .\n");
    }
    Graph::load_str(&nt, "ntriples").unwrap()
}

/// Re-project a brute-force bag down to named variable columns (and re-sort).
fn project(bag: Vec<Vec<(String, String)>>, keep: &[&str]) -> Vec<Vec<(String, String)>> {
    let mut out: Vec<Vec<(String, String)>> = bag
        .into_iter()
        .map(|row| {
            let mut r: Vec<(String, String)> = row.into_iter().filter(|(v, _)| keep.contains(&v.as_str())).collect();
            r.sort();
            r
        })
        .collect();
    out.sort();
    out
}

/// A social dataset: `n` persons each with name/age/city, each city with a country.
fn social_dataset(n: usize) -> Vec<T> {
    let mut v: Vec<T> = vec![];
    for i in 0..n {
        let p = format!("<http://ex/p{i}>");
        v.push((p.clone(), "<http://ex/name>".into(), format!("\"name{i}\"")));
        v.push((
            p.clone(),
            "<http://ex/age>".into(),
            format!("\"{}\"^^<http://www.w3.org/2001/XMLSchema#integer>", i % 50),
        ));
        v.push((p, "<http://ex/city>".into(), format!("<http://ex/city{}>", i % 7)));
    }
    for c in 0..7 {
        v.push((format!("<http://ex/city{c}>"), "<http://ex/country>".into(), format!("<http://ex/country{}>", c % 3)));
    }
    v
}

#[test]
fn chain_join_matches_brute_force() {
    // A 4-pattern chain ?a->?b->?c->?d with dead-end tuples that join nowhere — the DP is
    // free to reorder; every order (and greedy) must yield the same bag.
    let len = 300usize;
    let mut triples: Vec<T> = vec![];
    for i in 0..len {
        triples.push((format!("<http://ex/e/{i}>"), "<http://ex/next>".into(), format!("<http://ex/e/{}>", i + 1)));
        triples.push((format!("<http://ex/e/{i}>"), "<http://ex/next>".into(), format!("<http://ex/dead/{i}>")));
    }
    let g = load(&triples);
    let engine = run_all(&g, "SELECT ?a ?b ?c ?d WHERE { ?a ex:next ?b . ?b ex:next ?c . ?c ex:next ?d }");
    let reference = brute(
        &triples,
        &[
            ["?a", "<http://ex/next>", "?b"],
            ["?b", "<http://ex/next>", "?c"],
            ["?c", "<http://ex/next>", "?d"],
        ],
    );
    assert_eq!(engine, reference, "chain result must equal the brute-force bag");
    assert!(!engine.is_empty(), "non-vacuous");
}

#[test]
fn star_join_matches_brute_force() {
    let triples = social_dataset(120);
    let g = load(&triples);
    let engine = run_all(&g, "SELECT ?p ?name ?age WHERE { ?p ex:name ?name . ?p ex:age ?age . ?p ex:city ?c }");
    let reference = project(
        brute(
            &triples,
            &[
                ["?p", "<http://ex/name>", "?name"],
                ["?p", "<http://ex/age>", "?age"],
                ["?p", "<http://ex/city>", "?c"],
            ],
        ),
        &["p", "name", "age"],
    );
    assert_eq!(engine, reference);
    assert!(!engine.is_empty());
}

#[test]
fn snowflake_matches_brute_force() {
    // Star on ?p (name/age/city) + chain ?p -> ?city -> ?country: a 4-pattern connected
    // BGP mixing a star and a chain, the shape where a bushy DP tree differs most from
    // greedy left-deep.
    let triples = social_dataset(90);
    let g = load(&triples);
    let engine = run_all(
        &g,
        "SELECT ?p ?age ?country WHERE { ?p ex:name ?name . ?p ex:age ?age . ?p ex:city ?city . ?city ex:country ?country }",
    );
    let reference = project(
        brute(
            &triples,
            &[
                ["?p", "<http://ex/name>", "?name"],
                ["?p", "<http://ex/age>", "?age"],
                ["?p", "<http://ex/city>", "?city"],
                ["?city", "<http://ex/country>", "?country"],
            ],
        ),
        &["p", "age", "country"],
    );
    assert_eq!(engine, reference);
    assert!(!engine.is_empty());
}

#[test]
fn disconnected_cross_product_matches_brute_force() {
    // Two patterns sharing NO variable ⇒ a disconnected BGP (cartesian product). The DP
    // declines (returns None) and greedy performs the cross product; result must match.
    let triples: Vec<T> = vec![
        ("<http://ex/a1>".into(), "<http://ex/p>".into(), "\"x\"".into()),
        ("<http://ex/a2>".into(), "<http://ex/p>".into(), "\"y\"".into()),
        ("<http://ex/b1>".into(), "<http://ex/q>".into(), "\"m\"".into()),
        ("<http://ex/b2>".into(), "<http://ex/q>".into(), "\"n\"".into()),
    ];
    let g = load(&triples);
    let engine = run_all(&g, "SELECT ?s ?o ?t ?u WHERE { ?s ex:p ?o . ?t ex:q ?u }");
    let reference = brute(&triples, &[["?s", "<http://ex/p>", "?o"], ["?t", "<http://ex/q>", "?u"]]);
    assert_eq!(engine, reference);
    assert_eq!(engine.len(), 4, "2x2 cross product");
}

#[test]
fn cyclic_triangle_matches_brute_force() {
    // A cyclic BGP (?a->?b->?c->?a) routes to LFTJ (never the binary DP path), but with the
    // planner installed the answer must still be correct.
    let triples: Vec<T> = vec![
        ("<http://ex/a>".into(), "<http://ex/e>".into(), "<http://ex/b>".into()),
        ("<http://ex/b>".into(), "<http://ex/e>".into(), "<http://ex/c>".into()),
        ("<http://ex/c>".into(), "<http://ex/e>".into(), "<http://ex/a>".into()),
        ("<http://ex/a>".into(), "<http://ex/e>".into(), "<http://ex/x>".into()),
    ];
    let g = load(&triples);
    let engine = run_all(&g, "SELECT ?a ?b ?c WHERE { ?a ex:e ?b . ?b ex:e ?c . ?c ex:e ?a }");
    let reference = brute(
        &triples,
        &[["?a", "<http://ex/e>", "?b"], ["?b", "<http://ex/e>", "?c"], ["?c", "<http://ex/e>", "?a"]],
    );
    assert_eq!(engine, reference);
    assert_eq!(engine.len(), 3, "the single triangle, once per rotation");
}

#[test]
fn pushed_filter_in_chain_matches_brute_force() {
    // A pushed-down numeric FILTER on a chain: exercises the DP leaf-scan filter (a Leaf must
    // apply its `pat_filters` entry exactly like the greedy seed scan).
    let mut triples: Vec<T> = vec![];
    for i in 0..40u32 {
        triples.push((
            format!("<http://ex/p{i}>"),
            "<http://ex/age>".into(),
            format!("\"{}\"^^<http://www.w3.org/2001/XMLSchema#integer>", i),
        ));
        triples.push((format!("<http://ex/p{i}>"), "<http://ex/name>".into(), format!("\"n{i}\"")));
    }
    let g = load(&triples);
    let engine = run_all(
        &g,
        "SELECT ?p ?age ?name WHERE { ?p ex:age ?age . ?p ex:name ?name . FILTER(?age > 30) }",
    );
    // Brute-force the two-pattern join, then filter numerically in the reference.
    let joined = brute(&triples, &[["?p", "<http://ex/age>", "?age"], ["?p", "<http://ex/name>", "?name"]]);
    let mut reference: Vec<Vec<(String, String)>> = joined
        .into_iter()
        .filter(|row| {
            row.iter()
                .find(|(v, _)| v == "age")
                .and_then(|(_, lex)| lex.split('"').nth(1))
                .and_then(|n| n.parse::<i64>().ok())
                .is_some_and(|n| n > 30)
        })
        .collect();
    reference.sort();
    assert_eq!(engine, reference);
    assert!(!engine.is_empty());
}

#[test]
fn repeated_variable_pattern_matches_brute_force() {
    // A pattern with a repeated variable (?x ex:knows ?x — self-edges) plus a join: the DP
    // leaf scan must honour the same repeated-variable consistency check as greedy.
    let triples: Vec<T> = vec![
        ("<http://ex/a>".into(), "<http://ex/knows>".into(), "<http://ex/a>".into()),
        ("<http://ex/b>".into(), "<http://ex/knows>".into(), "<http://ex/c>".into()),
        ("<http://ex/a>".into(), "<http://ex/name>".into(), "\"A\"".into()),
        ("<http://ex/b>".into(), "<http://ex/name>".into(), "\"B\"".into()),
    ];
    let g = load(&triples);
    let engine = run_all(&g, "SELECT ?x ?n WHERE { ?x ex:knows ?x . ?x ex:name ?n }");
    let reference = brute(&triples, &[["?x", "<http://ex/knows>", "?x"], ["?x", "<http://ex/name>", "?n"]]);
    assert_eq!(engine, reference);
    assert_eq!(engine.len(), 1, "only the self-loop node a joins");
}

#[test]
fn optional_over_bgp_matches_brute_force() {
    // OPTIONAL wrapping a BGP: the inner required + optional BGPs each flow through the
    // binary executor, so the planner install must not perturb OPTIONAL semantics.
    let triples = social_dataset(30);
    let g = load(&triples);
    let engine = run_all(
        &g,
        "SELECT ?p ?name ?country WHERE { ?p ex:name ?name . ?p ex:city ?city . OPTIONAL { ?city ex:country ?country } }",
    );
    // Every person has a city, every city a country in this dataset, so OPTIONAL always binds.
    let reference = project(
        brute(
            &triples,
            &[
                ["?p", "<http://ex/name>", "?name"],
                ["?p", "<http://ex/city>", "?city"],
                ["?city", "<http://ex/country>", "?country"],
            ],
        ),
        &["p", "name", "country"],
    );
    assert_eq!(engine, reference);
    assert!(!engine.is_empty());
}

#[test]
fn empty_result_matches_brute_force() {
    // A connected BGP whose join is empty (no person has the sought predicate value).
    let triples = social_dataset(20);
    let g = load(&triples);
    let engine = run_all(
        &g,
        "SELECT ?p WHERE { ?p ex:name ?name . ?p ex:age ?age . ?p ex:nonexistent ?z }",
    );
    assert!(engine.is_empty(), "no such predicate ⇒ empty under every plan");
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_predicate_requires_complete_endpoints_and_filters_before_materializing() {
    use sparq_engine::{
        query_prepared_with_budget_detailed, without_dp_planner, BudgetExceeded, PreparedQuery,
        QueryBudget, QueryFailure,
    };

    let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
    for i in 0..10 {
        ttl.push_str(&format!("ex:s{i} ex:p {i} ; ex:q 1 ; ex:r {} .\n", i + 1));
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let budget = QueryBudget {
        max_rows: Some(30),
        ..Default::default()
    };
    let expected: Vec<_> = (0..10).map(|i| format!("<http://ex/s{i}>")).collect();
    for (patterns, expr, eligible, start) in [
        (
            "?s ex:p ?x . ?s ex:q ?y . ?t ex:r ?z",
            "?x + ?y = ?z",
            true,
            0,
        ),
        // A comparison that also spans a natural join must filter its output.
        (
            "?s ex:p ?x . ?s ex:q ?y . ?t ex:r ?z",
            "?x + ?y = ?z && ?x >= ?y",
            true,
            1,
        ),
        (
            "?t ex:r ?z . ?s ex:p ?x . ?s ex:q ?y",
            "?z = ?x + ?y",
            true,
            0,
        ),
        (
            "?s ex:p ?x . ?s ex:q ?y . ?t ex:r ?z",
            "sameTerm(?s, ?t) && ?z > -(?x + ?y + 1)",
            true,
            0,
        ),
        // The two relations supplying x and y have no edge of their own.
        (
            "?s ex:p ?x . ex:s0 ex:q ?y . ?t ex:r ?z",
            "?x + ?y = ?z",
            false,
            0,
        ),
        (
            "?s ex:p ?x . ?s ex:q ?y . ?t ex:r ?z",
            "ABS(?x + ?y) = ?z",
            false,
            0,
        ),
        (
            "?s ex:p ?x . ?s ex:q ?y . ?t ex:r ?z",
            "?x + ?y = ?z || false",
            false,
            0,
        ),
    ] {
        let q = PreparedQuery::parse(&format!(
            "{PFX} SELECT ?s WHERE {{ {patterns} FILTER({expr}) }}"
        ))
        .unwrap();
        let run = |limit: &QueryBudget| {
            query_prepared_with_budget_detailed(&g, &q, limit).map(|r| {
                let mut bag: Vec<_> = r
                    .rows
                    .into_iter()
                    .map(|row| row[0].as_ref().unwrap().to_string())
                    .collect();
                bag.sort();
                bag
            })
        };
        assert_eq!(run(&QueryBudget::unlimited()).unwrap(), expected[start..]);
        let overflow = QueryFailure::Budget(BudgetExceeded::Rows);
        assert_eq!(without_dp_planner(|| run(&budget)).unwrap_err(), overflow);
        if eligible {
            assert_eq!(run(&budget).unwrap(), expected[start..]);
            // Both inputs fit but the joined rows exceed the byte cap
            // before SELECT projects away all but one column.
            let bytes = QueryBudget {
                max_bytes: Some(160),
                ..Default::default()
            };
            assert_eq!(
                run(&bytes).unwrap_err(),
                QueryFailure::Budget(BudgetExceeded::Bytes)
            );
        } else {
            assert_eq!(run(&budget).unwrap_err(), overflow);
        }
    }
}

#[cfg(feature = "dp-planner")]
fn pair_bag(result: sparq_engine::QueryResult) -> Vec<(String, String)> {
    let mut pairs: Vec<_> = result
        .rows
        .iter()
        .map(|r| {
            (
                r[0].as_ref().unwrap().to_string(),
                r[1].as_ref().unwrap().to_string(),
            )
        })
        .collect();
    pairs.sort();
    pairs
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_two_sided_predicates_match_randomized_nested_loops() {
    use sparq_engine::{query_with_budget, without_dp_planner, QueryBudget};

    // Each operand needs two patterns. A second edge between individual
    // patterns must not let the first predicate fire on an incomplete side.
    let q = format!(
        "{PFX} SELECT ?s ?t WHERE {{
        ?s ex:p ?x . ?t ex:r ?z . ?s ex:q ?y . ?t ex:w ?v
        FILTER(?x + ?y = ?z - ?v && ?x < ?z) }}"
    );
    let budget = QueryBudget {
        max_rows: Some(300),
        ..Default::default()
    };
    let mut state = 2918_u64;
    let mut sample = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (state >> 32) % 6
    };
    for round in 0..12 {
        let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
        let mut left = Vec::new();
        let mut right = Vec::new();
        for i in 0..12 {
            let (x, y, z, v) = (sample(), sample(), sample() + 4, sample());
            ttl.push_str(&format!(
                "ex:s{i} ex:p {x}, {}, \"bad\" ; ex:q {y}, {} . ex:t{i} ex:r {z} ; ex:w {v} .\n",
                x + 1,
                y + 1
            ));
            // The string operand is a SPARQL arithmetic error and cannot match.
            for a in [x, x + 1] {
                for b in [y, y + 1] {
                    left.push((i, a, b));
                }
            }
            right.push((i, z, v));
        }
        let mut expected = Vec::new();
        for &(s, x, y) in &left {
            for &(t, z, v) in &right {
                if x + y + v == z && x < z {
                    expected.push((format!("<http://ex/s{s}>"), format!("<http://ex/t{t}>")));
                }
            }
        }
        expected.sort();
        assert!(expected.windows(2).any(|w| w[0] == w[1]));
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let g = if round % 2 == 0 {
            g.into_compressed()
        } else {
            g
        };
        let run = || query_with_budget(&g, &q, &budget);
        assert_eq!(
            without_dp_planner(run).unwrap_err(),
            "query budget exceeded (max-rows)"
        );
        assert_eq!(pair_bag(run().unwrap()), expected, "round {round}");
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_cheaper_partial_edge_cannot_drop_a_later_comparison() {
    // Joining x to z first looks cheap and satisfies the inequality. It
    // would split the x+y endpoint, so the DP must reject that cut.
    let mut ttl = String::from("@prefix ex: <http://ex/> . ex:s ex:p 0 .\n");
    for i in 1..=10 {
        ttl.push_str(&format!("ex:s ex:q {i} .\n"));
    }
    for i in 1..=8 {
        ttl.push_str(&format!("ex:t{i} ex:r {i} .\n"));
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let q = format!(
        "{PFX} SELECT ?y ?z WHERE {{
        ?s ex:p ?x . ?s ex:q ?y . ?t ex:r ?z FILTER(?x < ?z && ?x + ?y = ?z) }}"
    );
    let budget = sparq_engine::QueryBudget {
        max_rows: Some(30),
        ..Default::default()
    };
    let actual = pair_bag(sparq_engine::query_with_budget(&g, &q, &budget).unwrap());
    let expected: Vec<_> = (1..=8)
        .map(|i| {
            let value = format!("\"{i}\"^^<http://www.w3.org/2001/XMLSchema#integer>");
            (value.clone(), value)
        })
        .collect();
    assert_eq!(actual, expected);
}

#[cfg(feature = "dp-planner")]
fn assert_greedy_bag(
    g: &Graph,
    q: &sparq_engine::PreparedQuery,
    budget: &sparq_engine::QueryBudget,
    count: usize,
) {
    use sparq_engine::{
        count_prepared_with_budget, query_json_prepared_with_budget, query_prepared_with_budget,
        without_dp_planner,
    };
    let run = || sorted_bag(query_prepared_with_budget(g, q, budget).unwrap());
    let expected = without_dp_planner(run);
    assert_eq!(expected.len(), count);
    assert_eq!(run(), expected);
    assert_eq!(count_prepared_with_budget(g, q, budget).unwrap(), count);
    let json = query_json_prepared_with_budget(g, q, budget).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(doc["results"]["bindings"].as_array().unwrap().len(), count);
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_selective_natural_join_precedes_broad_comparison() {
    use sparq_engine::{PreparedQuery, QueryBudget};

    let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
    for i in 0..1024 {
        ttl.push_str(&format!("ex:p{i} ex:country \"US\" .\n"));
    }
    for i in 0..10 {
        ttl.push_str(&format!("ex:p0 ex:award ex:a{i} .\n"));
    }
    for i in 0..8 {
        ttl.push_str(&format!("ex:o{i} ex:serves \"US\" .\n"));
    }
    // Each scan fits, but joining countries to offices before restricting
    // the people to award winners would overflow the working set.
    let budget = QueryBudget {
        max_rows: Some(2000),
        ..Default::default()
    };
    let people = "?p ex:country ?x . ?p ex:award ?award .";
    let offices = "?office ex:serves ?z .";
    for compressed in [false, true] {
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let g = if compressed { g.into_compressed() } else { g };
        for body in [format!("{people} {offices}"), format!("{offices} {people}")] {
            let q = PreparedQuery::parse(&format!(
                "{PFX} SELECT ?p ?award ?office WHERE {{ {body} FILTER(?x = ?z) }}"
            ))
            .unwrap();
            assert_greedy_bag(&g, &q, &budget, 80);
        }
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_natural_comparison_charges_materialized_scans_before_reduction() {
    use sparq_engine::PreparedQuery;

    let mut ttl = String::from(
        "@prefix ex: <http://ex/> . ex:gold ex:minimum 20 . ex:silver ex:minimum 10 .\n",
    );
    for i in 0..256 {
        ttl.push_str(&format!(
            "ex:p{i} ex:score 20 . ex:p{} ex:threshold 19 .\n",
            i + 255
        ));
    }
    let q = PreparedQuery::parse(&format!(
        "{PFX} SELECT ?p ?medal WHERE {{
            ?p ex:score ?x . ?p ex:threshold ?y . ?medal ex:minimum ?z
            FILTER(?x > ?y && ?x = ?z)
        }}"
    ))
    .unwrap();
    // A bitmap can prune the second scan but the driver still has
    // two columns. The last cap would fit a one-column driver.
    assert_scan_limits(&ttl, &q, "p255", "gold", &[128, 1024]);
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_partial_overlap_restricts_people_before_pairing_scores() {
    use sparq_engine::{PreparedQuery, QueryBudget};

    let mut ttl = String::from(
        "@prefix ex: <http://ex/> . ex:gold ex:minimum 15 . ex:silver ex:minimum 10 .\n",
    );
    for i in 0..100 {
        ttl.push_str(&format!(
            "ex:p{i} ex:score 20,21,22,23,24,25,26,27,28,29 . ex:p{} ex:award ex:a0,ex:a1,ex:a2 .\n",
            i + 90
        ));
    }
    let q = PreparedQuery::parse(&format!(
        "{PFX} SELECT ?p ?a ?medal WHERE {{
            ?p ex:score ?x . ?p ex:award ?a . ?medal ex:minimum ?threshold
            FILTER(?x > ?threshold)
        }}"
    ))
    .unwrap();
    for compressed in [false, true] {
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let g = if compressed { g.into_compressed() } else { g };
        for (max_rows, max_bytes) in [(Some(1500), None), (None, Some(16000))] {
            let budget = QueryBudget {
                max_rows,
                max_bytes,
                ..Default::default()
            };
            assert_greedy_bag(&g, &q, &budget, 600);
        }
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_charges_rhs_before_a_second_key_prunes_it() {
    use sparq_engine::PreparedQuery;

    // The driver fits. All the extra RHS rows pass a subject bitmap, but
    // none has the required object. The final comparison keeps one score.
    let mut ttl = String::from("@prefix ex: <http://ex/> . ex:gold ex:minimum 14 .\n");
    for i in 0..16 {
        ttl.push_str(&format!(
            "ex:p{i} ex:score {i} ; ex:other 100,101,102,103 .\n"
        ));
    }
    let q = PreparedQuery::parse(&format!(
        "{PFX} SELECT ?p ?kind WHERE {{
            ?p ex:score ?x . ?p ?kind ?x . ?medal ex:minimum ?z FILTER(?x > ?z)
        }}"
    ))
    .unwrap();
    assert_scan_limits(&ttl, &q, "p15", "score", &[192]);
}

#[cfg(feature = "dp-planner")]
fn assert_scan_limits(
    ttl: &str,
    q: &sparq_engine::PreparedQuery,
    person: &str,
    value: &str,
    byte_caps: &[usize],
) {
    use sparq_engine::{
        count_prepared_with_budget, query_json_prepared_with_budget,
        query_prepared_with_budget_detailed, BudgetExceeded, QueryBudget, QueryFailure,
    };

    for compressed in [false, true] {
        let g = Graph::load_str(ttl, "turtle").unwrap();
        let g = if compressed { g.into_compressed() } else { g };
        let run = |b: &QueryBudget| query_prepared_with_budget_detailed(&g, q, b);
        assert_eq!(
            pair_bag(run(&QueryBudget::unlimited()).unwrap()),
            [(
                format!("<http://ex/{person}>"),
                format!("<http://ex/{value}>")
            )]
        );
        let row_cap = (Some(16), None, BudgetExceeded::Rows);
        let bytes = byte_caps
            .iter()
            .map(|&n| (None, Some(n), BudgetExceeded::Bytes));
        for (max_rows, max_bytes, cause) in std::iter::once(row_cap).chain(bytes) {
            let budget = QueryBudget {
                max_rows,
                max_bytes,
                ..Default::default()
            };
            let error = QueryFailure::Budget(cause);
            assert_eq!(run(&budget).unwrap_err(), error);
            assert_eq!(
                count_prepared_with_budget(&g, q, &budget).unwrap_err(),
                error.to_string()
            );
            assert_eq!(
                query_json_prepared_with_budget(&g, q, &budget).unwrap_err(),
                error.to_string()
            );
        }
    }
}
