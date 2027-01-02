//! Built-ins of N3 rules that give a variable its value from the other side of the
//! statement: `log:equalTo`, `list:append`, `list:memberAt`, and `list:remove` beside them.
//! The answers were checked against the EYE reasoner.

use sparq_reason::n3::{
    reason_n3, reason_n3_proof, reason_n3_terms, reason_n3_terms_with_limits, ClosureLimits, NegationCycles,
    Term,
};

const PREFIXES: &str = "@prefix : <http://ex/> .\n\
    @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
    @prefix math: <http://www.w3.org/2000/10/swap/math#> .\n\
    @prefix list: <http://www.w3.org/2000/10/swap/list#> .\n";

fn show(t: &Term) -> String {
    match t {
        Term::Iri(iri) => iri.replace("http://ex/", ":"),
        Term::Lit(text, _, _) => text.clone(),
        Term::List(items) => format!("({})", items.iter().map(show).collect::<Vec<_>>().join(" ")),
        other => format!("{other:?}"),
    }
}

/// The values of `?r :is ?x` that `doc` derives for each `r` in `:c0`, `:c1`, …, sorted.
fn derived(doc: &str, calls: usize) -> Vec<Vec<String>> {
    let closure = reason_n3_terms(&format!("{PREFIXES}{doc}"), None).expect("the document is read");
    (0..calls)
        .map(|i| {
            let me = Term::Iri(format!("http://ex/c{i}"));
            let mut found: Vec<String> =
                closure.derived.iter().filter(|t| t[0] == me).map(|t| show(&t[2])).collect();
            found.sort();
            found
        })
        .collect()
}

/// Each case is a premise and the values that it gives to `out`, sorted.
fn check(out: &str, cases: &[(&str, &[&str])]) {
    let doc: String = cases
        .iter()
        .enumerate()
        .map(|(i, (premise, _))| format!("{{ {premise} }} => {{ :c{i} :is {out} }} .\n"))
        .collect();
    for ((premise, wanted), got) in cases.iter().zip(derived(&doc, cases.len())) {
        assert_eq!(got, *wanted, "{premise}");
    }
}

/// A repeatable stream of numbers.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % n
    }

    /// A list of up to `longest` of three terms.
    fn list(&mut self, longest: usize) -> Vec<&'static str> {
        (0..self.below(longest + 1)).map(|_| [":a", ":b", ":c"][self.below(3)]).collect()
    }
}

fn written(items: &[&str]) -> String {
    format!("({})", items.join(" "))
}

/// `log:equalTo` gives the variables of one side their values from the other.
#[test]
fn equality_binds_the_variables_of_either_side() {
    check(
        "(?x ?y)",
        &[
            ("?x log:equalTo :a. ?y log:equalTo ?x", &["(:a :a)"]),
            (":a log:equalTo ?x. (?x ?x) log:equalTo ?y", &["(:a (:a :a))"]),
            ("(?x (?y 3)) log:equalTo (1 (2 3))", &["(1 2)"]),
            ("(1 (2 3)) log:equalTo (?x (?y 3))", &["(1 2)"]),
            ("(?x ?y ?x) log:equalTo (1 2 1)", &["(1 2)"]),
            // One variable has one value.
            ("(?x ?y ?x) log:equalTo (1 2 3)", &[]),
            ("(?x ?y) log:equalTo (1 2 3)", &[]),
            ("(?x ?y 4) log:equalTo (1 2 3)", &[]),
            // The terms have to be the same, and 1 and 1.0 are not.
            ("(?x ?y 1.0) log:equalTo (1 2 1)", &[]),
        ],
    );
}

/// Neither side has a value: there is nothing to take one from.
#[test]
fn equality_needs_one_side_with_a_value() {
    check(
        "1",
        &[
            ("?x log:equalTo ?y", &[]),
            ("(?x 2) log:equalTo (1 ?y)", &[]),
            ("?x log:equalTo ?x", &["1"]),
            // The others only compare.
            ("?x log:notEqualTo :a", &[]),
        ],
    );
}

/// Variables inside a quoted formula are compared, not bound: its statements have no order,
/// so that one formula could give them several values.
#[test]
fn equality_binds_nothing_inside_a_formula() {
    check(
        "1",
        &[
            ("{ ?x :p :b } log:equalTo { :a :p :b }", &[]),
            ("(?y { ?x :p :b }) log:equalTo (1 { :a :p :b })", &[]),
            ("?x log:equalTo { :a :p :b }. ?x log:includes { :a :p :b }", &["1"]),
            // A universal that the formula declares is a part of it, and needs no value.
            ("?x log:equalTo { @forAll :z. :z :p :b }. ?x log:equalTo { @forAll :z. :z :p :b }", &["1"]),
            ("?x log:equalTo { @forAll :z. :z :p :b }. ?x log:equalTo :a", &[]),
        ],
    );
}

/// Where another statement gives the variable its values, `log:equalTo` picks among them,
/// wherever it stands in the premise.
#[test]
fn equality_after_a_join_is_a_filter() {
    let facts = ":s :p :a , :b . :t :p :b .\n";
    let premises = [
        "?s :p ?v. ?v log:equalTo :b",
        "?v log:equalTo :b. ?s :p ?v",
        "?w log:equalTo ?v. ?s :p ?v. ?w log:equalTo :b",
    ];
    let mut doc = String::from(facts);
    for (i, premise) in premises.iter().enumerate() {
        doc.push_str(&format!("{{ {premise} }} => {{ :c{i} :is ?s }} .\n"));
    }
    assert_eq!(derived(&doc, premises.len()), vec![vec![":s", ":t"]; 3]);
}

/// A value found by `log:equalTo` is an input of the built-ins that wait for it, and a rule
/// that uses one has a proof.
#[test]
fn a_bound_value_goes_on_to_the_next_builtin() {
    let doc = format!(
        "{PREFIXES}{{ (?x 2) math:sum ?y. ?x log:equalTo 3 }} => {{ :s :is ?y }} .\n\
         {{ ?z :twice ?w }} <= {{ ?w log:equalTo (?z ?z) }} .\n\
         {{ :a :twice ?w }} => {{ :s :pair ?w }} .\n"
    );
    let closure = reason_n3_terms(&doc, None).expect("the document is read");
    let mut found: Vec<String> = closure.derived.iter().map(|t| show(&t[2])).collect();
    found.sort();
    assert_eq!(found, ["(:a :a)", "5"]);
    let mut dict = sparq_core::dict::Dict::new();
    let (facts, steps) = reason_n3_proof(&mut dict, &doc).expect("the document has a proof");
    assert_eq!(facts.len(), reason_n3(&mut sparq_core::dict::Dict::new(), &doc).unwrap().len());
    assert!(steps.len() >= 2, "{} steps", steps.len());
}

/// `list:append` with parts that have no value gives every way to cut the list.
#[test]
fn append_cuts_a_list_into_its_parts() {
    check(
        "(?x ?y)",
        &[
            ("(?x ?y) list:append (1 2)", &["(() (1 2))", "((1 2) ())", "((1) (2))"]),
            ("(?x ?y) list:append ()", &["(() ())"]),
            ("(?x (2) ?y) list:append (1 2 3)", &["((1) (3))"]),
            ("(?x (2) ?y) list:append (2 1 2)", &["(() (1 2))", "((2 1) ())"]),
            ("(?x (4) ?y) list:append (1 2 3)", &[]),
            ("?y log:equalTo (3). (?x ?y) list:append (1 2 3)", &["((1 2) (3))"]),
            // Variables inside a part.
            ("((?x) (?y)) list:append (1 2)", &["(1 2)"]),
            ("((?x) (?y)) list:append (1 2 3)", &[]),
            ("((?x) ?y) list:append (1 2 3)", &["(1 (2 3))"]),
            ("((?x ?x) ?y) list:append (1 2 3)", &[]),
        ],
    );
    check(
        "?x",
        &[
            ("(?x ?x) list:append (1 2 1 2)", &["(1 2)"]),
            ("(?x ?x) list:append (1 2 1)", &[]),
            ("(?x) list:append (1 2)", &["(1 2)"]),
            ("(?x 1) list:append (1 2)", &[]),
            ("(?x) list:append 1", &[]),
            ("(?x) list:append ?y", &[]),
            // The list that is cut needs its values first, so that no list is a part of
            // itself.
            ("(?x) list:append (?x)", &[]),
            ("(?x ?y) list:append (?y ?x)", &[]),
            ("(?x (3)) list:append (1 ?y)", &[]),
            ("(?x (3)) list:append (1 ?y). ?y log:equalTo 3", &["(1)"]),
            // Atoms that wait for the part may stand before the statement that gives it.
            ("?y list:length 2. (?y ?x) list:append (1 2 3). ?x list:length ?n", &["(3)"]),
            ("?x list:first ?n. (?x (2)) list:append (1 2)", &["(1)"]),
        ],
    );
}

/// The parts and the whole may be lists that the facts describe with `rdf:first` and
/// `rdf:rest`.
#[test]
fn append_and_remove_read_lists_in_the_facts() {
    let doc = "@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n\
        :l rdf:first 1 ; rdf:rest :m . :m rdf:first 2 ; rdf:rest rdf:nil .\n\
        { (?x :m) list:append :l } => { :c0 :is ?x } .\n\
        { (:l 2) list:remove ?x } => { :c1 :is ?x } .\n\
        { (:l 1) list:memberAt ?x } => { :c2 :is ?x } .\n\
        { (?x ?y) list:append :l } => { :c3 :is ?x } .\n\
        :t :end :m . { :t :end ?m . (?x ?m) list:append :l } => { :c4 :is ?x } .\n\
        { ?x log:equalTo (1). (?x (2)) list:append :l } => { :c5 :is ?x } .\n\
        { ?x log:equalTo (1). (?x) list:append :l } => { :c6 :is ?x } .\n\
        { ?x log:equalTo 3. ((1 3 2) ?x) list:remove :l } => { :c7 :is ?x } .\n\
        { ?x log:equalTo 2. ((1 3 2) ?x) list:remove :l } => { :c8 :is ?x } .\n\
        { ?x log:equalTo (). (?x) list:append rdf:nil } => { :c9 :is ?x } .\n\
        { ?x log:equalTo (). (?x) list:append :t } => { :c10 :is ?x } .\n";
    let wanted: [&[&str]; 11] = [
        &["(1)"],
        &["(1)"],
        &["2"],
        &["()", "(1 2)", "(1)"],
        &["(1)"],
        &["(1)"],
        &[],
        &["3"],
        &[],
        &["()"],
        &[],
    ];
    assert_eq!(derived(doc, wanted.len()), wanted);
}

/// `list:memberAt` counts from 0 and finds the member, the index or both.
#[test]
fn member_at_finds_members_and_indices() {
    check(
        "?x",
        &[
            ("((:a :b :c) 0) list:memberAt ?x", &[":a"]),
            ("((:a :b :c) 2) list:memberAt ?x", &[":c"]),
            ("((:a :b :c) 3) list:memberAt ?x", &[]),
            ("((:a :b :c) -1) list:memberAt ?x", &[]),
            ("((:a :b :a) ?x) list:memberAt :a", &["0", "2"]),
            ("((:a :b) ?i) list:memberAt ?v. (?i ?v) log:equalTo ?x", &["(0 :a)", "(1 :b)"]),
            ("(((1 2) (3 2)) 1) list:memberAt (?x 2)", &["3"]),
            // The pair itself may be the value of a variable.
            ("?p log:equalTo ((:a :b) 1). ?p list:memberAt ?x", &[":b"]),
            // The list may come later.
            ("(?l 0) list:memberAt ?x. ?l log:equalTo (:a :b)", &[":a"]),
            ("((:a :b) 0 1) list:memberAt ?x", &[]),
            ("(:a 0) list:memberAt ?x", &[]),
            (":a list:memberAt ?x", &[]),
        ],
    );
}

/// `list:remove` takes out every member that is the given term.
#[test]
fn remove_takes_out_every_occurrence() {
    check(
        "?x",
        &[
            ("((1 2 1 3) 1) list:remove ?x", &["(2 3)"]),
            ("((1 1) 1) list:remove ?x", &["()"]),
            ("(() 1) list:remove ?x", &["()"]),
            ("((1 2) 1.0) list:remove ?x", &["(1 2)"]),
            ("((1 (1) 2) (1)) list:remove ?x", &["(1 2)"]),
            ("((1 2) 1) list:remove (?x)", &["2"]),
            ("((1 2)) list:remove ?x", &[]),
            ("((1 2) 1 2) list:remove ?x", &[]),
            ("(1 1) list:remove ?x", &[]),
            // Without the item's value nobody can say what stays.
            ("((1 2) ?x) list:remove (?x 2)", &[]),
            ("((1 2) ?y) list:remove ?x", &[]),
            ("((1 ?y) 1) list:remove ?x", &[]),
            ("((1 (?y 2)) (1)) list:remove ?l. ?l list:length ?x", &["2"]),
            ("((1 2) ?y) list:remove ?x. ?y log:equalTo 2", &["(1)"]),
        ],
    );
}

/// Random lists: the cuts, the members and the removed items are what the lists say.
#[test]
fn random_lists_agree_with_the_definition() {
    let mut rng = Rng(7);
    let (mut doc, mut wanted) = (String::new(), Vec::new());
    for i in 0..150 {
        let whole = rng.list(6);
        let (premise, mut answers) = match rng.below(3) {
            0 => {
                let middle = rng.list(2);
                let cuts = (0..=whole.len()).filter(|&at| whole[at..].starts_with(&middle)).map(|at| {
                    format!("({} {})", written(&whole[..at]), written(&whole[at + middle.len()..]))
                });
                (format!("(?a {} ?b) list:append {}", written(&middle), written(&whole)), cuts.collect())
            }
            1 => {
                let members = whole.iter().enumerate().map(|(at, m)| format!("({at} {m})"));
                (format!("({} ?a) list:memberAt ?b", written(&whole)), members.collect::<Vec<_>>())
            }
            _ => {
                let gone = [":a", ":b", ":c"][rng.below(3)];
                let kept: Vec<&str> = whole.iter().copied().filter(|m| *m != gone).collect();
                let premise = format!("({} {gone}) list:remove ?a. ?b log:equalTo 1", written(&whole));
                (premise, vec![format!("({} 1)", written(&kept))])
            }
        };
        answers.sort();
        doc.push_str(&format!("{{ {premise} }} => {{ :c{i} :is (?a ?b) }} .\n"));
        wanted.push(answers);
    }
    let got = derived(&doc, wanted.len());
    for (i, (got, wanted)) in got.iter().zip(&wanted).enumerate() {
        assert_eq!(got, wanted, "{}", doc.lines().nth(i).unwrap());
    }
}

/// The parts of all cuts of one list together count as one derived term, and as rows of
/// the round's work.
#[test]
fn the_cuts_of_a_long_list_are_counted() {
    let items: Vec<String> = (0..200).map(|i| i.to_string()).collect();
    let doc = format!(
        "{PREFIXES}{{ (?x ?y) list:append ({}) }} => {{ :s :is ?x }} .\n",
        items.join(" ")
    );
    let run = |limits: ClosureLimits| {
        reason_n3_terms_with_limits(&doc, None, None, NegationCycles::Reject, limits).map(|c| c.derived.len())
    };
    let mut limits = ClosureLimits::default();
    limits.max_term_bytes = 8 << 20;
    assert_eq!(run(limits), Ok(201));
    limits.max_term_bytes = 1 << 18;
    run(limits).expect_err("the parts pass the limit together");
    let mut limits = ClosureLimits::default();
    limits.max_join_rows = 100;
    run(limits).expect_err("the cuts are rows");
}

/// What `list:remove` leaves is measured, not the list it starts from.
#[test]
fn a_big_removed_item_does_not_count() {
    let [x, y] = ["x", "y"].map(|c| c.repeat(3 << 10));
    let doc = format!(
        "{PREFIXES}@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n\
         :l rdf:first \"{x}\" ; rdf:rest :m . :m rdf:first \"{y}\" ; rdf:rest rdf:nil .\n\
         {{ (:l \"{x}\") list:remove ?r }} => {{ :s :is ?r }} .\n"
    );
    let mut limits = ClosureLimits::default();
    limits.max_term_bytes = 4 << 10;
    let closure = reason_n3_terms_with_limits(&doc, None, None, NegationCycles::Reject, limits)
        .expect("the result fits");
    assert_eq!(closure.derived.iter().map(|t| show(&t[2])).collect::<Vec<_>>(), [format!("({y})")]);
}

/// Even when no member could match, the removal argument must have a value.
#[test]
fn removal_waits_for_the_item_on_empty_lists() {
    check(
        "?x",
        &[
            ("(() ?y) list:remove ?x", &[]),
            ("(() (1 ?y)) list:remove ?x", &[]),
            ("(() ?y) list:remove ?x. ?y log:equalTo 2", &["()"]),
            ("(() 2) list:remove ?x", &["()"]),
        ],
    );
}
