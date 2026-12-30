//! LIMIT and ASK over a triple pattern with variables inside a triple term.
//! They stop early for other patterns, on a path that can't take these apart.

use sparq_core::Graph;
use sparq_engine::{ask, query};

const DATA: &str = "@prefix : <http://ex/> .
:s1 :says <<( :a :p 1 )>> ; :kind :k .
:s2 :says <<( :b :p 2 )>> ; :kind :k .
:s3 :says <<( :a :q 3 )>> .
:r1 :same <<( :a :p :a )>> .
<< :x :likes :y >> :since 2020 .";

#[test]
fn a_limited_triple_term_pattern_has_answers() {
    let g = Graph::load_str(DATA, "turtle").unwrap();
    for (pattern, solutions) in [
        ("?s :says <<( ?x ?y ?z )>>", 3),
        ("?s :says <<( ?x :p ?z )>>", 2),
        ("?s :says <<( ?x ?y ?z )>> FILTER(?x = :a)", 2),
        ("?s :says <<( ?x ?y ?z )>> FILTER(?z > 1)", 2),
        ("?s :says <<( ?x ?y ?z )>> FILTER(?z > 3)", 0),
        ("?s :says <<( :a :p 1 )>>", 1),
        ("?s :says <<( _:x :p 1 )>>", 1),
        ("?s :says <<( _:x :q _:z )>>", 1),
        ("?s :says <<( ?x ?y ?x )>>", 0),
        ("?s :same <<( ?x ?y ?x )>>", 1),
        ("?s :says <<( ?x ?y ?z )>> OPTIONAL { ?s :kind ?k }", 3),
        ("{ ?s :says <<( ?x ?y ?z )>> } UNION { ?s :kind ?k }", 5),
        ("{ ?s :says <<( ?x ?y ?z )>> } { ?s :kind ?k }", 2),
        ("?s :says <<( ?x ?y ?z )>> BIND(?z AS ?w)", 3),
        ("<< ?x :likes ?y >> :since ?z", 1),
    ] {
        let prefix = "PREFIX : <http://ex/>";
        let rows = |tail: &str| {
            let q = format!("{prefix} SELECT * {{ {pattern} }} {tail}");
            let result = query(&g, &q).unwrap_or_else(|e| panic!("{e}: {q}"));
            result.rows
        };
        let all = rows("");
        assert_eq!(all.len(), solutions, "{pattern}");
        for limit in 0..=solutions + 1 {
            let few = rows(&format!("LIMIT {limit}"));
            assert_eq!(few.len(), limit.min(solutions), "{pattern} LIMIT {limit}");
            assert!(few.iter().all(|row| all.contains(row)), "{pattern}");
        }
        let any = ask(&g, &format!("{prefix} ASK {{ {pattern} }}"));
        assert_eq!(any, Ok(solutions > 0), "{pattern}");

        // Other shapes with a path of their own for a single pattern.
        let value = |q: &str| {
            let q = format!("{prefix} {q}");
            let result = query(&g, &q).unwrap_or_else(|e| panic!("{e}: {q}"));
            assert_eq!(result.rows.len(), 1, "{q}");
            result.rows[0][0].as_ref().unwrap().to_string()
        };
        let number = |n: usize| format!("\"{n}\"^^<http://www.w3.org/2001/XMLSchema#integer>");
        // A blank node can't be in two groups.
        let twice = if pattern.contains("_:") { "" } else { pattern };
        for q in [
            format!("SELECT (COUNT(*) AS ?n) {{ {pattern} }}"),
            format!("SELECT (SUM(?c) AS ?n) {{ {{ SELECT ?s (COUNT(*) AS ?c) {{ {pattern} }} GROUP BY ?s }} }}"),
            format!("SELECT (COUNT(*) AS ?n) {{ {{ SELECT * {{ {pattern} }} ORDER BY ?s LIMIT 9 }} }}"),
            format!("SELECT (COUNT(*) AS ?n) {{ {{ SELECT DISTINCT * {{ {pattern} }} }} }}"),
            format!("SELECT (COUNT(*) AS ?n) {{ {pattern} FILTER EXISTS {{ {twice} }} }}"),
        ] {
            assert_eq!(value(&q), number(solutions), "{q}");
        }
        if !twice.is_empty() {
            let q = format!("SELECT (COUNT(*) AS ?n) {{ {pattern} MINUS {{ {twice} }} }}");
            assert_eq!(value(&q), number(0), "{q}");
        }
    }
}
