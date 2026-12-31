//! Why a query lacks an answer: one test for each kind of reason, then random queries whose
//! reasons are checked with queries of their own.
#![cfg(feature = "why-not")]

use std::collections::HashMap;

use oxrdf::{BlankNode, Literal, NamedNode, Term, Variable};
use sparq_core::Graph;
use sparq_prov::{explain_missing, explain_missing_with, ExplainError, Reason};

const PREFIX: &str = "PREFIX : <http://e/>\n";

const PEOPLE: &str = r#"
    :alice a :Person ; :name "Alice" ; :age 17 ; :mail "a@e" ; :knows :bob .
    :bob a :Person ; :name "Bob" ; :age 40 ; :knows :carol .
    :carol a :Person ; :name "Carol" ; :age 50 .
    :dave a :Robot ; :name "Dave" .
"#;

fn graph(turtle: &str) -> Graph {
    Graph::load_str(&format!("{PREFIX}{turtle}"), "turtle").unwrap()
}

/// `:a` is an IRI, `_:a` a blank node, digits are a number, and everything else is text.
fn term(text: &str) -> Term {
    if let Some(local) = text.strip_prefix(':') {
        NamedNode::new_unchecked(format!("http://e/{local}")).into()
    } else if let Some(label) = text.strip_prefix("_:") {
        BlankNode::new_unchecked(label).into()
    } else if let Ok(number) = text.parse::<i64>() {
        Literal::from(number).into()
    } else {
        Literal::from(text).into()
    }
}

fn answer(values: &[(&str, &str)]) -> HashMap<Variable, Term> {
    values
        .iter()
        .map(|&(name, value)| (Variable::new_unchecked(name), term(value)))
        .collect()
}

/// The reason as text, with short names. "-" if there is such an answer.
fn why(data: &Graph, query: &str, values: &[(&str, &str)]) -> String {
    explain_missing(data, &format!("{PREFIX}{query}"), &answer(values))
        .unwrap()
        .map_or("-".to_owned(), |reason| short(&reason.to_string()))
}

fn short(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("<http://e/") {
        out.push_str(&rest[..start]);
        rest = &rest[start + "<http://e/".len()..];
        let end = rest.find('>').unwrap();
        out.push(':');
        out.push_str(&rest[..end]);
        rest = &rest[end + 1..];
    }
    out + rest
}

/// A query, an expected answer, and the reason why the query does not return it.
type Case<'a> = (&'a str, &'a [(&'a str, &'a str)], &'a str);

/// Checks the reasons that a table lists after each query and answer.
#[track_caller]
fn check(data: &Graph, cases: &[Case]) {
    for (query, values, expected) in cases {
        assert_eq!(why(data, query, values), *expected, "{query} {values:?}");
    }
}

#[test]
fn an_answer_that_is_there_has_no_reason() {
    let people = graph(PEOPLE);
    let query = "SELECT ?n ?a { ?p a :Person ; :name ?n ; :age ?a }";
    check(
        &people,
        &[
            (query, &[], "-"),
            (query, &[("n", "Alice")], "-"),
            (query, &[("n", "Alice"), ("a", "17")], "-"),
        ],
    );
    for form in [
        "ASK",
        "CONSTRUCT { ?p :is ?n }",
        "DESCRIBE ?p ?n",
        "SELECT DISTINCT *",
        "SELECT REDUCED *",
    ] {
        let query = format!("{form} WHERE {{ ?p a :Robot ; :name ?n }}");
        assert_eq!(why(&people, &query, &[("n", "Dave")]), "-");
        assert_eq!(
            why(&people, &query, &[("n", "Bob")]),
            "each of these patterns has matches, but none fit together; \
             one solution lacks only :bob a :Robot\n\
             - ?p a :Robot\n\
             - ?p :name \"Bob\""
        );
    }
}

#[test]
fn a_pattern_without_a_match() {
    check(
        &graph(PEOPLE),
        &[
            (
                "SELECT * { ?p :age ?a }",
                &[("p", ":alice"), ("a", "18")],
                "nothing matches :alice :age 18; no triple has the object 18; \
                 there is :alice :age 17",
            ),
            (
                "SELECT * { ?p :knows ?q }",
                &[("p", ":carol"), ("q", ":bob")],
                "nothing matches :carol :knows :bob; there is :alice :knows :bob",
            ),
            (
                "SELECT * { :alice ?r :bob }",
                &[("r", ":mail")],
                "nothing matches :alice :mail :bob; there is :alice :knows :bob",
            ),
            (
                "SELECT * { :alice ?r :bob }",
                &[("r", "17")],
                "nothing matches :alice ?r :bob . FILTER((?r = 17)); there is :alice :knows :bob",
            ),
            (
                "SELECT * { ?p :nmae ?n }",
                &[("p", ":alice")],
                "nothing matches :alice :nmae ?n; no triple has the predicate :nmae",
            ),
            (
                "SELECT * { :erin :knows ?q }",
                &[],
                "nothing matches :erin :knows ?q; no triple has the subject :erin",
            ),
            (
                "SELECT * { ?p :knows+/:mail ?m }",
                &[("p", ":alice")],
                "each of these patterns has matches, but none fit together; \
                 one solution lacks only :carol :mail ?m\n\
                 - :alice (:knows)+ _:anon1\n\
                 - _:anon1 :mail ?m",
            ),
            (
                "SELECT * { ?p (:knows|:likes)+ ?q }",
                &[("p", ":alice"), ("q", ":dave")],
                "nothing matches :alice ((:knows | :likes))+ :dave; \
                 there is :alice ((:knows | :likes))+ :carol",
            ),
            (
                "SELECT * { [] (:fax|:telex)+ ?n }",
                &[],
                "nothing matches _:anon1 ((:fax | :telex))+ ?n",
            ),
            // A long name of the user stays.
            (
                "SELECT * { _:abcdefabcdefabcdefabcdef :fax ?n }",
                &[],
                "nothing matches _:abcdefabcdefabcdefabcdef :fax ?n; \
                 no triple has the predicate :fax",
            ),
        ],
    );
}

#[test]
fn several_patterns_without_a_match_are_all_named() {
    check(
        &graph(PEOPLE),
        &[(
            "SELECT * { ?p a :Person ; :nick ?n ; :age ?a ; :mail ?m }",
            &[("p", ":bob")],
            "each of these reasons is enough:\n\
             - nothing matches :bob :nick ?n; no triple has the predicate :nick\n\
             - nothing matches :bob :mail ?m; there is :alice :mail \"a@e\"",
        )],
    );
}

#[test]
fn patterns_that_do_not_fit_together() {
    check(
        &graph(PEOPLE),
        &[
            // The type of ?q and the other branch have nothing to do with it.
            (
                "SELECT * { ?q a ?t . ?p :knows ?q . ?q :age ?a . ?r a :Robot . ?q :mail ?m }",
                &[],
                "each of these patterns has matches, but none fit together; \
                 one solution lacks only :bob :mail ?m\n\
                 - ?p :knows ?q\n\
                 - ?q :mail ?m",
            ),
            // Without any one of the three the others fit together.
            (
                "SELECT * { ?p :mail ?m . ?p :knows ?q . ?q :knows ?r . ?r :knows ?s }",
                &[],
                "each of these patterns has matches, but none fit together; \
                 one solution lacks only :carol :knows ?s\n\
                 - ?p :knows ?q\n\
                 - ?q :knows ?r\n\
                 - ?r :knows ?s",
            ),
            (
                "SELECT * { ?p :knows [ :knows [ :mail ?m ] ] }",
                &[("p", ":alice")],
                "each of these patterns has matches, but none fit together; \
                 one solution lacks only _:anon1 :knows :alice\n\
                 - _:anon2 :mail ?m\n\
                 - _:anon1 :knows _:anon2",
            ),
            (
                "SELECT * { _:x :age 50 ; :mail ?m }",
                &[],
                "each of these patterns has matches, but none fit together; \
                 one solution lacks only :carol :mail ?m\n\
                 - _:x :age 50\n\
                 - _:x :mail ?m",
            ),
            // Only groups: there is no triple pattern that could be all that is missing.
            (
                "SELECT * { { ?p :mail ?m } UNION { ?p :name \"Alice\" } \
                 { ?p a :Robot } UNION { ?p :age 40 } }",
                &[],
                "each of these patterns has matches, but none fit together\n\
                 - { ?p :mail ?m . } UNION { ?p :name \"Alice\" . }\n\
                 - { ?p a :Robot . } UNION { ?p :age 40 . }",
            ),
        ],
    );
}

#[test]
fn optional_and_union() {
    let optional = "SELECT * { ?p a :Person OPTIONAL { ?p :mail ?m FILTER(?m != \"a@e\") } }";
    check(
        &graph(PEOPLE),
        &[
            (optional, &[("p", ":alice")], "-"),
            (
                optional,
                &[("p", ":alice"), ("m", "a@e")],
                "the OPTIONAL does not give it: FILTER (?m != \"a@e\") rejects every solution \
                 that reaches it, for example ?m = \"a@e\"",
            ),
            (
                optional,
                &[("p", ":bob"), ("m", "a@e")],
                "the OPTIONAL does not give it: nothing matches :bob :mail \"a@e\"; \
                 there is :alice :mail \"a@e\"",
            ),
            (
                optional,
                &[("p", ":dave"), ("m", "a@e")],
                "nothing matches :dave a :Person; there is :alice a :Person",
            ),
            // The mail exists, but the OPTIONAL has filled the variable with another value.
            (
                "SELECT * { ?p a :Person OPTIONAL { ?p :knows ?q } ?q :mail ?m }",
                &[("p", ":bob")],
                "each of these patterns has matches, but none fit together; \
                 one solution lacks only :carol :mail ?m\n\
                 - VALUES ( ?p ) { ( :bob )  } { ?p a :Person . OPTIONAL { ?p :knows ?q . } }\n\
                 - ?q :mail ?m",
            ),
            (
                "SELECT * { { ?p a :Robot } UNION { ?p :nick \"Bob\" } UNION { ?q a :Robot } }",
                &[("p", ":bob")],
                "no branch of the UNION gives it:\n\
                 - nothing matches :bob a :Robot; there is :dave a :Robot\n\
                 - nothing matches :bob :nick \"Bob\"; no triple has the predicate :nick\n\
                 - no solution has a value for ?p",
            ),
            // A list inside a list.
            (
                "SELECT * { ?p :age 40 { ?p a :Robot ; :nick ?n ; :mail ?m } UNION { ?p :age 41 } }",
                &[("p", ":bob")],
                "no branch of the UNION gives it:\n\
                 - each of these reasons is enough:\n  \
                   - nothing matches :bob a :Robot; there is :dave a :Robot\n  \
                   - nothing matches :bob :nick ?n; no triple has the predicate :nick\n  \
                   - nothing matches :bob :mail ?m; there is :alice :mail \"a@e\"\n\
                 - nothing matches :bob :age 41; no triple has the object 41",
            ),
        ],
    );
}

#[test]
fn filters() {
    let people = graph(PEOPLE);
    check(
        &people,
        &[
            // Only the condition that rejects Alice is named, and only its variables.
            (
                "SELECT ?p { ?p :name ?n ; :age ?a FILTER(?a > 18 && ?a < 60 && ?n != \"Bob\") }",
                &[("p", ":alice")],
                "FILTER (?a > 18) rejects every solution that reaches it, for example ?a = 17",
            ),
            (
                "SELECT ?p { ?p :name ?n ; :age ?a FILTER(?a > 18) FILTER(STRSTARTS(?n, \"B\")) }",
                &[("p", ":alice")],
                "FILTER (?a > 18) and also FILTER (STRSTARTS(?n, \"B\")) rejects every solution \
                 that reaches it, for example ?a = 17, ?n = \"Alice\"",
            ),
            // Bob passes the first condition, Alice the second, and everyone the third.
            (
                "SELECT ?p { ?p :age ?a FILTER(?a > 20) FILTER(?a < 30) FILTER(?a != 1) }",
                &[],
                "FILTER ((?a > 20) && (?a < 30)) rejects every solution that reaches it, \
                 for example ?a = 17",
            ),
            (
                "SELECT ?p { ?p :age ?a FILTER(?a > 20) }",
                &[("p", ":dave")],
                "nothing matches :dave :age ?a; there is :alice :age 17",
            ),
            (
                "SELECT ?p { ?p :age ?a FILTER EXISTS { ?p :mail ?m } }",
                &[("p", ":bob")],
                "FILTER (EXISTS { ?p :mail ?m . }) rejects every solution that reaches it, \
                 for example ?p = :bob\n\
                 - nothing matches :bob :mail ?m; there is :alice :mail \"a@e\"",
            ),
            // A list in a list.
            (
                "SELECT ?p { ?p a ?t FILTER EXISTS { ?p :fax ?f . ?p :mail ?m } }",
                &[("p", ":bob")],
                "FILTER (EXISTS { ?p :fax ?f .?p :mail ?m . }) rejects every solution that \
                 reaches it, for example ?p = :bob\n\
                 - each of these reasons is enough:\n  \
                 - nothing matches :bob :fax ?f; no triple has the predicate :fax\n  \
                 - nothing matches :bob :mail ?m; there is :alice :mail \"a@e\"",
            ),
            (
                "SELECT ?p { ?p :age ?a FILTER NOT EXISTS { ?p :mail ?m } }",
                &[("p", ":alice")],
                "FILTER (NOT EXISTS { ?p :mail ?m . }) rejects every solution that reaches it, \
                 for example ?p = :alice",
            ),
            // The inner FILTER sees ?a, which a join would not show it: no closer reason.
            (
                "SELECT ?p { ?p :age ?a FILTER EXISTS { ?p :knows ?q . ?q :age ?b FILTER(?a > ?b) } }",
                &[("p", ":alice")],
                "FILTER (EXISTS { ?p :knows ?q .?q :age ?b . FILTER((?a > ?b)) }) rejects every \
                 solution that reaches it, for example ?a = 17, ?p = :alice",
            ),
        ],
    );
    // Every way to use a variable in an expression.
    for (condition, example) in [
        ("BOUND(?m)", ""),
        ("?a IN (1, 2)", "?a = 17"),
        ("1 IN (?a, 2)", "?a = 17"),
        ("?a + 1 = 2 || ?a - 1 = 2", "?a = 17"),
        ("?a * 1 >= 20", "?a = 17"),
        ("20 <= ?a / 1", "?a = 17"),
        ("SAMETERM(-?a, +?a)", "?a = 17"),
        ("IF(?a = 1, ?n, false)", "?a = 17, ?n = \"Alice\""),
        ("COALESCE(?m, ?a = 1)", "?a = 17"),
    ] {
        let query = format!(
            "SELECT * {{ ?p :name ?n ; :age ?a OPTIONAL {{ ?p :fax ?m }} FILTER({condition}) }}"
        );
        let reason = why(&people, &query, &[("p", ":alice")]);
        let expected = match example {
            "" => "rejects every solution that reaches it".to_owned(),
            _ => format!("rejects every solution that reaches it, for example {example}"),
        };
        assert!(reason.ends_with(&expected), "{condition}: {reason}");
    }
}

#[test]
fn values_from_expressions_and_aggregates() {
    let count = "SELECT ?p (COUNT(?q) AS ?n) { ?p :knows ?q } GROUP BY ?p";
    check(
        &graph(PEOPLE),
        &[
            (
                "SELECT ?p (?a + 1 AS ?b) { ?p :age ?a }",
                &[("p", ":alice"), ("b", "17")],
                "?b is ?a + 1, for example 18",
            ),
            (
                "SELECT ?p (?a + ?p AS ?b) { ?p :age ?a }",
                &[("p", ":alice"), ("b", "17")],
                "?b is ?a + ?p, which has no value",
            ),
            (
                "SELECT ?p (?a + 1 AS ?b) { ?p :age ?a }",
                &[("p", ":dave"), ("b", "17")],
                "nothing matches :dave :age ?a; there is :alice :age 17",
            ),
            (count, &[("p", ":alice"), ("n", "1")], "-"),
            (
                count,
                &[("p", ":alice"), ("n", "2")],
                "?n is COUNT(?q), for example 1",
            ),
            (
                count,
                &[("p", ":carol"), ("n", "0")],
                "nothing matches :carol :knows ?q; there is :alice :knows :bob",
            ),
            (
                "SELECT ?p { ?p :knows ?q } GROUP BY ?p HAVING (COUNT(?q) > 1)",
                &[("p", ":alice")],
                "FILTER (COUNT(?q) > 1) rejects every solution that reaches it, \
                 for example COUNT(?q) = 1",
            ),
        ],
    );
}

#[test]
fn values_minus_and_limits() {
    let people = "SELECT ?p { ?p a :Person } ORDER BY ?p";
    let page = format!("{people} LIMIT 1 OFFSET 1");
    let rest = format!("{people} OFFSET 1");
    let first = format!("{people} LIMIT 2");
    check(
        &graph(PEOPLE),
        &[
            (
                "SELECT * { VALUES (?p ?a) { (:alice 1) (:bob 17) } ?p :age ?a }",
                &[("p", ":carol")],
                "no row of VALUES (?p ?a) fits",
            ),
            (
                "SELECT * { ?p a :Person MINUS { ?p :mail ?m } }",
                &[("p", ":alice")],
                "MINUS { ?p :mail ?m } removes every solution",
            ),
            (
                "SELECT * { ?p a :Person MINUS { ?p :mail ?m } }",
                &[("p", ":dave")],
                "nothing matches :dave a :Person; there is :alice a :Person",
            ),
            (&page, &[("p", ":bob")], "-"),
            (
                &page,
                &[("p", ":alice")],
                "the solution exists, but LIMIT 1 OFFSET 1 leaves it out",
            ),
            (
                &rest,
                &[("p", ":alice")],
                "the solution exists, but OFFSET 1 leaves it out",
            ),
            (
                &first,
                &[("p", ":carol")],
                "the solution exists, but LIMIT 2 leaves it out",
            ),
            (
                &first,
                &[("p", ":dave")],
                "nothing matches :dave a :Person; there is :alice a :Person",
            ),
        ],
    );
}

#[test]
fn variables_without_a_value() {
    check(
        &graph(PEOPLE),
        &[
            (
                "SELECT ?p { ?p :name ?n }",
                &[("n", "Alice")],
                "no solution has a value for ?n",
            ),
            (
                "SELECT ?q { ?p :name \"Alice\" { SELECT ?p { ?p :knows ?q } } }",
                &[("q", ":bob")],
                "no solution has a value for ?q",
            ),
            // Each value alone is possible, but no solution has both.
            (
                "SELECT * { ?s a :Robot { ?p :mail ?m } UNION { ?p :age ?a } \
                 { ?p :mail ?m } UNION { ?p :name ?n } }",
                &[("a", "17"), ("m", "a@e"), ("n", "Alice"), ("p", ":alice")],
                "no solution has a value for ?a ?m ?n",
            ),
        ],
    );
}

#[test]
fn a_subselect_is_a_part_of_its_own() {
    check(
        &graph(PEOPLE),
        &[
            // ?q inside is another variable than ?q outside.
            (
                "SELECT * { ?p :knows ?q { SELECT ?p { ?p :name ?q FILTER(?q > \"B\") } } }",
                &[("p", ":alice"), ("q", ":bob")],
                "FILTER (?q > \"B\") rejects every solution that reaches it, for example ?q = \"Alice\"",
            ),
            (
                "SELECT * { { SELECT ?p { ?p :age ?a } ORDER BY ?a LIMIT 1 } ?p :name ?n }",
                &[("p", ":bob")],
                "the solution exists, but LIMIT 1 leaves it out",
            ),
        ],
    );
}

#[test]
fn named_graphs() {
    let data = Graph::load_dataset(
        "@prefix : <http://e/> . :g { :alice :age 17 . :bob :age 40 } \
         :h { :alice :name \"Alice\" } :alice :mail \"a@e\" .",
        "trig",
    )
    .unwrap();
    check(
        &data,
        &[
            ("SELECT * { GRAPH ?g { ?p :age ?a } }", &[("g", ":g")], "-"),
            (
                "SELECT * { GRAPH ?g { ?p :age ?a } }",
                &[("g", ":h")],
                "nothing matches GRAPH :h { ?p :age ?a . }; there is GRAPH :g { :alice :age 17 . }",
            ),
            (
                "SELECT * { GRAPH ?g { ?p :age ?a } }",
                &[("g", ":i")],
                "there is no named graph :i",
            ),
            (
                "SELECT * { GRAPH :i { ?p :age ?a } }",
                &[],
                "there is no named graph :i",
            ),
            (
                "SELECT * { GRAPH :g { ?p :mail ?m } }",
                &[("p", ":alice")],
                "nothing matches GRAPH :g { :alice :mail ?m . }; there is :alice :mail \"a@e\"",
            ),
            // A match in another graph is closer than one with other values.
            (
                "SELECT * { ?p :age ?a }",
                &[("p", ":alice")],
                "nothing matches :alice :age ?a; there is GRAPH :g { :alice :age 17 . }",
            ),
            (
                "SELECT * { GRAPH :h { ?p :age ?a } }",
                &[("a", "40")],
                "nothing matches GRAPH :h { ?p :age 40 . }; there is GRAPH :g { :bob :age 40 . }",
            ),
            (
                "SELECT * { GRAPH ?g { ?p :mail ?m } }",
                &[("g", ":g"), ("m", "b@e")],
                "nothing matches GRAPH :g { ?p :mail \"b@e\" . }; no triple has the predicate :mail; \
                 no triple has the object \"b@e\"",
            ),
            // Both patterns have matches, but not in the same graph.
            (
                "SELECT * { GRAPH ?g { ?p :age ?a ; :name ?n } }",
                &[("p", ":alice")],
                "each of these patterns has matches, but none fit together; \
                 one solution lacks only GRAPH :g { :alice :name ?n . }\n\
                 - GRAPH ?g { :alice :age ?a . }\n\
                 - GRAPH ?g { :alice :name ?n . }",
            ),
            // ?g inside the subselect is another variable, so it is not taken apart.
            (
                "SELECT * { GRAPH ?g { SELECT ?p { ?p :name ?g } } }",
                &[("p", ":bob")],
                "this part has no such solution: \
                 GRAPH ?g { VALUES ( ?p ) { ( :bob )  } { SELECT ?p WHERE { ?p :name ?g . } } }",
            ),
            (
                "SELECT * { GRAPH :h { SELECT ?p { ?p :name ?g } } }",
                &[("p", ":bob")],
                "nothing matches GRAPH :h { :bob :name ?g . }; no triple has the subject :bob; \
                 there is GRAPH :h { :alice :name \"Alice\" . }",
            ),
            // The dataset of the query counts, not that of the data.
            (
                "SELECT * FROM :g { ?p :mail ?m }",
                &[("p", ":alice")],
                "nothing matches :alice :mail ?m; no triple has the predicate :mail",
            ),
            (
                "SELECT * FROM NAMED :g { GRAPH ?g { ?p :name ?n } }",
                &[("g", ":h")],
                "there is no named graph :h",
            ),
        ],
    );
}

#[test]
fn data_without_named_graphs() {
    let data = graph(":alice :age 17 .");
    let query = "SELECT * { GRAPH ?g { ?p :age ?a } }";
    check(
        &data,
        &[
            (query, &[], "there are no named graphs"),
            (query, &[("g", ":g")], "there is no named graph :g"),
        ],
    );
}

/// Values that a VALUES table can't hold.
#[test]
fn blank_nodes_and_triple_terms_as_values() {
    let data = Graph::load_str(
        "@prefix : <http://e/> . _:x :age 5 ; :knows _:y . _:y :age 6 . \
         :bob :says <<( :x :p 1 )>> .",
        "turtle",
    )
    .unwrap();
    let person = |age: &str| {
        let query = format!("{PREFIX}SELECT ?p {{ ?p :age {age} }}");
        let row = &sparq_engine::query(&data, &query).unwrap().rows[0];
        row[0].clone().unwrap()
    };
    let ask = |query: &str, values: &[(&str, Term)]| {
        let values: HashMap<Variable, Term> = values
            .iter()
            .map(|(name, value)| (Variable::new_unchecked(*name), value.clone()))
            .collect();
        explain_missing(&data, &format!("{PREFIX}{query}"), &values)
            .unwrap()
            .map_or("-".to_owned(), |reason| short(&reason.to_string()))
    };
    let (five, six) = (person("5"), person("6"));
    let query = "SELECT * { ?p :age ?a ; :knows ?q }";
    assert_eq!(ask(query, &[("p", five.clone()), ("q", six.clone())]), "-");
    assert_eq!(
        ask(query, &[("p", six.clone()), ("a", term("6"))]),
        format!("nothing matches {six} :knows ?q; there is {five} :knows {six}")
    );

    let query = "SELECT * { ?p :says ?t }";
    let says = |subject: &str| {
        let subject = NamedNode::new_unchecked(format!("http://e/{subject}"));
        let predicate = NamedNode::new_unchecked("http://e/p");
        Term::from(oxrdf::Triple::new(subject, predicate, Literal::from(1)))
    };
    assert_eq!(ask(query, &[("t", says("x"))]), "-");
    assert_eq!(
        ask(query, &[("t", says("y")), ("p", term(":bob"))]),
        "nothing matches :bob :says <<( :y :p 1 )>>; there is :bob :says <<( :x :p 1 )>>"
    );
    assert_eq!(
        ask(
            "SELECT * { ?p :says <<( ?s :p ?o )>> }",
            &[("s", term(":y"))]
        ),
        "nothing matches ?p :says <<( :y :p ?o )>>"
    );
    // The same blank node inside and outside of a triple term.
    let bob = [("p", term(":bob"))];
    assert_eq!(
        ask("SELECT * { ?p :says <<( _:s :p ?o )>> . _:s :age 5 }", &bob),
        "each of these patterns has matches, but none fit together; \
         one solution lacks only :x :age 5\n\
         - :bob :says <<( _:s :p ?o )>>\n\
         - _:s :age 5"
    );
    assert_eq!(
        ask(
            "SELECT * { ?p :says <<( [] :p ?o )>> }",
            &[("o", term("2"))]
        ),
        "nothing matches ?p :says <<( _:anon1 :p 2 )>>"
    );
}

#[test]
fn what_can_not_be_explained_is_an_error() {
    let data = graph(PEOPLE);
    let error = |query: &str| explain_missing(&data, query, &HashMap::new()).unwrap_err();
    assert!(matches!(error("SELECT"), ExplainError::Syntax(_)));
    assert!(!error("SELECT").to_string().is_empty());
    for query in [
        "SELECT * { SERVICE <http://e/> { ?s ?p ?o } }",
        "SELECT * { ?s ?p ?o OPTIONAL { ?s ?q ?r FILTER EXISTS { SERVICE ?o { ?s ?p ?o } } } }",
        "SELECT (EXISTS { SERVICE ?o { ?s ?p ?o } } AS ?e) { ?s ?p ?o }",
    ] {
        assert_eq!(error(query), ExplainError::Service, "{query}");
    }
    assert_eq!(
        ExplainError::Service.to_string(),
        "a query with SERVICE can't be explained"
    );

    let stopped = sparq_engine::QueryBudget {
        max_rows: Some(2),
        ..Default::default()
    };
    let query = "SELECT * { ?s ?p ?o . ?o ?q ?r . ?r ?t ?s }";
    let error = explain_missing_with(
        &data,
        query,
        &HashMap::new(),
        &stopped,
        &sparq_engine::FunctionRegistry::new(),
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "query budget exceeded (max-rows)");
}

#[test]
fn functions_of_the_caller_are_called() {
    let data = graph(PEOPLE);
    let mut functions = sparq_engine::FunctionRegistry::new();
    functions.register("http://e/double", |arguments: &[Term]| match arguments {
        [Term::Literal(number)] => {
            let number: i64 = number.value().parse().map_err(|_| "not a number")?;
            Ok(Literal::from(2 * number).into())
        }
        _ => Err("one number".to_owned()),
    });
    let reason = explain_missing_with(
        &data,
        "PREFIX : <http://e/> SELECT * { ?p :age ?a BIND(:double(?a) AS ?d) }",
        &answer(&[("p", ":bob"), ("d", "81")]),
        &sparq_engine::QueryBudget::unlimited(),
        &functions,
    );
    assert_eq!(
        short(&reason.unwrap().unwrap().to_string()),
        "?d is :double(?a), for example 80"
    );
}

/// A query may be deeper than the explanation goes. It then names the rest as one part.
/// Only depth counts: a query with many parts side by side is explained in full.
#[test]
fn a_very_wide_query_is_explained_in_full() {
    let data = graph(":a :p :b .");
    let branches: Vec<String> = (0..100).map(|i| format!("{{ ?x :q{i} ?y }}")).collect();
    let query = format!("SELECT * {{ {} }}", branches.join(" UNION "));
    let reason = why(&data, &query, &[]);
    assert_eq!(reason.matches("nothing matches").count(), 100, "{reason}");
}

#[test]
fn a_very_deep_query_is_explained_as_far_as_possible() {
    let data = graph(PEOPLE);
    for (levels, expected) in [
        (
            10,
            "nothing matches :bob :fax ?x; no triple has the predicate :fax",
        ),
        (40, "this part has no such solution: "),
    ] {
        let query = format!(
            "SELECT ?p {{ {}?p :fax ?x{} }}",
            "?p a ?t { ?p a :Robot } UNION { ".repeat(levels),
            " }".repeat(levels)
        );
        let reason = why(&data, &query, &[("p", ":bob")]);
        let last = reason
            .lines()
            .last()
            .unwrap()
            .trim_start_matches([' ', '-']);
        assert!(last.starts_with(expected), "{levels}: {last}");
    }
}

/// Small numbers from a fixed sequence, so that a failure can be repeated.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % sides as u64) as usize
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.roll(from.len())]
    }
}

fn random_triple(dice: &mut Dice) -> String {
    let subject = dice.pick(&["?x", "?x", "?y", "?z", ":a", ":b"]);
    let predicate = dice.pick(&[":p", ":p", ":q", ":r", "?w", ":p+", "(:p|:q)", "^:q"]);
    let object = dice.pick(&["?x", "?y", "?y", "?z", ":a", ":c", "1", "2"]);
    format!("{subject} {predicate} {object} .")
}

fn random_group(dice: &mut Dice, depth: usize) -> String {
    let mut group = random_triple(dice);
    for _ in 0..dice.roll(4) {
        let part = match dice.roll(if depth == 0 { 6 } else { 13 }) {
            0..3 => random_triple(dice),
            3 => format!(
                "FILTER({} {} {})",
                dice.pick(&["?x", "?y"]),
                dice.pick(&["=", "!=", "<"]),
                dice.pick(&["?z", ":a", "1"])
            ),
            4 => format!("VALUES {} {{ :a :b 1 }}", dice.pick(&["?x", "?y"])),
            5 => format!("FILTER(BOUND({}) || ?x = :b)", dice.pick(&["?y", "?z"])),
            6 | 7 => format!("OPTIONAL {{ {} }}", random_group(dice, depth - 1)),
            8 => format!("{{ {} }}", random_group(dice, depth - 1)),
            9 => format!(
                "{{ {} }} UNION {{ {} }}",
                random_group(dice, depth - 1),
                random_group(dice, depth - 1)
            ),
            10 => format!("MINUS {{ {} }}", random_group(dice, depth - 1)),
            11 => format!(
                "FILTER {} {{ {} }}",
                dice.pick(&["EXISTS", "NOT EXISTS"]),
                random_group(dice, depth - 1)
            ),
            _ => format!(
                "{{ SELECT {} {{ {} }} {} }}",
                dice.pick(&["?x", "?x ?y", "DISTINCT ?y"]),
                random_group(dice, depth - 1),
                dice.pick(&["", "ORDER BY ?x ?y LIMIT 1"])
            ),
        };
        group = format!("{group} {part}");
    }
    group
}

/// Asks the engine whether the patterns in a reason have a match or not, as it says.
fn confirm(data: &Graph, reason: &Reason, seen: &mut HashMap<&'static str, usize>) {
    let holds = |patterns: &[&String]| {
        let groups: Vec<String> = patterns.iter().map(|p| format!("{{ {p} }}")).collect();
        let query = format!("ASK {{ {} }}", groups.join(" "));
        sparq_engine::ask(data, &query).unwrap_or_else(|error| panic!("{query}: {error}"))
    };
    let kind = match reason {
        Reason::NoMatch {
            pattern, instead, ..
        } => {
            assert!(!holds(&[pattern]), "{reason}");
            if let Some(instead) = instead {
                assert!(holds(&[instead]), "{reason}");
            }
            "NoMatch"
        }
        Reason::NoneTogether { patterns, lacks } => {
            let all: Vec<&String> = patterns.iter().collect();
            assert!(!holds(&all), "{reason}");
            for (i, pattern) in patterns.iter().enumerate() {
                let mut rest = all.clone();
                rest.remove(i);
                assert!(holds(&rest), "{pattern} is not needed: {reason}");
            }
            if let Some(lacks) = lacks {
                assert!(!holds(&[lacks]), "{reason}");
            }
            "NoneTogether"
        }
        Reason::Every(reasons) | Reason::EveryBranch(reasons) => {
            assert!(reasons.len() > 1, "{reason}");
            for reason in reasons {
                confirm(data, reason, seen);
            }
            "Every"
        }
        Reason::Optional(reason) => {
            confirm(data, reason, seen);
            "Optional"
        }
        Reason::Rejected { conditions, .. } => {
            for because in conditions.iter().filter_map(|c| c.because.as_ref()) {
                confirm(data, because, seen);
            }
            "Rejected"
        }
        Reason::Removed { .. } => "Removed",
        Reason::NotListed { .. } => "NotListed",
        Reason::CutOff { .. } => "CutOff",
        Reason::Unbound { .. } => "Unbound",
        _ => panic!("{reason}"),
    };
    *seen.entry(kind).or_default() += 1;
}

/// An answer has a reason exactly if the query does not return it, and the engine confirms
/// what the reason says about patterns.
#[test]
fn reasons_of_random_queries_are_true() {
    let mut dice = Dice(0x9E37_79B9_7F4A_7C15);
    let mut seen = HashMap::new();
    let mut found = 0;
    for _ in 0..4000 {
        let mut data = String::from(PREFIX);
        for _ in 0..4 + dice.roll(12) {
            let subject = dice.pick(&[":a", ":b", ":c"]);
            let predicate = dice.pick(&[":p", ":q", ":r"]);
            let object = dice.pick(&[":a", ":b", ":c", "1", "2"]);
            let triple = format!("{subject} {predicate} {object}");
            data.push_str(&match dice.roll(8) {
                0 => format!(":g {{ {triple} }}\n"),
                _ => format!("{triple} .\n"),
            });
        }
        let data = Graph::load_dataset(&data, "trig").unwrap();
        let query = format!("{PREFIX}SELECT * {{ {} }}", random_group(&mut dice, 2));

        let rows = sparq_engine::query(&data, &query).unwrap();
        let mut wanted = HashMap::new();
        for variable in &rows.vars {
            if dice.roll(4) == 0 {
                let value = term(dice.pick(&[":a", ":b", ":c", "1", "2"]));
                wanted.insert(variable.clone(), value);
            }
        }
        let there = rows.rows.iter().any(|row| {
            let mut values = rows.vars.iter().zip(row);
            values.all(|(name, value)| wanted.get(name).is_none_or(|w| value.as_ref() == Some(w)))
        });

        let reason = explain_missing(&data, &query, &wanted).unwrap();
        assert_eq!(reason.is_none(), there, "{query} {wanted:?}");
        match reason {
            None => found += 1,
            Some(reason) => confirm(&data, &reason, &mut seen),
        }
    }
    // Every kind of reason was there often enough to mean something.
    assert!(found > 300, "{found}");
    assert_eq!(seen.len(), 9, "{seen:?}");
    assert!(seen.values().all(|&count| count >= 5), "{seen:?}");
}
