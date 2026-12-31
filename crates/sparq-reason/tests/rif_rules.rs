//! The rules of RIF-Core: conditions in any order, functions inside terms, atoms with any
//! number of arguments, local constants, and questions about a document.
#![cfg(feature = "rif-core")]

use sparq_core::dict::{Dict, Id};
use sparq_reason::reason_n3;
use sparq_reason::rif::{relation_iri, Atom, Builtin, Condition, Document, RifError, Rule, Term};
use std::collections::{BTreeMap, BTreeSet};

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

fn iri(name: &str) -> Term {
    Term::Iri(format!("http://ex/{name}"))
}

fn var(name: &str) -> Term {
    Term::Var(name.into())
}

fn frame(obj: Term, pred: &str, val: Term) -> Atom {
    Atom::Frame { obj, pred: iri(pred), val }
}

fn relation(name: &str, args: &[Term]) -> Atom {
    Atom::Relation { name: iri(name), args: args.to_vec() }
}

fn call(op: Builtin, args: &[Term]) -> Term {
    Term::External { op, args: args.to_vec() }
}

fn holds(op: Builtin, args: &[Term]) -> Atom {
    Atom::Builtin { op, args: args.to_vec() }
}

fn equal(left: Term, right: Term) -> Atom {
    Atom::Equal { left, right }
}

fn document(rules: Vec<Rule>) -> Document {
    Document { rules }
}

/// A term of a closure. Lists are read back from their cells.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Value {
    Iri(String),
    Int(i64),
    Other(String),
    List(Vec<Value>),
}

type Triples = BTreeSet<[Value; 3]>;

fn read(dict: &Dict, closure: &[[Id; 3]]) -> Triples {
    let at = |s: Id, name: &str| {
        let p = dict.lookup(&oxrdf::NamedNode::new_unchecked(format!("{RDF}{name}")).into());
        closure.iter().find(|t| t[0] == s && t[1] == p).map(|t| t[2])
    };
    fn value(dict: &Dict, id: Id, at: &dyn Fn(Id, &str) -> Option<Id>) -> Value {
        match dict.term(id) {
            oxrdf::Term::NamedNode(n) if n.as_str() == format!("{RDF}nil") => Value::List(Vec::new()),
            oxrdf::Term::NamedNode(n) => Value::Iri(n.into_string()),
            oxrdf::Term::Literal(l) => l.value().parse().map_or_else(|_| Value::Other(l.to_string()), Value::Int),
            other => match (at(id, "first"), at(id, "rest")) {
                (Some(first), Some(rest)) => {
                    let mut items = vec![value(dict, first, at)];
                    if let Value::List(mut more) = value(dict, rest, at) {
                        items.append(&mut more);
                    }
                    Value::List(items)
                }
                _ => Value::Other(other.to_string()),
            },
        }
    }
    let cells: Vec<Id> = ["first", "rest"]
        .iter()
        .map(|n| dict.lookup(&oxrdf::NamedNode::new_unchecked(format!("{RDF}{n}")).into()))
        .collect();
    closure
        .iter()
        .filter(|t| !cells.contains(&t[1]))
        .map(|t| t.map(|id| value(dict, id, &at)))
        .collect()
}

/// The closure, which has to be that of the N3 source too.
fn closure(d: &Document) -> Triples {
    let mut dict = Dict::new();
    let own = d.closure(&mut dict).map(|c| read(&dict, &c)).expect("closure");
    let source = d.to_n3_source().expect("source");
    let mut dict = Dict::new();
    let other = reason_n3(&mut dict, &source).map(|c| read(&dict, &c)).expect("closure of the source");
    assert_eq!(own, other, "{source}");
    own
}

/// The first arguments that the relation `name` with one argument has in the closure.
fn found(d: &Document, name: &str) -> Vec<Value> {
    let p = Value::Iri(relation_iri(&iri(name), 1).unwrap());
    closure(d).into_iter().filter(|t| t[1] == p).map(|[s, _, _]| s).collect()
}

fn ages() -> Vec<Rule> {
    [("ann", 41), ("bob", 17), ("cho", 30)]
        .iter()
        .map(|(who, age)| Rule::fact(relation("age", &[iri(who), Term::int(*age)])))
        .collect()
}

fn who(names: &[&str]) -> Vec<Value> {
    names.iter().map(|n| Value::Iri(format!("http://ex/{n}"))).collect()
}

#[test]
fn conditions_may_stand_in_any_order() {
    use Builtin::{NumericAdd, NumericGreaterThan};
    // Next year ?x is ?m, which is more than 30.
    let conditions = [
        holds(NumericGreaterThan, &[var("m"), Term::int(30)]),
        holds(NumericAdd, &[var("n"), Term::int(1), var("m")]),
        relation("age", &[var("x"), var("n")]),
    ];
    for order in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
        let mut rules = ages();
        let body = order.iter().map(|&i| conditions[i].clone()).collect();
        rules.push(Rule::implies(vec![relation("old", &[var("x")])], body));
        assert_eq!(found(&document(rules), "old"), who(&["ann", "cho"]), "{order:?}");
    }
    // What no order binds is still refused, by the name of the variable.
    let unsafe_rule = |body| document(vec![Rule::implies(vec![relation("old", &[var("x")])], body)]).validate();
    assert_eq!(
        unsafe_rule(vec![conditions[0].clone(), relation("p", &[var("x")])]),
        Err(RifError::UnboundBuiltinInput { var: "m".into() })
    );
    // Neither of two calls can come first when each waits for the other.
    assert_eq!(
        unsafe_rule(vec![
            holds(NumericAdd, &[var("n"), Term::int(1), var("m")]),
            holds(NumericAdd, &[var("m"), Term::int(1), var("n")]),
            relation("p", &[var("x")]),
        ]),
        Err(RifError::UnboundBuiltinInput { var: "n".into() })
    );
    assert_eq!(
        unsafe_rule(vec![relation("p", &[var("y")])]),
        Err(RifError::UnboundHeadVar { var: "x".into() })
    );
    // An equality needs a side with a value.
    for (l, r) in [
        (var("y"), var("z")),
        (var("z"), var("z")),
        (call(NumericAdd, &[var("z"), Term::int(1)]), call(NumericAdd, &[var("z"), Term::int(1)])),
    ] {
        let body = vec![relation("p", &[var("x")]), equal(l, r)];
        let error = unsafe_rule(body.clone()).unwrap_err();
        assert!(matches!(&error, RifError::UnboundBodyVar { var } if var == "z" || var == "y"), "{error}");
        assert_eq!(unsafe_rule([body, vec![relation("p", &[var("z")])]].concat()), Ok(()));
    }
}

#[test]
fn a_body_in_a_good_order_keeps_it() {
    let body = vec![
        relation("age", &[var("x"), var("n")]),
        holds(Builtin::NumericGreaterThan, &[var("n"), Term::int(30)]),
        relation("age", &[var("y"), var("n")]),
    ];
    let source = document(vec![Rule::implies(vec![relation("old", &[var("x")])], body)]).to_n3_source().unwrap();
    let at = |text: &str| source.find(text).unwrap_or_else(|| panic!("{text} in {source}"));
    assert!(at("?x ") < at("numeric-greater-than") && at("numeric-greater-than") < at("?y "));
}

/// `pred:iri-string` leads from either argument to the other, and `pred:list-contains` from
/// the list to its items.
#[test]
fn two_predicates_bind_an_argument() {
    use Builtin::{IriString, ListContains};
    let one = |body: Vec<Atom>| document(vec![Rule::implies(vec![relation("r", &[var("x")])], body)]);
    let text = Term::string("http://ex/a");
    let list = Term::List(vec![iri("a"), iri("b")]);
    assert_eq!(found(&one(vec![holds(IriString, &[var("x"), text.clone()])]), "r"), who(&["a"]));
    assert_eq!(
        found(&one(vec![holds(IriString, &[iri("a"), var("x")])]), "r"),
        [Value::Other("\"http://ex/a\"".into())]
    );
    assert_eq!(found(&one(vec![holds(ListContains, &[list, var("x")])]), "r"), who(&["a", "b"]));
    for body in [
        vec![holds(IriString, &[var("x"), var("y")])],
        vec![holds(ListContains, &[var("l"), var("x")])],
        vec![holds(ListContains, &[Term::List(vec![var("y")]), iri("a")]), relation("p", &[var("x")])],
    ] {
        assert!(matches!(one(body).validate(), Err(RifError::UnboundBuiltinInput { .. })));
    }
}

#[test]
fn a_function_stands_where_a_term_may() {
    use Builtin::{NumericAdd, NumericGreaterThan, NumericMultiply, StringConcat, StringLength};
    let twice = |t: Term| call(NumericMultiply, &[t, Term::int(2)]);
    let mut rules = ages();
    // In a filter, inside another call, in a list, and in the conclusion.
    rules.push(Rule::implies(
        vec![relation("old", &[var("x")]), frame(var("x"), "later", call(NumericAdd, &[var("n"), Term::int(5)]))],
        vec![
            holds(NumericGreaterThan, &[twice(call(NumericAdd, &[var("n"), Term::int(1)])), Term::int(60)]),
            relation("age", &[var("x"), var("n")]),
        ],
    ));
    // As the argument of an atom: who is 13 years older than bob?
    rules.push(Rule::implies(
        vec![relation("older", &[var("x")])],
        vec![
            relation("age", &[var("x"), call(NumericAdd, &[var("n"), Term::int(13)])]),
            relation("age", &[iri("bob"), var("n")]),
        ],
    ));
    // In an equality, on either side and on both.
    let len = |s: &str| call(StringLength, &[Term::string(s)]);
    rules.push(Rule::implies(vec![relation("n", &[var("k")])], vec![equal(var("k"), len("abc"))]));
    rules.push(Rule::implies(vec![relation("n", &[var("k")])], vec![equal(len("abcd"), var("k"))]));
    rules.push(Rule::implies(vec![relation("same", &[iri("a")])], vec![equal(len("ab"), len("cd"))]));
    rules.push(Rule::implies(vec![relation("same", &[iri("b")])], vec![equal(len("ab"), len("c"))]));
    rules.push(Rule::implies(
        vec![relation("list", &[var("l")])],
        vec![equal(var("l"), Term::List(vec![len("a"), Term::List(vec![call(StringConcat, &[Term::int(1), Term::int(2)])])]))],
    ));
    let d = document(rules);
    assert_eq!(found(&d, "old"), who(&["ann", "cho"]));
    assert_eq!(found(&d, "older"), who(&["cho"]));
    assert_eq!(found(&d, "n"), [Value::Int(3), Value::Int(4)]);
    assert_eq!(found(&d, "same"), who(&["a"]));
    assert_eq!(found(&d, "list"), [Value::List(vec![Value::Int(1), Value::List(vec![Value::Int(12)])])]);
    let later = Value::Iri("http://ex/later".into());
    let ages: Vec<_> = closure(&d).into_iter().filter(|t| t[1] == later).map(|[_, _, o]| o).collect();
    assert_eq!(ages, [Value::Int(46), Value::Int(35)]);
}

#[test]
fn a_call_without_a_value_satisfies_nothing() {
    let quotient = || call(Builtin::NumericDivide, &[Term::int(1), Term::int(0)]);
    let d = document(vec![
        Rule::implies(vec![relation("r", &[quotient()])], vec![]),
        Rule::implies(vec![relation("r", &[iri("a")])], vec![equal(var("x"), quotient())]),
        // One call has one value, whatever it is.
        Rule::implies(vec![relation("r", &[iri("b")])], vec![equal(quotient(), quotient())]),
    ]);
    assert_eq!(found(&d, "r"), who(&["b"]));
}

#[test]
fn only_a_function_is_a_term() {
    let bad = call(Builtin::NumericLessThan, &[Term::int(1), Term::int(2)]);
    let refused = Err(RifError::PredicateAsTerm { op: Builtin::NumericLessThan });
    for rule in [
        Rule::fact(relation("p", std::slice::from_ref(&bad))),
        Rule::implies(vec![], vec![equal(Term::int(1), bad.clone())]),
        Rule::implies(vec![], vec![relation("p", &[Term::List(vec![bad.clone()])])]),
        Rule::implies(vec![], vec![equal(Term::int(1), call(Builtin::NumericAdd, &[Term::int(1), bad]))]),
    ] {
        assert_eq!(document(vec![rule]).validate(), refused);
    }
}

/// The error names the closest number of arguments; that of a function counts its result.
#[test]
fn wrong_numbers_of_arguments() {
    let one = Term::string("a");
    for (op, got, want) in [
        (Builtin::NumericAdd, 2, 3),
        (Builtin::NumericAdd, 4, 3),
        (Builtin::StringSubstring, 2, 3),
        (Builtin::StringSubstring, 5, 4),
        (Builtin::StringMatches, 0, 2),
        (Builtin::StringMatches, 1, 2),
        (Builtin::StringMatches, 4, 3),
    ] {
        let args = vec![one.clone(); got];
        let rule = Rule::implies(vec![relation("p", &[])], vec![holds(op, &args)]);
        assert_eq!(document(vec![rule]).validate(), Err(RifError::BadBuiltinArity { op, got, want }));
        if !op.is_filter() {
            let rule = Rule::fact(relation("p", &[call(op, &args[1..])]));
            assert_eq!(document(vec![rule]).validate(), Err(RifError::BadBuiltinArity { op, got, want }));
        }
    }
}

/// A name for the new variable of a call never meets one of the rule.
#[test]
fn a_variable_may_have_the_name_of_a_result() {
    let mut rules = ages();
    rules.push(Rule::implies(
        vec![relation("r", &[var("_call0")])],
        vec![
            relation("age", &[var("_call0"), var("_call1")]),
            holds(
                Builtin::NumericGreaterThan,
                &[call(Builtin::NumericAdd, &[var("_call1"), Term::int(1)]), Term::int(40)],
            ),
        ],
    ));
    assert_eq!(found(&document(rules), "r"), who(&["ann"]));
}

#[test]
fn an_atom_has_any_number_of_arguments() {
    let (a, b, c, d) = (iri("a"), iri("b"), iri("c"), iri("d"));
    let args = [a, b, c, d];
    let name = |n: usize| relation_iri(&iri("p"), n).unwrap();
    assert_eq!(name(3), "urn:sparq:rif:relation:3:http://ex/p");
    let facts = (0..=4).map(|n| Rule::fact(relation("p", &args[..n]))).collect();
    let v = |i: usize| Value::Iri(format!("http://ex/{}", ["a", "b", "c", "d"][i]));
    let yes = Value::Other("\"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>".into());
    let expected: Triples = [
        [Value::Iri("urn:sparq:rif:atom".into()), Value::Iri(name(0)), yes.clone()],
        [v(0), Value::Iri(name(1)), yes],
        [v(0), Value::Iri(name(2)), v(1)],
        [Value::List(vec![v(0), v(1)]), Value::Iri(name(3)), v(2)],
        [Value::List(vec![v(0), v(1), v(2)]), Value::Iri(name(4)), v(3)],
    ]
    .into();
    assert_eq!(closure(&document(facts)), expected);

    // Atoms of one name with different numbers of arguments, and frames and members, have
    // nothing to do with each other.
    let sources = [
        relation("p", &args[..1]),
        relation("p", &args[..2]),
        relation("p", &args[..3]),
        frame(args[0].clone(), "p", args[1].clone()),
        Atom::Member { obj: args[0].clone(), class: iri("p") },
    ];
    let patterns = [
        relation("p", &[var("x")]),
        relation("p", &[var("x"), var("y")]),
        relation("p", &[var("x"), var("y"), var("z")]),
        frame(var("x"), "p", var("y")),
        Atom::Member { obj: var("x"), class: iri("p") },
    ];
    for (i, fact) in sources.iter().enumerate() {
        for (j, pattern) in patterns.iter().enumerate() {
            let rule = Rule::implies(vec![relation("hit", &[var("x")])], vec![pattern.clone()]);
            let d = document(vec![Rule::fact(fact.clone()), rule]);
            assert_eq!(!found(&d, "hit").is_empty(), i == j, "{fact:?} {pattern:?}");
        }
    }
}

/// Joins over atoms with three arguments, through a recursive rule.
#[test]
fn atoms_with_three_arguments_join() {
    let route = |args: [Term; 3]| relation("route", &args);
    let leg = |a: &str, b: &str, km: i64| Rule::fact(relation("leg", &[iri(a), iri(b), Term::int(km)]));
    let d = document(vec![
        leg("a", "b", 3),
        leg("b", "c", 4),
        leg("c", "d", 5),
        Rule::implies(vec![route([var("x"), var("y"), var("n")])], vec![relation("leg", &[var("x"), var("y"), var("n")])]),
        Rule::implies(
            vec![route([var("x"), var("z"), call(Builtin::NumericAdd, &[var("m"), var("n")])])],
            vec![route([var("x"), var("y"), var("m")]), relation("leg", &[var("y"), var("z"), var("n")])],
        ),
        Rule::implies(vec![relation("km", &[var("n")])], vec![route([iri("a"), iri("d"), var("n")])]),
    ]);
    assert_eq!(found(&d, "km"), [Value::Int(12)]);
}

#[test]
fn names_of_relations_and_reserved_names() {
    for name in [Term::int(1), Term::string("p"), var("p"), Term::List(vec![])] {
        assert_eq!(relation_iri(&name, 1), None);
        let fact = Rule::fact(Atom::Relation { name, args: vec![iri("a")] });
        assert!(matches!(document(vec![fact]).validate(), Err(RifError::RelationName { .. })));
    }
    let taken = || Term::Iri("urn:sparq:rif:local:x".into());
    for atom in [
        Atom::Member { obj: taken(), class: iri("C") },
        Atom::Relation { name: taken(), args: vec![] },
        relation("p", &[Term::List(vec![iri("a"), taken()])]),
    ] {
        let refused = Err(RifError::ReservedIri { iri: "urn:sparq:rif:local:x".into() });
        assert_eq!(document(vec![Rule::fact(atom.clone())]).validate(), refused);
        assert_eq!(document(vec![Rule::implies(vec![], vec![atom])]).validate(), refused);
    }
}

/// The triple of a positional atom is no frame.
#[test]
fn a_variable_predicate_matches_frames_only() {
    let any = Atom::Frame { obj: var("x"), pred: var("p"), val: var("y") };
    let mut rules = ages();
    rules.push(Rule::fact(relation("age", &[iri("ann"), Term::int(41), iri("yes")])));
    rules.push(Rule::fact(relation("age", &[])));
    rules.push(Rule::fact(Atom::Relation { name: Term::local("old"), args: vec![iri("ann")] }));
    rules.push(Rule::implies(vec![relation("used", &[var("p")])], vec![any.clone()]));
    let d = document(rules.clone());
    assert_eq!(found(&d, "used"), []);
    assert_eq!(asks(&d, &[std::slice::from_ref(&any)]), Some(false));
    rules.insert(0, Rule::fact(frame(iri("ann"), "knows", iri("bob"))));
    let member = |class: Term| Atom::Member { obj: iri("ann"), class };
    rules.push(Rule::implies(vec![member(var("p"))], vec![any.clone(), any]));
    let d = document(rules);
    assert_eq!(found(&d, "used"), [Value::Iri("http://ex/knows".into()), Value::Iri(format!("{RDF}type"))]);
    assert_eq!(asks(&d, &[&[member(iri("knows"))]]), Some(true));
}

/// The N3 source, which [`closure`] reads too, writes every string as it is.
#[test]
fn strings_with_special_characters() {
    for text in ["a\"b", "a\\b", "a\\nb", "a\nb", "a\rb", "a\tb", "\u{e9}\u{1f600}", ""] {
        let string = Term::string(text);
        let mut rules = vec![Rule::fact(relation("p", &[iri("a"), string.clone()]))];
        rules.push(Rule::implies(vec![relation("q", &[var("x")])], vec![relation("p", &[var("x"), string])]));
        let d = document(rules);
        assert_eq!(found(&d, "q"), [Value::Iri("http://ex/a".into())], "{text:?}");
        // Each statement stays on its line, as N3 asks for.
        let source = d.to_n3_source().unwrap();
        assert!(source.lines().count() == 2 && !source.contains(['\r', '\t']), "{source}");
    }
}

#[test]
fn local_constants_are_names_without_an_iri() {
    let odd = "a b/ü%";
    let d = document(vec![
        Rule::fact(relation("p", &[Term::local(odd)])),
        Rule::fact(Atom::Relation { name: Term::local("p"), args: vec![iri("a")] }),
        Rule::fact(relation("p", &[iri("a")])),
        // A local constant is no IRI and no literal.
        Rule::implies(
            vec![relation("text", &[var("s")])],
            vec![relation("p", &[var("x")]), holds(Builtin::IriString, &[var("x"), var("s")])],
        ),
        Rule::implies(
            vec![relation("text", &[var("s")])],
            vec![equal(var("s"), Term::string("urn:sparq:rif:local:a")), holds(Builtin::IriString, &[var("x"), var("s")])],
        ),
        Rule::implies(vec![relation("odd", &[var("x")])], vec![relation("p", &[var("x")]), equal(var("x"), Term::local(odd))]),
    ]);
    let local = Value::Iri("urn:sparq:rif:local:a%20b%2F%C3%BC%25".into());
    assert_eq!(found(&d, "p"), [Value::Iri("http://ex/a".into()), local.clone()]);
    assert_eq!(found(&d, "odd"), [local]);
    assert_eq!(found(&d, "text"), [Value::Other("\"http://ex/a\"".into())]);
    assert_eq!(relation_iri(&Term::local("p"), 1).unwrap(), "urn:sparq:rif:relation:1:urn:sparq:rif:local:p");
}

fn asks(d: &Document, any: &[&[Atom]]) -> Option<bool> {
    d.entails(&Condition { any: any.iter().map(|all| all.to_vec()).collect() }).expect("valid")
}

#[test]
fn questions_about_a_document() {
    let mut rules = ages();
    rules.push(Rule::implies(
        vec![relation("adult", &[var("x")])],
        vec![relation("age", &[var("x"), var("n")]), holds(Builtin::NumericGreaterThan, &[var("n"), Term::int(17)])],
    ));
    rules.push(Rule::fact(relation("knows", &[Term::local("me"), iri("ann")])));
    let d = document(rules);
    let adult = |t: Term| relation("adult", &[t]);
    assert_eq!(asks(&d, &[&[adult(iri("ann"))]]), Some(true));
    assert_eq!(asks(&d, &[&[adult(iri("bob"))]]), Some(false));
    assert_eq!(asks(&d, &[&[adult(iri("bob"))], &[adult(iri("cho"))]]), Some(true));
    assert_eq!(asks(&d, &[&[adult(iri("bob")), adult(iri("cho"))]]), Some(false));
    // Variables are existential, each conjunction has its own, and the order is free.
    let older = |n| [holds(Builtin::NumericGreaterThan, &[var("n"), Term::int(n)]), relation("age", &[var("x"), var("n")])];
    assert_eq!(asks(&d, &[&older(40)]), Some(true));
    assert_eq!(asks(&d, &[&older(41)]), Some(false));
    assert_eq!(asks(&d, &[&older(41), &older(40)]), Some(true));
    // Nothing is asked: true. No alternative: false.
    assert_eq!(asks(&d, &[&[]]), Some(true));
    assert_eq!(asks(&d, &[]), Some(false));
    assert_eq!(asks(&Document::new(), &[&[]]), Some(true));
    // The local constant `me` of the question is another one.
    let knows = |who: Term| relation("knows", &[who, iri("ann")]);
    assert_eq!(asks(&d, &[&[knows(var("x"))]]), Some(true));
    assert_eq!(asks(&d, &[&[knows(Term::local("me"))]]), Some(false));
    // Only that constant gets another name.
    let ann = relation("age", &[iri("ann"), Term::int(41)]);
    assert_eq!(asks(&d, &[&[knows(Term::local("me")), ann.clone()], &[ann, knows(var("x"))]]), Some(true));
    // A document may already use the name of the goal.
    let goal = document(vec![Rule::fact(Atom::Relation { name: Term::local("goal"), args: vec![] })]);
    assert_eq!(asks(&goal, &[&[adult(iri("ann"))]]), Some(false));
    // Equalities and safety are those of a rule.
    assert_eq!(asks(&d, &[&[equal(var("x"), Term::int(1))]]), Some(true));
    assert_eq!(asks(&d, &[&[equal(iri("ann"), iri("bob"))]]), Some(false));
    let free = Condition { any: vec![vec![holds(Builtin::NumericGreaterThan, &[var("n"), Term::int(1)])]] };
    assert_eq!(d.entails(&free), Err(RifError::UnboundBuiltinInput { var: "n".into() }));
}

/// N3 rules read these names in ways of their own. In RIF they are names like others.
#[test]
fn names_with_a_meaning_in_n3() {
    let named = |name: &str| Term::Iri(name.into());
    let slot = |obj: Term, pred: &Term, val: Term| Atom::Frame { obj, pred: pred.clone(), val };
    let [first, _, nil, greater, ..] = N3_NAMES.map(named);
    let items = Term::List(vec![iri("a")]);
    let known = [
        relation("list", std::slice::from_ref(&items)),
        relation("list", &[Term::List(vec![])]),
        relation("pair", &[Term::int(2), Term::int(1)]),
        relation("name", std::slice::from_ref(&first)),
        slot(items.clone(), &first, iri("b")),
        slot(Term::int(1), &greater, Term::int(2)),
    ];
    let d = document(known.map(Rule::fact).into());
    let list = |name: &str| relation("list", &[var(name)]);
    let text = |of: Term, text: &str| holds(Builtin::IriString, &[of, Term::string(text)]);
    for (all, want) in [
        (vec![list("l"), slot(var("l"), &first, iri("b"))], Some(true)),
        (vec![list("l"), slot(var("l"), &first, iri("a"))], Some(false)),
        (vec![list("l"), relation("name", &[var("p")]), slot(var("l"), &var("p"), var("x"))], Some(true)),
        (vec![list("l"), slot(var("l"), &var("p"), iri("a"))], Some(false)),
        (vec![slot(items.clone(), &first, var("x")), relation("name", &[var("x")])], Some(false)),
        (vec![relation("list", std::slice::from_ref(&nil))], Some(false)),
        (vec![equal(nil, Term::List(vec![]))], Some(false)),
        (vec![slot(Term::int(1), &greater, Term::int(2))], Some(true)),
        (vec![slot(Term::int(2), &greater, Term::int(1))], Some(false)),
        (vec![relation("pair", &[var("x"), var("y")]), slot(var("x"), &greater, var("y"))], Some(false)),
        // The other names of the evaluation have no text, and it doesn't know the computed ones.
        (vec![relation("name", &[var("x")]), text(var("x"), N3_NAMES[0])], None),
        (vec![list("l"), text(var("p"), N3_NAMES[0]), slot(var("l"), &var("p"), iri("a"))], None),
        (vec![text(var("p"), N3_NAMES[3]), slot(Term::int(1), &var("p"), var("x"))], None),
        (vec![text(var("p"), "http://ex/p"), slot(var("l"), &var("p"), iri("a"))], Some(false)),
        (vec![text(iri("p"), "http://ex/p"), list("l")], Some(true)),
    ] {
        assert_eq!(asks(&d, &[&all]), want, "{all:?}");
    }
    // Without such a name in the document, a computed one is a name like others.
    let plain = document(vec![Rule::fact(relation("pair", &[Term::int(2), Term::int(1)]))]);
    let computed = [relation("pair", &[var("x"), var("y")]), text(var("p"), N3_NAMES[3])];
    assert_eq!(asks(&plain, &[&computed]), Some(true));
    let more = [&computed[..], &[slot(var("x"), &var("p"), var("y"))]].concat();
    assert_eq!(asks(&plain, &[&more]), Some(false));
    // The usual case: the document has frames with the name.
    let usual = document(vec![Rule::fact(frame(iri("a"), "p", Term::int(1)))]);
    let named = [text(var("p"), "http://ex/p"), slot(var("x"), &var("p"), Term::int(1))];
    assert_eq!(asks(&usual, &[&named]), Some(true));
}

/// RIF doesn't say what `1 div 0` is, so nothing that depends on it is refuted.
#[test]
fn equalities_of_constants_variables_and_lists() {
    let huge = "1".repeat(50);
    let lit = |lex: &str, datatype: &str| Term::Lit {
        lex: lex.to_string(),
        datatype: format!("http://www.w3.org/2001/XMLSchema#{datatype}"),
    };
    // Whether `r(?x)` follows for all `p(?x)`, or `None` for an equality that is refused.
    let follows = |left: &Term, right: &Term| {
        let body = vec![relation("p", &[var("x")]), equal(left.clone(), right.clone())];
        let d = document(vec![
            Rule::fact(relation("p", &[iri("a")])),
            Rule::implies(vec![relation("r", &[var("x")])], body),
        ]);
        match d.validate() {
            Err(RifError::DistinctGroundEqual { .. }) => None,
            other => {
                other.unwrap();
                Some(!found(&d, "r").is_empty())
            }
        }
    };
    fn list<const N: usize>(items: [&Term; N]) -> Term {
        Term::List(items.map(Term::clone).to_vec())
    }
    let (one, x) = (Term::int(1), var("x"));
    let wrong = lit("abc", "integer");
    for (left, right, holds) in [
        // One term twice is equal to itself, whatever it is.
        (x.clone(), x.clone(), Some(true)),
        (wrong.clone(), wrong.clone(), Some(true)),
        (wrong.clone(), one.clone(), None),
        // Lists are equal when their items are, and never to something else.
        (list([&x, &one]), list([&iri("a"), &lit("1.0", "decimal")]), Some(true)),
        (list([&x, &one]), list([&x, &lit("1.0", "decimal")]), Some(true)),
        (list([&wrong, &one]), list([&wrong, &lit("1.0", "decimal")]), Some(true)),
        (list([&x]), list([&iri("b")]), Some(false)),
        (list([&one]), list([&one, &one]), Some(false)),
        (list([]), one.clone(), Some(false)),
        (list([&one]), one.clone(), Some(false)),
        (list([&list([&one])]), list([&one]), Some(false)),
        (list([&one]), wrong.clone(), Some(false)),
        // Numbers beyond any machine type, inside and outside the bounds of their datatype.
        (lit(&huge, "nonNegativeInteger"), lit(&huge, "integer"), Some(true)),
        (lit(&huge, "nonNegativeInteger"), lit(&format!("{huge}.5"), "decimal"), Some(false)),
        (lit(&format!("-{huge}"), "negativeInteger"), lit(&format!("-{huge}.0"), "decimal"), Some(true)),
        (lit(&format!("-{huge}"), "nonNegativeInteger"), one.clone(), None),
        (lit(&huge, "negativeInteger"), one.clone(), None),
        (lit(&huge, "long"), one.clone(), None),
    ] {
        assert_eq!(follows(&left, &right), holds, "{left:?} = {right:?}");
        assert_eq!(follows(&right, &left), holds, "{right:?} = {left:?}");
    }
}

#[test]
fn an_undefined_value_leaves_the_answer_open() {
    let quotient = call(Builtin::NumericDivide, &[Term::int(1), Term::int(0)]);
    let d = document(vec![
        Rule::fact(relation("p", &[iri("a")])),
        Rule::implies(vec![relation("q", &[iri("a")])], vec![equal(Term::int(1), quotient.clone())]),
    ]);
    assert_eq!(asks(&d, &[&[relation("q", &[iri("a")])]]), None);
    // What is found is still true.
    assert_eq!(asks(&d, &[&[relation("p", &[iri("a")])]]), Some(true));
    // The same with a predicate, and when only the question has the call.
    let d = document(vec![Rule::fact(relation("p", &[iri("a")]))]);
    let less = holds(Builtin::NumericLessThan, &[var("x"), Term::int(1)]);
    assert_eq!(asks(&d, &[&[relation("p", &[var("x")]), less]]), None);
    assert_eq!(asks(&d, &[&[equal(Term::int(1), quotient)]]), None);
    // A test for a datatype always has an answer.
    let test = holds(Builtin::IsLiteral(sparq_reason::rif::Datatype::Integer), &[var("x")]);
    assert_eq!(asks(&d, &[&[relation("p", &[var("x")]), test]]), Some(false));
    // Where a value is too large to compare, the answer is not known either.
    let many = Term::Lit { lex: format!("P{}Y", "9".repeat(60)), datatype: "http://www.w3.org/2001/XMLSchema#duration".into() };
    let year = holds(Builtin::DurationEqual, &[many, Term::int(1)]);
    assert_eq!(asks(&d, &[&[relation("p", &[var("x")]), year]]), None);
}

// ---- Random documents against a direct reading of the definitions ----

struct Random(u64);

impl Random {
    fn next(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % n
    }
}

type Env = BTreeMap<String, Value>;
type Facts = BTreeSet<(String, Vec<Value>)>;

const LOCAL: &str = "urn:sparq:rif:local:";

/// The values that a variable can take: every constant of the documents.
fn domain() -> Vec<Term> {
    let mut out = vec![iri("a"), iri("p"), Term::local("a"), Term::List(vec![iri("a"), Term::int(1)])];
    out.push(Term::Iri(format!("{RDF}type")));
    out.extend((0..3).map(Term::int));
    out
}

fn random_term(r: &mut Random, vars: usize) -> Term {
    if r.next(6) < 5 {
        var(["x", "y", "z"][r.next(vars)])
    } else {
        random_constant(r)
    }
}

/// A sum or product of terms, or a term.
fn random_number(r: &mut Random, depth: usize) -> Term {
    if depth == 0 || r.next(3) == 0 {
        return if r.next(3) == 0 { Term::int(r.next(3) as i64) } else { random_term(r, 3) };
    }
    let op = [Builtin::NumericAdd, Builtin::NumericMultiply][r.next(2)];
    call(op, &[random_number(r, depth - 1), random_number(r, depth - 1)])
}

/// A function whose value is 0, 1 or 2 if it has one, so that no rule makes new constants.
fn random_call(r: &mut Random) -> Term {
    match r.next(5) {
        0 => call(Builtin::ListLength, &[Term::List((0..r.next(3)).map(|_| random_term(r, 3)).collect())]),
        _ => call(Builtin::NumericMod, &[random_number(r, 2), Term::int(3)]),
    }
}

fn random_atom(r: &mut Random, calls: bool) -> Atom {
    let term = |r: &mut Random| if calls && r.next(5) == 0 { random_call(r) } else { random_term(r, 3) };
    match r.next(6) {
        0 => Atom::Member { obj: term(r), class: iri("p") },
        // The predicate of a fact is an IRI.
        1 | 2 if calls && r.next(3) == 0 => Atom::Frame { obj: term(r), pred: random_term(r, 3), val: term(r) },
        1 | 2 => frame(term(r), "p", term(r)),
        _ => {
            let name = if r.next(5) == 0 { Term::local("p") } else { iri("p") };
            Atom::Relation { name, args: (0..[0, 1, 1, 2, 2, 3][r.next(6)]).map(|_| term(r)).collect() }
        }
    }
}

fn random_condition(r: &mut Random) -> Atom {
    match r.next(8) {
        0 => equal(random_term(r, 3), random_call(r)),
        1 => equal(random_term(r, 3), random_term(r, 3)),
        2 => holds(
            [Builtin::NumericLessThan, Builtin::NumericEqual][r.next(2)],
            &[random_number(r, 1), random_number(r, 1)],
        ),
        _ => random_atom(r, true),
    }
}

fn vars_of(t: &Term, out: &mut BTreeSet<String>) {
    match t {
        Term::Var(v) => {
            out.insert(v.clone());
        }
        Term::List(items) | Term::External { args: items, .. } => items.iter().for_each(|i| vars_of(i, out)),
        _ => {}
    }
}

/// The variables that `t` binds when it is matched with a value.
fn binds(t: &Term, out: &mut BTreeSet<String>) {
    match t {
        Term::Var(v) => {
            out.insert(v.clone());
        }
        Term::List(items) => items.iter().for_each(|i| binds(i, out)),
        _ => {}
    }
}

fn terms_of(a: &Atom) -> Vec<Term> {
    match a.clone() {
        Atom::Frame { obj, pred, val } => vec![obj, pred, val],
        Atom::Member { obj, class } => vec![obj, class],
        Atom::Subclass { sub, sup } => vec![sub, sup],
        Atom::Equal { left, right } => vec![left, right],
        Atom::Relation { args, .. } | Atom::Builtin { args, .. } => args,
    }
}

/// Safeness by its definition: a variable is bound by an atom, or by an equality with a term
/// whose variables are bound. All variables of the rule have to be bound.
fn safe(rule: &Rule) -> bool {
    let known = |t: &Term, bound: &BTreeSet<String>| {
        let mut vars = BTreeSet::new();
        vars_of(t, &mut vars);
        vars.is_subset(bound)
    };
    let mut bound = BTreeSet::new();
    loop {
        let before = bound.len();
        for a in &rule.body {
            match a {
                Atom::Builtin { .. } => {}
                Atom::Equal { left, right } => {
                    for (l, r) in [(left, right), (right, left)] {
                        if known(l, &bound) {
                            binds(r, &mut bound);
                        }
                    }
                    // Lists of one length are equal item by item.
                    if let (Term::List(xs), Term::List(ys)) = (left, right) {
                        for (x, y) in xs.iter().zip(ys) {
                            for (l, r) in [(x, y), (y, x)] {
                                if xs.len() == ys.len() && known(l, &bound) {
                                    binds(r, &mut bound);
                                }
                            }
                        }
                    }
                }
                _ => terms_of(a).iter().for_each(|t| binds(t, &mut bound)),
            }
        }
        if bound.len() == before {
            break;
        }
    }
    let mut wanted = BTreeSet::new();
    for a in rule.head.iter().chain(&rule.body) {
        terms_of(a).iter().for_each(|t| vars_of(t, &mut wanted));
    }
    wanted.is_subset(&bound)
}

/// The value of a term, or `None` where a function has none.
fn eval(t: &Term, env: &Env) -> Option<Value> {
    Some(match t {
        Term::Iri(i) => Value::Iri(i.clone()),
        Term::Lit { lex, datatype } if datatype.ends_with("#local") => Value::Iri(format!("{LOCAL}{lex}")),
        Term::Lit { lex, .. } => Value::Int(lex.parse().ok()?),
        Term::Var(v) => env[v].clone(),
        Term::List(items) => Value::List(items.iter().map(|i| eval(i, env)).collect::<Option<_>>()?),
        Term::External { op: Builtin::ListLength, args } => match eval(&args[0], env)? {
            Value::List(items) => Value::Int(items.len() as i64),
            _ => return None,
        },
        Term::External { op, args } => match (eval(&args[0], env)?, eval(&args[1], env)?) {
            (Value::Int(x), Value::Int(y)) => Value::Int(match op {
                Builtin::NumericAdd => x + y,
                Builtin::NumericMultiply => x * y,
                Builtin::NumericMod => x % y,
                other => panic!("{other:?}"),
            }),
            _ => return None,
        },
    })
}

fn fact(a: &Atom, env: &Env) -> Option<(String, Vec<Value>)> {
    let args = terms_of(a).iter().map(|t| eval(t, env)).collect::<Option<Vec<_>>>()?;
    Some(match a {
        Atom::Relation { name, args: terms } => (relation_iri(name, terms.len())?, args),
        Atom::Member { .. } => {
            ("frame".into(), vec![args[0].clone(), Value::Iri(format!("{RDF}type")), args[1].clone()])
        }
        _ => ("frame".into(), args),
    })
}

/// Whether the condition holds, or `None` where it depends on a call without a value.
fn satisfied(a: &Atom, env: &Env, facts: &Facts) -> Option<bool> {
    match a {
        Atom::Equal { left, right } if left == right => Some(true),
        Atom::Equal { left, right } => Some(eval(left, env)? == eval(right, env)?),
        Atom::Builtin { op, args } => match (eval(&args[0], env)?, eval(&args[1], env)?) {
            (Value::Int(x), Value::Int(y)) => Some(if *op == Builtin::NumericEqual { x == y } else { x < y }),
            _ => None,
        },
        _ => Some(facts.contains(&fact(a, env)?)),
    }
}

/// Calls `f` with each assignment of values to the variables of a rule.
fn each_env(rule: &Rule, f: &mut dyn FnMut(&Env)) {
    let mut names = BTreeSet::new();
    for a in rule.head.iter().chain(&rule.body) {
        terms_of(a).iter().for_each(|t| vars_of(t, &mut names));
    }
    let values: Vec<Value> = domain().iter().map(|t| eval(t, &Env::new()).unwrap()).collect();
    let mut envs = vec![Env::new()];
    for name in names {
        envs = envs
            .iter()
            .flat_map(|e| values.iter().map(|v| e.clone().into_iter().chain([(name.clone(), v.clone())]).collect()))
            .collect();
    }
    envs.iter().for_each(f);
}

/// The least model, found by trying every assignment until nothing is new. `open` tells
/// whether a call without a value was ever met.
fn model(rules: &[Rule], open: &mut bool) -> Facts {
    let mut facts = Facts::new();
    loop {
        let mut new = Vec::new();
        for rule in rules {
            each_env(rule, &mut |env| {
                let truth: Vec<Option<bool>> = rule.body.iter().map(|a| satisfied(a, env, &facts)).collect();
                *open |= truth.contains(&None);
                if truth.iter().all(|t| *t == Some(true)) {
                    let head: Vec<_> = rule.head.iter().map(|a| fact(a, env)).collect();
                    *open |= head.contains(&None);
                    // One call without a value stops the whole conclusion.
                    if let Some(all) = head.into_iter().collect::<Option<Vec<_>>>() {
                        new.extend(all);
                    }
                }
            });
        }
        let before = facts.len();
        facts.extend(new);
        if facts.len() == before {
            return facts;
        }
    }
}

/// How the module documentation says that a fact is stored.
fn stored(facts: Facts) -> Triples {
    let yes = || Value::Other("\"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>".into());
    let triple = |(name, mut args): (String, Vec<Value>)| {
        let p = Value::Iri(name.clone());
        match args.len() {
            3 if name == "frame" => args.try_into().unwrap(),
            0 => [Value::Iri("urn:sparq:rif:atom".into()), p, yes()],
            1 => [args.remove(0), p, yes()],
            2 => [args.remove(0), p, args.remove(0)],
            _ => {
                let last = args.pop().unwrap();
                [Value::List(args), p, last]
            }
        }
    };
    facts.into_iter().map(triple).collect()
}

#[test]
fn random_documents_have_the_closure_of_the_definitions() {
    let mut r = Random(0x2899_c0de_0b5e_55ed);
    let (mut refused, mut derived, mut answers) = (0, 0, BTreeMap::new());
    let rounds = std::env::var("RIF_ROUNDS").map_or(300, |n| n.parse().unwrap());
    for round in 0..rounds {
        let mut rules = Vec::new();
        for _ in 0..4 + r.next(8) {
            // Facts have constants only.
            let env: BTreeMap<_, _> = ["x", "y", "z"].iter().map(|v| (*v, random_constant(&mut r))).collect();
            let atom = random_atom(&mut r, false);
            rules.push(Rule::fact(ground(&atom, &env)));
        }
        for _ in 0..1 + r.next(3) {
            let mut body: Vec<Atom> = (0..1 + r.next(3)).map(|_| random_condition(&mut r)).collect();
            let head: Vec<Atom> = (0..1 + r.next(2)).map(|_| random_atom(&mut r, true)).collect();
            // An unsafe rule gets more atoms until it is safe.
            loop {
                let rule = Rule::implies(head.clone(), body.clone());
                let valid = document(vec![rule.clone()]).validate();
                assert_eq!(valid.is_ok(), safe(&rule), "round {round}: {rule:?} {valid:?}");
                if valid.is_ok() {
                    break rules.push(rule);
                }
                refused += 1;
                body.insert(r.next(body.len() + 1), random_atom(&mut r, false));
            }
        }
        let d = document(rules);
        let mut open = false;
        let facts = model(&d.rules, &mut open);
        let given: Vec<_> = d.rules.iter().filter(|r| r.body.is_empty()).cloned().collect();
        derived += usize::from(facts.len() > model(&given, &mut false).len());
        assert_eq!(closure(&d), stored(facts.clone()), "round {round}: {d:?}");

        // A question without local constants, which would be others.
        let ask: Vec<Atom> = (0..1 + r.next(2)).map(|_| random_condition(&mut r)).collect();
        let goal = Rule::implies(vec![relation("goal", &[])], ask.clone());
        if !safe(&goal) || format!("{ask:?}").contains("#local") {
            continue;
        }
        let mut with = d.rules.clone();
        with.push(goal);
        let truth = model(&with, &mut open).len() > facts.len();
        let answer = asks(&d, &[&ask]);
        *answers.entry(answer).or_insert(0) += 1;
        // Other IRIs instead of `a` and `p` change nothing, whatever they mean in N3.
        let names = [r.next(N3_NAMES.len()), r.next(N3_NAMES.len() - 1)];
        let mut rename = |t: &Term| renamed(t, &[N3_NAMES[names[0]], N3_NAMES[(names[0] + names[1] + 1) % N3_NAMES.len()]]);
        let other = document(d.rules.iter().map(|r| in_rule(r, &mut rename)).collect());
        let other_ask: Vec<Atom> = ask.iter().map(|a| in_atom(a, &mut rename)).collect();
        assert_eq!(asks(&other, &[&other_ask]), answer, "round {round}: {other_ask:?} of {other:?}");
        match answer {
            Some(answer) => assert_eq!(answer, truth, "round {round}: {ask:?} of {d:?}"),
            None => assert!(open && !truth, "round {round}: {ask:?} of {d:?}"),
        }
    }
    assert!(refused > rounds / 10 && derived > rounds / 10, "{refused} {derived}");
    assert!(answers.values().all(|&n| n > rounds / 50) && answers.len() == 3, "{answers:?}");
}

/// IRIs that N3 rules read in a way of their own.
const N3_NAMES: [&str; 7] = [
    "http://www.w3.org/1999/02/22-rdf-syntax-ns#first",
    "http://www.w3.org/1999/02/22-rdf-syntax-ns#rest",
    "http://www.w3.org/1999/02/22-rdf-syntax-ns#nil",
    "http://www.w3.org/2000/10/swap/math#greaterThan",
    "http://www.w3.org/2000/10/swap/list#in",
    "http://www.w3.org/2000/10/swap/log#implies",
    "http://www.w3.org/2007/rif-builtin-function#numeric-add",
];

/// `t` with the `names` instead of `a` and `p`.
fn renamed(t: &Term, names: &[&str; 2]) -> Term {
    let each = |items: &[Term]| items.iter().map(|t| renamed(t, names)).collect();
    match t {
        Term::Iri(_) if *t == iri("a") => Term::Iri(names[0].into()),
        Term::Iri(_) if *t == iri("p") => Term::Iri(names[1].into()),
        Term::List(items) => Term::List(each(items)),
        Term::External { op, args } => Term::External { op: *op, args: each(args) },
        other => other.clone(),
    }
}

/// A rule with `f` applied to its terms.
fn in_rule(rule: &Rule, f: &mut impl FnMut(&Term) -> Term) -> Rule {
    let mut all = |atoms: &[Atom]| atoms.iter().map(|a| in_atom(a, f)).collect();
    Rule { head: all(&rule.head), body: all(&rule.body) }
}

/// An atom with `f` applied to its terms.
fn in_atom(a: &Atom, f: &mut impl FnMut(&Term) -> Term) -> Atom {
    match a {
        Atom::Frame { obj, pred, val } => Atom::Frame { obj: f(obj), pred: f(pred), val: f(val) },
        Atom::Member { obj, class } => Atom::Member { obj: f(obj), class: f(class) },
        Atom::Subclass { sub, sup } => Atom::Subclass { sub: f(sub), sup: f(sup) },
        Atom::Equal { left, right } => Atom::Equal { left: f(left), right: f(right) },
        Atom::Relation { name, args } => Atom::Relation { name: f(name), args: args.iter().map(f).collect() },
        Atom::Builtin { op, args } => Atom::Builtin { op: *op, args: args.iter().map(f).collect() },
    }
}

fn random_constant(r: &mut Random) -> Term {
    let all = domain();
    // Mostly numbers, so that calls have values.
    all[if r.next(2) == 0 { all.len() - 1 - r.next(3) } else { r.next(all.len()) }].clone()
}

fn ground(a: &Atom, env: &BTreeMap<&str, Term>) -> Atom {
    let g = |t: &Term| match t {
        Term::Var(v) => env[v.as_str()].clone(),
        other => other.clone(),
    };
    match a {
        Atom::Frame { obj, pred, val } => Atom::Frame { obj: g(obj), pred: pred.clone(), val: g(val) },
        Atom::Member { obj, class } => Atom::Member { obj: g(obj), class: class.clone() },
        Atom::Relation { name, args } => Atom::Relation { name: name.clone(), args: args.iter().map(g).collect() },
        other => other.clone(),
    }
}
