//! `text:` patterns in `GRAPH` and in queries with `FROM`, and [`DatasetIndex`] itself.
#![cfg(feature = "engine")]

use oxrdf::{Literal, NamedNode, Term};
use rand::prelude::*;
use sparq_core::Graph;
use sparq_engine::{query, QueryBudget};
use sparq_text::{
    query_text, query_text_with_budget, rewrite_query, uses_text, Analyzer, DatasetIndex, TextIndex,
};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

const WORDS: [&str; 5] = ["ant", "bee", "cat", "dog", "eel"];
/// The default graph, graphs with a name, and two named by a blank node.
const GRAPHS: [&str; 7] = [
    "", "<urn:g1>", "<urn:g2>", "<urn:g3>", "<urn:g4>", "_:g5", "_:g6",
];

fn load(data: &str) -> Graph {
    Graph::load_dataset(data, "nquads").unwrap()
}

/// The rows of a result as text, sorted.
fn rows(result: Result<sparq_engine::QueryResult, String>, query: &str) -> Vec<String> {
    let result = result.unwrap_or_else(|error| panic!("{error}: {query}"));
    let mut rows: Vec<String> = result.rows.iter().map(|row| format!("{row:?}")).collect();
    rows.sort_unstable();
    rows
}

fn search(graph: &Graph, query: &str) -> Vec<String> {
    let query = format!("PREFIX text: <http://sparq.dev/text#> {query}");
    rows(
        query_text(graph, &query, &DatasetIndex::build(graph)),
        &query,
    )
}

/// Each `[?variable word]` in a query is a search, once with the index and once with a filter.
fn both_ways(template: &str) -> (String, String) {
    let mut ways = (String::new(), String::new());
    let mut rest = template;
    while let Some((before, after)) = rest.split_once('[') {
        let (pattern, after) = after.split_once(']').unwrap();
        let (variable, word) = pattern.split_once(' ').unwrap();
        ways.0 += &format!("{before} {variable} text:matches \"{word}\" . ");
        ways.1 += &format!(
            "{before} {{ SELECT DISTINCT {variable} {{ ?anyS ?anyP {variable} \
             FILTER(isLiteral({variable}) && CONTAINS(STR({variable}), \"{word}\")) }} }} "
        );
        rest = after;
    }
    ways.0 += rest;
    ways.1 += rest;
    ways
}

/// Everywhere a pattern can stand, a search gives what a filter over all literals of that graph
/// gives.
#[test]
fn a_search_finds_what_a_filter_over_the_same_graph_finds() {
    let templates = [
        "SELECT * { [?t W] }",
        "SELECT * { ?s <urn:p> ?t . [?t W] }",
        "SELECT * { GRAPH <urn:g1> { ?s <urn:p> ?t . [?t W] } }",
        "SELECT * { GRAPH <urn:none> { [?t W] } }",
        "SELECT * { GRAPH ?g { [?t W] } }",
        "SELECT * { GRAPH ?g { ?s ?p ?t . [?t W] } }",
        "SELECT * { GRAPH ?g { ?s ?p ?t . [?t W] [?u V] } }",
        "SELECT * { GRAPH ?g { ?s ?p ?t OPTIONAL { ?s <urn:p> ?u . [?u W] } } }",
        "SELECT * { GRAPH ?g { ?s ?p ?t . [?t V] OPTIONAL { ?s <urn:p> ?u . [?u W] } } }",
        "SELECT * { GRAPH ?g { { [?t W] } UNION { [?t V] } } }",
        "SELECT * { GRAPH ?g { { ?s <urn:p> ?t . [?t W] } UNION { ?s <urn:q> ?u } } }",
        "SELECT * { GRAPH ?g { ?s ?p ?t MINUS { [?t W] } } }",
        "SELECT * { GRAPH ?g { ?s ?p ?t FILTER NOT EXISTS { ?s <urn:p> ?u . [?u W] } } }",
        "SELECT * { GRAPH ?g { ?s ?p ?t FILTER EXISTS { ?s <urn:p> ?u . [?u W] } } }",
        "SELECT * { GRAPH ?g { ?s ?p ?t BIND(EXISTS { ?s <urn:p> ?u . [?u W] } AS ?b) } }",
        "SELECT * { ?s <urn:in> ?g FILTER EXISTS { GRAPH ?g { [?t W] } } }",
        "SELECT * { ?s <urn:in> ?g FILTER NOT EXISTS { GRAPH ?g { ?s2 <urn:p> ?t . [?t W] } } }",
        "SELECT * { ?s <urn:in> ?g OPTIONAL { GRAPH ?g { ?s2 <urn:p> ?t . [?t W] } } }",
        "SELECT * { GRAPH ?g { ?g ?p ?t . [?t W] } }",
        "SELECT * { GRAPH ?g { SELECT (COUNT(*) AS ?n) { [?t W] } } }",
        "SELECT * { GRAPH ?g { SELECT ?t (COUNT(*) AS ?n) { ?s ?p ?t . [?t W] } GROUP BY ?t } }",
        "SELECT * { GRAPH ?g { SELECT ?t { [?t W] } ORDER BY ?t LIMIT 1 } }",
        "SELECT * { GRAPH ?g { ?s ?p ?t . [?t W] GRAPH ?h { [?u V] } } }",
        "SELECT * { GRAPH ?g { GRAPH ?h { [?u V] ?s ?p ?u } [?t W] } }",
        "SELECT * { GRAPH ?g { GRAPH <urn:g2> { [?u V] } OPTIONAL { [?t W] } } }",
        "SELECT * { GRAPH ?g { ?s ?p ?t . [?t W] } GRAPH ?h { ?s ?p ?t } }",
        "SELECT * FROM <urn:g1> { ?s ?p ?t . [?t W] }",
        "SELECT * FROM <urn:g1> FROM <urn:g2> FROM <urn:none> { [?t W] }",
        "SELECT * FROM <urn:g1> FROM <urn:g2> FROM <urn:g1> { ?s ?p ?t . [?t W] }",
        "SELECT * FROM <urn:g1> FROM NAMED <urn:g2> FROM NAMED <urn:g3> FROM NAMED <urn:none> \
         { GRAPH ?g { ?s ?p ?t OPTIONAL { ?s <urn:p> ?u . [?u W] } } }",
        "SELECT * FROM NAMED <urn:g2> { GRAPH <urn:g1> { [?t W] } }",
        "SELECT * FROM NAMED <urn:g2> { { [?t W] } UNION { GRAPH <urn:g2> { [?t W] } } }",
        "SELECT * FROM <urn:g2> { { [?t W] } UNION { GRAPH ?g { [?t W] } } }",
    ];
    let mut found = vec![0; templates.len()];
    let mut random = StdRng::seed_from_u64(2625);
    for _ in 0..40 {
        let mut data = String::new();
        for graph in GRAPHS {
            for _ in 0..random.random_range(0..4) {
                let subject = random.random_range(0..3);
                let count = random.random_range(1..4);
                let words: Vec<&str> = (0..count)
                    .map(|_| *WORDS.choose(&mut random).unwrap())
                    .collect();
                let predicate = ["urn:p", "urn:q"].choose(&mut random).unwrap();
                let text = words.join(" ");
                data += &format!("<urn:s{subject}> <{predicate}> \"{text}\" {graph} .\n");
            }
            if graph.starts_with('<') {
                data += &format!("<urn:s0> <urn:in> {graph} .\n");
                if random.random() {
                    data += &format!("{graph} <urn:p> \"ant\" {graph} .\n");
                }
            }
        }
        let mut graph = load(&data);
        // Some literals stay in the dictionary without a triple.
        let delete = "DELETE { GRAPH ?g { ?s ?p ?t } } WHERE { GRAPH ?g { ?s ?p ?t } \
                      FILTER(CONTAINS(STR(?t), \"cat\")) }";
        if random.random_bool(0.3) {
            sparq_engine::update_in_place(&mut graph, delete).unwrap();
        }
        let words: Vec<&str> = WORDS.sample(&mut random, 2).copied().collect();
        for (template, found) in templates.iter().zip(&mut found) {
            let template = template.replace('W', words[0]).replace('V', words[1]);
            let (with_index, with_filter) = both_ways(&template);
            let expected = rows(query(&graph, &with_filter), &with_filter);
            assert_eq!(
                search(&graph, &with_index),
                expected,
                "{with_index}\n{data}"
            );
            *found += expected.len();
        }
    }
    for (template, found) in templates.iter().zip(found) {
        let empty =
            template.contains("GRAPH <urn:none>") || template.contains("GRAPH <urn:g1> { [?t W]");
        assert_eq!(found == 0, empty, "{template}");
    }
}

fn name(iri: &str) -> Term {
    NamedNode::new(iri).unwrap().into()
}

/// The text and the score of each row of a query that selects `?t` and `?score`.
fn scores(graph: &Graph, query: &str) -> Vec<(String, f64)> {
    let query = format!("PREFIX text: <http://sparq.dev/text#> SELECT ?t ?score {query}");
    let result = query_text(graph, &query, &DatasetIndex::build(graph)).unwrap();
    let mut found: Vec<(String, f64)> = (result.rows.iter())
        .map(|row| match &row[..] {
            [Some(Term::Literal(text)), Some(Term::Literal(score))] => {
                (text.value().to_owned(), score.value().parse().unwrap())
            }
            other => panic!("{other:?}"),
        })
        .collect();
    found.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    found
}

/// Matches in several graphs have the scores that they would have in one graph with all texts,
/// also in a graph where the word is not rare.
#[test]
fn one_ranking_covers_all_graphs_of_a_search() {
    let texts = [
        ("ant bee", "urn:g1"),
        ("cat", "urn:g1"),
        ("ant cat dog eel", "urn:g2"),
        ("bee bee ant", "urn:g3"),
        ("dog", "urn:g3"),
        ("ant ant", "_:g"),
        ("eel", "_:g"),
    ];
    let mut apart = String::new();
    let mut together = String::new();
    for (text, graph) in texts {
        let graph = if graph == "_:g" {
            graph.to_owned()
        } else {
            format!("<{graph}>")
        };
        apart += &format!("<urn:s> <urn:p> \"{text}\" {graph} .\n");
        together += &format!("<urn:s> <urn:p> \"{text}\" .\n");
    }
    let (apart, together) = (load(&apart), load(&together));
    for search in [
        "?t text:matches \"ant\" ; text:score ?score",
        "?t text:matchesAny \"ant b* cat\" ; text:score ?score",
        "?s ?p ?t . ?t text:matches \"a* bee\" ; text:score ?score",
        #[cfg(feature = "fuzzy")]
        "?t text:fuzzy \"ent\" ; text:score ?score",
    ] {
        let expected = scores(&together, &format!("{{ {search} }}"));
        assert!(expected.len() > 1 && expected[0].1 > expected[expected.len() - 1].1);
        assert_eq!(
            scores(&apart, &format!("{{ GRAPH ?g {{ {search} }} }}")),
            expected
        );
        // The same for what FROM puts together.
        let some = (texts.iter().filter(|(_, graph)| *graph != "_:g"))
            .map(|(text, _)| format!("<urn:s> <urn:p> \"{text}\" .\n"));
        let expected = scores(&load(&some.collect::<String>()), &format!("{{ {search} }}"));
        let from = "FROM <urn:g1> FROM <urn:g2> FROM <urn:g3>";
        assert_eq!(scores(&apart, &format!("{from} {{ {search} }}")), expected);
    }
}

/// `GRAPH <g>` ranks the matches of that graph alone.
#[test]
fn a_search_in_one_graph_ranks_only_that_graph() {
    let data = "<urn:s> <urn:p> \"ant\" <urn:g1> .\n<urn:s> <urn:p> \"bee\" <urn:g1> .\n\
                <urn:s> <urn:p> \"ant\" <urn:g2> .\n<urn:s> <urn:p> \"ant\" .\n";
    let graph = load(data);
    let search = "?t text:matches \"ant\" ; text:score ?score";
    let alone = load("<urn:s> <urn:p> \"ant\" .\n<urn:s> <urn:p> \"bee\" .\n");
    let expected = scores(&alone, &format!("{{ {search} }}"));
    for query in [
        format!("{{ GRAPH <urn:g1> {{ {search} }} }}"),
        format!("FROM <urn:g1> FROM <urn:none> {{ {search} }}"),
        format!("FROM NAMED <urn:g1> {{ GRAPH ?g {{ {search} }} }}"),
    ] {
        assert_eq!(scores(&graph, &query), expected, "{query}");
    }
}

#[test]
fn phrases_are_found_in_each_graph() {
    let graph = load(
        "<urn:s> <urn:p> \"a quick brown fox\" <urn:g1> .\n\
         <urn:s> <urn:p> \"a brown quick fox\" <urn:g2> .\n\
         <urn:s> <urn:p> \"quick fox\" <urn:g3> .\n",
    );
    let graphs =
        |pattern: &str| search(&graph, &format!("SELECT ?g {{ GRAPH ?g {{ {pattern} }} }}"));
    let expected = |names: &[&str]| -> Vec<String> {
        names
            .iter()
            .map(|graph| format!("{:?}", [Some(name(graph))]))
            .collect()
    };
    assert_eq!(
        graphs("?t text:phrase \"quick fox\""),
        expected(&["urn:g2", "urn:g3"])
    );
    assert_eq!(graphs("?t text:near \"brown fox\""), expected(&["urn:g1"]));
    assert_eq!(
        graphs("?t text:near \"brown fox\" ; text:slop 1"),
        expected(&["urn:g1", "urn:g2"])
    );
}

/// A literal inside a triple term is in the graph, one of a deleted triple isn't.
#[test]
fn only_literals_of_present_triples_are_found() {
    let data = "<urn:s> <urn:p> <<( <urn:s> <urn:p> <<( <urn:s> <urn:q> \"ant\" )>> )>> .\n\
                <urn:s> <urn:p> \"bee\" .\n\
                <urn:s> <urn:q> <<( <urn:s> <urn:q> \"bee ant\" )>> .\n";
    let mut graph = load(data);
    let ants = "SELECT ?t { ?t text:matches \"ant\" }";
    let text = |text: &str| format!("{:?}", [Some(Term::from(Literal::from(text)))]);
    assert_eq!(search(&graph, ants), [text("ant"), text("bee ant")]);
    sparq_engine::update_in_place(&mut graph, "DELETE WHERE { <urn:s> <urn:q> ?t }").unwrap();
    assert_eq!(search(&graph, ants), [text("ant")]);
    sparq_engine::update_in_place(&mut graph, "DELETE WHERE { ?s ?p ?t }").unwrap();
    assert!(search(&graph, ants).is_empty());
    let mut index = DatasetIndex::build(&graph);
    assert_eq!(
        index.default_graph().search("ant").len(),
        2,
        "the dictionary keeps them"
    );
    // A row for a table that has none.
    let query = "SELECT * { OPTIONAL { ?t text:matches \"ant\" } }";
    assert_eq!(search(&graph, query).len(), 1);
    index.update(&Graph::new());
    assert!(index.default_graph().is_empty());
}

/// The same in graphs whose name is a blank node, which a query can't name one by one.
#[test]
fn a_literal_inside_a_triple_term_is_found_in_a_graph_without_a_name() {
    let graph = load(
        "<urn:s> <urn:p> <<( <urn:s> <urn:p> <<( <urn:s> <urn:q> \"ant one\" )>> )>> _:g .\n\
         <urn:s> <urn:p> <<( <urn:s> <urn:q> \"ant two\" )>> _:h .\n\
         <urn:s> <urn:p> \"ant three\" _:h .\n\
         <urn:s> <urn:p> <<( <urn:s> <urn:q> \"ant two\" )>> <urn:g1> .\n",
    );
    let found = |word: &str| {
        let query = format!(
            "SELECT ?t (isBLANK(?g) AS ?b) {{ GRAPH ?g {{ ?t text:matches \"{word}\" }} }}"
        );
        search(&graph, &query)
    };
    let row = |text: &str, blank: bool| {
        let texts = [Literal::from(text), Literal::from(blank)];
        format!("{:?}", texts.map(|value| Some(Term::from(value))))
    };
    assert_eq!(found("one"), [row("ant one", true)]);
    assert_eq!(found("two"), [row("ant two", false), row("ant two", true)]);
    assert_eq!(found("three"), [row("ant three", true)]);
    assert_eq!(found("ant").len(), 4);
}

/// What a `SERVICE` searches is for the other endpoint to say.
#[test]
fn the_pattern_of_a_service_stays_as_it_is() {
    let graph = load("<urn:s> <urn:p> \"ant\" .\n");
    let index = DatasetIndex::build(&graph);
    let text = "PREFIX text: <http://sparq.dev/text#> \
                SELECT * { SERVICE <urn:other> { ?t text:matches \"ant\" } }";
    let query = spargebra::SparqlParser::new().parse_query(text).unwrap();
    assert!(!uses_text(&query));
    assert_eq!(rewrite_query(query.clone(), &graph, &index).unwrap(), query);
}

#[test]
fn uses_text_finds_patterns_everywhere() {
    for (body, expected) in [
        ("?t text:matches \"a\"", true),
        ("GRAPH ?g { ?t text:matches \"a\" }", true),
        (
            "GRAPH ?g { ?s ?p ?o } ?s ?p ?t FILTER EXISTS { ?t text:score ?a }",
            true,
        ),
        ("?s text:matches/<urn:p> ?t", true),
        ("GRAPH <urn:g> { ?s ?p ?t }", false),
        (
            "?s ?p ?t FILTER(STR(?t) != \"http://sparq.dev/text#matches\")",
            false,
        ),
    ] {
        let text = format!("PREFIX text: <http://sparq.dev/text#> SELECT * {{ {body} }}");
        let query = spargebra::SparqlParser::new().parse_query(&text).unwrap();
        assert_eq!(uses_text(&query), expected, "{body}");
    }
}

/// With the index of one graph, a search in other graphs is an error and not an empty result.
#[test]
fn an_index_of_one_graph_does_not_search_others() {
    let graph = load("<urn:s> <urn:p> \"ant\" <urn:g1> .\n");
    let index = TextIndex::build(&graph);
    for query in [
        "SELECT * { GRAPH <urn:g1> { ?t text:matches \"ant\" } }",
        "SELECT * { GRAPH ?g { ?t text:matches \"ant\" } }",
        "SELECT * FROM <urn:g1> { ?t text:matches \"ant\" }",
        "SELECT * FROM NAMED <urn:g1> { GRAPH ?g { ?t text:matches \"ant\" } }",
    ] {
        let query = format!("PREFIX text: <http://sparq.dev/text#> {query}");
        let error = query_text(&graph, &query, &index).unwrap_err();
        assert!(error.contains("DatasetIndex"), "{query}: {error}");
        // Before the graph was there.
        let old = DatasetIndex::build(&Graph::new());
        let error = query_text(&graph, &query, &old).unwrap_err();
        assert!(
            error.contains("<urn:g1> is newer than the index"),
            "{query}: {error}"
        );
    }
    // Also if there is no other graph.
    let lonely = load("<urn:s> <urn:p> \"ant\" .\n");
    let query = "PREFIX text: <http://sparq.dev/text#> \
                 SELECT * { GRAPH ?g { ?t text:matches \"ant\" } }";
    let error = query_text(&lonely, query, &TextIndex::build(&lonely)).unwrap_err();
    assert!(error.contains("pass a DatasetIndex"), "{error}");
    // Other patterns don't need it, also beside a search.
    let graph = load("<urn:s> <urn:p> \"ant\" .\n<urn:s> <urn:p> \"ant\" <urn:g1> .\n");
    let index = TextIndex::build(&graph);
    for name in ["?g", "<urn:g1>"] {
        let query = format!(
            "PREFIX text: <http://sparq.dev/text#> \
             SELECT * {{ ?t text:matches \"ant\" GRAPH {name} {{ ?s ?p ?t }} }}"
        );
        assert_eq!(query_text(&graph, &query, &index).unwrap().len(), 1);
    }
}

/// Without a match the result still has a column for each variable.
#[test]
fn a_search_without_matches_binds_the_same_variables() {
    let graph = load("<urn:s> <urn:p> \"ant\" <urn:g1> .\n");
    let index = DatasetIndex::build(&graph);
    let variables = |word: &str| {
        let query = format!(
            "PREFIX text: <http://sparq.dev/text#> SELECT * {{ GRAPH ?g \
             {{ ?s ?p ?t . ?t text:matches \"{word}\" ; text:score ?score }} }}"
        );
        let result = query_text(&graph, &query, &index).unwrap();
        let mut names: Vec<String> = result.vars.iter().map(|v| v.as_str().to_owned()).collect();
        names.sort_unstable();
        (names, result.len())
    };
    let names = ["g", "p", "s", "score", "t"].map(str::to_owned).to_vec();
    assert_eq!(variables("ant"), (names.clone(), 1));
    assert_eq!(variables("bee"), (names, 0));
}

/// `Graph::add_named` allows a second graph of the same name. `GRAPH <name>` finds the first one,
/// and so does a search.
#[test]
fn of_two_graphs_with_one_name_the_first_is_searched() {
    let mut graph = load("<urn:s> <urn:p> \"ant\" <urn:g1> .\n");
    let second = load("<urn:s> <urn:p> \"ant bee\" .\n");
    graph.add_named(name("urn:g1"), second).unwrap();
    let ant = [format!("{:?}", [Some(Term::from(Literal::from("ant")))])];
    for graphs in ["?g", "<urn:g1>"] {
        let query =
            |word| format!("SELECT ?t {{ GRAPH {graphs} {{ ?t text:matches \"{word}\" }} }}");
        assert_eq!(search(&graph, &query("ant")), ant);
        assert!(search(&graph, &query("bee")).is_empty());
    }
}

/// The graphs without a match are only looked at where the pattern can match without one.
#[test]
fn graphs_without_a_match_are_left_out() {
    let graph = load("<urn:s> <urn:p> \"ant\" <urn:g1> .\n<urn:s> <urn:p> \"bee\" <urn:g2> .\n");
    let index = DatasetIndex::build(&graph);
    let ant = "?t text:matches \"ant\"";
    for (pattern, all_graphs) in [
        (ant.to_owned(), false),
        (format!("{{ {ant} }} {{ SELECT * {{ ?s ?p ?o }} }}"), false),
        (format!("{{ SELECT * {{ ?s ?p ?o }} }} {{ {ant} }}"), false),
        (format!("{{ {ant} }} UNION {{ {ant} }}"), false),
        (format!("{{ {ant} }} UNION {{ ?s ?p ?o }}"), true),
        (format!("{ant} OPTIONAL {{ ?s ?p ?t }}"), false),
        (format!("?s ?p ?t OPTIONAL {{ {ant} }}"), true),
        (format!("?s ?p ?t MINUS {{ {ant} }}"), true),
        (format!("SELECT (COUNT(*) AS ?n) {{ {ant} }}"), true),
    ] {
        let text = format!(
            "PREFIX text: <http://sparq.dev/text#> SELECT * {{ GRAPH ?g {{ {pattern} }} }}"
        );
        let query = spargebra::SparqlParser::new().parse_query(&text).unwrap();
        let rewritten = rewrite_query(query, &graph, &index).unwrap().to_string();
        assert!(rewritten.contains("GRAPH <urn:g1>"), "{rewritten}");
        assert_eq!(rewritten.contains("GRAPH ?g"), all_graphs, "{rewritten}");
    }
}

#[test]
fn the_budget_covers_the_search() {
    let data: String = (0..20)
        .map(|i| format!("<urn:s> <urn:p> \"ant b{i}\" <urn:g{}> .\n", i % 2))
        .collect();
    let graph = load(&data);
    let index = DatasetIndex::build(&graph);
    let run = |pattern: &str, budget: &QueryBudget| {
        let query =
            format!("PREFIX text: <http://sparq.dev/text#> ASK {{ GRAPH ?g {{ {pattern} }} }}");
        let query = spargebra::SparqlParser::new().parse_query(&query).unwrap();
        sparq_text::rewrite_query_with_budget(query, &graph, &index, budget).map(|_| ())
    };
    let rows = |max| QueryBudget {
        max_rows: Some(max),
        ..QueryBudget::unlimited()
    };
    let bytes = |max| QueryBudget {
        max_bytes: Some(max),
        ..QueryBudget::unlimited()
    };
    let ants = "?t text:matches \"ant\"";
    assert_eq!(run(ants, &rows(20)), Ok(()));
    let error = |reason: &str| Err(format!("query budget exceeded ({reason})"));
    assert_eq!(run(ants, &rows(19)), error("max-rows"));
    // The rows that a prefix unites, and then the matches.
    assert_eq!(run("?t text:matches \"b*\"", &rows(40)), Ok(()));
    assert_eq!(run("?t text:matches \"b*\"", &rows(39)), error("max-rows"));
    // Ten of "ant b1" and ten of "ant b10".
    assert_eq!(run(ants, &bytes(10 * 6 + 10 * 7)), Ok(()));
    assert_eq!(run(ants, &bytes(10 * 6 + 10 * 7 - 1)), error("max-bytes"));
    // A text in another language is looked at too, but its bytes are not held.
    let german = "?t text:matches \"ant\"@de";
    assert_eq!(run(german, &rows(20)), Ok(()));
    assert_eq!(run(german, &rows(19)), error("max-rows"));
    assert_eq!(run(german, &bytes(0)), Ok(()));
    // One graph's copy for each of the others.
    let nested = "?t text:matches \"ant\" GRAPH ?h { ?u text:matches \"ant\" }";
    assert_eq!(run(nested, &rows(20 + 20 + 2 * 20)), Ok(()));
    assert_eq!(run(nested, &rows(20 + 20 + 2 * 20 - 1)), error("max-rows"));
    // What another part of the query holds is not in the copies.
    let after = format!("{nested} }} GRAPH ?i {{ {nested}");
    assert_eq!(run(&after, &rows(2 * 80)), Ok(()));
    assert_eq!(run(&after, &rows(2 * 80 - 1)), error("max-rows"));
    let size = 10 * 6 + 10 * 7;
    assert_eq!(run(&after, &bytes(2 * 4 * size)), Ok(()));
    assert_eq!(run(&after, &bytes(2 * 4 * size - 1)), error("max-bytes"));

    let stopped = QueryBudget::cancelled_by(Arc::new(AtomicBool::new(true)));
    assert_eq!(run(ants, &stopped), error("cancelled"));
    assert_eq!(
        run("?t text:phrase \"no such\"", &stopped),
        error("cancelled")
    );
    assert_eq!(
        run("?t text:near \"no such\"", &stopped),
        error("cancelled")
    );
    let late = QueryBudget {
        deadline: Some(std::time::Instant::now()),
        ..QueryBudget::unlimited()
    };
    assert_eq!(run("?t text:matches \"no such\"", &late), error("timeout"));
    assert_eq!(run("?s ?p ?o", &late), Ok(()));

    let query = "PREFIX text: <http://sparq.dev/text#> \
                 SELECT * { GRAPH <urn:g0> { ?t text:matches \"ant\" } }";
    let found = query_text_with_budget(&graph, query, &index, &rows(10));
    assert_eq!(found.unwrap().len(), 10);
    let found = query_text_with_budget(&graph, query, &index, &rows(9));
    assert_eq!(found.unwrap_err(), "query budget exceeded (max-rows)");
}

/// New terms are added to an index, until there are as many of them as old ones. Then a new index
/// takes less time.
#[test]
fn with_many_new_terms_an_index_is_built_anew() {
    let texts = |numbers: std::ops::Range<usize>| -> String {
        let triple = |i| format!("<urn:s> <urn:p> \"ant {i}\" .\n");
        numbers.map(triple).collect()
    };
    let old = load(&texts(0..48));
    assert_eq!(old.dict().len(), 50);
    let grown = |new: usize| {
        let insert = format!("INSERT DATA {{ {} }}", texts(48..48 + new));
        let mut graph = old.fork();
        sparq_engine::update_in_place(&mut graph, &insert).unwrap();
        assert_eq!(graph.dict().len(), 50 + new);
        let mut index = DatasetIndex::build(&old);
        index.update(&graph);
        let anew = DatasetIndex::build(&graph);
        assert_eq!(index.default_graph(), anew.default_graph());
        // Lists that grew have room for more.
        index.heap_bytes() > anew.heap_bytes()
    };
    assert!(grown(49));
    assert!(!grown(50));
}

/// Every index equals the one that is built anew.
fn assert_current(index: &DatasetIndex, graph: &Graph, analyzer: Analyzer) {
    let expected = TextIndex::build_with_positions_analyzer(graph, analyzer);
    assert_eq!(index.default_graph(), &expected);
    let mut bytes = expected.heap_bytes();
    for (name, graph) in graph.named() {
        let expected = TextIndex::build_with_positions_analyzer(graph, analyzer);
        assert_eq!(index.named_graph(name), Some(&expected));
        bytes += expected.heap_bytes();
    }
    assert!(index.named_graph(&name("urn:none")).is_none());
    // Only a new one has no room for more.
    let new = DatasetIndex::build_with_analyzer(graph, analyzer);
    assert_eq!(new.heap_bytes(), bytes);
}

#[test]
fn an_updated_index_equals_a_new_one() {
    let mut random = StdRng::seed_from_u64(8233);
    for analyzer in [Analyzer::Unicode, Analyzer::CjkNgram] {
        let mut graph = load("<urn:s> <urn:p> \"ant bee\" .\n");
        let mut index = DatasetIndex::build_with_analyzer(&graph, analyzer);
        for step in 0..150 {
            let target = GRAPHS[random.random_range(0..5)];
            let into = |triples: &str| match target {
                "" => triples.to_owned(),
                name => format!("GRAPH {name} {{ {triples} }}"),
            };
            let text = format!(
                "{} {} 東京都",
                WORDS.choose(&mut random).unwrap(),
                step % 40
            );
            let update = match random.random_range(0..10) {
                0 if target.is_empty() => "CLEAR DEFAULT".to_owned(),
                0 => format!("CLEAR SILENT GRAPH {target}"),
                1 if !target.is_empty() => format!("DROP SILENT GRAPH {target}"),
                2 => format!("DELETE WHERE {{ {} }}", into("?s ?p ?o")),
                _ => format!(
                    "INSERT DATA {{ {} }}",
                    into(&format!("<urn:s> <urn:p> \"{text}\""))
                ),
            };
            let older = index.clone();
            graph = match random.random_range(0..3) {
                0 => sparq_engine::update(&graph, &update).unwrap(),
                1 => {
                    let mut fork = graph.fork();
                    sparq_engine::update_in_place(&mut fork, &update).unwrap();
                    fork
                }
                _ => {
                    sparq_engine::update_in_place(&mut graph, &update).unwrap();
                    graph
                }
            };
            index.update(&graph);
            assert_current(&index, &graph, analyzer);
            assert_eq!(index.default_graph().analyzer(), analyzer);
            drop(older);
        }
    }
}

/// A graph that did not get new terms keeps its index, and older clones keep theirs.
#[test]
fn an_update_changes_only_what_it_must() {
    let mut graph = load(
        "<urn:s> <urn:p> \"ant\" .\n<urn:s> <urn:p> \"bee\" <urn:g1> .\n\
         <urn:s> <urn:p> \"cat\" <urn:g2> .\n<urn:s> <urn:p> \"dog\" <urn:g3> .\n",
    );
    let old = DatasetIndex::build(&graph);
    let mut new = old.clone();
    // One word for another at the same place of a dictionary of the same size.
    let other = load("<urn:s> <urn:p> \"eel\" <urn:g3> .\n");
    graph.remove_named(&name("urn:g3")).unwrap();
    graph
        .extend_named([(
            name("urn:g3"),
            other.named_graph(&name("urn:g3")).unwrap().fork(),
        )])
        .unwrap();
    let insert = "INSERT DATA { GRAPH <urn:g1> { <urn:s> <urn:p> \"bee eel\" } }";
    sparq_engine::update_in_place(&mut graph, insert).unwrap();
    new.update(&graph);
    assert_current(&new, &graph, Analyzer::Unicode);

    let same = |graph: Option<&str>| match graph {
        None => std::ptr::eq(old.default_graph(), new.default_graph()),
        Some(iri) => {
            let of =
                |index: &DatasetIndex| std::ptr::from_ref(index.named_graph(&name(iri)).unwrap());
            of(&old) == of(&new)
        }
    };
    assert!(same(None) && same(Some("urn:g2")));
    assert!(!same(Some("urn:g1")) && !same(Some("urn:g3")));
    let found = |index: &DatasetIndex, graph: &str| {
        index.named_graph(&name(graph)).unwrap().search("eel").len()
    };
    assert_eq!([found(&old, "urn:g1"), found(&old, "urn:g3")], [0, 0]);
    assert_eq!([found(&new, "urn:g1"), found(&new, "urn:g3")], [1, 1]);
}
