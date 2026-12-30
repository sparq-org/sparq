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
    }
}
