//! The row limits of `ClosureLimits` also bound the search work that need not produce a
//! binding row: repeated backward goals, facts tried inside a proof, formula matching and
//! nested closures. The deadline is read during that work, not only between rounds.

use sparq_reason::n3::{reason_n3_terms_with_limits, ClosureLimits, NegationCycles};
use std::time::{Duration, Instant};

const PREFIXES: &str = "@prefix : <http://ex/>.\n\
     @prefix log: <http://www.w3.org/2000/10/swap/log#>.\n\
     @prefix list: <http://www.w3.org/2000/10/swap/list#>.\n\
     @prefix math: <http://www.w3.org/2000/10/swap/math#>.\n\
     @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>.\n\
     @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#>.\n\
     @prefix string: <http://www.w3.org/2000/10/swap/string#>.\n";

/// The limits an interactive caller would set for a small document.
fn small() -> ClosureLimits {
    let mut l = ClosureLimits::default();
    l.max_rounds = 32;
    l.max_facts = 10_000;
    l.max_term_bytes = 64 << 10;
    l.max_join_rows = 500;
    l.max_total_join_rows = 5_000;
    l
}

fn run(body: &str, limits: ClosureLimits) -> Result<usize, String> {
    let src = format!("{PREFIXES}{body}");
    reason_n3_terms_with_limits(&src, None, None, NegationCycles::Reject, limits)
        .map(|c| c.facts.len())
}

/// `:d :i 0, 1, …` with `n` objects.
fn items(n: usize) -> String {
    let all: Vec<String> = (0..n).map(|i| i.to_string()).collect();
    format!(":d :i {}.\n", all.join(", "))
}

/// Two rules per level: a goal `:s0` no fact proves visits `2^levels` goals.
fn ladder(levels: usize) -> String {
    (0..levels)
        .map(|i| format!("{{?x :s{i} ?y}} <= {{?x :s{} ?y}}.\n", i + 1).repeat(2))
        .collect()
}

/// `body` is refused by `limit` under [`small`] limits and accepted without row limits.
fn assert_refused(what: &str, body: &str, limit: &str) {
    let mut open = small();
    open.max_join_rows = usize::MAX;
    open.max_total_join_rows = usize::MAX;
    assert!(run(body, open).is_ok(), "{what}: {:?}", run(body, open));
    let e = run(body, small()).expect_err(what);
    assert!(
        e.contains("n3: forward closure limit exceeded") && e.contains(&format!("::{limit} ")),
        "{what}: {e}"
    );
}

#[test]
fn a_goal_repeated_for_every_row_is_charged_each_time() {
    let body = items(20) + &ladder(10) + "{:d :i ?i. :a :s0 :b} => {:a :r :b}.";
    assert_refused("repeated goal", &body, "max_join_rows");
}

/// Each round fits the allowance of one round; the rounds together do not fit the total.
#[test]
fn search_work_is_charged_across_rounds() {
    let steps: String = (0..12)
        .map(|i| format!(":c{i} :n :c{}.\n", i + 1))
        .collect();
    let body = items(1)
        + &ladder(8)
        + &steps
        + ":c0 :on 1. {?x :on 1. ?x :n ?y} => {?y :on 1}.\n\
           {:d :i ?i. ?x :on 1. :a :s0 :b} => {:a :r :b}.";
    assert_eq!(run(&body, small()), run(&body, ClosureLimits::default()));
    let mut l = small();
    l.max_total_join_rows = 200;
    let e = run(&body, l).expect_err("total");
    assert!(
        e.contains("proof search") && e.contains("::max_total_join_rows "),
        "{e}"
    );
}

#[test]
fn a_nested_closure_spends_the_enclosing_allowance() {
    let scope = format!(
        "{{ :e :e ?i. {} {} {{:d :i ?j. :a :s0 :b}} => {{:a :r :b}} }}",
        items(5),
        ladder(7)
    );
    let conclusion =
        items(15) + &format!("{{:d :i ?i. {scope} log:conclusion ?c}} => {{:a :r ?i}}.");
    assert_refused("log:conclusion", &conclusion, "max_join_rows");
    let supports =
        items(15) + &format!("{{:d :i ?i. {scope} log:supports {{:a :r :b}}}} => {{:a :r ?i}}.");
    assert_refused("log:supports", &supports, "max_join_rows");
}

#[test]
fn a_store_scoped_clause_is_charged() {
    let body = items(20)
        + &ladder(10)
        + "{:d :i ?i. ({:d :i ?z} {:a :s0 :b}) log:forAllIn ?s} => {:a :r ?i}.";
    assert_refused("log:forAllIn", &body, "max_join_rows");
}

/// Every pattern statement is tried against every scope statement, and none matches both.
#[test]
fn formula_matching_is_charged() {
    let scope: String = (0..100).map(|i| format!(":x{i} :p :y{i}. ")).collect();
    let body = items(100)
        + &format!(
            "{{:d :i ?i. {{{scope}}} log:includes {{?a :p ?b. ?b :p ?c}}}} => {{:a :r ?i}}."
        );
    assert_refused("log:includes", &body, "max_join_rows");
}

/// One attempt can copy a term near `max_term_bytes`, so it is charged by size.
#[test]
fn large_goals_are_charged_by_size() {
    let long = "x".repeat(40_000);
    let body = items(20)
        + &format!(":b :l \"{long}\".\n")
        + &ladder(5)
        + "{:d :i ?i. :b :l ?l. :a :s0 ?l} => {:a :r ?i}.";
    assert_refused("large goal", &body, "max_join_rows");
}

/// The goal has one attempt per rule; its premise tries every stored fact and keeps none.
#[test]
fn facts_tried_inside_a_proof_are_charged() {
    let facts: String = (0..1_000).map(|i| format!(":e :j ({i} 1).\n")).collect();
    let body = items(20)
        + &facts
        + &"{:a :g :b} <= {:e :j (?z 2)}.\n".repeat(20)
        + "{:d :i ?i. :a :g :b} => {:a :r ?i}.";
    assert_refused("facts tried", &body, "max_join_rows");
}

/// Each filter reads the goal's long literal again.
#[test]
fn builtins_inside_a_proof_are_charged_by_size() {
    let long = "x".repeat(40_000);
    let body = items(20)
        + &format!(":b :l \"{long}\".\n{{?l :g :b}} <= {{")
        + &"?l string:startsWith ?l. ".repeat(50)
        + "?l string:startsWith \"y\"}.\n{:b :l ?l. :d :i ?i. ?l :g :b} => {:a :r ?i}.";
    assert_refused("builtins", &body, "max_join_rows");
}

/// The first atom fails, but the attempt renames the whole premise.
#[test]
fn a_long_premise_is_charged_by_size() {
    let atoms: String = (0..300).map(|i| format!(" ?x{i} :p :o.")).collect();
    let body = items(20)
        + &format!("{{:a :g :b}} <= {{:no :no :no.{atoms}}}.\n").repeat(20)
        + "{:d :i ?i. :a :g :b} => {:a :r ?i}.";
    assert_refused("long premise", &body, "max_join_rows");
}

/// The closure of each scope is its own statements: it charges no row.
#[test]
fn the_statements_of_a_nested_closure_are_charged() {
    let facts: String = (0..150).map(|i| format!(" :x{i} :p :y.")).collect();
    let body = items(400)
        + &format!(
            "{{:d :i ?i. {{:e :e ?i.{facts}}} log:supports {{:no :no :no}}}} => {{:a :r ?i}}."
        );
    assert_refused("statements", &body, "max_join_rows");
}

/// The statements of two formulas pair up in many orders, and none matches.
#[test]
fn formula_unification_is_charged() {
    let of = |last: &str, v: &str| {
        let all: String = (0..6).map(|i| format!("{v}a{i} :p {v}b{i}. ")).collect();
        format!("{{ {all} :z :z {last} }}")
    };
    let body = items(300)
        + &format!(":f :has {}.\n", of(":z", ":"))
        + &format!("{{:d :i ?i. :f :has {}}} => {{:a :r ?i}}.", of(":y", "?"));
    assert_refused("unification", &body, "max_join_rows");
}

/// Each match of a replacement searches the text left.
#[test]
fn replacements_are_charged_by_match() {
    let body = format!(
        ":b :l \"{}\".\n{{:b :l ?l. (?l \"a\" \"\") string:replace ?r}} => {{:a :r ?r}}.",
        "a".repeat(20_000)
    );
    assert_refused("string:replace", &body, "max_join_rows");
}

/// Before each short match, the longer alternative is tried to the end of the text.
#[test]
fn replacements_are_charged_by_the_size_of_the_pattern() {
    let body = items(10)
        + &format!(
            ":b :l \"{}\".
             {{:d :i ?i. :b :l ?l. (?l \"a[ab]{{100}}c|b\" \"\") string:replace ?r}} => {{:a :r ?r}}.",
            "ab".repeat(700)
        );
    let e = run(&body, small()).expect_err("replace");
    assert!(e.contains("::max_join_rows "), "{e}");
}

#[test]
fn data_list_cells_are_charged() {
    let cells: String = (0..200)
        .map(|i| format!(":l{i} rdf:first {i}; rdf:rest :l{}.\n", i + 1))
        .collect();
    let body = items(40)
        + &cells
        + ":l200 rdf:first :end; rdf:rest rdf:nil.\n"
        + &"{:a :g :b} <= {:l0 list:member :none}.\n".repeat(50)
        + "{:d :i ?i. :a :g :b} => {:a :r ?i}.";
    assert_refused("list:member", &body, "max_join_rows");
}

/// Each row's pattern is its own, so each is compiled.
#[test]
fn compiled_patterns_are_charged_by_size() {
    let body = items(20)
        + "{:d :i ?i. (\"(?:\\\\w{1,30}){1,3}\" ?i) string:concatenation ?re. \"a\" string:matches ?re}\n\
           => {:a :r ?i}.";
    assert_refused("string:matches", &body, "max_join_rows");
    let constant = items(200) + "{:d :i ?i. \"abc\" string:matches \"^\\\\w+$\"} => {:a :r ?i}.";
    assert_eq!(
        run(&constant, small()),
        run(&constant, ClosureLimits::default())
    );
}

/// A search that fails can follow every state of the pattern at every byte.
#[test]
fn searched_text_is_charged() {
    let text = "abbab".repeat(8_000);
    let body = items(20)
        + &format!(
            ":b :l \"{text}\".\n{{:d :i ?i. :b :l ?l. ?l string:matches \"a[ab]{{100}}c\"}} => {{:a :r ?i}}."
        );
    assert_refused("searched text", &body, "max_join_rows");
}

/// Parsing and case folding come before any size limit.
#[test]
fn character_classes_are_charged() {
    for (class, count) in [
        (r"\\pL", 300),
        (r"\\p{Any}", 20),
        (r"[ -\\x{10FFFF}]", 20),
        (r"[ -\u{10FFFF}]", 20),
        (r"[\\d\\D]", 20),
        (r"[[^a]b]", 20),
        (
            r"[[[[[[[[[[[[[[[[[[[[[^a]b]b]b]b]b]b]b]b]b]b]b]b]b]b]b]b]b]b]b]b]",
            1,
        ),
        (r"[[:^alpha:]a]", 20),
        (r"[\\pC\\pLa]", 20),
        (r"(?x:\\p {Any})", 20),
        (r"(?x:[\\x{0} - \\x{10FFFF}])", 20),
        (r"(?x:[[ ^a]b])", 20),
    ] {
        let class = class.replace(r"\u{10FFFF}", "\u{10FFFF}");
        let classes = class.repeat(count);
        let body = items(5)
            + &format!(
                "{{:d :i ?i. (\"(?i){classes}\" ?i) string:concatenation ?re.
                   \"a\" string:matches ?re}} => {{:a :r ?i}}."
            );
        let e = run(&body, small()).expect_err(&class);
        assert!(e.contains("::max_join_rows "), "{class}: {e}");
    }
}

/// The rows are derived, so each is matched against every pattern in turn.
#[test]
fn constant_patterns_are_compiled_once_each() {
    let atoms: String = (1..=10)
        .map(|n| format!("\"abcdefghijk\" string:matches \"\\\\w{{{n}}}\". "))
        .collect();
    let body = items(100)
        + &format!("{{:d :i ?i}} => {{:d :j ?i}}. {{:d :j ?i. {atoms}}} => {{:a :r ?i}}.");
    assert_eq!(run(&body, small()), Ok(300));
}

#[test]
fn ordinary_patterns_fit_small_limits() {
    for (rows, bytes) in [(100, 200), (110, 120)] {
        let text = format!("{} b", "a".repeat(bytes));
        let body = items(rows)
            + &format!(
                "{{:d :i ?i}} => {{:d :j ?i}}.
                 {{:d :j ?i. (\"{text}\" ?i) string:concatenation ?l.
                   ?l string:matches \"^\\\\w+\\\\s+\\\\w+\". ?l string:notMatches \"^\\\\w+@\\\\w+\\\\.org\"}}
                  => {{:a :r ?i}}."
            );
        assert_eq!(run(&body, small()), run(&body, ClosureLimits::default()));
        assert!(run(&body, small()).is_ok());
    }
}

/// Every row builds a large formula again, for each of many atoms.
#[test]
fn builtins_of_a_forward_rule_are_charged_by_size() {
    let formula: String = (0..200).map(|i| format!(":x{i} :p :y. ")).collect();
    let atoms: String = (0..60)
        .map(|i| format!("({{{formula}}} {{:z :z :z}}) log:conjunction ?c{i}. "))
        .collect();
    let body = items(40) + &format!("{{:d :i ?i. {atoms}}} => {{:a :r ?i}}.");
    assert_refused("conjunction", &body, "max_join_rows");
}

#[test]
fn the_deadline_is_read_during_a_proof() {
    let body = items(20) + &ladder(15) + "{:d :i ?i. :a :s0 :b} => {:a :r :b}.";
    let mut l = ClosureLimits::default();
    l.deadline = Some(Instant::now() + Duration::from_millis(50));
    let e = run(&body, l).expect_err("deadline");
    assert!(e.contains("deadline"), "{e}");
}

#[test]
fn the_default_limits_count_no_search_work() {
    let body = items(20) + &ladder(10) + "{:d :i ?i. :a :s0 :b} => {:a :r :b}.";
    assert!(run(&body, ClosureLimits::default()).is_ok());
}

#[test]
fn ordinary_backward_rules_fit_small_limits() {
    let class = |i: usize| format!(":C{i} rdfs:subClassOf :C{}. :x{i} a :C{i}.\n", i + 1);
    let taxonomy = (0..5).map(class).collect::<String>()
        + "{?a :under ?b} <= {?a rdfs:subClassOf ?b}.\n\
           {?a :under ?c} <= {?a rdfs:subClassOf ?b. ?b :under ?c}.\n\
           {?x a ?c. ?c :under ?d} => {?x a ?d}.";
    let parent = |i: usize| format!(":p{i} :parent :p{}. :p{i} :age {}.\n", i / 2, i * 3);
    let family = (1..20).map(parent).collect::<String>()
        + "{?x :sibling ?y} <= {?x :parent ?p. ?y :parent ?p. ?x log:notEqualTo ?y}.\n\
           {?x :adult true} <= {?x :age ?n. ?n math:greaterThan 17}.\n\
           {?x :sibling ?y. ?x :adult true} => {?x :elder ?y}.";
    let recursion = "{?n :fact 1} <= {?n math:equalTo 0}.\n\
         {?n :fact ?r} <= {?n math:greaterThan 0. (?n 1) math:difference ?m. ?m :fact ?s.\n\
                           (?n ?s) math:product ?r}.\n\
         {12 :fact ?r} => {:answer :is ?r}.";
    for (what, body) in [
        ("taxonomy", &taxonomy),
        ("family", &family),
        ("recursion", &recursion.into()),
    ] {
        let full = run(body, ClosureLimits::default());
        assert!(full.is_ok(), "{what}: {full:?}");
        assert_eq!(run(body, small()), full, "{what}");
    }
}

/// The seed documents of the rule parser's fuzz target: none is refused for search work.
#[test]
fn the_seed_documents_fit_small_limits() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fuzz/seeds/parse_rif_n3");
    // Absent from a packaged crate.
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut checked = 0;
    for entry in entries {
        let path = entry.expect("entry").path();
        let data = std::fs::read(&path).expect("seed");
        let Some((selector, body)) = data.split_first().filter(|(s, _)| *s & 1 == 1) else {
            continue;
        };
        let src = String::from_utf8_lossy(body);
        let cycles = NegationCycles::Reject;
        if let Err(e) = reason_n3_terms_with_limits(&src, None, None, cycles, small()) {
            assert!(
                !e.contains("n3: forward closure limit exceeded"),
                "{selector} {path:?}: {e}"
            );
        }
        checked += 1;
    }
    assert!(checked > 100, "{checked}");
}
