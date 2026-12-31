//! The RSP-QL parser reads the query token by token: words inside names, strings and
//! comments are not keywords, and names mean the same as in the embedded SPARQL.

use sparq_engine::PreparedQuery;
use sparq_rsp::{RspqlQuery, WindowSpec, R2S};

const WINDOW: &str = "FROM NAMED WINDOW <http://ex/w> ON <http://ex/s> RANGE 10";

/// Parses a query with these patterns, and returns its patterns in the SPARQL.
fn rewritten(patterns: &str) -> String {
    let query = format!("SELECT * {WINDOW} WHERE {{ {patterns} }}");
    let parsed = RspqlQuery::parse(&query).unwrap_or_else(|e| panic!("{query}\n{e}"));
    PreparedQuery::parse(&parsed.sparql).unwrap_or_else(|e| panic!("{}\n{e}", parsed.sparql));
    let start = parsed.sparql.find('{').unwrap();
    let patterns = &parsed.sparql[start + 1..parsed.sparql.len() - 1];
    patterns.trim().to_owned()
}

/// What a query calls its window and its stream.
fn names(query: &str) -> [String; 2] {
    let parsed = RspqlQuery::parse(query).unwrap_or_else(|e| panic!("{query}\n{e}"));
    let window = &parsed.windows[0];
    [&window.window, &window.stream].map(|name| name.as_str().to_owned())
}

/// Every pattern stays as it is, except for the keyword before `<http://ex/w>`.
#[test]
fn only_the_keyword_window_is_rewritten() {
    let unchanged = [
        // Variables
        "?window <http://ex/p> ?Window",
        "$window <http://ex/p> 1",
        // Paths
        "?s <http://ex/p>? ?o ; <http://ex/window>?/<http://ex/p> ?window",
        // Names, and a language tag
        "?s <http://ex/window> \"x\"@window, \"y\"@en-window",
        "_:window <http://ex/p> _:b.window",
        // Strings
        "?s ?p 'window', \"it's a WINDOW <http://ex/x>\", \"\\\" WINDOW \"",
        "?s ?p \"\"\"a \" WINDOW \"\" b\"\"\", '''it's a WINDOW''', \"\", ''",
        "?s ?p \"\"\"a \\\"\"\" WINDOW \"\"\"",
    ];
    for patterns in unchanged {
        assert_eq!(rewritten(patterns), patterns);
        let with_window = format!("{patterns} . window <http://ex/w> {{ ?a ?b ?c }}");
        let expected = format!("{patterns} . GRAPH <http://ex/w> {{ ?a ?b ?c }}");
        assert_eq!(rewritten(&with_window), expected);
    }
}

#[test]
fn a_comparison_does_not_hide_what_follows() {
    for comparison in ["?a < 5", "?a <?b", "?a<= ?b", "?a < ?b || ?b > ?a"] {
        let patterns =
            format!("?s ?p ?a, ?b FILTER({comparison}) WINDOW <http://ex/w> {{ ?s ?p ?o }}");
        assert_eq!(rewritten(&patterns), patterns.replace("WINDOW", "GRAPH"));
        let query = format!(
            "SELECT ({comparison} AS ?c) {WINDOW} WHERE {{ WINDOW <http://ex/w> {{ ?a ?p ?b }} }}"
        );
        assert_eq!(names(&query), ["http://ex/w", "http://ex/s"], "{query}");
    }
}

#[test]
fn names_that_contain_keywords_stay() {
    let query = "PREFIX window: <http://ex/>\n\
                 PREFIX from-window: <http://ex/>\n\
                 PREFIX ex: <http://ex/>\n\
                 SELECT ?from FROM NAMED WINDOW window:window ON ex:from RANGE 10 WHERE {\n\
                   WINDOW window:window { ?from window:p ex:window, ex:a-window, ex:a.window }\n\
                   ?s from-window:p ex:%57window, ex:it\\'s, ex:window\\#WINDOW . ?é ex:éwindow ?x ; ex:p'window'.\n\
                 }";
    assert_eq!(names(query), ["http://ex/window", "http://ex/from"]);
    let sparql = RspqlQuery::parse(query).unwrap().sparql;
    assert_eq!(sparql.matches("GRAPH").count(), 1, "{sparql}");
    let expected = query
        .replace(" FROM NAMED WINDOW window:window ON ex:from RANGE 10", " ")
        .replace("WINDOW window:window {", "GRAPH window:window {");
    let words = |text: &str| {
        text.split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(words(&sparql), words(&expected));
    PreparedQuery::parse(&sparql).unwrap();
}

#[test]
fn a_keyword_ends_where_its_letters_end() {
    let patterns = "?s ?p 1.WINDOW<http://ex/w>{ ?s ?p ?o }.window <http://ex/w> { ?x ?y ?z }";
    let expected = "?s ?p 1.GRAPH<http://ex/w>{ ?s ?p ?o }.GRAPH <http://ex/w> { ?x ?y ?z }";
    assert_eq!(rewritten(patterns), expected);
}

#[test]
fn comments_are_not_read() {
    let query = "# Don't REGISTER this\n\
                 REGISTER # RSTREAM\n\
                 ISTREAM <http://ex/out#1> # AS\n\
                 AS # PREFIX ex: <http://wrong/>\n\
                 PREFIX # here\n ex: # it\n <http://ex/>\n\
                 SELECT * # WINDOW \"\n\
                 FROM NAMED # one\n WINDOW ex:w # two\n ON ex:s # three\n\
                 [RANGE # four\n 10 STEP 5 # five\n ]\n\
                 WHERE { # FROM NAMED WINDOW ex:x ON ex:s RANGE 1\n\
                   WINDOW # six\n ex:w { ?s ?p '#', <http://ex/#a> } }";
    let parsed = RspqlQuery::parse(query).unwrap();
    assert_eq!(parsed.r2s, R2S::IStream);
    assert_eq!(parsed.output_stream.unwrap().as_str(), "http://ex/out#1");
    assert_eq!(parsed.windows.len(), 1);
    assert_eq!(parsed.windows[0].spec, WindowSpec::time(10, 5));
    assert_eq!(names(query), ["http://ex/w", "http://ex/s"]);
    assert!(
        parsed.sparql.contains("'#', <http://ex/#a>"),
        "{}",
        parsed.sparql
    );
    PreparedQuery::parse(&parsed.sparql).unwrap();
}

/// The declared names have to be those that the engine finds in the patterns.
#[test]
fn names_are_resolved_as_in_sparql() {
    let cases = [
        // (prologue, window, what it is)
        ("BASE <http://ex/a/b>", "<w>", "http://ex/a/w"),
        ("BASE <http://ex/a/b>", "</w>", "http://ex/w"),
        ("BASE <http://ex/a/b>", "<#w>", "http://ex/a/b#w"),
        ("BASE <http://ex/a/b>", "<>", "http://ex/a/b"),
        ("BASE <http://ex/a/> PREFIX : <n#>", ":w", "http://ex/a/n#w"),
        // A declaration applies to what follows.
        (
            "PREFIX a: <http://ex/> BASE <http://ex/x/> BASE <y/>",
            "<w>",
            "http://ex/x/y/w",
        ),
        (
            "PREFIX a: <http://ex/> PREFIX a: <http://ey/>",
            "a:w",
            "http://ey/w",
        ),
        ("prefix a.b-c: <http://ex/>", "a.b-c:w", "http://ex/w"),
        ("PREFIX é: <http://ex/>", "é:é", "http://ex/é"),
        ("PREFIX a: <http://ex/>", "a:w\\,x", "http://ex/w,x"),
        ("PREFIX a: <http://ex/>", "a:", "http://ex/"),
        ("PREFIX base: <http://ex/>", "base:w", "http://ex/w"),
    ];
    for (prologue, window, expected) in cases {
        let query = format!(
            "{prologue} SELECT * FROM NAMED WINDOW {window} ON {window} [RANGE 10]\n\
             WHERE {{ WINDOW {window} {{ ?s ?p ?o }} }}"
        );
        assert_eq!(names(&query), [expected; 2], "{query}");
        let sparql = RspqlQuery::parse(&query).unwrap().sparql;
        let algebra = spargebra::SparqlParser::new()
            .parse_query(&sparql)
            .unwrap()
            .to_string();
        assert!(
            algebra.contains(&format!("GRAPH <{expected}>")),
            "{algebra}"
        );
    }
    for window in ["<w>", "a:w", "<http://ex/a b>", "ex", "\"a:w\"", ""] {
        let query =
            format!("SELECT * FROM NAMED WINDOW {window} ON <http://ex/s> RANGE 10 WHERE {{}}");
        let error = RspqlQuery::parse(&query).unwrap_err();
        assert_eq!(
            error, "FROM NAMED WINDOW must be followed by a window IRI",
            "{query}"
        );
    }
}

/// Prefixes may stand before `REGISTER`, as in the examples of the RSP-QL community group,
/// or after it.
#[test]
fn prefixes_come_before_or_after_the_registration() {
    let rest = "SELECT * FROM NAMED WINDOW a:w ON b:s RANGE 10 WHERE { WINDOW a:w { ?s b:p ?o } }";
    let [a, b] = ["PREFIX a: <http://a/>", "BASE <http://b/> PREFIX b: <>"];
    for query in [
        format!("{a} {b} REGISTER DSTREAM b:out AS {rest}"),
        format!("{a} REGISTER DSTREAM b:out AS {b} {rest}"),
        format!("REGISTER DSTREAM b:out AS {a} {b} {rest}"),
    ] {
        let parsed = RspqlQuery::parse(&query).unwrap_or_else(|e| panic!("{query}\n{e}"));
        assert_eq!(
            parsed.output_stream.as_ref().unwrap().as_str(),
            "http://b/out"
        );
        assert_eq!(parsed.r2s, R2S::DStream);
        assert_eq!(names(&query), ["http://a/w", "http://b/s"]);
        PreparedQuery::parse(&parsed.sparql).unwrap_or_else(|e| panic!("{}\n{e}", parsed.sparql));
    }
}

/// Other dataset clauses are left for the engine.
#[test]
fn other_dataset_clauses_stay() {
    let query = format!(
        "SELECT * FROM <http://ex/g> {WINDOW} FROM NAMED <http://ex/h> WHERE {{ ?s ?p ?o }}"
    );
    let parsed = RspqlQuery::parse(&query).unwrap();
    assert_eq!(parsed.windows.len(), 1);
    let words = |text: &str| {
        text.split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(words(&parsed.sparql), words(&query.replace(WINDOW, " ")));
}

#[test]
fn a_window_that_would_never_move_is_an_error() {
    for (operator, expected) in [
        ("RANGE 0", "RANGE must be longer than 0"),
        ("[RANGE PT0S STEP 5]", "RANGE must be longer than 0"),
        ("RANGE 5 STEP 0", "STEP must be longer than 0"),
        ("RANGE P", "not a duration: `P`"),
        ("RANGE PT", "not a duration: `PT`"),
        ("RANGE P1DT", "not a duration: `P1DT`"),
        ("RANGE PT5", "dangling number"),
        ("RANGE P5", "dangling number"),
        ("RANGE PTS", "bad duration component"),
        ("RANGE P5Y", "no fixed second count"),
        ("RANGE P5M", "no fixed second count"),
        ("RANGE P5W", "no fixed second count"),
        ("RANGE P5H", "bad duration unit `H`"),
        ("RANGE PT5D", "bad time-duration unit `D`"),
        // More seconds than there are timestamps
        ("RANGE P213503982334602D", "too long"),
        ("RANGE PT5124095576030432H", "too long"),
        ("RANGE PT307445734561825861M", "too long"),
        ("RANGE PT18446744073709551615S1S", "too long"),
        ("RANGE 18446744073709551616", "not a duration"),
    ] {
        let query = format!(
            "SELECT * FROM NAMED WINDOW <http://ex/w> ON <http://ex/s> {operator} WHERE {{}}"
        );
        let error = RspqlQuery::parse(&query).unwrap_err();
        assert!(error.contains(expected), "{operator}: {error}");
    }
}

#[test]
fn all_parts_of_a_duration_count() {
    for (text, seconds) in [
        ("P2D", 2 * 86_400),
        ("p1dt2h3m4s", 86_400 + 2 * 3_600 + 3 * 60 + 4),
        ("PT18446744073709551615S", u64::MAX),
        ("18446744073709551615", u64::MAX),
    ] {
        let query = format!(
            "SELECT * FROM NAMED WINDOW <http://ex/w> ON <http://ex/s> RANGE {text} WHERE {{}}"
        );
        let spec = RspqlQuery::parse(&query).unwrap().windows[0].spec;
        assert_eq!(spec, WindowSpec::time(seconds, seconds), "{text}");
    }
}
