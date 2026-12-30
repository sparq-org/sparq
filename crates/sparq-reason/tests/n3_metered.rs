//! Running-ledger caps compose with each closure's existing limits.

use sparq_core::dict::{Dict, Id};
use sparq_core::meter::{Dim, Ledger, Limits};
use sparq_reason::n3::compiled::{
    compile, eval_charged, eval_metered, intern_facts, CompiledRuleSet, MeteredError,
};
use sparq_reason::ClosureLimits;

fn fixture() -> (Dict, Vec<[Id; 3]>, CompiledRuleSet) {
    let mut d = Dict::new();
    let f = intern_facts(&mut d, "@prefix : <urn:> . :a :p :b . :b :p :c .").unwrap();
    let r =
        compile("@prefix : <urn:> . { ?x :p ?y } => { ?x :q ?y } . { ?x :q ?y } => { ?x :r ?y } .")
            .unwrap();
    (d, f, r)
}

fn usage(dim: Dim) -> usize {
    let (mut d, f, r) = fixture();
    let mut limits = ClosureLimits::default();
    limits.max_total_join_rows = usize::MAX - 1;
    let (_, c) = eval_charged(&mut d, &f, &r, limits).unwrap();
    match dim {
        Dim::JoinRows => c.join_rows.unwrap(),
        Dim::ClosureFacts => c.facts,
        _ => unreachable!(),
    }
}

fn ledger(dim: Dim, cap: usize) -> Ledger {
    let mut limits = Limits::default();
    match dim {
        Dim::JoinRows => limits.join_rows = cap,
        Dim::ClosureFacts => limits.closure_facts = cap,
        _ => unreachable!(),
    }
    Ledger::new(limits)
}

#[test]
fn metered_refuses_closure_facts_while_reading_input() {
    let (mut d, f, r) = fixture();
    let mut l = ledger(Dim::ClosureFacts, 4);
    l.charge(Dim::ClosureFacts, 3).unwrap();
    assert!(l.remaining(Dim::ClosureFacts) < f.len());
    let e = eval_metered(&mut d, &f, &r, ClosureLimits::default(), &mut l).unwrap_err();
    assert!(matches!(e, MeteredError::Ledger(e)
        if e.dim == Dim::ClosureFacts && e.limit == 4 && e.reached == 5));
    assert_eq!(l.spent(Dim::ClosureFacts), 3);
    assert_eq!(l.spent(Dim::JoinRows), 0);
}

#[test]
fn metered_refuses_at_remaining_cap_without_debit() {
    for dim in [Dim::JoinRows, Dim::ClosureFacts] {
        let needed = usage(dim);
        let (mut d, f, r) = fixture();
        let remaining = needed / 2;
        let mut l = ledger(dim, remaining + 3);
        l.charge(dim, 3).unwrap();
        let e = eval_metered(&mut d, &f, &r, ClosureLimits::default(), &mut l).unwrap_err();
        match e {
            MeteredError::Ledger(e) => {
                assert_eq!(e.dim, dim);
                assert_eq!(e.limit, remaining + 3);
                assert_eq!(e.reached, remaining + 4);
            }
            e => panic!("wrong refusal for {dim:?}: {e}"),
        }
        assert_eq!(l.spent(dim), 3);
        assert_eq!(l.remaining(dim), remaining);
        let other = if dim == Dim::JoinRows {
            Dim::ClosureFacts
        } else {
            Dim::JoinRows
        };
        assert_eq!(l.spent(other), 0);
    }
}

#[test]
fn metered_accepts_exact_cap_and_charges_actual_work() {
    for dim in [Dim::JoinRows, Dim::ClosureFacts] {
        let (mut d, f, r) = fixture();
        let mut l = ledger(dim, usage(dim) + 3);
        l.charge(dim, 3).unwrap();
        let (out, c) = r
            .bind(&mut d)
            .eval_metered(&mut d, &f, ClosureLimits::default(), &mut l)
            .unwrap();
        assert_eq!(out.len(), c.facts);
        assert_eq!(l.remaining(dim), 0);
        assert_eq!(
            l.spent(Dim::JoinRows),
            c.join_rows.unwrap() + if dim == Dim::JoinRows { 3 } else { 0 }
        );
        assert_eq!(
            l.spent(Dim::ClosureFacts),
            c.facts + if dim == Dim::ClosureFacts { 3 } else { 0 }
        );
    }
}

#[test]
fn metered_sequential_closures_share_only_what_is_left() {
    for dim in [Dim::JoinRows, Dim::ClosureFacts] {
        let needed = usage(dim);
        let (mut d, f, r) = fixture();
        let mut l = ledger(dim, 2 * needed - 1);
        eval_metered(&mut d, &f, &r, ClosureLimits::default(), &mut l).unwrap();
        assert_eq!(l.remaining(dim), needed - 1);
        let e = eval_metered(&mut d, &f, &r, ClosureLimits::default(), &mut l).unwrap_err();
        assert!(matches!(e, MeteredError::Ledger(e) if e.dim == dim));
        assert_eq!(l.spent(dim), needed);
        // Enough for both: both charges are real and add up exactly.
        let mut l = ledger(dim, 2 * needed);
        for _ in 0..2 {
            eval_metered(&mut d, &f, &r, ClosureLimits::default(), &mut l).unwrap();
        }
        assert_eq!(l.remaining(dim), 0);
    }
}

#[test]
fn metered_caller_caps_preserve_exact_existing_strings_including_ties() {
    for dim in [Dim::JoinRows, Dim::ClosureFacts] {
        for equal in [false, true] {
            let needed = usage(dim);
            let (mut d, f, r) = fixture();
            let mut limits = ClosureLimits::default();
            match dim {
                Dim::JoinRows => limits.max_total_join_rows = needed - 1,
                Dim::ClosureFacts => limits.max_facts = needed - 1,
                _ => unreachable!(),
            }
            let exact = eval_charged(&mut d, &f, &r, limits).unwrap_err();
            let mut l = ledger(dim, if equal { needed - 1 } else { needed + 1 });
            let e = eval_metered(&mut d, &f, &r, limits, &mut l).unwrap_err();
            assert!(matches!(e, MeteredError::Closure(e) if e == exact));
            assert_eq!(l.spent(Dim::JoinRows), 0);
            assert_eq!(l.spent(Dim::ClosureFacts), 0);
        }
    }
}

#[test]
fn metered_unbounded_counts_and_matches_default_closure() {
    let (mut d, f, r) = fixture();
    let (mut expected, uncounted) = eval_charged(&mut d, &f, &r, ClosureLimits::default()).unwrap();
    assert_eq!(uncounted.join_rows, None);
    let mut l = Ledger::new(Limits::default());
    let (mut out, c) = eval_metered(&mut d, &f, &r, ClosureLimits::default(), &mut l).unwrap();
    out.sort_unstable();
    expected.sort_unstable();
    assert_eq!(out, expected);
    assert!(c.join_rows.is_some_and(|n| n > 0));
    assert_eq!(l.spent(Dim::JoinRows), usage(Dim::JoinRows));
    assert_eq!(l.spent(Dim::ClosureFacts), usage(Dim::ClosureFacts));
}

#[test]
fn metered_other_cuts_are_closure_errors() {
    let (mut d, f, r) = fixture();
    for limits in [
        {
            let mut l = ClosureLimits::default();
            l.max_rounds = 0;
            l
        },
        {
            let mut l = ClosureLimits::default();
            l.max_join_rows = 0;
            l
        },
    ] {
        let exact = eval_charged(&mut d, &f, &r, limits).unwrap_err();
        let e =
            eval_metered(&mut d, &f, &r, limits, &mut Ledger::new(Limits::default())).unwrap_err();
        assert!(matches!(e, MeteredError::Closure(e) if e == exact));
    }
    // A caller's round refusal includes both limits in its message. A ledger may
    // narrow facts without being the cut, so the caller's original values must render.
    let mut limits = ClosureLimits::default();
    limits.max_rounds = 0;
    let exact = eval_charged(&mut d, &f, &r, limits).unwrap_err();
    let mut l = ledger(Dim::ClosureFacts, f.len());
    let e = eval_metered(&mut d, &f, &r, limits, &mut l).unwrap_err();
    assert!(matches!(e, MeteredError::Closure(e) if e == exact));
    let r = compile("@prefix : <urn:> . @prefix string: <http://www.w3.org/2000/10/swap/string#> . { ?x :p ?y . (\"hello\" \"world\") string:concatenation ?s } => { ?x :out ?s } .").unwrap();
    let mut limits = ClosureLimits::default();
    limits.max_term_bytes = 1;
    let exact = eval_charged(&mut d, &f, &r, limits).unwrap_err();
    let e = eval_metered(&mut d, &f, &r, limits, &mut Ledger::new(Limits::default())).unwrap_err();
    assert!(matches!(e, MeteredError::Closure(e) if e == exact));
}

#[test]
fn metered_refuses_rule_document_facts_without_debit() {
    let mut dict = Dict::new();
    let facts = intern_facts(&mut dict, "<urn:a> <urn:p> <urn:b> .").unwrap();
    let rules = compile("<urn:c> <urn:p> <urn:d> .").unwrap();
    let mut ledger = ledger(Dim::ClosureFacts, 1);
    let error = eval_metered(
        &mut dict,
        &facts,
        &rules,
        ClosureLimits::default(),
        &mut ledger,
    )
    .unwrap_err();
    assert!(matches!(error, MeteredError::Ledger(e) if e.dim == Dim::ClosureFacts));
    assert_eq!(ledger.spent(Dim::ClosureFacts), 0);
    assert_eq!(ledger.spent(Dim::JoinRows), 0);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn metered_deadline_is_a_tag_and_never_debits_a_failed_closure() {
    let (mut dict, facts, rules) = fixture();
    let mut limits = ClosureLimits::default();
    limits.deadline = Some(std::time::Instant::now());
    let mut ledger = Ledger::new(Limits::default());
    let error = eval_metered(&mut dict, &facts, &rules, limits, &mut ledger).unwrap_err();
    assert!(matches!(error, MeteredError::Ledger(e) if e.dim == Dim::Deadline));
    assert_eq!(ledger.spent(Dim::JoinRows), 0);
    assert_eq!(ledger.spent(Dim::ClosureFacts), 0);
}

#[test]
fn stratified_charges_include_rejected_joins_and_repeated_firings() {
    let rules = compile(
        "@prefix : <urn:> . @prefix log: <http://www.w3.org/2000/10/swap/log#> .
         :a :edge :b . :b :edge :b .
         { ?x :edge ?x } => { ?x :block :yes . ?x :mark :yes } .
         { ?x :edge ?y . ?y :mark :yes } => { ?x :joined ?y } .
         { ?x :joined ?y . ?s log:notIncludes { ?x :block ?z . ?x :mark ?z } }
            => { ?x :allowed ?y } .",
    )
    .unwrap();
    assert_eq!(rules.n_strata(), 2);

    // The first stratum charges 6, 6, 2. The repeated variable rejects one
    // row after charging it. Both full rounds above it cost 2 + 1 + 1 + 1.
    let mut limits = ClosureLimits::default();
    limits.max_rounds = 5;
    limits.max_facts = 7;
    limits.max_join_rows = 6;
    limits.max_total_join_rows = 24;
    let mut dict = Dict::new();
    let (closure, charge) = eval_charged(&mut dict, &[], &rules, limits).unwrap();
    assert_eq!(charge.join_rows, Some(24));
    assert_eq!(charge.facts, 7);
    let allowed = dict.intern_iri("urn:allowed");
    let b = dict.intern_iri("urn:b");
    assert!(closure.contains(&[dict.intern_iri("urn:a"), allowed, b]));
    assert!(!closure.contains(&[b, allowed, b]));

    let mut tight = limits;
    tight.max_total_join_rows = 23;
    let refusal = |cap| eval_charged(&mut Dict::new(), &[], &rules, cap).unwrap_err();
    assert_eq!(
        refusal(tight),
        "n3: forward closure limit exceeded: the closure's premise joins and rule firings would \
         produce more than max_total_join_rows (23) binding rows over all its rounds: the rules \
         keep joining patterns whose matches multiply (raise ClosureLimits::max_total_join_rows \
         to allow more)"
    );
    tight = limits;
    tight.max_join_rows = 5;
    assert!(refusal(tight).contains("max_join_rows (5)"));
    tight = limits;
    tight.max_rounds = 4;
    assert!(refusal(tight).contains("(4 rounds, 7 facts)"));
    tight = limits;
    tight.max_facts = 6;
    assert!(refusal(tight).contains("(5 rounds, 6 facts)"));
}

#[test]
fn concatenation_checks_an_existing_output_after_exact_sizing() {
    let rules = compile(
        r#"@prefix : <urn:> .
           @prefix string: <http://www.w3.org/2000/10/swap/string#> .
           :a :value 7, 8 . :a :target "urn:base7" .
           { ?x :value ?v . ?x :target ?t . (:base ?v) string:concatenation ?t }
             => { ?x :matches ?v } ."#,
    )
    .unwrap();
    let mut limits = ClosureLimits::default();
    // The input list and rendered values fit, the numeric upper bound does not.
    limits.max_term_bytes = 400;
    let mut d = Dict::new();
    let (closure, _) = eval_charged(&mut d, &[], &rules, limits).unwrap();
    let matches = d.intern_iri("urn:matches");
    let results: Vec<_> = closure
        .into_iter()
        .filter(|row| row[1] == matches)
        .collect();
    let seven = d.intern_lit("7", "http://www.w3.org/2001/XMLSchema#integer", None);
    assert_eq!(results, [[d.intern_iri("urn:a"), matches, seven]]);
}
