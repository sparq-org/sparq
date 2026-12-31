//! Limits on what a small request can expand to (SPARQ-PATCHES.md §17): the depth of the tree
//! that operators build, the text that prefixes and repeated terms add, the readings tried, and
//! the work that long lists take.
#![allow(
    clippy::tests_outside_test_module,
    clippy::expect_used,
    clippy::panic,
    clippy::format_collect,
    clippy::assertions_on_result_states
)]

use spargebra::algebra::GraphPattern;
use spargebra::term::GroundTerm;
use spargebra::{Query, SparqlParser};
use std::time::{Duration, Instant};

/// Runs `f` with stack to spare. An unoptimized build of the parser uses about 60 KiB for each
/// nested call, an optimized one about 3 KiB, and these tests are about the limits.
fn with_large_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(f)
        .expect("spawn")
        .join()
        .expect("the test body panicked");
}

fn query_error(text: &str) -> Option<String> {
    SparqlParser::new().parse_query(text).err().map(|e| e.to_string())
}

fn update_error(text: &str) -> Option<String> {
    SparqlParser::new().parse_update(text).err().map(|e| e.to_string())
}

/// Requests that build one tree level per repetition, at `n` repetitions.
fn chains(n: usize) -> Vec<(&'static str, String)> {
    let numbered = |f: &dyn Fn(usize) -> String| (0..n).map(f).collect::<String>();
    vec![
        ("add", format!("SELECT ({} AS ?x) {{}}", vec!["1"; n].join("+"))),
        ("multiply", format!("SELECT ({} AS ?x) {{}}", vec!["1"; n].join("*"))),
        ("sequence", format!("ASK {{ ?s {} ?o }}", vec!["a"; n].join("/"))),
        ("optional", format!("ASK {{ {} }}", "OPTIONAL { ?s ?p ?o } ".repeat(n))),
        ("minus", format!("ASK {{ {} }}", "MINUS { ?s ?p ?o } ".repeat(n))),
        ("service", format!("ASK {{ {} }}", "SERVICE ?g { ?s ?p ?o } ".repeat(n))),
        ("bind", format!("ASK {{ {} }}", numbered(&|i| format!("BIND(1 AS ?v{i}) ")))),
        ("select", format!("SELECT {} {{}}", numbered(&|i| format!("(1 AS ?v{i}) ")))),
        ("group by", format!("SELECT (1 AS ?q) {{}} GROUP BY {}", numbered(&|i| format!("(1 AS ?v{i}) ")))),
    ]
}

/// Requests whose operator is associative, so that a chain of any length is a shallow tree.
fn associative_chains(n: usize) -> Vec<(&'static str, String)> {
    vec![
        ("or", format!("ASK {{ FILTER({}) }}", vec!["?x"; n].join("||"))),
        ("and", format!("ASK {{ FILTER({}) }}", vec!["?x"; n].join("&&"))),
        ("filters", format!("ASK {{ {} }}", "FILTER(?x) ".repeat(n))),
        ("having", format!("SELECT (1 AS ?q) {{}} GROUP BY ?x HAVING {}", "(true) ".repeat(n))),
        ("union", format!("ASK {{ {} }}", vec!["{ ?s ?p ?o }"; n].join(" UNION "))),
        ("alternative", format!("ASK {{ ?s {} ?o }}", vec!["a"; n].join("|"))),
        ("paths", format!("ASK {{ {} }}", "?s a* ?o . ".repeat(n))),
        ("graph", format!("ASK {{ {} }}", "GRAPH ?g { ?s ?p ?o } ".repeat(n))),
        ("graph groups", format!("ASK {{ {} }}", "{ GRAPH ?g { ?s ?p ?o } } ".repeat(n))),
        ("union groups", format!("ASK {{ {} }}", "{ { ?s ?p ?o } UNION { ?s ?q ?o } } ".repeat(n))),
        ("sub-select", format!("ASK {{ {} }}", "{ SELECT * { ?s ?p ?o } } ".repeat(n))),
        ("values", format!("ASK {{ {} }}", "VALUES ?x { 1 } ".repeat(n))),
        ("graph and triples", format!("ASK {{ {} }}", "GRAPH ?g { ?s ?p ?o } ?s ?p ?o . ".repeat(n))),
    ]
}

/// Requests that nest a construct 30 deep, each with the position of its innermost part. An
/// aggregate can only hold another one in a query of its own.
fn nested_constructs() -> Vec<(&'static str, String, usize)> {
    const DEPTH: usize = 30;
    let mut constructs = vec![
        ("group", "ASK { ", "{ ?s ?p ?o . ", "", " }", " }"),
        ("path", "ASK { ?s ", "(a/", "a", ")", " ?o }"),
        ("collection", "ASK { ?s ?p ", "( 1 ", "1", ")", " }"),
        ("property list", "ASK { ?s ?p ", "[ a ", "1", " ]", " }"),
        ("template collection", "CONSTRUCT { ?s ?p ", "( 1 ", "1", ")", " } {}"),
        ("template property list", "CONSTRUCT { ?s ?p ", "[ a ", "1", " ]", " } {}"),
        ("bracket", "ASK { FILTER(", "(1 + ", "1", ")", ") }"),
        ("not", "ASK { FILTER(", "!(", "1", ")", ") }"),
        ("exists", "ASK { FILTER(", "EXISTS { FILTER(", "1", ") }", ") }"),
        ("aggregate", "SELECT (", "SUM(EXISTS { SELECT (", "1", " AS ?y) {} })", " AS ?y) {}"),
        (
            "service with a name like SILENT",
            "PREFIX : <a:> PREFIX silent: <a:> ASK { ",
            "SERVICE silent:x { ?s ?p ?o . ",
            "",
            " }",
            " }",
        ),
        (
            "function with a name like DISTINCT",
            "PREFIX : <a:> PREFIX distinct: <a:> SELECT (",
            "COUNT(distinct:f(EXISTS { SELECT (",
            "1",
            " AS ?y) {} }))",
            " AS ?y) {}",
        ),
        ("GROUP_CONCAT", "SELECT (", "GROUP_CONCAT(EXISTS { SELECT (", "1", " AS ?y) {} })", " AS ?y) {}"),
        (
            "GROUP_CONCAT with a separator",
            "SELECT (",
            "GROUP_CONCAT(DISTINCT EXISTS { SELECT (",
            "1",
            " AS ?y) {} }; SEPARATOR=\"\")",
            " AS ?y) {}",
        ),
        ("custom aggregate", "SELECT (", "<http://agg>(EXISTS { SELECT (", "1", " AS ?y) {} })", " AS ?y) {}"),
        (
            "call in GROUP BY",
            "SELECT (1 AS ?q) {} GROUP BY <http://f>(",
            "EXISTS { SELECT (1 AS ?z) {} GROUP BY <http://f>(",
            "1",
            ") }",
            ")",
        ),
    ];
    if cfg!(feature = "sparql-12") {
        constructs.extend([
            ("triple term", "ASK { ?s ?p ", "<<( ?s ?p ", "1", " )>>", " }"),
            ("triple term in an expression", "ASK { FILTER(", "<<( ?s ?p ", "1", " )>>", ") }"),
            ("triple term in data", "ASK { VALUES ?y { ", "<<( <a:s> <a:p> ", "1", " )>>", " } }"),
            ("reified triple", "ASK { ?s ?p ", "<< ?s ?p ", "1", " >>", " }"),
            ("annotation", "ASK { ?s ?p ?o ", "{| ?p ?o ", "", " |}", " }"),
            ("reifier", "ASK { ?s ?p ?o ", "~ ?r {| ?p ?o ", "", " |}", " }"),
            ("template annotation", "CONSTRUCT { ?s ?p ?o ", "{| ?p ?o ", "", " |}", " } {}"),
            ("template reifier", "CONSTRUCT { ?s ?p ?o ", "~ ?r {| ?p ?o ", "", " |}", " } {}"),
        ]);
    }
    constructs
        .into_iter()
        .map(|(name, before, open, core, close, after)| {
            let head = format!("{before}{}", open.repeat(DEPTH));
            (name, format!("{head}{core}{}{after}", close.repeat(DEPTH)), head.len())
        })
        .collect()
}

fn parse_with_custom_aggregate(text: &str) -> Result<Query, spargebra::SparqlSyntaxError> {
    SparqlParser::new()
        .with_custom_aggregate_function(oxrdf::NamedNode::new_unchecked("http://agg"))
        .parse_query(text)
}

/// Requests that nest a call in a call, `n` deep.
fn nested_calls(n: usize) -> Vec<(&'static str, String)> {
    let nest = |open: &str, close: &str| {
        format!("SELECT ({}?x{} AS ?y) {{}}", open.repeat(n), close.repeat(n))
    };
    vec![
        ("STR", nest("STR(", ")")),
        ("IF", nest("IF(true,1,", ")")),
        ("function", nest("<http://f>(", ")")),
        ("IN", nest("1 IN (", ")")),
        ("COALESCE", nest("COALESCE(", ")")),
        ("REGEX", nest("REGEX(", ",\"a\")")),
        ("SUBSTR", nest("SUBSTR(", ",1)")),
        ("REPLACE", nest("REPLACE(", ",\"a\",\"b\")")),
    ]
}

#[test]
fn operator_chains_are_refused_past_the_depth_limit_and_accepted_below_it() {
    for (name, text) in chains(400) {
        assert_eq!(query_error(&text), None, "{name}");
    }
    for n in [600, 30_000] {
        for (name, text) in chains(n) {
            let error = query_error(&text).expect(name);
            assert!(error.contains("too deeply nested"), "{name} x{n}: {error}");
        }
    }
}

#[test]
fn associative_chains_of_any_length_parse_and_print_in_order() {
    for (name, text) in associative_chains(30_000) {
        assert_eq!(query_error(&text), None, "{name}");
    }
    let names = (0..200).map(|i| format!("?x{i}")).collect::<Vec<_>>();
    let query = SparqlParser::new()
        .parse_query(&format!("ASK {{ FILTER({}) }}", names.join("||")))
        .expect("parses")
        .to_string();
    let mut from = 0;
    for name in names {
        let at = query[from..].find(&name).expect("operands stay in order");
        from += at + name.len();
    }
}

#[test]
fn short_associative_chains_still_associate_to_the_left() {
    let chain = SparqlParser::new().parse_query("ASK { FILTER(?a||?b||?c) }").expect("parses");
    let left = SparqlParser::new().parse_query("ASK { FILTER((?a||?b)||?c) }").expect("parses");
    assert_eq!(chain, left);
}

#[test]
fn nested_calls_count_as_nesting() {
    with_large_stack(|| {
        for (name, text) in nested_calls(100) {
            assert_eq!(query_error(&text), None, "{name}");
        }
        for (name, text) in nested_calls(10_000) {
            let error = query_error(&text).expect(name);
            assert!(error.contains("too deeply nested"), "{name}: {error}");
        }
    });
}

#[test]
fn many_calls_side_by_side_are_not_nesting() {
    let calls = vec!["STR(?x) = \"a\""; 1000].join(" || ");
    assert_eq!(query_error(&format!("ASK {{ FILTER({calls}) }}")), None);
    let counts = (0..300).map(|i| format!("(COUNT(DISTINCT ?x{i}) AS ?v{i}) ")).collect::<String>();
    assert_eq!(query_error(&format!("SELECT {counts} {{}}")), None);
}

#[test]
fn a_call_that_fails_to_parse_is_not_read_exponentially_often() {
    with_large_stack(|| {
        let started = Instant::now();
        for (name, text) in nested_calls(60) {
            assert!(query_error(&text.replace("?x", "?x ?x")).is_some(), "{name}");
        }
        assert!(started.elapsed() < Duration::from_secs(30), "{:?}", started.elapsed());
    });
}

/// The nesting is deep enough that reading each level twice would exhaust the budget.
#[test]
fn nested_constructs_are_read_once() {
    with_large_stack(|| {
        for (name, text, _) in nested_constructs() {
            let error = parse_with_custom_aggregate(&text).err();
            assert!(error.is_none(), "{name}: {error:?}");
        }
    });
}

#[test]
fn an_error_in_nested_constructs_is_reported_as_itself() {
    with_large_stack(|| {
        for (name, text, middle) in nested_constructs() {
            let (before, after) = text.split_at(middle);
            for broken in [format!("{before} % {after}"), before.to_owned()] {
                let error = parse_with_custom_aggregate(&broken).expect_err(name).to_string();
                assert!(error.contains("expected"), "{name}: {error}");
            }
        }
    });
}

#[cfg(feature = "sparql-12")]
#[test]
fn annotation_blocks_count_as_nesting() {
    with_large_stack(|| {
        for open in ["{| <a:p> 1 ", "~ <a:r> {| <a:p> 1 "] {
            for (before, after) in [("ASK { ", "}"), ("CONSTRUCT { ", "} {}")] {
                let nest = |n: usize| {
                    format!("{before}<a:s> <a:p> 1 {}{}{after}", open.repeat(n), "|} ".repeat(n))
                };
                assert_eq!(query_error(&nest(100)), None, "{before}");
                let error = query_error(&nest(20_000)).expect("too deep");
                assert!(error.contains("too deeply nested"), "{before}: {error}");
                let unclosed = format!("{before}<a:s> <a:p> 1 {}", open.repeat(20_000));
                let error = query_error(&unclosed).expect("too deep");
                assert!(error.contains("too deeply nested"), "{before}: {error}");
            }
            let nest = |n: usize| {
                format!("INSERT DATA {{ <a:s> <a:p> 1 {}{}}}", open.repeat(n), "|} ".repeat(n))
            };
            assert_eq!(update_error(&nest(100)), None);
            let error = update_error(&nest(20_000)).expect("too deep");
            assert!(error.contains("too deeply nested"), "{error}");
        }
    });
}

#[cfg(feature = "sparql-12")]
#[test]
fn many_triple_terms_side_by_side_are_not_nesting() {
    let term = "<<( <a:a> <a:b> <a:c> )>>";
    for query in [
        format!("ASK {{ {} }}", format!("?s ?p {term} . ").repeat(1000)),
        format!("ASK {{ {} }}", format!("{term} ?p ?o . ").repeat(1000)),
        format!("ASK {{ {} }}", "?s ?p << ?a ?b ?c >> . << ?a ?b ?c >> ?p ?o . ".repeat(1000)),
        format!("ASK {{ {} }}", "?s ?p ?o {| ?p ?o |} . ".repeat(1000)),
        format!("ASK {{ FILTER({}) }}", vec![format!("?x = {term}"); 1000].join(" || ")),
        format!("ASK {{ VALUES ?x {{ {} }} }}", format!("{term} ").repeat(1000)),
    ] {
        assert_eq!(query_error(&query), None, "{}", &query[..60]);
    }
    let update = format!("INSERT DATA {{ {} }}", format!("<a:s> <a:p> {term} . ").repeat(1000));
    assert_eq!(update_error(&update), None);
}

#[test]
fn joined_groups_keep_their_shape_while_the_chain_fits() {
    let query = SparqlParser::new()
        .parse_query(&format!("ASK {{ {} }}", "GRAPH ?g { ?s ?p ?o } ".repeat(200)))
        .expect("parses");
    let Query::Ask { pattern: GraphPattern::Project { inner, .. }, .. } = &query else {
        panic!("unexpected {query}");
    };
    let mut levels = 0;
    let mut pattern = &**inner;
    while let GraphPattern::Join { left, right } = pattern {
        assert!(matches!(**right, GraphPattern::Graph { .. }), "level {levels}");
        pattern = left;
        levels += 1;
    }
    assert_eq!(levels, 199);
}

#[test]
fn a_run_of_joins_is_accepted_at_any_length_under_other_operators() {
    let around = [
        ("SELECT * { ", " }"),
        ("SELECT DISTINCT ?a { ", " } ORDER BY ?a LIMIT 3"),
        ("ASK { ", " FILTER(?a = 1) BIND(1 AS ?x) }"),
        ("ASK { ", " OPTIONAL { ?a ?b ?c } MINUS { ?a ?b ?c } }"),
    ];
    for n in (1..=1100).step_by(97).chain(250..=262).chain(500..=520) {
        for (before, after) in around {
            for element in ["GRAPH ?g { ?a ?b ?c } ", "VALUES ?v { 1 } "] {
                let text = format!("{before}{}{after}", element.repeat(n));
                assert_eq!(query_error(&text), None, "{n} times {element}in {before}…{after}");
            }
        }
    }
}

#[test]
fn a_name_that_starts_with_a_keyword_is_a_name() {
    let parse = |text: &str| {
        SparqlParser::new()
            .parse_query(&format!("PREFIX : <a:> PREFIX silent: <b:> PREFIX distinct: <b:> {text}"))
            .unwrap_or_else(|e| panic!("{text}: {e}"))
            .to_string()
            // The variable that an aggregate is bound to has a random name.
            .split_inclusive(|c: char| !c.is_ascii_alphanumeric())
            .filter(|word| word.len() < 32)
            .collect::<String>()
    };
    for (short, full) in [
        ("ASK { SERVICE silent:x {} }", "ASK { SERVICE <b:x> {} }"),
        ("ASK { SERVICE SILENT :x {} }", "ASK { SERVICE SILENT <a:x> {} }"),
        ("ASK { SERVICE SILENT?x {} }", "ASK { SERVICE SILENT ?x {} }"),
        ("SELECT (COUNT(distinct:x) AS ?c) {}", "SELECT (COUNT(<b:x>) AS ?c) {}"),
        ("SELECT (SUM(distinct:f(?x)) AS ?c) {}", "SELECT (SUM(<b:f>(?x)) AS ?c) {}"),
        ("SELECT (SUM(DISTINCT :f(?x)) AS ?c) {}", "SELECT (SUM(DISTINCT <a:f>(?x)) AS ?c) {}"),
        ("SELECT (SUM(DISTINCT(?x)) AS ?c) {}", "SELECT (SUM(DISTINCT ?x) AS ?c) {}"),
        ("SELECT (COUNT(DISTINCT*) AS ?c) {}", "SELECT (COUNT(DISTINCT *) AS ?c) {}"),
    ] {
        assert_eq!(parse(short), parse(full), "{short}");
    }
}

#[test]
fn updates_read_a_name_that_starts_with_silent_as_a_name() {
    let parse = |text: &str| SparqlParser::new().parse_update(&format!("PREFIX : <a:> PREFIX silent: <b:> {text}"));
    for (short, full) in [
        ("LOAD silent:x", "LOAD <b:x>"),
        ("LOAD SILENT :x", "LOAD SILENT <a:x>"),
        ("LOAD SILENT<a:x>", "LOAD SILENT <a:x>"),
        ("COPY silent:x TO DEFAULT", "COPY <b:x> TO DEFAULT"),
    ] {
        assert_eq!(parse(short).expect(short).to_string(), parse(full).expect(full).to_string());
    }
}

#[test]
fn variables_listed_again_at_each_level_count_as_text() {
    let nested = |levels: usize, variables: usize| {
        let triples = (0..variables).map(|i| format!("?a{i} ?b{i} ?c{i} . ")).collect::<String>();
        format!("SELECT * {{ {}{triples}{}}}", "{ SELECT * { ".repeat(levels), "} } ".repeat(levels))
    };
    with_large_stack(move || {
        assert_eq!(query_error(&nested(40, 100)), None);
        assert_eq!(query_error(&nested(1, 20_000)), None);
        let error = query_error(&nested(60, 40_000)).expect("refused");
        assert!(error.contains("too much text"), "{error}");
    });
}

#[test]
fn long_runs_of_joins_stay_on_their_side_of_the_operators_between() {
    let run = |name: &str| (0..600).map(|i| format!("GRAPH ?{name}{i} {{ ?s ?p ?o }} ")).collect::<String>();
    let query = SparqlParser::new()
        .parse_query(&format!(
            "ASK {{ {} OPTIONAL {{ ?a ?b ?c }} {} MINUS {{ ?d ?e ?f }} {} }}",
            run("x"),
            run("y"),
            run("z")
        ))
        .expect("parses");
    let printed = query.to_string();
    let mut from = 0;
    let expected = ["x", "OPTIONAL", "y", "MINUS", "z"].into_iter().flat_map(|part| {
        if part.len() > 1 { vec![part.to_owned()] } else { (0..600).map(|i| format!("GRAPH ?{part}{i} ")).collect() }
    });
    for part in expected {
        from += printed[from..].find(&part).unwrap_or_else(|| panic!("{part} is out of order")) + part.len();
    }
}

/// Lists long enough that comparing each member with every other would take minutes.
#[test]
fn long_lists_are_checked_in_linear_time() {
    const N: usize = 100_000;
    let vars = (0..N).map(|i| format!("?v{i} ")).collect::<String>();
    let triples = (0..N).map(|i| format!("?v{i} a 1 . ")).collect::<String>();
    let counts = (0..N).map(|i| format!("COUNT(?v{i})")).collect::<Vec<_>>().join("||");
    let accepted = [
        ("select", format!("SELECT {vars} {{}}")),
        ("select twice", format!("SELECT {vars} {vars} {{}}")),
        ("star", format!("SELECT * {{ {triples} }}")),
        ("nested star", format!("SELECT * {{ {{ SELECT * {{ {{ SELECT * {{ {triples} }} }} }} }} }}")),
        ("values", format!("ASK {{ VALUES ({vars}) {{}} }}")),
        ("aggregates", format!("SELECT ({counts} AS ?x) {{}}")),
        ("aggregate of many", format!("SELECT ({counts}||SUM({}) AS ?x) {{}}", vec!["?x"; N].join("||"))),
        #[cfg(feature = "sep-0006")]
        ("lateral", format!("ASK {{ ?x a 1 LATERAL {{ SELECT {vars} {{ VALUES ({vars}) {{}} }} }} }}")),
    ];
    let refused = [
        #[cfg(feature = "sep-0006")]
        (
            "lateral override",
            format!("ASK {{ {triples} LATERAL {{ SELECT ?v1 {{ VALUES (?v0 ?v1) {{}} }} }} }}"),
            "expected",
        ),
        ("name taken", format!("SELECT {vars} (1 AS ?v0) {{}}"), "Duplicated variable"),
        ("values twice", format!("ASK {{ VALUES ({vars} ?v0) {{}} }}"), "Repeated variables"),
    ];
    let started = Instant::now();
    for (name, text) in accepted {
        assert_eq!(query_error(&text), None, "{name}");
    }
    for (name, text, reason) in refused {
        let error = query_error(&text).expect(name);
        assert!(error.contains(reason), "{name}: {error}");
    }
    assert!(started.elapsed() < Duration::from_secs(60), "{:?}", started.elapsed());
}

/// The aggregates of a query that projects one expression over them.
fn aggregates_of(text: &str) -> Vec<String> {
    let query = SparqlParser::new().parse_query(text).expect(text);
    let Query::Select { pattern: GraphPattern::Project { inner, .. }, .. } = &query else {
        panic!("unexpected {query}");
    };
    let GraphPattern::Extend { inner: group, .. } = &**inner else { panic!("unexpected {query}") };
    let GraphPattern::Group { aggregates, .. } = &**group else { panic!("unexpected {query}") };
    aggregates.iter().map(|(_, a)| a.to_string()).collect()
}

#[test]
fn projections_and_aggregates_keep_their_order() {
    let query = SparqlParser::new()
        .parse_query("SELECT ?c ?a ?b { ?a ?b ?c }")
        .expect("parses");
    assert!(query.to_string().starts_with("SELECT ?c ?a ?b "), "{query}");
    let calls = aggregates_of("SELECT (MAX(?c) + MIN(?a) + MAX(?c) + SUM(?b) AS ?x) { ?a ?b ?c }");
    assert_eq!(calls, ["MAX(?c)", "MIN(?a)", "SUM(?b)"]);
}

#[test]
fn group_concat_reads_its_separator() {
    for (call, printed) in [
        ("group_concat ( ?a )", "GROUP_CONCAT(?a)"),
        ("GROUP_CONCAT(DISTINCT ?a)", "GROUP_CONCAT(DISTINCT ?a)"),
        ("GROUP_CONCAT(?a;separator = \",\" )", "GROUP_CONCAT(?a; SEPARATOR = \",\")"),
        ("GROUP_CONCAT(distinct ?a ; SEPARATOR='')", "GROUP_CONCAT(DISTINCT ?a; SEPARATOR = \"\")"),
    ] {
        assert_eq!(aggregates_of(&format!("SELECT ({call} AS ?x) {{}}")), [printed]);
    }
    for call in ["GROUP_CONCAT(?a;)", "GROUP_CONCAT(?a; SEPARATOR=1)", "GROUP_CONCAT()"] {
        assert!(query_error(&format!("SELECT ({call} AS ?x) {{}}")).is_some(), "{call}");
    }
}

#[test]
fn repeating_a_long_term_is_refused() {
    let long = "x".repeat(20_000);
    let objects = |object: &dyn Fn(usize) -> String| (0..5_000).map(object).collect::<Vec<_>>();
    let numbers = objects(&|i| i.to_string());
    let list = numbers.join(",");
    let refused = [
        format!("PREFIX q: <http://q/{long}> INSERT DATA {{ <a:s> <a:p> {} }}", objects(&|i| format!("q:{i}")).join(",")),
        format!("PREFIX q: <http://q/{long}> INSERT DATA {{ <a:s> <a:p> {} }}", vec!["q:"; 5_000].join(",")),
        format!("BASE <http://q/{long}/> INSERT DATA {{ <a:s> <a:p> {} }}", objects(&|i| format!("<{i}>")).join(",")),
        // Neither dot segments in the base nor an absolute path hide the base from the count.
        format!("BASE <http://q/{}> INSERT DATA {{ <a:s> <a:p> {} }}", "a/../".repeat(4_000), objects(&|i| format!("<{i}>")).join(",")),
        format!("BASE <http://q/{long}/> INSERT DATA {{ <a:s> <a:p> {} }}", objects(&|i| format!("</{i}>")).join(",")),
        // The results are short, but each one reads the base.
        format!("BASE <http://q/{long}> INSERT DATA {{ <a:s> <a:p> {} }}", objects(&|i| format!("<{i}>")).join(",")),
        format!("INSERT DATA {{ <http://q/{long}> <a:p> {list} }}"),
        format!("INSERT DATA {{ <a:s> <http://q/{long}> {list} }}"),
        format!("INSERT DATA {{ GRAPH <http://q/{long}> {{ <a:s> <a:p> {list} }} }}"),
        format!("WITH <http://q/{long}> DELETE {{ <a:s> <a:p> {list} }} WHERE {{}}"),
        format!("INSERT DATA {{ <a:s> <a:p> \"{long}\" {} }}", "~ <a:r> ".repeat(5_000)),
        format!("INSERT DATA {{ [ <http://q/{long}> {list} ] <a:p> 1 }}"),
        format!("INSERT DATA {{ <a:s> <a:p> 1 ~ <http://q/{long}> {{| <a:p> {list} |}} }}"),
        format!("INSERT {{}} WHERE {{ ?{long} (<a:p>|<a:q>) {list} }}"),
        format!("INSERT {{}} WHERE {{ ?s ({}) {list} }}", vec!["a"; 1_000].join("|")),
        format!("PREFIX q: <http://q/{long}> INSERT {{}} WHERE {{ VALUES ?x {{ {} }} }}", vec!["q:a"; 5_000].join(" ")),
    ];
    for text in refused {
        let error = update_error(&text);
        let shown = text.replace(&long, "...").chars().take(90).collect::<String>();
        assert_eq!(error.as_deref(), Some("The SPARQL request takes too much text or work for its size"), "{shown}");
    }
}

#[test]
fn ordinary_large_requests_are_accepted() {
    let prefix = "PREFIX q: <http://data.example.org/dataset/2026/observations/resource/>";
    let triples = (0..50_000).map(|i| format!("q:s{i} q:p q:o{i} . ")).collect::<String>();
    assert_eq!(update_error(&format!("{prefix} INSERT DATA {{ {triples} }}")), None);
    let objects = (0..100_000).map(|i| format!("q:{i}")).collect::<Vec<_>>().join(",");
    assert_eq!(update_error(&format!("{prefix} INSERT DATA {{ q:s q:p {objects} }}")), None);
    let values = (0..100_000).map(|i| format!("q:{i} ")).collect::<String>();
    assert_eq!(query_error(&format!("{prefix} ASK {{ VALUES ?x {{ {values} }} }}")), None);
    // One long literal is not repeated by the statements around it.
    let long = "x".repeat(2_000_000);
    assert_eq!(update_error(&format!("INSERT DATA {{ <a:s> <a:p> \"{long}\", 1, 2; <a:q> 3 }}")), None);
}

#[test]
fn a_resolved_iri_keeps_no_room_for_its_base() {
    let base = "x".repeat(10_000);
    let query = format!("BASE <http://q/{base}> ASK {{ VALUES ?x {{ <a> }} }}");
    let Ok(Query::Ask { mut pattern, .. }) = SparqlParser::new().parse_query(&query) else { panic!("an ASK") };
    while let GraphPattern::Project { inner, .. } = pattern {
        pattern = *inner;
    }
    let GraphPattern::Values { mut bindings, .. } = pattern else { panic!("{pattern}") };
    let Some(GroundTerm::NamedNode(iri)) = bindings.remove(0).remove(0) else { panic!("an IRI") };
    let iri = iri.into_string();
    assert_eq!(iri, "http://q/a");
    assert!(iri.capacity() < 100, "{}", iri.capacity());
}

/// An incomplete escape is ordinary text, whatever follows it.
#[cfg(feature = "standard-unicode-escaping")]
#[test]
fn incomplete_unicode_escapes_are_read_as_text() {
    let parse = |object: &str| SparqlParser::new().parse_query(&format!("ASK {{ ?s ?p {object} }}"));
    for (escaped, plain) in [
        (r#""\u0041""#, r#""A""#),
        (r#""\U00000041\u00e9""#, r#""Aé""#),
        (r"\u003Chttp://e/>", "<http://e/>"),
        (r"\u0022\u0041\u0022", r#""A""#),
    ] {
        assert_eq!(parse(escaped).unwrap(), parse(plain).unwrap(), "{escaped}");
    }
    for text in [r#""é\u\é"u"#, r#""\u"#, r#""\u004""#, r#""\u+041""#, r#""\uD800""#, r#""\U0000é""#, r#""\u\u0041""#, r"\", r"\U"] {
        assert!(parse(text).is_err(), "{text}");
    }
}
