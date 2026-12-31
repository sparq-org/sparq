//! Rules together with RDF graphs, compared with the definitions of *RIF RDF and OWL
//! Compatibility* and of RDF Semantics.
#![cfg(feature = "rif-core")]

use sparq_core::dict::Dict;
use sparq_core::Graph;
use sparq_reason::rif::{
    Atom, Builtin, Combination, Condition, Datatype, Document, GraphError, Regime, Rule, Term,
};
use std::collections::BTreeSet;

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const REGIMES: [Regime; 3] = [Regime::Simple, Regime::Rdf, Regime::Rdfs];

/// `ex:a`, `rdf:type` and so on, `?x`, `_:local`, `5`, or a string in quotes.
fn t(text: &str) -> Term {
    let typed = |lex: &str, datatype: String| Term::Lit { lex: lex.into(), datatype };
    match text.split_once(':') {
        Some(("_", name)) => Term::local(name),
        Some(("rdf", name)) => Term::Iri(format!("{RDF}{name}")),
        Some(("rdfs", name)) => Term::Iri(format!("{RDFS}{name}")),
        Some(("xs", name)) => Term::Iri(format!("{XSD}{name}")),
        Some(("ex", name)) => Term::Iri(format!("http://ex/{name}")),
        _ => match text.strip_prefix('?') {
            Some(name) => Term::Var(name.into()),
            None => match text.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                Some(s) => Term::string(s),
                None => typed(text, format!("{XSD}integer")),
            },
        },
    }
}

fn typed(lex: &str, datatype: &str) -> Term {
    let Term::Iri(datatype) = t(datatype) else { panic!("{datatype}") };
    Term::Lit { lex: lex.into(), datatype }
}

fn list(items: &[&str]) -> Term {
    Term::List(items.iter().map(|i| t(i)).collect())
}

fn frame(obj: impl Into<Text>, pred: impl Into<Text>, val: impl Into<Text>) -> Atom {
    Atom::Frame { obj: obj.into().0, pred: pred.into().0, val: val.into().0 }
}

/// A term, also written as text.
struct Text(Term);

impl From<&str> for Text {
    fn from(s: &str) -> Self {
        Text(t(s))
    }
}

impl From<Term> for Text {
    fn from(t: Term) -> Self {
        Text(t)
    }
}

fn member(obj: impl Into<Text>, class: impl Into<Text>) -> Atom {
    Atom::Member { obj: obj.into().0, class: class.into().0 }
}

fn holds(name: &str, args: &[&str]) -> Atom {
    Atom::Relation { name: t(name), args: args.iter().map(|a| t(a)).collect() }
}

fn test(op: Builtin, args: &[&str]) -> Atom {
    Atom::Builtin { op, args: args.iter().map(|a| t(a)).collect() }
}

fn combine(rules: &[Rule], regime: Regime, graph: &str) -> Result<Combination, GraphError> {
    let prefixes = format!("@prefix : <http://ex/> . @prefix rdf: <{RDF}> . @prefix rdfs: <{RDFS}> . @prefix xs: <{XSD}> .");
    let (dict, triples) = Graph::parse_to_triples(&format!("{prefixes}\n{graph}"), "turtle").expect("Turtle");
    let mut both = Combination::from(Document { rules: rules.to_vec() });
    both.add_graph(regime, &dict, &triples)?;
    Ok(both)
}

fn asks(both: &Combination, all: &[Atom]) -> Option<bool> {
    both.entails(&Condition { any: vec![all.to_vec()] }).expect("valid")
}

/// Whether `graph` alone entails the condition.
fn says(regime: Regime, graph: &str, all: &[Atom]) -> Option<bool> {
    asks(&combine(&[], regime, graph).expect("graph"), all)
}

#[test]
fn triples_are_frames() {
    for regime in REGIMES {
        let graph = ":a :p :b . :a a :C . :b :q 1, 2.5, \"s\", \"s\"@en, \"x\"^^:own, true .";
        let yes = |atom: Atom| assert_eq!(says(regime, graph, std::slice::from_ref(&atom)), Some(true), "{regime:?} {atom:?}");
        let no = |atom: Atom| assert_eq!(says(regime, graph, std::slice::from_ref(&atom)), Some(false), "{regime:?} {atom:?}");
        yes(frame("ex:a", "ex:p", "ex:b"));
        yes(member("ex:a", "ex:C"));
        yes(frame("ex:a", "rdf:type", "ex:C"));
        yes(frame("ex:b", "ex:q", "1"));
        // By value, whatever the datatype.
        yes(frame("ex:b", "ex:q", typed("01.0", "xs:decimal")));
        yes(frame("ex:b", "ex:q", typed("2.50", "xs:decimal")));
        yes(frame("ex:b", "ex:q", "\"s\""));
        yes(frame("ex:b", "ex:q", typed("s@", "rdf:PlainLiteral")));
        yes(frame("ex:b", "ex:q", typed("s@en", "rdf:PlainLiteral")));
        yes(frame("ex:b", "ex:q", typed("x", "ex:own")));
        yes(frame("ex:b", "ex:q", typed("1", "xs:boolean")));
        yes(frame("?x", "?p", "?y"));
        no(frame("ex:b", "ex:p", "ex:a"));
        no(frame("ex:b", "ex:q", "3"));
        no(frame("ex:b", "ex:q", typed("s@de", "rdf:PlainLiteral")));
        no(holds("ex:p", &["ex:a", "ex:b"]));
        no(member("ex:b", "ex:C"));
    }
}

/// A blank node is something, but not a thing that a question can name.
#[test]
fn blank_nodes_have_no_name() {
    let rules = [
        Rule::fact(holds("ex:r", &["_:b"])),
        Rule::implies(vec![holds("ex:q", &["?x"])], vec![frame("?x", "ex:p", "?y"), frame("?z", "ex:p", "?x")]),
    ];
    let mut both = combine(&rules, Regime::Simple, "_:b :p _:c . :a :p _:b .").unwrap();
    // The names in another graph mean other nodes.
    let (dict, triples) = Graph::parse_to_triples("_:b <http://ex/of> <http://ex/2> .", "turtle").unwrap();
    both.add_graph(Regime::Simple, &dict, &triples).unwrap();
    assert_eq!(asks(&both, &[frame("ex:a", "ex:p", "?x"), frame("?x", "ex:p", "?y")]), Some(true));
    assert_eq!(asks(&both, &[holds("ex:q", &["?x"])]), Some(true));
    for no in [
        vec![frame("ex:a", "ex:p", "_:b")],
        vec![frame("ex:a", "ex:p", "ex:a")],
        vec![holds("ex:r", &["?x"]), frame("?x", "ex:p", "?y")],
        vec![frame("?x", "ex:p", "?y"), frame("?x", "ex:of", "?z")],
        // It could be a string.
        vec![frame("ex:a", "ex:p", "?x"), test(Builtin::IsLiteral(Datatype::String), &["?x"])],
        vec![frame("ex:a", "ex:p", "?x"), test(Builtin::IsLiteralNot(Datatype::String), &["?x"])],
    ] {
        assert_eq!(asks(&both, &no), Some(false), "{no:?}");
    }
    assert_eq!((both.regime(), both.rules().rules.len()), (Some(Regime::Simple), 2));
}

#[test]
fn lists_are_lists() {
    let graph = ":a :p (1 (:b) \"s\") . :a :none () . _:l a :Named; rdf:first 7; rdf:rest rdf:nil .";
    for regime in REGIMES {
        let nested = Term::List(vec![t("1"), list(&["ex:b"]), t("\"s\"")]);
        for (all, want) in [
            (vec![frame("ex:a", "ex:p", nested.clone())], Some(true)),
            (vec![frame("ex:a", "ex:p", Term::List(vec![t("?x"), t("?y"), t("?z")])), frame("?y", "rdf:first", "ex:b")], Some(true)),
            (vec![frame("ex:a", "ex:p", list(&["?x", "?y"]))], Some(false)),
            (vec![frame("ex:a", "ex:none", list(&[]))], Some(true)),
            (vec![frame("ex:a", "ex:none", "rdf:nil")], Some(true)),
            (vec![member(list(&["7"]), "ex:Named")], Some(true)),
            (vec![frame("ex:a", "ex:p", "?l"), frame("?l", "rdf:first", "1")], Some(true)),
            (vec![frame("ex:a", "ex:p", "?l"), frame("?l", "rdf:first", "2")], Some(false)),
            (vec![frame("ex:a", "ex:p", "?l"), frame("?l", "rdf:rest", "?r"), frame("?r", "rdf:first", "?i"), frame("?i", "rdf:first", "ex:b")], Some(true)),
            (vec![frame("ex:a", "ex:p", "?l"), frame("?l", "?p", "1")], Some(true)),
            (vec![frame("ex:a", "ex:p", "?l"), frame("?l", "?p", "2")], Some(false)),
            (vec![frame("ex:a", "ex:p", "?l"), test(Builtin::ListContains, &["?l", "\"s\""])], Some(true)),
            // There is a list of anything, whether the graph has it or not.
            (vec![frame("?l", "rdf:first", "2")], None),
            (vec![frame("?l", "?p", "2")], None),
            (vec![frame(list(&["2", "3"]), "rdf:first", "2")], Some(true)),
            (vec![frame(list(&["2", "3"]), "rdf:first", "3")], Some(false)),
        ] {
            assert_eq!(says(regime, graph, &all), want, "{regime:?} {all:?}");
        }
    }
    // Every way to write a list that is not one, and lists that have names.
    for kept in ["_:a rdf:first 1 .", "_:a rdf:first 1; rdf:rest _:a .", "_:a rdf:first 1; rdf:rest _:b . _:b rdf:rest () ."] {
        assert_eq!(says(Regime::Simple, kept, &[frame("?x", "rdf:first", "1")]), Some(true), "{kept}");
        let found = [frame("?x", "rdf:first", "1"), test(Builtin::IsList, &["?x"])];
        assert_ne!(says(Regime::Simple, kept, &found), Some(true), "{kept}");
    }
    for refused in [
        ":a rdf:first 1; rdf:rest () .",
        "_:a rdf:first 1, 2; rdf:rest () .",
        "_:a rdf:first 1; rdf:rest (), (1) .",
        "_:a rdf:first 1; rdf:rest (), _:b .",
        "rdf:nil rdf:rest () .",
        "rdf:nil rdf:first 1; rdf:rest () .",
    ] {
        assert!(matches!(combine(&[], Regime::Simple, refused), Err(GraphError::EqualLists { .. })), "{refused}");
    }
}

#[test]
fn literals_that_rif_reserves_are_refused() {
    for datatype in ["http://www.w3.org/2007/rif#iri", "http://www.w3.org/2007/rif#local", &format!("{RDF}PlainLiteral")] {
        let refused = combine(&[], Regime::Simple, &format!(":a :p \"x\"^^<{datatype}> ."));
        let Err(GraphError::ReservedDatatype { literal }) = refused else { panic!("{refused:?}") };
        assert!(literal.contains(datatype), "{literal}");
    }
    let triple = combine(&[], Regime::Simple, ":a :p <<( :s :p :o )>> .");
    let Err(error @ GraphError::Rdf12 { .. }) = triple else { panic!("{triple:?}") };
    assert!(error.to_string().contains("http://ex/s"), "{error}");
    assert!(matches!(combine(&[], Regime::Simple, ":a :p \"x\"@en--ltr ."), Err(GraphError::Rdf12 { .. })));
    // A refused graph changes nothing.
    let mut both = Combination::from(Document::new());
    let (dict, triples) = Graph::parse_to_triples(&format!("<http://a> <http://p> _:b, \"x\"^^<{RDF}PlainLiteral> ."), "turtle").unwrap();
    assert!(both.add_graph(Regime::Rdfs, &dict, &triples).is_err());
    assert_eq!(both, Combination::from(Document::new()));
}

/// A literal that is no value of its datatype is some thing without a known value.
#[test]
fn ill_typed_literals() {
    let graph = ":a :p \"x\"^^xs:integer . :b :p \"x\"^^xs:integer . :c :p \"y\"^^xs:integer .";
    let shared = [frame("ex:a", "ex:p", "?x"), frame("ex:b", "ex:p", "?x")];
    let other = [frame("ex:a", "ex:p", "?x"), frame("ex:c", "ex:p", "?x")];
    for regime in REGIMES {
        assert_eq!(says(regime, graph, &shared), Some(true));
        let no = if regime == Regime::Simple { Some(false) } else { None };
        assert_eq!(says(regime, graph, &other), no);
        assert_eq!(says(regime, graph, &[frame("ex:a", "ex:p", "?x"), test(Builtin::IsLiteral(Datatype::Integer), &["?x"])]), no);
    }
}

#[test]
fn each_semantics_adds_to_the_one_before() {
    let graph = ":a :p 1 . :C rdfs:subClassOf :D . :p rdfs:domain :C; rdfs:range :N; rdfs:subPropertyOf :q .";
    for (atom, from) in [
        (frame("ex:a", "ex:p", "1"), Regime::Simple),
        (member("ex:p", "rdf:Property"), Regime::Rdf),
        (member("rdf:type", "rdf:Property"), Regime::Rdf),
        (member("rdf:_12", "rdf:Property"), Regime::Rdf),
        (member("rdf:nil", "rdf:List"), Regime::Rdf),
        (member(typed("<b></b>", "rdf:XMLLiteral"), "rdf:XMLLiteral"), Regime::Rdf),
        (member("ex:a", "ex:C"), Regime::Rdfs),
        (member("ex:a", "ex:D"), Regime::Rdfs),
        (member("1", "ex:N"), Regime::Rdfs),
        (frame("ex:a", "ex:q", "1"), Regime::Rdfs),
        (member("ex:C", "rdfs:Class"), Regime::Rdfs),
        (frame("ex:N", "rdfs:subClassOf", "rdfs:Resource"), Regime::Rdfs),
        (member("1", "rdfs:Literal"), Regime::Rdfs),
        (member("77", "rdfs:Resource"), Regime::Rdfs),
        (member("77", "rdfs:Literal"), Regime::Rdfs),
        (frame("rdf:_12", "rdfs:subPropertyOf", "rdfs:member"), Regime::Rdfs),
        (member(list(&["ex:new"]), "rdf:List"), Regime::Rdfs),
        (frame("rdf:XMLLiteral", "rdfs:subClassOf", "rdfs:Literal"), Regime::Rdfs),
    ] {
        for regime in REGIMES {
            assert_eq!(says(regime, graph, std::slice::from_ref(&atom)), Some(regime >= from), "{regime:?} {atom:?}");
        }
    }
    // The strongest semantics is that of all graphs.
    let mut both = combine(&[], Regime::Rdfs, ":C rdfs:subClassOf :D .").unwrap();
    let (dict, triples) = Graph::parse_to_triples("<http://ex/a> a <http://ex/C> .", "turtle").unwrap();
    both.add_graph(Regime::Simple, &dict, &triples).unwrap();
    assert_eq!((both.regime(), asks(&both, &[member("ex:a", "ex:D")])), (Some(Regime::Rdfs), Some(true)));
}

/// What rules conclude is subject to the semantics, and the other way round.
#[test]
fn rules_and_graphs_work_together() {
    let rules = [
        Rule::implies(vec![frame("?x", "ex:knows", "?y")], vec![holds("ex:met", &["?x", "?y"])]),
        Rule::implies(vec![holds("ex:guest", &["?x"])], vec![member("?x", "ex:Person")]),
        Rule::fact(holds("ex:met", &["ex:ann", "ex:bob"])),
        Rule::fact(holds("ex:aged", &["ex:ann", "41"])),
    ];
    let both = combine(&rules, Regime::Rdfs, ":knows rdfs:range :Person; rdfs:domain :Known .").unwrap();
    assert_eq!(asks(&both, &[holds("ex:guest", &["ex:bob"])]), Some(true));
    assert_eq!(asks(&both, &[holds("ex:guest", &["ex:ann"])]), Some(false));
    // The arguments of atoms are resources too, and literals.
    assert_eq!(asks(&both, &[holds("ex:aged", &["?x", "?n"]), member("?n", "rdfs:Literal")]), Some(true));
    assert_eq!(asks(&both, &[holds("ex:aged", &["?n", "?x"]), member("?n", "rdfs:Literal")]), Some(false));
    // The triple of an atom is no triple of the graph.
    assert_eq!(asks(&both, &[frame("?x", "?p", "41")]), None);
    assert_eq!(asks(&both, &[holds("ex:aged", &["?x", "?n"]), frame("?x", "?p", "?n")]), Some(false));
    let closure = both.closure(&mut Dict::new()).unwrap();
    assert!(!closure.is_empty());
}

/// What the lists and functions of a question or a rule bring in, without the graph.
#[test]
fn things_that_only_rules_name() {
    let graph = ":a :p (:b), ((:b)) .";
    let make = |items: &[&str], list: &str| {
        let op = Builtin::MakeList;
        Atom::Equal { left: t(list), right: Term::External { op, args: items.iter().map(|i| t(i)).collect() } }
    };
    let list_of_two = Rule::implies(vec![holds("ex:made", &["?l"])], vec![make(&["ex:c", "ex:d"], "?l")]);
    let three = Atom::Equal {
        left: t("?n"),
        right: Term::External { op: Builtin::NumericAdd, args: vec![t("1"), t("2")] },
    };
    let sum = Rule::implies(vec![holds("ex:sum", &["?n"])], vec![three]);
    let nil = Atom::Equal { left: t("rdf:nil"), right: list(&[]) };
    let call = Rule::implies(vec![frame("ex:x", "ex:r", "?l")], vec![test(Builtin::MakeList, &["ex:c", "?l"])]);
    let relation = |of: Term| Atom::Relation { name: t("ex:q"), args: vec![of] };
    let asked = Rule::implies(vec![holds("ex:z", &["ex:z"])], vec![relation(list(&["ex:c"]))]);
    // The predicates of a list that nothing else in the question names, and other frames.
    let cells = |other: usize, any: usize| {
        let named = |n| (0..n).map(|i| format!("?v{i}"));
        let mut all = vec![frame("?l", "rdf:first", "ex:b")];
        all.extend(named(other).map(|v| frame("ex:a", "ex:p", v.as_str())));
        all.extend(named(any).map(|v| frame("?l", v.as_str(), format!("{v}x").as_str())));
        all
    };
    let two = |last: &str| {
        let [first, rest] = ["rdf:first", "rdf:rest"];
        vec![frame("?l", first, "ex:c"), frame("?l", rest, "?m"), frame("?m", first, "ex:d"), frame("?m", rest, last)]
    };
    for (rules, regime, all, want) in [
        (vec![], Regime::Simple, vec![frame(list(&["ex:c"]), "rdf:first", "ex:c")], Some(true)),
        (vec![list_of_two.clone()], Regime::Simple, vec![holds("ex:made", &["?l"]), frame("?l", "rdf:first", "ex:c")], Some(true)),
        (vec![list_of_two], Regime::Simple, two("rdf:nil"), Some(true)),
        (vec![call], Regime::Simple, vec![frame("ex:x", "ex:r", "?l"), frame("?l", "?q", "ex:c")], Some(true)),
        (vec![asked], Regime::Simple, vec![frame("?l", "rdf:first", "ex:c")], Some(true)),
        (vec![], Regime::Simple, cells(6, 0), Some(true)),
        (vec![], Regime::Simple, cells(0, 3), Some(true)),
        // With more such conditions the evaluation doesn't look for the lists.
        (vec![], Regime::Simple, cells(0, 4), None),
        (vec![sum], Regime::Rdfs, vec![holds("ex:sum", &["?n"]), member("?n", "rdfs:Literal")], Some(true)),
        (vec![Rule::fact(holds("ex:q", &["ex:c"]))], Regime::Rdfs, vec![holds("ex:q", &["?x"]), member("?x", "rdfs:Resource")], Some(true)),
        (vec![], Regime::Simple, vec![nil], Some(true)),
        // Three frames that can be about cells of lists, and more frames that can't.
        (vec![], Regime::Simple, vec![frame("ex:a", "?p", "?l"), frame("?l", "?q", "ex:b"), frame("?l", "?r", list(&[]))], Some(true)),
        (
            vec![],
            Regime::Simple,
            vec![
                frame("ex:a", "ex:p", "?l"),
                frame("ex:a", "ex:p", "?m"),
                frame("ex:a", "ex:p", "?n"),
                frame("ex:a", "ex:p", "?o"),
                frame("?l", "rdf:first", "ex:b"),
            ],
            Some(true),
        ),
    ] {
        let both = combine(&rules, regime, graph).unwrap();
        assert_eq!(asks(&both, &all), want, "{regime:?} {all:?}");
    }
    // An empty list is a list even where nothing else is about lists.
    assert_eq!(says(Regime::Rdf, ":a :p () .", &[frame("ex:a", "ex:p", "?l"), member("?l", "?c")]), Some(true));
    assert_eq!(says(Regime::Rdf, ":a :p () .", &[frame("ex:a", "ex:p", "?l"), test(Builtin::IsList, &["?l"])]), Some(true));
}

/// The predicates of N3 built-ins are data in graphs and rules.
#[test]
fn n3_built_ins_are_names_like_others() {
    let graph = "@prefix math: <http://www.w3.org/2000/10/swap/math#> .
        :a :n 2, 1; math:sum :s; math:difference :d; :p (:b) .
        math:sum rdfs:range math:Number . rdf:first rdfs:range math:difference .";
    let math = |name: &str| Term::Iri(format!("http://www.w3.org/2000/10/swap/math#{name}"));
    let greater = |a: &str, b: &str| frame(a, math("greaterThan"), b);
    let both = combine(&[Rule::fact(greater("1", "2"))], Regime::Rdfs, graph).unwrap();
    let date = test(Builtin::IsLiteral(Datatype::Date), &["?x"]);
    for (all, want) in [
        (vec![greater("1", "2")], Some(true)),
        (vec![greater("2", "1")], Some(false)),
        (vec![frame("ex:a", "ex:n", "?x"), frame("ex:a", "ex:n", "?y"), greater("?x", "?y")], Some(true)),
        (vec![greater("?x", "1")], Some(false)),
        (vec![frame("?x", math("sum"), "?y"), member("?y", math("Number"))], Some(true)),
        (vec![frame("?x", "?p", "2"), greater("?x", "?y"), frame("?p", "rdf:type", "rdf:Property")], Some(true)),
        (vec![frame("?x", math("difference"), "?y"), date.clone()], Some(false)),
        // Every first item of a list is in this class, also that of a list without a name.
        (vec![member("?x", math("difference")), date], None),
    ] {
        assert_eq!(asks(&both, &all), want, "{all:?}");
    }
}

/// A question has the answer no only if the things that nothing names can't matter.
#[test]
fn things_without_a_name_can_matter() {
    let graph = ":a :p ((:b)) . :c :d \"x\"^^:own .";
    // No constant is a date.
    let date = |of: &str| test(Builtin::IsLiteral(Datatype::Date), &[of]);
    let iri = |of: &str| test(Builtin::IriString, &[of, &format!("\"{RDF}_77\"")]);
    let [no, unknown] = [Some(false), None];
    for (all, want) in [
        // In RDF everything of a class can be a thing without a name.
        (vec![member("?x", "?c"), date("?x")], [no, unknown, unknown]),
        (vec![frame("?x", "rdf:type", "rdfs:Resource"), date("?x")], [no, no, unknown]),
        (vec![frame("?x", "rdf:type", "rdf:List"), date("?x")], [no, no, unknown]),
        (vec![member("?x", "ex:C"), date("?x")], [no, no, no]),
        (vec![frame("?l", "rdf:rest", "?m"), date("?m")], [unknown, unknown, unknown]),
        // The first condition names the list, the second one its item.
        (vec![frame("ex:a", "ex:p", "?l"), frame("?l", "rdf:first", "?m"), frame("?m", "rdf:first", "ex:z")], [no, no, no]),
        // Each `rdf:_n` is a property, and in RDFS it has a domain and more.
        (vec![member("?x", "rdf:Property"), iri("?x")], [no, unknown, unknown]),
        (vec![frame("?x", "rdfs:domain", "?y"), iri("?x")], [no, no, unknown]),
        (vec![frame("?x", "rdfs:range", "ex:z"), iri("?x")], [no, no, unknown]),
        (vec![frame("?x", "rdfs:domain", "ex:z")], [no, no, no]),
        (vec![frame("?x", "rdfs:label", "?y"), iri("?x")], [no, no, no]),
        (vec![frame("?x", "ex:p", "?y"), iri("?x")], [no, no, no]),
        // A literal of a datatype that sparq doesn't know may be a literal value or not.
        (vec![member(typed("x", "ex:own"), "rdfs:Literal")], [no, no, no]),
        // One that is no value of its datatype is none.
        (vec![member(typed("x", "xs:integer"), "rdfs:Literal")], [no, no, no]),
    ] {
        for (regime, want) in REGIMES.into_iter().zip(want) {
            assert_eq!(says(regime, graph, &all), want, "{regime:?} {all:?}");
        }
    }
}

/// The closure of a graph under the simple semantics is the graph.
#[test]
fn the_closure_has_the_triples() {
    let both = combine(&[], Regime::Simple, ":a :p :b . :b :q :a .").unwrap();
    let mut dict = Dict::new();
    let closure: BTreeSet<_> = (both.closure(&mut dict).unwrap().iter())
        .map(|t| t.map(|id| dict.term(id).to_string()))
        .collect();
    let want = [["a", "p", "b"], ["b", "q", "a"]].map(|t| t.map(|n| format!("<http://ex/{n}>")));
    assert_eq!(closure, BTreeSet::from(want));
}

// ---- Random graphs, rules and questions ----

struct Random(u64);

impl Random {
    fn next(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % n
    }

    fn of(&mut self, all: &[&str]) -> Term {
        t(all[self.next(all.len())])
    }
}

const THINGS: [&str; 6] = ["ex:a", "ex:b", "1", "\"s\"", "ex:p", "ex:C"];
const PROPERTIES: [&str; 8] =
    ["ex:p", "ex:q", "rdf:type", "rdfs:subClassOf", "rdfs:subPropertyOf", "rdfs:domain", "rdfs:range", "rdf:_2"];
const CLASSES: [&str; 6] = ["ex:C", "ex:D", "rdfs:Resource", "rdfs:Literal", "rdf:Property", "rdf:List"];

fn random_thing(r: &mut Random) -> Term {
    if r.next(5) == 0 {
        [list(&["1", "ex:b"]), list(&["ex:b"]), list(&["ex:p"])][r.next(3)].clone()
    } else {
        r.of(&THINGS)
    }
}

fn random_triple(r: &mut Random) -> [Term; 3] {
    let property = r.of(&PROPERTIES);
    let names = |r: &mut Random| r.of(&["ex:p", "ex:q", "ex:p", "ex:q", "rdf:type", "rdfs:member"]);
    match property {
        Term::Iri(ref i) if i.ends_with("subPropertyOf") => [names(r), property, names(r)],
        Term::Iri(ref i) if i.ends_with("domain") || i.ends_with("range") => {
            [names(r), property, r.of(&CLASSES)]
        }
        Term::Iri(ref i) if i.ends_with("subClassOf") => [r.of(&CLASSES), property, r.of(&CLASSES)],
        Term::Iri(ref i) if i.ends_with("type") => [random_thing(r), property, r.of(&CLASSES)],
        _ => [random_thing(r), property, random_thing(r)],
    }
}

/// Add triples to `both`, also those that Turtle cannot say because of a literal subject.
fn with_triples(rules: Vec<Rule>, regime: Regime, triples: &[[Term; 3]]) -> Combination {
    let facts = triples.iter().map(|[s, p, o]| Rule::fact(frame(s.clone(), p.clone(), o.clone())));
    let mut both = Combination::from(Document { rules: rules.into_iter().chain(facts).collect() });
    both.add_graph(regime, &Dict::new(), &[]).unwrap();
    both
}

/// The triples between `names` that RDFS concludes, by the conditions on an RDFS
/// interpretation in which every name means itself.
fn rdfs_model(names: &[Term], triples: &[[Term; 3]]) -> BTreeSet<[Term; 3]> {
    let [class, resource, literal] = ["rdfs:Class", "rdfs:Resource", "rdfs:Literal"].map(t);
    let [property, datatype, numbered] = ["rdf:Property", "rdfs:Datatype", "rdfs:ContainerMembershipProperty"].map(t);
    let [a, sub_class, sub_property] = ["rdf:type", "rdfs:subClassOf", "rdfs:subPropertyOf"].map(t);
    let [domain, range, member, rdf_list] = ["rdfs:domain", "rdfs:range", "rdfs:member", "rdf:List"].map(t);
    let mut all: BTreeSet<[Term; 3]> = triples.iter().cloned().collect();
    let mut add = |s: &Term, p: &Term, o: &Term| {
        all.insert([s.clone(), p.clone(), o.clone()]);
    };
    for text in [
        "rdf:type rdfs:Resource rdfs:Class",
        "rdfs:domain rdf:Property rdfs:Class",
        "rdfs:range rdf:Property rdfs:Class",
        "rdfs:subPropertyOf rdf:Property rdf:Property",
        "rdfs:subClassOf rdfs:Class rdfs:Class",
        "rdf:subject rdf:Statement rdfs:Resource",
        "rdf:predicate rdf:Statement rdfs:Resource",
        "rdf:object rdf:Statement rdfs:Resource",
        "rdfs:member rdfs:Resource rdfs:Resource",
        "rdf:first rdf:List rdfs:Resource",
        "rdf:rest rdf:List rdf:List",
        "rdfs:seeAlso rdfs:Resource rdfs:Resource",
        "rdfs:isDefinedBy rdfs:Resource rdfs:Resource",
        "rdfs:comment rdfs:Resource rdfs:Literal",
        "rdfs:label rdfs:Resource rdfs:Literal",
        "rdf:value rdfs:Resource rdfs:Resource",
        "rdf:_1 rdfs:Resource rdfs:Resource",
        "rdf:_2 rdfs:Resource rdfs:Resource",
    ] {
        let [p, d, r] = text.split(' ').map(t).collect::<Vec<_>>().try_into().unwrap();
        add(&p, &domain, &d);
        add(&p, &range, &r);
    }
    for name in ["type", "subject", "predicate", "object", "first", "rest", "value", "_1", "_2"] {
        add(&t(&format!("rdf:{name}")), &a, &property);
    }
    for name in ["rdf:Alt", "rdf:Bag", "rdf:Seq"] {
        add(&t(name), &sub_class, &t("rdfs:Container"));
    }
    add(&numbered, &sub_class, &property);
    add(&t("rdfs:isDefinedBy"), &sub_property, &t("rdfs:seeAlso"));
    add(&t("rdf:XMLLiteral"), &a, &datatype);
    add(&t("rdf:XMLLiteral"), &sub_class, &literal);
    add(&datatype, &sub_class, &class);
    add(&t("rdf:_1"), &a, &numbered);
    add(&t("rdf:_2"), &a, &numbered);
    add(&list(&[]), &a, &rdf_list);
    for name in names {
        add(name, &a, &resource);
        if matches!(name, Term::Lit { .. }) {
            add(name, &a, &literal);
        }
        if let Term::List(items) = name {
            if let Some((first, rest)) = items.split_first() {
                add(name, &t("rdf:first"), first);
                add(name, &t("rdf:rest"), &Term::List(rest.to_vec()));
            }
        }
    }
    loop {
        let before = all.len();
        let known = all.clone();
        let extension = |p: &Term| known.iter().filter(|t| t[1] == *p).map(|t| (&t[0], &t[2])).collect::<Vec<_>>();
        let members = |c: &Term| known.iter().filter(|t| t[1] == a && t[2] == *c).map(|t| &t[0]).collect::<Vec<_>>();
        let mut add = |s: &Term, p: &Term, o: &Term| {
        all.insert([s.clone(), p.clone(), o.clone()]);
    };
        for [_, p, _] in &known {
            add(p, &a, &property);
        }
        for (p, c) in extension(&domain) {
            extension(p).iter().for_each(|(s, _)| add(s, &a, c));
        }
        for (p, c) in extension(&range) {
            extension(p).iter().for_each(|(_, o)| add(o, &a, c));
        }
        for (p, q) in extension(&sub_property) {
            extension(p).iter().for_each(|(s, o)| add(s, q, o));
            extension(&sub_property).iter().filter(|(r, _)| *r == q).for_each(|(_, o)| add(p, &sub_property, o));
        }
        for (c, d) in extension(&sub_class) {
            members(c).iter().for_each(|x| add(x, &a, d));
            extension(&sub_class).iter().filter(|(e, _)| *e == d).for_each(|(_, f)| add(c, &sub_class, f));
        }
        members(&property).iter().for_each(|p| add(p, &sub_property, p));
        members(&numbered).iter().for_each(|p| add(p, &sub_property, &member));
        members(&datatype).iter().for_each(|d| add(d, &sub_class, &literal));
        for c in members(&class) {
            add(c, &sub_class, c);
            add(c, &sub_class, &resource);
        }
        if all.len() == before {
            return all;
        }
    }
}

/// The names in triples, and the items and the ends of the lists.
fn names_in(triples: &[[Term; 3]]) -> Vec<Term> {
    fn add(t: &Term, out: &mut BTreeSet<Term>) {
        if let Term::List(items) = t {
            for i in 0..items.len() {
                add(&items[i], out);
                out.insert(Term::List(items[i + 1..].to_vec()));
            }
        }
        out.insert(t.clone());
    }
    let mut out = BTreeSet::new();
    triples.iter().flatten().for_each(|t| add(t, &mut out));
    out.into_iter().collect()
}

#[test]
fn random_graphs_have_the_closure_of_rdfs() {
    let mut r = Random(0x5df5_2004_0210_0001);
    let mut found = [0, 0];
    let rounds = rounds();
    for round in 0..rounds {
        let triples: Vec<_> = (0..2 + r.next(6)).map(|_| random_triple(&mut r)).collect();
        let both = with_triples(Vec::new(), Regime::Rdfs, &triples);
        let mut asked: Vec<[Term; 3]> = (0..12).map(|_| random_triple(&mut r)).collect();
        asked.extend((0..4).map(|_| [r.of(&PROPERTIES), r.of(&PROPERTIES), r.of(&CLASSES)]));
        let mut names = names_in(&triples);
        names.extend(names_in(&asked));
        let model = rdfs_model(&names, &triples);
        for [s, p, o] in asked {
            let want = model.contains(&[s.clone(), p.clone(), o.clone()]);
            let answer = asks(&both, &[frame(s.clone(), p.clone(), o.clone())]);
            let unknown = answer.is_none() && !want;
            assert!(unknown || answer == Some(want), "round {round}: {answer:?} for {s:?} {p:?} {o:?} of {triples:?}");
            found[usize::from(want)] += usize::from(!unknown);
        }
    }
    assert!(found.iter().all(|&n| n > rounds / 2), "{found:?}");
}

/// Set `RIF_RDF_ROUNDS` for more.
fn rounds() -> usize {
    std::env::var("RIF_RDF_ROUNDS").map_or(10, |n| n.parse().unwrap())
}

fn random_condition(r: &mut Random) -> Atom {
    let some = |r: &mut Random| if r.next(4) > 0 { r.of(&["?x", "?y", "?z"]) } else { random_thing(r) };
    match r.next(12) {
        0 => Atom::Relation { name: t("ex:r"), args: vec![some(r)] },
        1 => Atom::Relation { name: t("ex:r"), args: vec![some(r), some(r)] },
        2 => Atom::Equal { left: some(r), right: some(r) },
        3 => Atom::Equal { left: r.of(&["?x", "?y"]), right: Term::List(vec![some(r)]) },
        4 => {
            let op = [
                Builtin::IsLiteral(Datatype::Integer),
                Builtin::IsLiteralNot(Datatype::Integer),
                Builtin::IsList,
                Builtin::IriString,
                Builtin::ListContains,
            ][r.next(5)];
            let n = if op.takes(1) { 1 } else { 2 };
            Atom::Builtin { op, args: (0..n).map(|_| some(r)).collect() }
        }
        5 | 6 => member(some(r), if r.next(4) == 0 { some(r) } else { r.of(&CLASSES) }),
        7 | 8 => frame(some(r), r.of(&["rdf:first", "rdf:rest", "?p", "?x"]), some(r)),
        9 => frame(some(r), r.of(&["rdfs:domain", "rdfs:range", "rdfs:subPropertyOf"]), some(r)),
        _ => frame(some(r), r.of(&["ex:p", "ex:q"]), some(r)),
    }
}

/// What is true does not depend on which terms a document happens to name. So an answer
/// that stays "no" must do so when the document names more: an atom about them says nothing
/// that a question asks for.
#[test]
fn a_no_does_not_depend_on_the_names() {
    let mut r = Random(0x0dd5_eed5_00fa);
    let mut answers = std::collections::BTreeMap::new();
    let more: Vec<Term> = [t("77"), t("\"z\""), t("rdf:_7"), t("ex:new"), typed("<b></b>", "rdf:XMLLiteral")]
        .into_iter()
        .chain([&["ex:a"][..], &["1"], &["77"], &["rdf:_7"], &["ex:a", "1"], &["ex:new", "ex:b"]].map(list))
        .chain([Term::List(vec![list(&["ex:a"])]), Term::List(vec![list(&["1", "ex:b"]), t("ex:b")])])
        .collect();
    let rounds = rounds() * 20;
    for round in 0..rounds {
        let regime = REGIMES[r.next(3)];
        let triples: Vec<_> = (0..1 + r.next(5)).map(|_| random_triple(&mut r)).collect();
        let mut rules = Vec::new();
        for _ in 0..r.next(3) {
            let body = (0..1 + r.next(3)).map(|_| random_condition(&mut r)).collect();
            let head = match r.next(4) {
                0 => holds("ex:r", &["?x"]),
                1 => holds("ex:r", &["?x", "?y"]),
                2 => member("?x", r.of(&["ex:C", "?y"])),
                _ => frame("?x", r.of(&["ex:p", "ex:q", "?y"]), r.of(&["?y", "ex:a"])),
            };
            rules.push(Rule::implies(vec![head], body));
        }
        let asked = Condition { any: vec![(0..1 + r.next(3)).map(|_| random_condition(&mut r)).collect()] };
        let both = with_triples(rules.clone(), regime, &triples);
        let Ok(answer) = both.entails(&asked) else { continue };
        *answers.entry(answer).or_insert(0) += 1;
        rules.extend(more.iter().map(|t| Rule::fact(Atom::Relation { name: Term::local("more"), args: vec![t.clone()] })));
        let wider = with_triples(rules.clone(), regime, &triples).entails(&asked).expect("valid without them");
        let fits = match answer {
            Some(answer) => wider == Some(answer),
            None => true,
        };
        assert!(fits, "round {round}: {answer:?}, then {wider:?} for {asked:?} in {regime:?} of {triples:?} {rules:?}");
    }
    println!("{answers:?}");
}
