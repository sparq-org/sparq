//! MINUS inside EXISTS. By the text of 2013 the tested solution doesn't count
//! for the overlap of the two sides, by the draft of SPARQL 1.2 it does.
use super::*;
use rand::{rngs::StdRng, seq::SliceRandom, Rng, SeedableRng};
use sparq_engine::{EbvSemantics, ExistsSemantics, QueryBudget};

const FACTS: &str = "<urn:s1> <urn:payments:category> <urn:s2> .
<urn:s1> <urn:payments:account> <urn:s2> .
<urn:s0> <urn:payments:account> <urn:a0> .
<urn:s2> <urn:payments:returned> <urn:s0> .
";

/// The rows of a SELECT, or one row with the answer of an ASK, by both rules.
fn answers(graph: &sparq_core::Graph, query: &str) -> [Vec<Vec<Option<String>>>; 2] {
    [ExistsSemantics::Rec2013, ExistsSemantics::Draft20261222].map(|rule| {
        let budget = QueryBudget {
            ebv_semantics: Some(EbvSemantics::Draft20260912),
            exists_semantics: Some(rule),
            ..Default::default()
        };
        if query.contains("SELECT * ") {
            bag(&sparq_engine::query_with_budget(graph, query, &budget)
                .unwrap()
                .rows)
        } else {
            let yes = sparq_engine::ask_with_budget(graph, query, &budget).unwrap();
            vec![vec![Some(yes.to_string())]]
        }
    })
}

#[test]
fn a_minus_inside_exists_has_one_reading() {
    let doc = domains::signed(FACTS);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let refused = |query: &str| {
        let r = req(query, 1);
        let refused = matches!(r.admit(r.verification_key), Err(Error::UnsupportedQuery));
        assert!(refused, "{query}");
        answers(&graph, &r.query)
    };
    for query in [
        // Only the tested ?s, or nothing at all, is on both sides.
        "SELECT * { ?s :account ?a FILTER EXISTS { ?s :account ?b MINUS { ?s :account ?c } } }",
        "SELECT * { ?s :account ?a FILTER EXISTS { ?s :account ?b MINUS { ?c :category ?d } } }",
        "ASK { VALUES ?x { 1 } FILTER EXISTS { VALUES ?x { 1 } MINUS { VALUES ?y { 1 } } } }",
        // ?m is on both sides, but not in every solution.
        "ASK { VALUES ?x { 1 } FILTER EXISTS { VALUES ?m { 1 } MINUS { VALUES ?m { UNDEF } } } }",
        "ASK { VALUES ?x { 1 } FILTER EXISTS { VALUES ?m { UNDEF } MINUS { VALUES ?m { 1 } } } }",
        // The table on the right gives the tested ?x another value.
        "ASK { VALUES ?x { 1 } FILTER EXISTS { VALUES ?m { 1 } MINUS { VALUES (?m ?x) { (1 2) } } } }",
        "ASK { VALUES ?x { 1 } FILTER EXISTS { VALUES ?m { 1 }
            MINUS { VALUES ?m { 1 } VALUES ?x { 2 } FILTER(BOUND(?m)) } } }",
        // The tested solution also reaches a subquery and a nested EXISTS.
        "ASK { VALUES ?x { 1 } FILTER EXISTS { { SELECT ?m { VALUES ?m { 1 } MINUS { VALUES ?n { 1 } } } } } }",
        "ASK { VALUES ?x { 1 } FILTER EXISTS { FILTER EXISTS { VALUES ?m { 1 } MINUS { VALUES ?n { 1 } } } } }",
    ] {
        let [old, new] = refused(query);
        assert_ne!(old, new, "{query}");
    }
    for query in [
        "SELECT * { VALUES ?s { <urn:s0> <urn:s1> } FILTER EXISTS { ?s :account ?b MINUS { ?c :category ?b } } }",
        "SELECT * { VALUES ?s { <urn:a0> <urn:s2> } FILTER NOT EXISTS { ?m :account ?s MINUS { ?m :category ?s } } }",
        "ASK { VALUES ?x { 1 } FILTER EXISTS { VALUES (?x ?m) { (1 1) } MINUS { VALUES ?m { 2 } } } }",
        // Without a tested variable the rules agree.
        "ASK { FILTER EXISTS { VALUES ?m { 1 } MINUS { VALUES ?n { 1 } } } }",
        "ASK { ?s :account ?a MINUS { ?c :category ?d } }",
    ] {
        let r = req(query, 1);
        let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
        let [old, new] = answers(&graph, &r.query);
        assert_eq!(old, new, "{query}");
        let proved = match &p.statement.release.select {
            Some(s) => bag(&s.rows),
            None => vec![vec![Some(p.statement.answer.to_string())]],
        };
        assert_eq!(proved, old, "{query}");
    }
}

fn pick(r: &mut StdRng, from: &[&'static str]) -> &'static str {
    from.choose(r).unwrap()
}

/// A pattern that often binds ?m, sometimes with a tested variable.
fn bind(r: &mut StdRng) -> &'static str {
    pick(
        r,
        &[
            "?m :account ?a . ",
            "?s :account ?m . ",
            "?x :account ?m . ",
            "?m :account+ ?y . ",
            "?s :account ?a . ?a :returned ?m . ",
            "{ ?m :category ?y } UNION { ?s :account ?m } ",
            "VALUES ?m { <urn:s1> <urn:a0> } ",
            "VALUES (?m ?x) { (<urn:s1> 1) (<urn:s0> <urn:s2>) (<urn:a0> UNDEF) } ",
            "VALUES (?m ?s) { (<urn:s1> <urn:s0>) (<urn:a0> <urn:s0>) } ",
            "VALUES ?m { UNDEF 1 } ",
        ],
    )
}

/// A random MINUS, on its own or in a place that starts another group.
fn minus(r: &mut StdRng, depth: usize) -> String {
    let (left, right) = (bind(r), bind(r));
    let rest = match r.gen_range(0..if depth == 0 { 4 } else { 5 }) {
        0 => "FILTER(BOUND(?x)) ".to_string(),
        1 => format!("OPTIONAL {{ {}}} ", bind(r)),
        2 | 3 => String::new(),
        _ => minus(r, depth - 1),
    };
    let group = format!("{left}MINUS {{ {right}{rest}}} ");
    match r.gen_range(0..8) {
        0 => format!("{{ SELECT ?m {{ {group}}} }} "),
        1 => format!("FILTER NOT EXISTS {{ {group}}} "),
        2 => format!("OPTIONAL {{ {group}}} FILTER(BOUND(?m)) "),
        _ => group,
    }
}

type Tested = [Option<&'static str>; 2];

/// Whether the group has a solution by the text of 2013, which puts the values
/// of ?s and ?x in their places. It says nothing about a column of VALUES.
fn substituted(graph: &sparq_core::Graph, inside: &str, tested: Tested) -> Option<bool> {
    let mut text = inside.to_string();
    for (name, value) in ["?s", "?x"].into_iter().zip(tested) {
        let Some(value) = value else { continue };
        if text.contains(&format!("{name})")) && text.contains("VALUES (") {
            return None;
        }
        text = text.replace(&format!("BOUND({name})"), "true");
        text = text.replace(name, value);
    }
    let query = format!("{PREFIX}ASK {{ {text}}}");
    Some(sparq_engine::ask(graph, &query).unwrap())
}

#[test]
fn admitted_queries_with_exists_have_one_reading() {
    let doc = domains::signed(FACTS);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let imported = Imported::import(&doc).unwrap();
    let tested: [Tested; 3] = [
        [Some("<urn:s1>"), None],
        [Some("<urn:s0>"), Some("1")],
        [Some("<urn:s2>"), Some("<urn:s0>")],
    ];
    let rows = tested.map(|row| format!("({})", row.map(|v| v.unwrap_or("UNDEF")).join(" ")));
    let (mut admitted, mut refused) = (0, 0);
    for seed in 0..300 {
        let r = &mut StdRng::seed_from_u64(seed);
        let not = pick(r, &["", "NOT "]);
        let inside = minus(r, 1);
        let query = format!(
            "SELECT ?s {{ VALUES (?s ?x) {{ {} }} FILTER {not}EXISTS {{ {inside}}} }}",
            rows.join(" ")
        );
        let request = req(&query, 1);
        let label = labelled(&request.query);
        let draft = bag(&sparq_engine::query(&graph, &label).unwrap().rows);
        let old: Option<Vec<_>> = tested
            .iter()
            .map(|row| Some((row[0], substituted(&graph, &inside, *row)?)))
            .collect();
        let old = old.map(|rows| {
            let kept = rows
                .into_iter()
                .filter(|(_, found)| *found == not.is_empty());
            let mut kept: Vec<_> = kept.map(|(s, _)| vec![s.map(str::to_string)]).collect();
            kept.sort();
            kept
        });
        match request.admit(request.verification_key) {
            Ok(plan) => {
                let p =
                    Relation::select(&request, &plan, &[&imported], &Inputs::default()).unwrap();
                let select = p.statement.release.select.as_ref().unwrap();
                assert_eq!(bag(&select.rows), draft, "{query}");
                assert!(old.is_none_or(|old| old == draft), "{query}");
                admitted += 1;
            }
            Err(_) => refused += usize::from(old.is_some_and(|old| old != draft)),
        }
    }
    assert!(admitted > 50 && refused > 5, "{admitted} {refused}");
}
