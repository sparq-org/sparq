//! `{ … } => false`: a document says what must not hold. The run fails when the premise
//! holds in the closure, and otherwise the statement changes nothing. EYE calls the error
//! an inference fuse. The answers for the documents here are those of the EYE reasoner,
//! except where a test says so.

use std::collections::BTreeSet;

use sparq_core::dict::Dict;
use sparq_reason::n3::{
    reason_n3, reason_n3_pass_all, reason_n3_proof, reason_n3_proof_run, reason_n3_query,
    reason_n3_query_terms, reason_n3_stratified, reason_n3_terms, reason_n3_terms_with_limits,
    ClosureLimits, NegationCycles, RuleVars, Term,
};
use sparq_reason::{MaterializedN3Graph, N3Mode};

const PREFIXES: &str = "@prefix : <http://ex/> .\n\
    @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
    @prefix math: <http://www.w3.org/2000/10/swap/math#> .\n";
const FUSE: &str = "n3: inference fuse: a rule concludes false, and its premise holds: ";

/// The derived facts of a document whose fuses don't fire, or the premise in the error.
fn run(doc: &str) -> Result<BTreeSet<String>, String> {
    let short = |s: &str| s.replace("http://ex/", "");
    match reason_n3_terms(&format!("{PREFIXES}{doc}"), None) {
        Ok(closure) => Ok(closure
            .derived
            .iter()
            .map(|t| {
                let [s, p, o] = t.each_ref().map(|t| short(&sparq_reason::n3::serialize::display_lossy(t)));
                format!("{s} {p} {o}")
            })
            .collect()),
        Err(e) => Err(short(e.strip_prefix(FUSE).unwrap_or_else(|| panic!("{doc}: {e}")))),
    }
}

fn fires(doc: &str, premise: &str) {
    assert_eq!(run(doc), Err(premise.into()), "{doc}");
}

fn derives(doc: &str, facts: &[&str]) {
    assert_eq!(run(doc), Ok(facts.iter().map(|f| f.to_string()).collect()), "{doc}");
}

#[test]
fn a_premise_that_holds_stops_the_run() {
    fires(":a :p :b. {?x :p :b} => false.", "{ <a> <p> <b> }");
    // The premise holds only after other rules ran.
    fires(":a :p :b. {?x :p ?y} => {?y :q ?x}. {?x :q :a} => false.", "{ <b> <q> <a> }");
    fires(":a :p :b. {?y :r ?x} <= {?x :p ?y}. {?z :r :a} => false.", "{ <b> <r> <a> }");
    // A blank node in the premise stands for any term.
    fires(":a :p :b. {_:x :p :b} => false.", "{ <a> <p> <b> }");
    fires(
        ":a :p 3. {?x :p ?n. ?n math:greaterThan 2} => false.",
        "{ <a> <p> \"3\"^^<http://www.w3.org/2001/XMLSchema#integer> . \
         \"3\"^^<http://www.w3.org/2001/XMLSchema#integer> \
         <http://www.w3.org/2000/10/swap/math#greaterThan> \
         \"2\"^^<http://www.w3.org/2001/XMLSchema#integer> }",
    );
    // Written the other way round, which EYE doesn't read.
    fires(":a :p :b. false <= {:a :p ?x}.", "{ <a> <p> <b> }");
    // The empty premise always holds. EYE leaves this statement out.
    fires("{} => false.", "{}");
    fires("true => false. {:a :p :b} => {:c :d :e}.", "{}");
}

#[test]
fn a_premise_that_does_not_hold_changes_nothing() {
    derives(":a :p :b. {?x :p :c} => false. {?x :p ?y} => {?y :q ?x}.", &["<b> <q> <a>"]);
    derives(":a :p :b. {?x :p ?y. ?y :p ?x} => false.", &[]);
    derives(":a :p 1. {?x :p ?n. ?n math:greaterThan 2} => false.", &[]);
    // One blank node is one term, also in a premise.
    derives(":a :p :b. :b :p :c. {_:x :p _:x} => false.", &[]);
}

/// The other rules with a boolean side say nothing, or never apply.
#[test]
fn rules_that_can_do_nothing_are_left_out() {
    for rule in [
        "{?x :p :b} => true.",
        "{?x :p :b} => {}.",
        "false => {:a :p :c}.",
        "{:a :p :c} <= false.",
        "true <= {?x :p :b}.",
        "false => false.",
        "false => true.",
    ] {
        derives(&format!(":a :p :b. {rule} {{?x :p ?y}} => {{?y :q ?x}}."), &["<b> <q> <a>"]);
        let mut dict = Dict::new();
        let closure = reason_n3(&mut dict, &format!("{PREFIXES}:a :p :b. {rule}")).expect(rule);
        assert_eq!(closure.len(), 1, "{rule}");
    }
}

/// Only the boolean is a conclusion of this kind, and only in a rule of the document.
#[test]
fn other_statements_stay_facts() {
    for fact in ["{:a :p :b} => \"false\".", "{:a :p :b} => :c.", ":c => false.", ":s :says {{:a :p :b} => false}."] {
        let doc = format!("{PREFIXES}:a :p :b. {fact}");
        let closure = reason_n3_terms(&doc, None).expect(fact);
        assert_eq!(closure.facts.len(), 2, "{fact}");
    }
}

/// A rule that asks for such statements finds them, and one that asks for any statement
/// doesn't.
#[test]
fn other_rules_can_ask_for_the_statement() {
    let facts = ":a :p :b. {:x :y :z} => false. {:x :y :z} => false. {:x :y :w} => true. ";
    derives(&format!("{facts} {{?p log:implies false}} => {{:s :is ?p}}."), &["<s> <is> { <x> <y> <z> . }"]);
    derives(
        &format!("{facts} {{{{:x :y ?w}} log:implies ?q}} => {{?w :gives ?q}}."),
        &[
            "<w> <gives> \"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>",
            "<z> <gives> \"false\"^^<http://www.w3.org/2001/XMLSchema#boolean>",
        ],
    );
    derives(&format!("{facts} {{?s ?p ?o}} => {{?o :of ?s}}."), &["<b> <of> <a>", "<a> <of> <b>"]);
    // The answer can be written with ids, although the statement can't.
    let doc = format!("{PREFIXES}{facts} {{?p log:implies false}} => {{:s :has :limits}}.");
    assert_eq!(reason_n3(&mut Dict::new(), &doc).map(|c| c.len()), Ok(2));
    assert_eq!(reason_n3_proof(&mut Dict::new(), &doc).map(|c| c.0.len()), Ok(2));
    let query = format!("{PREFIXES}{{?p log:implies false}} => {{:s :is ?p}}.");
    assert_eq!(reason_n3_query_terms(&format!("{PREFIXES}{facts}"), &query).map(|c| c.len()), Ok(1));
}

/// A negation in the premise reads the finished closure.
#[test]
fn a_negated_premise_waits_for_the_other_rules() {
    let rules = ":a :p :b. {?x :p ?y. ?SCOPE log:notIncludes {?y :q ?x}} => false.";
    fires(
        rules,
        "{ <a> <p> <b> . ?SCOPE <http://www.w3.org/2000/10/swap/log#notIncludes> { <b> <q> <a> . } }",
    );
    derives(&format!("{rules} {{?x :p ?y}} => {{?y :q ?x}}."), &["<b> <q> <a>"]);
}

/// So does one with the universals of a premise, which keeps fewer values of a row.
#[test]
fn a_premise_with_universals_shows_its_values() {
    let facts = "@forAll :u. :u :p :b. :b :q :c.";
    fires(&format!("{facts} {{@forAll :x. :x :p ?y. ?y :q ?z}} => false."), "{ ?u <p> <b> . <b> <q> <c> }");
}

/// A proof names the statement as the rule that it is.
#[cfg(feature = "explain")]
#[test]
fn a_proof_names_the_statement() {
    let rules = format!("{PREFIXES}{{?p log:implies false. :a :p ?o}} => {{?o :never ?p}}. {{:x :y :z}} => false.");
    let iri = |l: &str| sparq_reason::n3::Term::Iri(format!("http://ex/{l}"));
    let g = sparq_reason::MaterializedN3Graph::new(&rules, &[["a", "p", "b"].map(iri)]).unwrap();
    let fact = g.closure().into_iter().find(|t| t[1] == iri("never")).unwrap();
    let proof = g.why(&fact).unwrap().to_text().replace("http://ex/", "");
    assert_eq!(
        proof,
        "#2 <b> <never> { <x> <y> <z> . }  [n3-rule-0]\n  \
         #0 { <x> <y> <z> . } <http://www.w3.org/2000/10/swap/log#implies> \
         \"false\"^^<http://www.w3.org/2001/XMLSchema#boolean>  [asserted]\n  \
         #1 <a> <p> <b>  [asserted]\n"
    );
}

/// The message names the same values in every run, and shows a long premise in part.
#[test]
fn the_message_is_short_and_repeatable() {
    let facts: String = (0..60).map(|i| format!(":s{i:02} :p :o{i:02}. ")).collect();
    fires(&format!("{facts} {{?x :p ?y}} => false."), "{ <s00> <p> <o00> }");
    let long = "é".repeat(50_000);
    let e = run(&format!(":a :p \"{long}\". {{?x :p ?y}} => false.")).unwrap_err();
    assert!(e.starts_with("{ <a> <p> \"éé") && e.ends_with("é… }"), "{}", &e[..40]);
    assert!(e.chars().count() < 2100);
}

/// Every way to run a document reads its fuses.
#[test]
fn every_entry_point_reads_a_fuse() {
    let doc = |b: &str| format!("{PREFIXES}:a :p :{b}. {{?x :p :b}} => false. {{?x :p ?y}} => {{?y :q ?x}}.");
    let query = "@prefix : <http://ex/> . {?x :q ?y} => {?y :r ?x}.";
    type Entry<'a> = (&'a str, Box<dyn Fn(&str) -> Result<usize, String>>);
    let entries: [Entry; 9] = [
        ("reason_n3", Box::new(|d| reason_n3(&mut Dict::new(), d).map(|c| c.len()))),
        ("terms", Box::new(|d| reason_n3_terms(d, None).map(|c| c.facts.len()))),
        ("proof", Box::new(|d| reason_n3_proof(&mut Dict::new(), d).map(|c| c.0.len()))),
        ("proof run", Box::new(|d| reason_n3_proof_run(&mut Dict::new(), d).map(|c| c.closure.len()))),
        ("query terms", Box::new(move |d| reason_n3_query_terms(d, query).map(|c| c.len() + 1))),
        ("query", Box::new(move |d| reason_n3_query(&mut Dict::new(), d, query).map(|c| c.len() + 1))),
        ("pipeline", Box::new(|d| reason_n3_stratified(&mut Dict::new(), &[d]).map(|c| c.facts.len()))),
        ("pass all", Box::new(|d| reason_n3_pass_all(d, RuleVars::N3).map(|t| t.matches(" .\n").count().min(2)))),
        ("incremental", Box::new(|d| MaterializedN3Graph::new(d, &[]).map(|g| g.len()))),
    ];
    for (name, entry) in &entries {
        assert_eq!(entry(&doc("c")), Ok(2), "{name}");
        let e = entry(&doc("b")).expect_err(name);
        let wanted = format!("{FUSE}{{ <http://ex/a> <http://ex/p> <http://ex/b> }}");
        assert!(e.starts_with(&wanted), "{name}: {e}");
    }
}

/// A fuse belongs to the rules of its document: a later one of a pipeline doesn't apply it.
#[test]
fn a_fuse_of_an_earlier_document_is_spent() {
    let first = format!("{PREFIXES}:a :p :b. {{?x :q ?y}} => false.");
    let second = format!("{PREFIXES}{{?x :p ?y}} => {{?y :q ?x}}.");
    let closed = reason_n3_stratified(&mut Dict::new(), &[&first, &second]).expect("no fuse fires");
    assert_eq!(closed.facts.len(), 2);
    let e = reason_n3_stratified(&mut Dict::new(), &[&second, &first, &first, &second]);
    assert!(e.is_ok(), "{:?}", e.err());
    let e = reason_n3_stratified(&mut Dict::new(), &[&first, &second, &first]).err().expect("it fires");
    assert!(e.starts_with(FUSE), "{e}");
}

/// The document as text keeps the statement, and can be reasoned over again.
#[test]
fn the_pass_all_text_keeps_the_statement() {
    let doc = format!("{PREFIXES}:a :p :c. {{?x :p :b}} => false. {{?x :p ?y}} => {{?y :q ?x}}.");
    let text = reason_n3_pass_all(&doc, RuleVars::N3).expect("no fuse fires");
    assert!(text.contains("#implies> \"false\"^^"), "{text}");
    assert_eq!(reason_n3_pass_all(&text, RuleVars::N3).as_ref(), Ok(&text));
    assert!(reason_n3_pass_all(&format!("{text}<http://ex/a> <http://ex/p> <http://ex/b> ."), RuleVars::N3)
        .is_err_and(|e| e.starts_with(FUSE)));
}

/// An incremental graph fails closed while a fuse fires, and recovers.
#[test]
fn an_incremental_graph_recovers() {
    let iri = |l: &str| Term::Iri(format!("http://ex/{l}"));
    let rules = format!("{PREFIXES}{{?x :q :a}} => false. {{?x :p ?y}} => {{?y :q ?x}}.");
    let good = [iri("c"), iri("p"), iri("d")];
    let bad = [iri("a"), iri("p"), iri("b")];
    let mut g = MaterializedN3Graph::new(&rules, std::slice::from_ref(&good)).expect("no fuse fires");
    assert_eq!(g.mode(), N3Mode::Fallback);
    let inferred = [iri("d"), iri("q"), iri("c")];
    let visible = |graph: &MaterializedN3Graph, expected: &[[Term; 3]]| {
        let facts = graph.closure();
        assert_eq!(facts.len(), expected.len(), "{facts:?}");
        assert!(expected.iter().all(|t| facts.contains(t)));
    };
    visible(&g, &[good.clone(), inferred.clone()]);
    assert_eq!(g.base_len(), 1);
    assert_eq!(g.stratification_warning(), None);
    g.insert(std::slice::from_ref(&bad));
    assert!(g.stratification_warning().is_some_and(|w| w.starts_with(FUSE)));
    visible(&g, &[good.clone(), bad.clone()]);
    assert_eq!(g.base_len(), 2);
    assert!(!g.contains(&inferred), "nothing is derived");
    g.delete(std::slice::from_ref(&bad));
    assert_eq!(g.stratification_warning(), None);
    visible(&g, &[good, inferred]);
    assert_eq!(g.base_len(), 1);
    g.insert(std::slice::from_ref(&bad));
    assert!(g.stratification_warning().is_some_and(|w| w.starts_with(FUSE)));
}

/// A run that passes its limits says so, also when it has a fuse.
#[test]
fn a_limit_is_reported_before_a_fuse() {
    let doc = format!("{PREFIXES}:a :n 0. {{?x :n ?i. (?i 1) math:sum ?j}} => {{?x :n ?j}}. {{?x :n 90}} => false.");
    let run = |rounds| {
        let mut limits = ClosureLimits::default();
        limits.max_rounds = rounds;
        reason_n3_terms_with_limits(&doc, None, None, NegationCycles::Reject, limits).err().expect("it fails")
    };
    assert!(run(50).contains("limit exceeded"), "{}", run(50));
    assert!(run(500).starts_with(FUSE), "{}", run(500));
}

/// Random rules and facts: a fuse fires exactly where the same premise makes an ordinary
/// rule fire, and otherwise the closure is that of the document without it.
#[test]
fn random_documents_agree_with_an_ordinary_rule() {
    let mut state = 11u64;
    let mut below = move |n: usize| {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as usize % n
    };
    let (mut fired, mut quiet) = (0, 0);
    for _ in 0..400 {
        let mut atom = |terms: &[&str]| {
            format!("{} :p{} {}. ", terms[below(terms.len())], below(4), terms[below(terms.len())])
        };
        let facts: String = (0..5).map(|_| atom(&[":a", ":b", ":c", ":d"])).collect();
        let mut rules = String::new();
        for _ in 0..3 {
            let premise = atom(&["?x", "?y"]) + &atom(&["?y", "?z"]);
            rules.push_str(&format!("{{?x ?u ?y. ?y ?v ?z. {premise}}} => {{{}}}.\n", atom(&["?x", "?z"])));
        }
        let premise = atom(&["?x", "?y", ":a"]) + &atom(&["?y", "_:n", ":b"]);
        let doc = format!("{PREFIXES}{facts}\n{rules}");
        let ordinary = reason_n3_terms(&format!("{doc}{{{premise}}} => {{:the :premise :holds}}."), None).unwrap();
        let holds = ordinary.facts.iter().any(|t| t[1] == Term::Iri("http://ex/premise".into()));
        let fused = format!("{doc}{{{premise}}} => false.");
        let ids = reason_n3(&mut Dict::new(), &fused);
        match reason_n3_terms(&fused, None) {
            Err(e) => {
                assert!(holds, "{fused}\n{e}");
                assert!(e.starts_with(FUSE), "{e}");
                assert_eq!(ids, Err(e));
                fired += 1;
            }
            Ok(closure) => {
                assert!(!holds, "{fused}");
                let set = |c: Vec<[Term; 3]>| c.into_iter().map(|t| format!("{t:?}")).collect::<BTreeSet<_>>();
                assert_eq!(ids.map(|c| c.len()), Ok(closure.facts.len()));
                assert_eq!(set(closure.facts), set(ordinary.facts), "{fused}");
                quiet += 1;
            }
        }
    }
    assert!(fired > 50 && quiet > 50, "{fired} fired, {quiet} did not");
}

/// The compiled subset must not turn a boolean rule into an ordinary fact.
#[cfg(feature = "compiled-rules")]
#[test]
fn compiled_rules_refuse_boolean_implications_stored_as_facts() {
    use sparq_reason::n3::compiled::{compile, intern_facts};

    for doc in ["true => false.", "false <= true.", "{ :a :p :b } => false.", "false => true."] {
        let src = format!("{PREFIXES}{doc}");
        let Err(message) = compile(&src) else {
            panic!("compiled a boolean implication as a fact: {doc}");
        };
        assert!(message.contains("boolean implication"), "{doc}: {message}");
        let error = intern_facts(&mut Dict::new(), &src).unwrap_err();
        assert!(error.contains("boolean implication"), "{doc}: {error}");
    }
    // The parser lowers an unconditional forward rule before it collects the facts.
    let unconditional = format!("{PREFIXES}true => {{ :a :p :b }}.");
    assert_eq!(compile(&unconditional).unwrap().n_rules(), 1);
    assert!(intern_facts(&mut Dict::new(), &unconditional).is_err());
    let fact = format!("{PREFIXES}:a :p false.");
    assert!(compile(&fact).is_ok());
    assert_eq!(intern_facts(&mut Dict::new(), &fact).unwrap().len(), 1);
}
