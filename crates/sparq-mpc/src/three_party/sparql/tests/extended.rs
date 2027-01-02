use super::*;

const FACT: &str = "GRAPH ?a { ?p :pay ?v }";
const DISTINCT: &str = "{ SELECT DISTINCT ?p ?v WHERE { GRAPH ?a { ?p :pay ?v } } }";

fn sum(body: &str) -> String {
    format!("{PREFIX}SELECT (SUM(?v) AS ?t) WHERE {{ {body} }}")
}

fn limits(query: &SumQuery, n: usize) -> Limits {
    Limits {
        layout: Layout::Cheapest,
        fact_rows: vec![100; n],
        register_rows: vec![vec![100; n]; query.registers.len()],
        groups: groups(query),
        max_value: 100,
    }
}

/// Local labels are shared within a holder and disjoint across holders in the oracle.
fn compare(text: &str, data: &[String], seed: u8) -> Result<Answer, MpcError> {
    let query = SumQuery::parse(text).unwrap_or_else(|e| panic!("{e} in {text}"));
    compare_query(query, text, data, seed)
}

fn compare_query(
    query: SumQuery,
    text: &str,
    data: &[String],
    seed: u8,
) -> Result<Answer, MpcError> {
    let limits = limits(&query, data.len());
    let plan = query.plan(&limits, [seed; 32]).unwrap();
    let holders = data
        .iter()
        .map(|s| query.rows(&load(s), &limits))
        .collect::<Result<Vec<_>, _>>()?;
    let [outcome, ..] = run_in_process(&plan, &holders).unwrap();
    let answer = query.solutions(&plan, &outcome.answer, &limits).unwrap();
    let quads: String = data
        .iter()
        .enumerate()
        .map(|(i, s)| s.replace("_:", &format!("_:h{i}_")))
        .collect();
    let expected = sparq_engine::query(&load(&with_merge(&quads)), text).unwrap();
    assert_eq!(answer.vars, expected.vars);
    assert_eq!(sorted(&answer), sorted(&expected), "{text}\n{quads}");
    Ok(outcome.answer)
}

fn data() -> [String; 2] {
    [
        format!(
            "<urn:x:p> <urn:x:pay> \"7\"^^<{INTEGER}> <urn:g> .\n\
                 <urn:x:q> <urn:x:pay> \"2\"^^<{INTEGER}> <urn:g> .\n\
                 <urn:x:p> <urn:x:kind> <urn:x:A> <urn:g> .\n"
        ),
        format!(
            "<urn:x:p> <urn:x:pay> \"7\"^^<{INTEGER}> <urn:h> .\n\
                 <urn:x:p> <urn:x:stop> <urn:x:yes> <urn:h> .\n\
                 <urn:x:q> <urn:x:link> <urn:x:r> <urn:h> .\n\
                 <urn:x:r> <urn:x:ok> <urn:x:yes> <urn:h> .\n"
        ),
    ]
}

#[test]
fn accepted_patterns_match_the_dataset() {
    for (i, (pattern, total)) in [
        (DISTINCT.to_owned(), 9),
        ("{ SELECT DISTINCT ?v WHERE { ?p :pay ?v } }".into(), 9),
        (format!("{FACT} FILTER NOT EXISTS {{ ?p :stop :yes }}"), 2),
        (format!("{FACT} FILTER EXISTS {{ GRAPH ?b {{ ?p :stop :yes }} }}"), 14),
        (format!("{FACT} FILTER EXISTS {{ ?p :stop ?who }}"), 14),
        (format!("{FACT} FILTER NOT EXISTS {{ GRAPH ?b {{ ?p :stop ?z FILTER(?z = :yes) }} }}"), 2),
        (format!("{FACT} FILTER (EXISTS {{ GRAPH ?b {{ {{ ?p :link+ ?r . ?r :ok :yes }} UNION {{ ?p :other :ok }} }} }} && ?v < 6)"), 2),
        (format!("{FACT} FILTER (EXISTS {{ GRAPH ?b {{ ?p :link/:ok :yes }} }} && NOT EXISTS {{ ?v :unused ?z }})"), 2),
        (format!("{FACT} MINUS {{ ?p :stop :yes }}"), 2),
        (format!("{FACT} MINUS {{ GRAPH ?b {{ ?p :stop :yes OPTIONAL {{ ?p :other ?o }} }} }}"), 2),
        (format!("{FACT} MINUS {{ SELECT DISTINCT ?p WHERE {{ GRAPH ?b {{ ?p :stop ?z }} }} }}"), 2),
        (format!("{FACT} MINUS {{ ?p :stop :yes }} GRAPH ?c {{ ?p :link ?q }}"), 2),
        (format!("{FACT} MINUS {{ ?p :stop :yes }} MINUS {{ ?p :link ?q }}"), 0),
        (format!("{DISTINCT} GRAPH ?b {{ ?p :kind ?k }} FILTER(?k = :A) FILTER(?v > 2)"), 7),
        (format!("{FACT} GRAPH ?b {{ ?p :kind ?k }} FILTER(?k = :A && ?v > 2)"), 14),
        (format!("{FACT} {{ SELECT DISTINCT ?p WHERE {{ ?p :kind ?k }} }} FILTER(?p = :p)"), 14),
        (format!("{FACT} FILTER NOT EXISTS {{ ?p :kind ?z }} FILTER NOT EXISTS {{ ?p :none ?z }}"), 2),
        (format!("{FACT} {{ SELECT DISTINCT ?p WHERE {{ ?p :kind ?k }} }} FILTER EXISTS {{ ?p :stop ?k }}"), 14),
        (format!("{FACT} GRAPH ?b {{ ?p :link ?k }} FILTER NOT EXISTS {{ ?p :stop ?z }}"), 2),
    ].into_iter().enumerate() {
        assert_eq!(compare(&sum(&pattern), &data(), i as u8).unwrap(), Answer::Totals(vec![Some(total)]), "{pattern}");
    }
}

#[test]
fn projected_columns_and_unbound_markers_define_identity() {
    let text = sum("{ SELECT DISTINCT ?p ?v ?x ?y WHERE { GRAPH ?f {
        ?p :pay ?v OPTIONAL { ?p :x ?x } OPTIONAL { ?p :y ?y }
    } } } GRAPH ?r { ?p :ok :yes }");
    let query = SumQuery::parse(&text).unwrap();
    assert!(!query.has_outer_filter());
    let fact = query.table(1).unwrap();
    assert_eq!(fact.keys, [vec!["p"], vec!["p", "v", "x", "y"]]);
    assert_eq!(fact.value.as_deref(), Some("v"));
    assert!(query.table(2).is_none());
    let mut holders: Vec<_> = ["x", "y", "x"]
        .into_iter()
        .enumerate()
        .map(|(i, p)| {
            format!(
                "<urn:x:p> <urn:x:pay> \"7\"^^<{INTEGER}> <urn:{i}> .\n\
                 <urn:x:p> <urn:x:{p}> <urn:x:same> <urn:{i}> .\n"
            )
        })
        .collect();
    holders[1] += "<urn:x:p> <urn:x:ok> <urn:x:yes> <urn:1> .\n";
    assert_eq!(
        compare(&text, &holders, 17).unwrap(),
        Answer::Totals(vec![Some(14)])
    );
}

#[test]
fn identical_blank_labels_belong_to_different_holders() {
    let text = sum("{ SELECT DISTINCT ?v ?b WHERE { GRAPH ?f { ?b :pay ?v } } }");
    let data = ["a", "b"].map(|g| format!("_:same <urn:x:pay> \"4\"^^<{INTEGER}> <urn:{g}> .\n"));
    assert_eq!(
        compare(&text, &data, 9).unwrap(),
        Answer::Totals(vec![Some(8)])
    );
    // Identical private labels, even if a loader happens to rename them.
    let query = SumQuery::parse(&text).unwrap();
    let limits = limits(&query, 2);
    let plan = query.plan(&limits, [8; 32]).unwrap();
    let rows = [0, 1].map(|_| query.rows(&load(&data[0]), &limits).unwrap());
    let [outcome, ..] = run_in_process(&plan, &rows).unwrap();
    assert_eq!(outcome.answer, Answer::Totals(vec![Some(8)]));
}

#[test]
fn exists_registers_come_last_and_the_fact_gets_first_choice_of_filters() {
    let text = sum(r###"
       # FILTER NOT EXISTS { } GRAPH ?f { }
       FILTER NOT EXISTS { ?u :stop :x }
       GRAPH ?exists { ?p :pay ?v ; :u ?u ; :k ?k ; :l ?l ; :minus ?m ; :z ?z }
       GRAPH ?r { ?p :ok ?status FILTER(?status != "FILTER EXISTS { }") }
       FILTER ( ?p = :p && ?status != """{}""" && ?v < 7 &&
           EXISTS { GRAPH ?b { ?k :allowed :yes } } )
       MINUS { ?m :blocked :yes }
       { SELECT DISTINCT ?l WHERE { ?l :status <urn:#stop> } }
       FiLTeR NoT ExIsTs # do not move me
         { ?z :no :yes }
    "###);
    let query = SumQuery::parse(&text).unwrap();
    assert!(query.has_outer_filter());
    let mut lim = limits(&query, 2);
    lim.register_rows = (1..=6).map(|i| vec![i, i + 1]).collect();
    let plan = query.plan(&lim, [0; 32]).unwrap();
    for (i, (var, weight)) in [
        ("p", Weight::Pairs { max_amount: 1 }),
        ("m", Weight::Absent),
        ("l", Weight::Once),
        ("u", Weight::Absent),
        ("k", Weight::Once),
        ("z", Weight::Absent),
    ]
    .into_iter()
    .enumerate()
    {
        let table = query.table(i).unwrap();
        assert_eq!(table.keys, [[var]]);
        assert_eq!(plan.query().joins[i].weight, weight);
        assert_eq!(plan.query().joins[i].register_rows, [i + 1, i + 2]);
    }
    assert!(query
        .table(6)
        .unwrap()
        .query
        .to_string()
        .contains("?p = <urn:x:p>"));
    let register = query.table(0).unwrap().query.to_string();
    assert!(!register.contains("?p = <urn:x:p>"));
    assert!(register.contains("?status !=") || register.contains("?status ="));
}

#[test]
fn private_subquery_names_do_not_join_outer_graph_names() {
    let body = format!("{FACT} {{ SELECT DISTINCT ?p WHERE {{ GRAPH ?b {{ ?p :stop ?a }} }} }}");
    assert_eq!(
        compare(&sum(&body), &data(), 71).unwrap(),
        Answer::Totals(vec![Some(14)])
    );
    refused(
        &format!(
            "{FACT} {{ SELECT DISTINCT ?p WHERE {{ ?p :stop ?inner }} }}
        FILTER EXISTS {{ GRAPH ?inner {{ ?v :flag :yes }} }}"
        ),
        "graph variable",
    );
}

#[test]
fn the_first_complete_assignment_wins() {
    refused(
        "GRAPH ?x { ?p :ok :yes } { SELECT DISTINCT ?p WHERE { ?p :pay ?v } }",
        "no fact block binds",
    );
    let query = SumQuery::parse(&sum(
        "GRAPH ?x { ?p :pay ?v } GRAPH ?y { ?p :other ?v ; :tag ?t }
         { SELECT DISTINCT ?p ?t WHERE { GRAPH ?z { ?p :tag ?t } } }",
    ))
    .unwrap();
    assert!(query
        .table(2)
        .unwrap()
        .query
        .to_string()
        .contains("GRAPH ?y"));
    let query =
        SumQuery::parse(&sum(&format!("{DISTINCT} GRAPH ?second {{ ?p :pay ?v }}"))).unwrap();
    assert!(query
        .table(1)
        .unwrap()
        .query
        .to_string()
        .contains("GRAPH ?second"));
    assert!(
        !query
            .plan(&limits(&query, 2), [0; 32])
            .unwrap()
            .query()
            .distinct
    );
    let query =
        SumQuery::parse(&sum(&format!("{DISTINCT} GRAPH ?second {{ ?p :ok :yes }}"))).unwrap();
    let mut lim = limits(&query, 2);
    assert!(query.plan(&lim, [0; 32]).unwrap().query().distinct);
    lim.register_rows.push(vec![2; 2]);
    assert!(query.plan(&lim, [0; 32]).is_err());
}

#[test]
fn only_pairs_count_repeats_against_the_row_limit() {
    let data = [format!(
        "<urn:x:p> <urn:x:pay> \"7\"^^<{INTEGER}> <urn:g> .\n\
         <urn:x:p> <urn:x:stop> <urn:x:a> <urn:g> .\n\
         <urn:x:p> <urn:x:stop> <urn:x:b> <urn:g> .\n"
    )];
    for (tail, total) in [
        ("FILTER EXISTS { ?p :stop ?z }", Some(7)),
        ("FILTER NOT EXISTS { ?p :stop ?z }", Some(0)),
        ("MINUS { ?p :stop ?z }", Some(0)),
        ("GRAPH ?b { ?p :stop ?z }", None),
    ] {
        let query = SumQuery::parse(&sum(&format!("{FACT} {tail}"))).unwrap();
        let limits = Limits {
            register_rows: vec![vec![1]],
            ..limits(&query, 1)
        };
        let plan = query.plan(&limits, [3; 32]).unwrap();
        let rows = query.rows(&load(&data[0]), &limits).unwrap();
        if let Some(total) = total {
            let [outcome, ..] = run_in_process(&plan, &[rows]).unwrap();
            assert_eq!(outcome.answer, Answer::Totals(vec![Some(total)]), "{tail}");
        } else {
            assert!(refused_without_sending(&plan, 0, &rows).contains("too many rows"));
        }
    }
}

fn refused(pattern: &str, reason: &str) {
    let err = SumQuery::parse(&sum(pattern)).unwrap_err().to_string();
    assert!(
        err.contains(reason),
        "expected {reason} for {pattern}, got {err}"
    );
}

#[test]
fn exists_rejects_outer_references_and_unsafe_substitution() {
    for expr in [
        "?p :x ?z FILTER(?v = 1)",
        "?p :x ?z FILTER(BOUND(?v))",
        "{ ?p :x ?z FILTER(?r = 1) } ?p :a ?r",
        "{ { ?p :x ?z } UNION { ?p :y ?r } } FILTER(?z = 1)",
    ] {
        refused(
            &format!("{FACT} FILTER NOT EXISTS {{ GRAPH ?b {{ {expr} }} }}"),
            "certainly bind",
        );
    }
    for expr in [
        "?p :x ?z OPTIONAL { ?p :y ?r }",
        "?p :x ?z MINUS { ?p :y ?r }",
        "?p :x ?z BIND(?v AS ?w)",
        "?p :x ?z VALUES ?z { 1 2 }",
        "{ SELECT ?p WHERE { ?p :x ?r } }",
        "?p :x ?z FILTER EXISTS { ?p :y ?r }",
    ] {
        let text = format!("{FACT} FILTER EXISTS {{ GRAPH ?b {{ {expr} }} }}");
        assert!(SumQuery::parse(&sum(&text)).is_err(), "{text}");
    }
    for (tail, reason) in [
        ("FILTER EXISTS { ?q :x ?z }", "shared variable"),
        (
            "FILTER EXISTS { GRAPH ?b { { ?p :x ?z } UNION { ?q :x ?z } } }",
            "every branch",
        ),
        ("FILTER EXISTS { ?p :x ?z . ?z :y ?r }", "one triple"),
        ("FILTER EXISTS { ?p :x+ ?z }", "one triple"),
        (
            "FILTER EXISTS { SELECT DISTINCT ?p WHERE { ?p :x ?z } }",
            "one triple",
        ),
        ("FILTER EXISTS { GRAPH ?a { ?p :x ?z } }", "graph variable"),
        // ?t is the result alias, outside the WHERE pattern.
        ("FILTER EXISTS { GRAPH ?t { ?p :x ?z } }", "graph variable"),
        ("FILTER EXISTS { GRAPH ?b { ?p :x ?b } }", "graph variable"),
        ("FILTER EXISTS { GRAPH :b { ?p :x ?z } }", "GRAPH needs"),
        (
            "FILTER EXISTS { GRAPH ?b { ?s :q* <<( ?p :r :o )>> } }",
            "triple term",
        ),
        (
            "GRAPH ?b { ?p :x ?z } FILTER EXISTS { ?v :y ?z }",
            "another table",
        ),
        (
            "FILTER (EXISTS { ?p :x ?z } || ?v > 0)",
            "top-level conjuncts",
        ),
        (
            "FILTER IF(EXISTS { ?p :x ?z }, true, false)",
            "top-level conjuncts",
        ),
    ] {
        refused(&format!("{FACT} {tail}"), reason);
    }
}

#[test]
fn minus_respects_its_left_side() {
    for (body, reason) in [
        (
            "GRAPH ?a { ?p :pay ?v } MINUS { ?p :x ?z } GRAPH ?c { ?p :y ?z }",
            "later block",
        ),
        (
            "GRAPH ?a { ?p :pay ?v } GRAPH ?c { ?p :y ?z } MINUS { ?p :x ?z }",
            "outside the fact",
        ),
        (
            "GRAPH ?a { ?p :pay ?v } MINUS { GRAPH ?t { ?p :x ?z } }",
            "graph variable",
        ),
        (
            "GRAPH ?a { ?p :pay ?v } MINUS { ?q :x ?z }",
            "removes nothing",
        ),
        (
            "GRAPH ?c { ?p :a ?z } MINUS { ?p :x ?z } GRAPH ?a { ?p :pay ?v }",
            "left of MINUS",
        ),
        (
            "GRAPH ?a { ?p :pay ?v } { GRAPH ?c { ?p :a ?z } MINUS { ?p :x ?z } }",
            "left spine",
        ),
        (
            "GRAPH ?a { ?p :pay ?v } MINUS { SELECT DISTINCT ?p ?z WHERE { ?p :x ?z } }",
            "not a join key",
        ),
        (
            "GRAPH ?a { ?p :pay ?v } MINUS { ?p :x ?z . ?z :y ?r }",
            "one triple",
        ),
    ] {
        refused(body, reason);
    }
}

#[test]
fn only_repeatable_single_block_filters_move() {
    for expr in [
        "NOW()",
        "RAND()",
        "UUID()",
        "STRUUID()",
        "BNODE()",
        "BNODE(?p)",
        ":custom(?v)",
    ] {
        let text = sum(&format!("{FACT} {REGISTER} FILTER({expr} = 2)"));
        assert!(
            SumQuery::parse(&text)
                .unwrap_err()
                .to_string()
                .contains("function"),
            "{text}"
        );
    }
    for (tail, reason) in [
        ("GRAPH ?b { ?p :x ?z } FILTER(?v = ?z)", "no single input"),
        (
            "{ SELECT DISTINCT ?p WHERE { ?p :x ?z } } FILTER(BOUND(?z))",
            "no single input",
        ),
        (
            "GRAPH ?b { ?p :x ?z } FILTER(?b = :graph)",
            "graph variable",
        ),
        ("MINUS { ?p :x ?z } FILTER(?z = 2)", "no single input"),
    ] {
        refused(&format!("{FACT} {tail}"), reason);
    }
}

#[test]
fn unbound_and_blank_join_keys_still_stop_the_holder() {
    let data = load(&data()[0]);
    for pattern in [
        "GRAPH ?a { ?p :pay ?v OPTIONAL { ?p :x ?z } } FILTER NOT EXISTS { ?z :q ?x }",
        "GRAPH ?a { ?p :pay ?v OPTIONAL { ?p :x ?z } } GRAPH ?b { ?z :q ?x } FILTER(?z = :x)",
        "GRAPH ?a { ?p :pay ?v } MINUS { GRAPH ?b { ?q :pay ?w OPTIONAL { ?q :y ?p } } }",
    ] {
        let query = SumQuery::parse(&sum(pattern)).unwrap();
        assert!(
            query
                .rows(&data, &limits(&query, 1))
                .err()
                .unwrap()
                .to_string()
                .contains("not bound"),
            "{pattern}"
        );
    }
    let text = sum(&format!("{DISTINCT} FILTER EXISTS {{ ?p :ok :yes }}"));
    let query = SumQuery::parse(&text).unwrap();
    let blank = load(&format!("_:p <urn:x:pay> \"5\"^^<{INTEGER}> <urn:g> .\n"));
    assert!(query
        .rows(&blank, &limits(&query, 2))
        .err()
        .unwrap()
        .to_string()
        .contains("blank node"));
}

#[test]
fn a_substituted_zero_length_path_can_produce_a_node_absent_from_the_graph() {
    let mut data = data();
    data[1] = data[1].replace("<urn:x:q>", "<urn:x:d>");
    let graph = load(&with_merge(&data.concat()));
    let pattern = "GRAPH ?b { ?p :missing* ?other . :r :ok :yes }";
    let substituted = pattern.replace("?p ", ":q ");
    let text = format!("{PREFIX}SELECT ?other WHERE {{ {substituted} }}");
    let result = sparq_engine::query(&graph, &text).unwrap();
    assert_eq!(
        result.rows,
        [vec![Some(
            oxrdf::NamedNode::new_unchecked("urn:x:q").into()
        )]]
    );
    refused(
        &format!("{FACT} FILTER EXISTS {{ {pattern} }}"),
        "zero-length path",
    );
    refused(
        &format!("{FACT} FILTER NOT EXISTS {{ GRAPH ?b {{ ?other :p? ?p }} }}"),
        "zero-length path",
    );
    let anchored =
        format!("{FACT} FILTER EXISTS {{ GRAPH ?b {{ ?p :pay ?x . ?p :missing* ?other }} }}");
    compare(&sum(&anchored), &data, 99).unwrap();
}

#[test]
fn a_blank_in_a_triple_term_also_scopes_the_identity() {
    let iri = oxrdf::NamedNode::new_unchecked("urn:x");
    let triple = oxrdf::Triple::new(
        iri.clone(),
        iri.clone(),
        oxrdf::BlankNode::new_unchecked("b"),
    );
    let term = oxrdf::Triple::new(iri.clone(), iri, Term::Triple(Box::new(triple)));
    let same = |row: &[Option<Term>]| row_identity(row, &[0], "a") == row_identity(row, &[0], "b");
    assert!(!same(&[Some(Term::Triple(Box::new(term)))]));
    assert!(same(&[Some(
        oxrdf::NamedNode::new_unchecked("urn:x").into()
    )]));
    assert!(same(&[None]));
}

#[test]
fn local_expressions_can_be_projected_and_filtered() {
    let body = r#"
    { SELECT DISTINCT ?p ?v WHERE { GRAPH ?a {
        ?p :pay ?amount VALUES ?offset { 1 } BIND(?amount + ?offset AS ?v)
    } } }
    GRAPH ?b { ?p :stop :yes }
    FILTER(COALESCE(?v, 0) IN (3, 8) && (((?v * 3 - 2) / 2 <= 12 && sameTerm(?p,:p)) || ?v > 10))"#;
    let query = SumQuery::parse(&sum(body)).unwrap();
    let limits = limits(&query, 2);
    let held = query.rows(&load(&data()[1]), &limits).unwrap();
    assert_eq!(held.fact[0].value, 8);
    assert_eq!(
        compare(&sum(body), &data(), 7).unwrap(),
        Answer::Totals(vec![Some(8)])
    );
}

#[test]
fn nullable_paths_need_a_fixed_or_graph_bound_endpoint() {
    for path in [
        "(:x|:y?)",
        "(:x*/:y?)",
        "((:x*/:y?)|:z)",
        "^(:x*)",
        "(:x?)+",
    ] {
        let body = format!("{FACT} FILTER EXISTS {{ GRAPH ?b {{ ?p {path} ?v2 }} }}");
        assert!(SumQuery::parse(&sum(&body)).is_err(), "{body}");
    }
    for inner in [
        "?p :link* :r",
        "?p (:x|:y)+ ?z",
        "?p :link ?r . ?p :x* ?z",
        "{ ?p :link* :r } UNION { ?p :link ?r }",
    ] {
        let text = sum(&format!(
            "{FACT} FILTER EXISTS {{ GRAPH ?b {{ {inner} }} }}"
        ));
        compare(&text, &data(), 57).unwrap();
    }
}

/// Each row has separate keys for existence, exclusion, pair and once registers.
/// Small overlapping domains exercise duplicate tuples, unbound projected
/// terms, local blank nodes, empty holders and registers with repeated keys.
fn dataset(draw: &mut impl FnMut(u64) -> u64, holders: usize, bad: u8) -> Vec<String> {
    use std::fmt::Write;
    (0..holders)
        .map(|h| {
            let mut data = String::new();
            if draw(8) == 0 && !(h == 0 && bad != 0) {
                return data;
            }
            let mut add = |s: &str, p: &str, o: &str, g: usize| {
                writeln!(data, "{s} <urn:x:{p}> {o} <urn:h{h}g{g}> .").unwrap();
            };
            for i in 0..8 {
                let inject = h == 0 && i == 0;
                if !inject && draw(4) == 0 {
                    continue;
                }
                let row = format!("<urn:row{h}_{i}>");
                let term = |name: &str, n: u64| format!("<urn:x:{name}{n}>");
                if !(inject && bad == 2) {
                    let p = if inject && bad == 1 {
                        "_:key".into()
                    } else {
                        term("p", i % 4)
                    };
                    add(&row, "person", &p, 0);
                }
                add(&row, "pay", &format!("\"{}\"^^<{INTEGER}>", i % 5), 0);
                add(&row, "group", &term("g", i % 3), 0);
                add(&row, "firm", &term("e", i % 3), 0);
                add(&row, "role", &term("r", i % 2), 0);
                add(&row, "permit", &term("k", i % 4), 0);
                match draw(5) {
                    0 => add(&row, "mark", "_:tag", 0),
                    1 => add(&row, "mark", "<urn:x:fixed>", 0),
                    _ => {}
                }
            }
            for i in 0..4 {
                for (name, p, divisor) in [("p", "flag", 4), ("k", "stop", 5), ("r", "active", 2)] {
                    if draw(divisor) == 0 {
                        add(&format!("<urn:x:{name}{i}>"), p, "<urn:x:yes>", 1);
                    }
                }
                for j in 0..draw(3) {
                    add(
                        &format!("<urn:x:e{i}>"),
                        "rating",
                        &format!("\"{j}\"^^<{INTEGER}>"),
                        2,
                    );
                }
            }
            data
        })
        .collect()
}

#[test]
fn random_queries_match_the_merged_dataset() {
    let mut stream = Stream::for_test(187);
    let mut draw = |n: u64| stream.bits(1)[0] % n;
    let mut ran = [0; 5];
    let mut refused = 0;
    let mut combined = 0;
    let mut answers = HashSet::new();
    for i in 0..120u8 {
        let holders = 1 + i as usize % 5;
        let bad = match i % 20 {
            0 => 1,
            1 => 2,
            _ => 0,
        };
        let distinct = draw(3) != 0;
        let pairs = draw(3) != 0;
        let once = draw(2) == 0;
        let minus = draw(2) == 0;
        let exists = bad != 0 || draw(3) != 0 || !(pairs || once || minus);
        let mut fact = "GRAPH ?f { ?row :pay ?v ; :firm ?firm ; :role ?role ;
             :group ?g ; :permit ?permit . OPTIONAL { ?row :mark ?mark }"
            .to_owned();
        fact += if bad == 2 {
            " OPTIONAL { ?row :person ?p } }"
        } else {
            " ?row :person ?p }"
        };
        if distinct {
            fact = format!(
                "{{ SELECT DISTINCT ?p ?firm ?g ?v ?mark ?role ?permit WHERE {{ {fact} }} }}"
            );
        }
        let mut body = vec![fact];
        if pairs {
            body.push("GRAPH ?ratings { ?firm :rating ?score } FILTER(?score >= 0)".into());
        }
        if once {
            body.push("{ SELECT DISTINCT ?role WHERE { ?role :active :yes } }".into());
        }
        if minus {
            let place = 1 + draw(body.len() as u64) as usize;
            let minus = if draw(2) == 0 {
                "MINUS { GRAPH ?ban { ?permit :stop :yes } }"
            } else {
                "MINUS { ?permit :stop :yes }"
            };
            body.insert(place, minus.into());
        }
        let minimum = if bad == 0 { draw(3) } else { 0 };
        if exists {
            let test = if draw(2) == 0 { "EXISTS" } else { "NOT EXISTS" };
            let pattern = if draw(2) == 0 {
                "GRAPH ?b { ?p :flag ?y FILTER(?y = :yes) }"
            } else {
                "?p :flag :yes"
            };
            let place = draw(body.len() as u64 + 1) as usize;
            body.insert(
                place,
                format!("FILTER(?v >= {minimum} && {test} {{ {pattern} }})"),
            );
        } else {
            body.push(format!("FILTER(?v >= {minimum})"));
        }
        let body = body.join(" ");
        let agg = ["SUM(?v)", "COUNT(*)", "COUNT(?mark)"][draw(3) as usize];
        let limit = draw(10);
        let (projection, tail) = match draw(4) {
            0 => (format!("({agg} AS ?t)"), String::new()),
            1 => (format!("({agg} > {limit} AS ?above)"), String::new()),
            2 => (format!("?g ({agg} AS ?t)"), "GROUP BY ?g".into()),
            _ => ("?g".into(), format!("GROUP BY ?g HAVING ({agg} > {limit})")),
        };
        let text = format!("{PREFIX}SELECT {projection} WHERE {{ {body} }} {tail}");
        let data = dataset(&mut draw, holders, bad);
        match compare(&text, &data, i) {
            Ok(answer) => {
                assert_eq!(bad, 0, "accepted a missing or blank join key");
                ran[holders - 1] += 1;
                combined += usize::from(distinct && pairs && once && (minus || exists));
                answers.insert(format!("{answer:?}"));
            }
            Err(e) => {
                assert!(
                    bad != 0
                        && e.to_string().contains(if bad == 1 {
                            "blank node"
                        } else {
                            "not bound"
                        }),
                    "{e} for {text}"
                );
                refused += 1;
            }
        }
    }
    eprintln!(
        "ran by holder count {ran:?}, refused {refused}, mixed {combined}, different answers {}",
        answers.len()
    );
    assert_eq!(refused, 12);
    assert!(ran.iter().all(|&n| n >= 18) && combined >= 10 && answers.len() > 20);
}

#[test]
fn extended_aggregates_and_presence_match_the_dataset() {
    for (i, select) in [
        format!("DISTINCT (SUM(?v) AS ?s) WHERE {{ {FACT} FILTER EXISTS {{ ?p :stop :yes }} }}"),
        format!("(SUM(?v) = 0 AS ?ok) WHERE {{ {FACT} FILTER(?v > 10 && EXISTS {{ ?p :stop :yes }}) }}"),
        format!("(0 != COUNT(*) AS ?ok) WHERE {{ {FACT} FILTER EXISTS {{ ?p :stop :yes }} }}"),
        format!("(SUM(?v) AS ?s) WHERE {{ {FACT} FILTER(EXISTS {{ ?p :stop :yes }} = false) }}"),
        format!("(SUM(?v) AS ?s) WHERE {{ {FACT} FILTER(true != NOT EXISTS {{ GRAPH ?b {{ ?p :stop :yes }} }}) }}"),
        "DISTINCT ?g WHERE { GRAPH ?a { ?p :pay ?v BIND(:g0 AS ?g) } FILTER EXISTS { ?p :stop :yes } } GROUP BY ?g HAVING(COUNT(*) != 0)".to_owned(),
    ].iter().enumerate() {
        let text = format!("{PREFIX}SELECT {select}");
        assert!(SumQuery::parse(&text).is_err(), "{text}");
        let query = SumQuery::parse_extended(&text).unwrap();
        compare_query(query, &text, &data(), i as u8).unwrap();
    }
}

#[test]
fn extended_preserves_legacy_plan_bytes() {
    for body in [
        format!("{FACT} FILTER EXISTS {{ ?p :stop :yes }}"),
        format!("{FACT} FILTER NOT EXISTS {{ ?p :stop :yes }}"),
        format!("{FACT} {REGISTER}"),
    ] {
        let text = sum(&body);
        let legacy = SumQuery::parse(&text).unwrap();
        let extended = SumQuery::parse_extended(&text).unwrap();
        let limits = limits(&legacy, 2);
        let a = legacy.plan(&limits, [77; 32]).unwrap();
        let b = extended.plan(&limits, [77; 32]).unwrap();
        for (a, b) in [
            (a.clone(), b.clone()),
            (a.with_checks().unwrap(), b.with_checks().unwrap()),
        ] {
            assert_eq!(a.to_text(), b.to_text());
            assert_eq!(a.digest(), b.digest());
        }
    }
}

#[test]
fn extended_presence_truth_table_matches_the_dataset() {
    let mut seed = 40;
    for prefix in ["", "NOT "] {
        for op in ["=", "!="] {
            for flag in [true, false] {
                let test = format!("{prefix}EXISTS {{ ?p :stop :yes }}");
                for expr in [format!("{test} {op} {flag}"), format!("{flag} {op} {test}")] {
                    let text = sum(&format!("{FACT} FILTER(?v > 0 && ({expr}))"));
                    let query = SumQuery::parse_extended(&text).unwrap();
                    compare_query(query, &text, &data(), seed).unwrap();
                    seed += 1;
                }
            }
        }
    }
}

fn compare_typed_literal(template: &str, literal: &str, canonical: &str) {
    let text = template.replace("LITERAL", literal);
    let dataset = load(&with_merge(&data().concat()));
    let expected = sparq_engine::query(&dataset, &template.replace("LITERAL", canonical)).unwrap();
    let actual = sparq_engine::query(&dataset, &text).unwrap();
    assert_eq!(sorted(&actual), sorted(&expected), "{text}");
    assert!(SumQuery::parse(&text).is_err(), "{text}");
    let query = SumQuery::parse_extended(&text).unwrap_or_else(|e| panic!("{text}: {e}"));
    assert_eq!(query.text, text);
    compare_query(query, &text, &data(), 61).unwrap();
}

#[test]
fn extended_typed_boolean_one() {
    compare_typed_literal(
        &sum(&format!(
            "{FACT} FILTER(EXISTS {{ ?p :stop :yes }} = LITERAL)"
        )),
        r#""1"^^<http://www.w3.org/2001/XMLSchema#boolean>"#,
        "true",
    );
}

#[test]
fn extended_typed_boolean_zero() {
    compare_typed_literal(
        &sum(&format!(
            "{FACT} FILTER(LITERAL = EXISTS {{ ?p :stop :yes }})"
        )),
        r#""0"^^<http://www.w3.org/2001/XMLSchema#boolean>"#,
        "false",
    );
}

#[test]
fn extended_typed_integer_zero() {
    for digits in ["-0", "-00", "-000", "+00", "000"] {
        let literal = format!(r#""{digits}"^^<{INTEGER}>"#);
        for op in ["=", "!="] {
            for expr in [
                format!("SUM(?v) {op} LITERAL"),
                format!("LITERAL {op} SUM(?v)"),
            ] {
                let template = format!(
                    "{PREFIX}SELECT ({expr} AS ?ok) WHERE {{ {FACT} FILTER(?v > 10 && EXISTS {{ ?p :stop :yes }}) }}"
                );
                compare_typed_literal(&template, &literal, "0");
            }
        }
    }
}

#[test]
fn extended_typed_comparisons_require_the_right_datatype_and_value() {
    for literal in [
        r#""1""#,
        "1",
        r#""2"^^<http://www.w3.org/2001/XMLSchema#boolean>"#,
    ] {
        let text = sum(&format!(
            "{FACT} FILTER(EXISTS {{ ?p :stop :yes }} = {literal})"
        ));
        assert!(SumQuery::parse_extended(&text).is_err(), "{text}");
    }
    for literal in [
        r#""-0""#.to_owned(),
        r#""-0"^^<http://www.w3.org/2001/XMLSchema#decimal>"#.to_owned(),
        format!(r#""-1"^^<{INTEGER}>"#),
        format!(r#""-"^^<{INTEGER}>"#),
        format!(r#""+"^^<{INTEGER}>"#),
        format!(r#"""^^<{INTEGER}>"#),
        format!(r#""--0"^^<{INTEGER}>"#),
        format!(r#""++0"^^<{INTEGER}>"#),
        format!(r#""+-0"^^<{INTEGER}>"#),
        format!(r#""-+0"^^<{INTEGER}>"#),
        format!(r#""٠"^^<{INTEGER}>"#),
    ] {
        let text = format!(
            "{PREFIX}SELECT (SUM(?v) = {literal} AS ?ok) WHERE {{ {FACT} FILTER EXISTS {{ ?p :stop :yes }} }}"
        );
        assert!(SumQuery::parse_extended(&text).is_err(), "{text}");
    }
}
