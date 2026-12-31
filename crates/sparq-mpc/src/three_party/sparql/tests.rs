mod extended;
mod mixed;

use super::super::math::Stream;
use super::super::run_in_process;
use super::super::tests::refused_without_sending;
use super::*;

const PREFIX: &str = "PREFIX : <urn:x:>\n";
const REGISTER: &str = "{ SELECT DISTINCT ?p WHERE { GRAPH ?m { ?p :applies :flat } } }";

/// Random credentials of each holder, one graph each, as N-Quads. The graphs of different holders
/// have different names, as in the definition of the dataset.
fn credentials(draw: &mut impl FnMut(u64) -> u64, holders: usize) -> Vec<String> {
    (0..holders)
        .map(|h| {
            let mut out = String::new();
            for n in 0..draw(12) {
                let graph = format!("<urn:x:h{h}g{n}>");
                let person = format!("<urn:x:p{}>", draw(6));
                match draw(4) {
                    0 => out += &format!("{person} <urn:x:applies> <urn:x:flat> {graph} .\n"),
                    1 => {
                        let firm = draw(3);
                        out +=
                            &format!("<urn:x:e{firm}> <urn:x:accredited> <urn:x:yes> {graph} .\n");
                    }
                    _ => {
                        let (firm, group) = (draw(3), draw(3));
                        out += &format!("{person} <urn:x:employer> <urn:x:e{firm}> {graph} .\n");
                        out += &format!("{person} <urn:x:group> <urn:x:g{group}> {graph} .\n");
                        // Up to two amounts in one graph, which may be equal.
                        for _ in 0..1 + draw(2) {
                            let amount = draw(4) * 10;
                            out += &format!(
                                "{person} <urn:x:pay> \"{amount}\"^^<{INTEGER}> {graph} .\n"
                            );
                        }
                    }
                }
            }
            out
        })
        .collect()
}

/// Adds the merge of all graphs as the default graph.
fn with_merge(quads: &str) -> String {
    let triples = quads
        .lines()
        .map(|l| l.rsplit_once(" <").unwrap().0.to_string() + " .\n");
    quads.to_string() + &triples.collect::<String>()
}

fn load(text: &str) -> Graph {
    Graph::load_dataset(text, "nquads").unwrap()
}

fn groups(query: &SumQuery) -> Vec<Term> {
    let number = if query.group.is_some() { 4 } else { 0 };
    (0..number)
        .map(|g| oxrdf::NamedNode::new_unchecked(format!("urn:x:g{g}")).into())
        .collect()
}

fn sorted(result: &QueryResult) -> Vec<String> {
    let mut rows: Vec<String> = result.rows.iter().map(|row| format!("{row:?}")).collect();
    rows.sort();
    rows
}

#[test]
fn the_source_hashes_the_original_bytes_and_ordered_terms() {
    let text = "PREFIX : <urn:x:>\nSELECT ?g (SUM(?v) AS ?t) WHERE { \
                GRAPH ?a { ?p :p :é } GRAPH ?b { ?p :pay ?v ; :group ?g } } GROUP BY ?g\n";
    let limits = Limits {
        layout: Layout::Cheapest,
        fact_rows: vec![1],
        register_rows: vec![vec![1]],
        max_value: 10,
        groups: vec![
            oxrdf::NamedNode::new_unchecked("urn:x:g0").into(),
            Literal::from("café").into(),
        ],
    };
    let query = SumQuery::parse(text).unwrap();
    // Write the byte lengths and N-Triples spellings independently.
    let mut hash = Sha256::new();
    hash.update(b"sparq-mpc/three-party-sparql/1\0");
    hash.update(125u64.to_le_bytes());
    hash.update(text.as_bytes());
    hash.update(2u64.to_le_bytes());
    hash.update(10u64.to_le_bytes());
    hash.update(b"<urn:x:g0>");
    hash.update(7u64.to_le_bytes());
    hash.update(b"\"caf\xc3\xa9\"");
    let expected: [u8; 32] = hash.finalize().into();
    let hex: String = expected.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        "8ee698d31ec3599b5a009ba5b9fa0cc49e747754ef42dcd15c7e515c07ff48ff"
    );
    assert_eq!(query.source(&limits), expected);
    let rows = query.rows(&load(""), &limits).unwrap();
    let plan = query.plan(&limits, [1; 32]).unwrap();
    assert_eq!(rows.source, Some(expected));
    assert_eq!(plan.source(), Some(&expected));
    assert_ne!(
        SumQuery::parse(text.trim()).unwrap().source(&limits),
        expected
    );
}

#[test]
fn another_source_is_refused_before_sharing_or_reading_an_answer() {
    let graph = load("<urn:x:p> <urn:x:applies> <urn:x:flat> <urn:x:a> .\n");
    let grouped = format!(
        "{PREFIX}SELECT ?g (SUM(?v) AS ?t) WHERE {{ {REGISTER} \
         GRAPH ?b {{ ?p :pay ?v ; :group ?g }} }} GROUP BY ?g"
    );
    let above = format!(
        "{PREFIX}SELECT (SUM(?v) > 7 AS ?ok) WHERE {{ {REGISTER} GRAPH ?b {{ ?p :pay ?v }} }}"
    );
    for (text, other, swap) in [
        (&grouped, grouped.clone(), true),
        (&grouped, grouped.replace(":pay", ":cost"), false),
        (&above, above.replace("> 7", "<= 7"), false),
    ] {
        let query = SumQuery::parse(text).unwrap();
        let limits = Limits {
            layout: Layout::Cheapest,
            fact_rows: vec![2],
            register_rows: vec![vec![2]],
            max_value: 10,
            groups: groups(&query),
        };
        let mut changed = limits.clone();
        if swap {
            changed.groups.swap(0, 1);
        }
        let other = SumQuery::parse(&other).unwrap();
        let mut rows = other.rows(&graph, &changed).unwrap();
        let plan = query.plan(&limits, [9; 32]).unwrap();
        let different = other.plan(&changed, [9; 32]).unwrap();
        assert_eq!(plan.query(), different.query());
        assert_ne!(plan.digest(), different.digest());
        let answer = match plan.query().output {
            Output::Total => Answer::Totals(vec![Some(0); limits.groups.len()]),
            Output::Above(_) => Answer::Above(vec![false]),
        };
        let message = "another query or another list of groups";
        let plain = Plan::new(plan.query().clone(), [9; 32]).unwrap();
        for wrong in [&plan, &plain] {
            assert!(refused_without_sending(wrong, 0, &rows).contains(message));
            assert!(other
                .solutions(wrong, &answer, &changed)
                .unwrap_err()
                .to_string()
                .contains(message));
        }
        rows.source = None;
        assert!(refused_without_sending(&plan, 0, &rows).contains(message));
        // A source mismatch takes precedence even over a malformed table list.
        rows.registers.clear();
        assert!(refused_without_sending(&plan, 0, &rows).contains(message));
    }
}

#[test]
fn a_run_gives_the_solutions_of_the_query_on_all_graphs() {
    let pay = "GRAPH ?w { ?p :pay ?v }";
    let queries = [
        format!("SELECT (SUM(?v) AS ?t) WHERE {{ {REGISTER} {pay} }}"),
        format!("SELECT (SUM(?v) AS ?t) WHERE {{ {REGISTER} {pay} FILTER(?v > 3) }}"),
        format!("SELECT (SUM(?v) > 40 AS ?ok) WHERE {{ {REGISTER} {pay} }}"),
        format!("SELECT (SUM(?v) >= 40 AS ?ok) WHERE {{ {REGISTER} {pay} }}"),
        format!("SELECT (SUM(?v) < 40 AS ?ok) WHERE {{ {pay} {REGISTER} }}"),
        format!("SELECT (40 >= SUM(?v) AS ?ok) WHERE {{ {REGISTER} {pay} }}"),
        format!("SELECT (SUM(?v) AS ?t) WHERE {{ GRAPH ?m {{ ?p :applies :flat }} {pay} }}"),
        format!("SELECT (COUNT(*) AS ?t) WHERE {{ {REGISTER} {pay} }}"),
        // The default graph of the dataset merges all graphs.
        format!("SELECT (SUM(?v) AS ?t) WHERE {{ {{ SELECT DISTINCT ?p WHERE {{ ?p :applies ?f }} }} {pay} }}"),
        // Two key variables, a filter, and an amount that may be missing.
        "SELECT (SUM(?v) AS ?t) WHERE {
            { SELECT DISTINCT ?p ?e WHERE { GRAPH ?m { ?p :employer ?e } } }
            GRAPH ?w { ?p :employer ?e ; :pay ?v FILTER(?v > 10) } }"
            .into(),
        format!(
            "SELECT (COUNT(?x) AS ?t) ?g WHERE {{ {REGISTER}
             GRAPH ?w {{ ?p :group ?g OPTIONAL {{ ?p :pay ?x FILTER(?x = 20) }} }} }} GROUP BY ?g"
        ),
        format!(
            "SELECT ?g (SUM(?v) AS ?t) WHERE {{ {REGISTER} GRAPH ?w {{ ?p :pay ?v ; :group ?g }} }}
             GROUP BY ?g"
        ),
        format!(
            "SELECT ?g WHERE {{ {REGISTER} GRAPH ?w {{ ?p :pay ?v ; :group ?g }} }}
             GROUP BY ?g HAVING (SUM(?v) > 10)"
        ),
        format!(
            "SELECT (SUM(?v) AS ?t) WHERE {{ {REGISTER} GRAPH ?a {{ ?e :accredited :yes }}
             GRAPH ?w {{ ?p :pay ?v ; :employer ?e }} }}"
        ),
    ];
    let mut stream = Stream::for_test(5);
    let mut draw = |below: u64| stream.bits(1)[0] % below;
    let mut different = HashSet::new();
    for text in &queries {
        let text = format!("{PREFIX}{text}");
        let query = SumQuery::parse(&text).unwrap();
        for round in 0..6 {
            let data = credentials(&mut draw, 3);
            let limits = Limits {
                layout: Layout::Cheapest,
                fact_rows: vec![24; 3],
                register_rows: vec![vec![24; 3]; query.registers.len()],
                max_value: 30,
                groups: groups(&query),
            };
            let holders: Vec<HolderRows> = data
                .iter()
                .map(|text| query.rows(&load(text), &limits).unwrap())
                .collect();
            let plan_groups = if query.group.is_some() {
                limits.groups.len().max(2)
            } else {
                1
            };
            for layout in super::super::tests::layouts(query.registers.len(), plan_groups) {
                let limits = Limits {
                    layout,
                    ..limits.clone()
                };
                let plan = query.plan(&limits, [round; 32]).unwrap();
                let [outcome, ..] = run_in_process(&plan, &holders).unwrap();
                let answer = query.solutions(&plan, &outcome.answer, &limits).unwrap();
                let expected =
                    sparq_engine::query(&load(&with_merge(&data.concat())), &text).unwrap();
                assert_eq!(answer.vars, expected.vars);
                assert_eq!(
                    sorted(&answer),
                    sorted(&expected),
                    "{text}\n{}",
                    data.concat()
                );
                different.insert(format!("{:?}", sorted(&expected)));
            }
        }
    }
    assert!(
        different.len() > 25,
        "the data gave only {} answers",
        different.len()
    );
}

#[test]
fn a_single_group_without_a_row_has_no_solution() {
    let text = format!(
        "{PREFIX}SELECT ?g (SUM(?v) AS ?t) WHERE {{ {REGISTER} GRAPH ?w {{ ?p :pay ?v ; :group ?g }} }}
         GROUP BY ?g"
    );
    let query = SumQuery::parse(&text).unwrap();
    let limits = Limits {
        layout: Layout::Cheapest,
        fact_rows: vec![2],
        register_rows: vec![vec![2]],
        max_value: 30,
        groups: vec![oxrdf::NamedNode::new_unchecked("urn:x:g0").into()],
    };
    let pay = format!(
        "<urn:x:p> <urn:x:pay> \"0\"^^<{INTEGER}> <urn:x:a> .\n\
         <urn:x:p> <urn:x:group> <urn:x:g0> <urn:x:a> .\n"
    );
    let member = "<urn:x:p> <urn:x:applies> <urn:x:flat> <urn:x:b> .\n";
    for (data, solutions) in [(pay.clone(), 0), (pay + member, 1)] {
        let rows = query.rows(&load(&data), &limits).unwrap();
        for layout in [Layout::Columns, Layout::Rows] {
            let limits = Limits {
                layout,
                ..limits.clone()
            };
            let plan = query.plan(&limits, [3; 32]).unwrap();
            assert_eq!(plan.query().layout, layout);
            assert_eq!(plan.needs_rows(), layout == Layout::Rows);
            let [outcome, ..] = run_in_process(&plan, std::slice::from_ref(&rows)).unwrap();
            let answer = query.solutions(&plan, &outcome.answer, &limits).unwrap();
            let expected = sparq_engine::query(&load(&data), &text).unwrap();
            assert_eq!(answer.rows.len(), solutions);
            assert_eq!(sorted(&answer), sorted(&expected));
        }
    }
}

#[test]
fn queries_with_another_meaning_are_refused() {
    let pay = "GRAPH ?w { ?p :pay ?v }";
    let sum = "SELECT (SUM(?v) AS ?t) WHERE";
    for text in [
        // Not one sum.
        format!("ASK {{ {REGISTER} {pay} }}"),
        format!("SELECT ?v WHERE {{ {REGISTER} {pay} }}"),
        format!("SELECT (AVG(?v) AS ?t) WHERE {{ {REGISTER} {pay} }}"),
        format!("SELECT (SUM(DISTINCT ?v) AS ?t) WHERE {{ {REGISTER} {pay} }}"),
        format!("SELECT (COUNT(DISTINCT *) AS ?t) WHERE {{ {REGISTER} {pay} }}"),
        format!("SELECT (SUM(?v + 1) AS ?t) WHERE {{ {REGISTER} {pay} }}"),
        format!("SELECT (SUM(?v) AS ?t) (COUNT(*) AS ?n) WHERE {{ {REGISTER} {pay} }}"),
        format!("SELECT (SUM(?v) + 1 AS ?t) WHERE {{ {REGISTER} {pay} }}"),
        format!("SELECT (SUM(?v) >= 0 AS ?t) WHERE {{ {REGISTER} {pay} }}"),
        format!("SELECT (SUM(?v) > 1.5 AS ?t) WHERE {{ {REGISTER} {pay} }}"),
        format!("SELECT (SUM(?v) > SUM(?v) AS ?t) WHERE {{ {REGISTER} {pay} }}"),
        // Solution modifiers.
        format!("{sum} {{ {REGISTER} {pay} }} LIMIT 1"),
        format!("SELECT DISTINCT (SUM(?v) AS ?t) WHERE {{ {REGISTER} {pay} }}"),
        // Groups that would show more, or less, than the engine opens.
        format!("SELECT ?p WHERE {{ {REGISTER} {pay} }} GROUP BY ?p HAVING (SUM(?v) < 5)"),
        format!("SELECT ?p (SUM(?v) AS ?t) WHERE {{ {REGISTER} {pay} }} GROUP BY ?p HAVING (SUM(?v) > 5)"),
        format!("{sum} {{ {REGISTER} {pay} }} GROUP BY ?p"),
        // Patterns that one holder cannot evaluate alone.
        format!("{sum} {{ {REGISTER} ?p :pay ?v }}"),
        format!("{sum} {{ {pay} {{ SELECT DISTINCT ?p WHERE {{ ?p :applies ?f . ?f :near ?x }} }} }}"),
        format!("{sum} {{ {pay} {{ SELECT DISTINCT ?p WHERE {{ ?p :applies/:near ?x }} }} }}"),
        format!("{sum} {{ {pay} {{ SELECT DISTINCT ?p WHERE {{ ?p :applies+ ?x }} }} }}"),
        format!("{sum} {{ {pay} {{ SELECT DISTINCT ?p WHERE {{ {{ ?p :applies ?f }} UNION {{ ?p :b ?f }} }} LIMIT 1 }} }}"),
        // Graph names have no public meaning.
        format!("{sum} {{ {pay} GRAPH ?w {{ ?p :applies :flat }} }}"),
        format!("{sum} {{ {pay} GRAPH :g {{ ?p :applies :flat }} }}"),
        format!("{sum} {{ {pay} GRAPH ?m {{ ?p :applies ?m }} }}"),
        format!("{sum} {{ GRAPH ?w {{ ?p :pay ?v }} GRAPH ?m {{ ?p :applies ?w }} }}"),
        format!("{sum} {{ {pay} GRAPH ?m {{ ?p :applies ?f FILTER(?m != :g) }} }}"),
        // A key that the pattern does not bind.
        format!("{sum} {{ {pay} {{ SELECT DISTINCT ?p WHERE {{ GRAPH ?m {{ ?q :applies ?f }} }} }} }}"),
        // Multiplicity that needs more than the join keys.
        format!("{sum} {{ {pay} {{ SELECT DISTINCT ?p ?f WHERE {{ GRAPH ?m {{ ?p :applies ?f }} }} }} }}"),
        format!("{sum} {{ {pay} {{ SELECT ?p WHERE {{ GRAPH ?m {{ ?p :applies ?f }} }} }} }}"),
        // No table joins with all others.
        format!("{sum} {{ {pay} }}"),
        format!("{sum} {{ {pay} GRAPH ?m {{ ?q :applies :flat }} }}"),
        format!("{sum} {{ {pay} GRAPH ?m {{ ?p :a ?x }} GRAPH ?n {{ ?x :b ?y }} }}"),
        format!("{sum} {{ {pay} GRAPH ?m {{ ?p :a ?x }} GRAPH ?n {{ ?p :b ?x }} }}"),
        // Not the same at every evaluation, or not local.
        format!("{sum} {{ {pay} GRAPH ?m {{ ?p :applies ?f FILTER(RAND() > 0.5) }} }}"),
        format!("{sum} {{ {pay} GRAPH ?m {{ ?p :applies ?f FILTER(EXISTS {{ ?p :b ?x FILTER(?x < NOW()) }}) }} }}"),
        format!("{sum} {{ {pay} GRAPH ?m {{ ?p :applies ?f FILTER(EXISTS {{ GRAPH ?n {{ ?p :b ?x }} }}) }} }}"),
        format!("{sum} {{ {pay} GRAPH ?m {{ SERVICE :s {{ ?p :applies ?f }} }} }}"),
        format!("{sum} {{ {pay} GRAPH ?m {{ ?p :applies ?f FILTER(:f(?p)) }} }}"),
        format!("{sum} {{ {REGISTER} {pay} OPTIONAL {{ GRAPH ?m {{ ?p :b ?c }} }} }}"),
        format!("SELECT (SUM(?v) AS ?t) FROM :g WHERE {{ {REGISTER} {pay} }}"),
        "SELECT".into(),
    ] {
        assert!(SumQuery::parse(&format!("{PREFIX}{text}")).is_err(), "{text}");
    }
}

#[test]
fn data_that_the_engine_cannot_use_is_refused() {
    let query = SumQuery::parse(&format!(
        "{PREFIX}SELECT ?g (SUM(?v) AS ?t) WHERE {{ {REGISTER} GRAPH ?w {{ ?p :pay ?v ; :group ?g }} }}
         GROUP BY ?g"
    ))
    .unwrap();
    let limits = Limits {
        layout: Layout::Cheapest,
        fact_rows: vec![2],
        register_rows: vec![vec![2]],
        max_value: 100,
        groups: groups(&query),
    };
    let rows = |person: &str, value: &str, group: &str| {
        query.rows(
            &load(&format!(
                "{person} <urn:x:pay> {value} <urn:x:a> .\n{person} <urn:x:group> {group} <urn:x:a> .\n"
            )),
            &limits,
        )
    };
    let integer = |n: &str| format!("\"{n}\"^^<{INTEGER}>");
    let group = "<urn:x:g1>";
    let good = rows("<urn:x:p>", &integer("7"), group).unwrap();
    assert_eq!((good.fact[0].value, good.fact[0].group), (7, 1));
    assert_eq!(
        rows("<urn:x:p>", &integer("+07"), group).unwrap().fact[0].value,
        7
    );
    for (person, value, group) in [
        ("_:p", integer("7"), group),
        ("<urn:x:p>", integer("-7"), group),
        ("<urn:x:p>", integer("99999999999999999999"), group),
        // The query engine does not take these as numbers.
        ("<urn:x:p>", integer(" 7"), group),
        ("<urn:x:p>", integer("7\\n"), group),
        ("<urn:x:p>", integer("\u{a0}7"), group),
        ("<urn:x:p>", integer("7\u{b}"), group),
        ("<urn:x:p>", integer("++7"), group),
        ("<urn:x:p>", "\"7\"".into(), group),
        (
            "<urn:x:p>",
            "\"7.0\"^^<http://www.w3.org/2001/XMLSchema#decimal>".into(),
            group,
        ),
        ("<urn:x:p>", integer("7"), "<urn:x:g9>"),
    ] {
        assert!(
            rows(person, &value, group).is_err(),
            "{person} {value} {group}"
        );
    }

    let mut twice = limits.clone();
    twice.groups[0] = twice.groups[1].clone();
    assert!(query.plan(&twice, [0; 32]).is_err());
    // Holders that both have a node `_:g` do not mean the same one.
    let mut blank = limits.clone();
    blank.groups[0] = oxrdf::BlankNode::new_unchecked("g").into();
    let holder = load("<urn:x:p> <urn:x:applies> <urn:x:flat> <urn:x:a> .\n");
    assert!(query.plan(&blank, [0; 32]).is_err());
    assert!(query.rows(&holder, &blank).is_err());
    assert!(query.rows(&holder, &limits).is_ok());
    let none = Limits {
        groups: vec![],
        ..limits.clone()
    };
    assert!(query.plan(&none, [0; 32]).is_err());
    let mut invalid = limits.clone();
    invalid.fact_rows[0] = 0;
    assert!(query.plan(&invalid, [0; 32]).is_err());
    let plan = query.plan(&limits, [0; 32]).unwrap();
    assert!(query
        .solutions(&plan, &Answer::Totals(vec![None]), &limits)
        .is_err());
}

#[test]
fn the_input_tables_are_queries_that_a_holder_can_run() {
    let query = SumQuery::parse(&format!(
        "{PREFIX}SELECT (SUM(?v) AS ?t) WHERE {{ {REGISTER} GRAPH ?w {{ ?p :pay ?v ; :b ?unused }} }}"
    ))
    .unwrap();
    let tables: Vec<Table> = (0..).map_while(|n| query.table(n)).collect();
    let columns = [vec!["p"], vec!["p", "v"]];
    assert_eq!(tables.len(), columns.len());
    for (table, columns) in tables.iter().zip(columns) {
        let result = evaluate(&load(""), &table.query).unwrap();
        let mut names: Vec<&str> = result.vars.iter().map(Variable::as_str).collect();
        names.sort_unstable();
        assert_eq!(names, columns);
        assert_eq!(table.keys, [["p"]]);
        assert_eq!(table.group, None);
    }
    assert_eq!(tables[0].value, None);
    assert_eq!(tables[1].value.as_deref(), Some("v"));
}

#[test]
fn the_base_of_the_query_holds_for_every_table() {
    let text = "BASE <http://b/>
        SELECT (SUM(?v) AS ?t) WHERE {
            { SELECT DISTINCT ?p WHERE { GRAPH ?m { ?p <in> <list> FILTER(?p = IRI(\"p\")) } } }
            GRAPH ?w { ?p <pay> ?v FILTER(IRI(\"q\") != ?p) } }";
    let query = SumQuery::parse(text).unwrap();
    let limits = Limits {
        layout: Layout::Cheapest,
        fact_rows: vec![2],
        register_rows: vec![vec![2]],
        max_value: 100,
        groups: vec![],
    };
    let data: String = ["p", "q"]
        .map(|p| {
            format!(
                "<http://b/{p}> <http://b/in> <http://b/list> <http://b/1> .\n\
                 <http://b/{p}> <http://b/pay> \"7\"^^<{INTEGER}> <http://b/1> .\n"
            )
        })
        .concat();
    let rows = query.rows(&load(&data), &limits).unwrap();
    assert_eq!((rows.registers[0].len(), rows.fact.len()), (1, 1));
}

#[test]
fn filters_read_a_missing_time_zone_as_utc() {
    let graph = load(
        "<urn:a> <urn:x> \"2025-01-01T00:00:00\"^^<http://www.w3.org/2001/XMLSchema#dateTime> <urn:g> .\n",
    );
    let text = "SELECT ?p WHERE { GRAPH ?m { ?p <urn:x> ?x FILTER(?x =
        \"2024-12-31T19:00:00-05:00\"^^<http://www.w3.org/2001/XMLSchema#dateTime>) } }";
    let query = SparqlParser::new().parse_query(text).unwrap();
    assert_eq!(evaluate(&graph, &query).unwrap().rows.len(), 1);
}

#[test]
fn filters_follow_the_boolean_rules_of_sparql_1_2() {
    let graph = load(
        "<urn:a> <urn:x> \"ok\"@en <urn:g> .
<urn:b> <urn:x> \"abc\"^^<http://www.w3.org/2001/XMLSchema#boolean> <urn:g> .
<urn:c> <urn:x> \"ok\" <urn:g> .
<urn:d> <urn:x> \"\" <urn:g> .\n",
    );
    // A string with a language tag and an ill-typed boolean have no boolean value.
    for (filter, expected) in [("?x", "<urn:c>"), ("!?x", "<urn:d>")] {
        let text = format!("SELECT ?p WHERE {{ GRAPH ?m {{ ?p <urn:x> ?x FILTER({filter}) }} }}");
        let query = SparqlParser::new().parse_query(&text).unwrap();
        let result = evaluate(&graph, &query).unwrap();
        let rows: Vec<_> = result
            .rows
            .iter()
            .map(|row| row[0].clone().unwrap())
            .collect();
        assert_eq!(rows.len(), 1, "{filter}");
        assert_eq!(rows[0].to_string(), expected, "{filter}");
    }
    let text =
        format!("{PREFIX}SELECT (SUM(?v) AS ?t) WHERE {{ {REGISTER} GRAPH ?w {{ ?p :pay ?v }} }}");
    SumQuery::parse(&format!("VERSION \"1.2\" {text}")).unwrap();
    for version in ["1.1", "1.2-basic", "2.0"] {
        assert!(SumQuery::parse(&format!("VERSION \"{version}\" {text}")).is_err());
    }
}
