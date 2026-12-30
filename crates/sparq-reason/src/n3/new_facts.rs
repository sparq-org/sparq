//! Rounds that change nothing a rule reads outside its joins.
//!
//! A rule that negates, counts, walks a stored list or uses a backward rule reads more than the
//! facts that its joins match, so new facts can change its rows anywhere. It is matched against
//! all facts in each round for that reason. But when a round added none of the facts that the
//! rule reads in this way, its new rows are those with a new fact in one of the joins, as for
//! any other rule. In `{ ?x :dist ?d . ?x :next ?y . ?s log:notIncludes { ?y :closed true } }`
//! only a new `:closed` fact takes a match over all facts.
//!
//! [`NewFacts::rows`] starts from the new facts of each join. It gives the rows of a match over
//! all facts in the same order, less rows that the rule had before.

use super::{
    is_atomic, match_premise, mentions_var, quantified_implication, relation, strata, Binding,
    BoundTerm, BwCtx, DeltaSeeds, FactIndex, JoinMode, PredicateFacts, Premise, Relation, Rule,
    ScopeOp, Term, MANY_FACTS,
};
use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::{OnceCell, RefCell};

/// How one rule is matched from new facts.
pub(super) struct NewFacts<'a> {
    /// What the rule reads outside its joins.
    reads: strata::Reads<'a>,
    joins: Vec<Join>,
}

struct Join {
    at: usize,
    /// Whether no atom before it binds its predicate, so that it tries the facts in the order
    /// of the whole set.
    any_predicate: bool,
    /// Whether the rule can be matched from the new facts of this join.
    starts: bool,
}

/// The variables of an atom, also those inside its lists and formulas.
fn variables(atom: &[Term; 3]) -> FxHashSet<String> {
    let found = RefCell::<FxHashSet<_>>::default();
    for t in atom {
        mentions_var(t, &|v| {
            found.borrow_mut().insert(v.to_string());
            false
        });
    }
    found.into_inner()
}

fn has_formula(t: &Term) -> bool {
    match t {
        Term::Formula(_) => true,
        Term::List(ms) => ms.iter().any(has_formula),
        Term::Triple(tr) => tr.iter().any(has_formula),
        _ => false,
    }
}

/// Whether an atom that is not a join gives at most one row for a row.
fn gives_one_row(atom: &[Term; 3]) -> bool {
    match relation(&atom[1]) {
        Relation::Builtin(_) | Relation::Func(_) | Relation::Binder(_) | Relation::Collect(_) => {
            true
        }
        Relation::Scope(op) => matches!(op, ScopeOp::NotIncludes),
        Relation::ListGen(_) | Relation::Virtual(_) | Relation::Stored => false,
    }
}

/// The joins of `premise`, and which of them can start.
///
/// The fact of the join that starts is matched first and binds its variables for all atoms.
/// The joins before it give the same rows then, because they compare terms for equality. Any
/// other atom may not, nor may a join that matches parts of list terms or proofs. So such an
/// atom must not share a variable with a later start, unless a join before it binds it. It must
/// also give one row at most, because a row is put in its place by the facts that it matched.
fn joins(premise: &[[Term; 3]], joins: &[usize], backward: &[Rule]) -> Option<Vec<Join>> {
    let mut placed = true;
    let mut bound = FxHashSet::default();
    let mut open = FxHashSet::default();
    let mut found = Vec::new();
    for (at, atom) in premise.iter().enumerate() {
        if quantified_implication(atom) {
            return None;
        }
        let own = variables(atom);
        let new = own.difference(&bound).cloned().collect::<Vec<_>>();
        if !joins.contains(&at) {
            placed &= gives_one_row(atom);
            open.extend(new);
            continue;
        }
        let formula = atom.iter().any(has_formula);
        let any_predicate = matches!(&atom[1], Term::Var(p) if !bound.contains(p));
        found.push(Join {
            at,
            any_predicate,
            starts: placed && !formula && open.is_disjoint(&own),
        });
        // Another atom may or may not have bound this predicate.
        placed &= !matches!(&atom[1], Term::Var(p) if open.contains(p));
        let conclusions = backward.iter().flat_map(|r| &r.conclusion);
        let proved = conclusions.into_iter().any(|c| match (&atom[1], &c[1]) {
            (Term::Iri(a), Term::Iri(b)) => a == b,
            _ => true,
        });
        placed &= !formula && !proved;
        if formula || proved || matches!(relation(&atom[1]), Relation::Virtual(_)) {
            open.extend(new);
        }
        bound.extend(own);
    }
    found.iter().any(|join| join.starts).then_some(found)
}

impl<'a> NewFacts<'a> {
    /// `None` for a rule that is matched over all facts whenever one that it reads is new.
    pub(super) fn of(rule: &'a Rule, at: &[usize], backward: &'a [Rule]) -> Option<Self> {
        Some(NewFacts {
            joins: joins(&rule.premise, at, backward)?,
            reads: strata::Reads::outside(&rule.premise, at, backward)?,
        })
    }

    /// Whether one of the `changed` facts is read outside the joins.
    pub(super) fn touched_by(&self, changed: &strata::Changed<'_>) -> bool {
        changed.touches(&self.reads)
    }

    /// The rows with a new fact in one of the joins, or `None` when all facts are to be matched
    /// because that may take less work.
    pub(super) fn rows<'d>(
        &self,
        ri: usize,
        premise: &mut Premise<'_>,
        facts: &FactIndex,
        delta: &'d DeltaSeeds<'d>,
        bw: &BwCtx,
    ) -> Option<Vec<Binding>> {
        #[cfg(test)]
        if tests::ALL_FACTS.get() {
            return None;
        }
        let mut starts = Vec::new();
        let mut seeds = 0;
        for join in &self.joins {
            let new = new_facts(&premise.atoms[join.at], delta);
            if new == 0 {
                continue;
            }
            // No start makes more rows than a match over all facts. A run that counts them only
            // starts from the first atom, where they are part of the rows of that match.
            let less = join.at == 0
                || bw.work.is_unbounded() && (new == 1 || few(join.at, new, premise, facts, delta));
            if !join.starts || !less {
                return None;
            }
            starts.push(join.at);
            seeds += new;
        }
        // Each row with the join that it was found from, and its place.
        let mut rows = Vec::new();
        for &k in &starts {
            let Some(root) = bw.root_path(ri) else { break };
            let join = JoinMode::Delta(delta, k);
            let found = match_premise(premise, facts, join, bw, root);
            rows.extend(found.into_iter().map(|b| (Vec::new(), k, b)));
        }
        if seeds > 1 && rows.len() > 1 {
            let last = *starts.last()?;
            let mut places = Places::default();
            for (place, _, b) in &mut rows {
                let joins = self.joins.iter().take_while(|join| join.at <= last);
                let of = |join| places.of(join, premise, b, facts, bw);
                place.extend(joins.map(of).map(|at| at.unwrap_or(usize::MAX)));
            }
            // The joins after the last start are matched in the written order in any case. So
            // rows with the same facts up to that one are in order, and a join that found one
            // of them found all.
            rows.sort_by(|(a, i, _), (b, j, _)| (a, i).cmp(&(b, j)));
            // A conclusion that comes once more can make the set of facts grow, which changes
            // the order in which later rounds scan it.
            rows.dedup_by(|(b, j, _), (a, i, _)| a == b && i != j);
        }
        Some(rows.into_iter().map(|(_, _, b)| b).collect())
    }
}

/// Finds the positions of facts with the ends of a row.
#[derive(Default)]
struct Places<'f> {
    /// The facts of a long list that were passed so far, by their other end. A list is searched
    /// from its end, where the new facts are.
    passed: FxHashMap<*const usize, FxHashMap<&'f Term, usize>>,
}

impl<'f> Places<'f> {
    /// Where a match over all facts meets the fact that `join` matched in `b`. `None` for a
    /// part of a list term.
    fn of(
        &mut self,
        join: &Join,
        premise: &Premise<'_>,
        b: &Binding,
        facts: &'f FactIndex,
        bw: &BwCtx,
    ) -> Option<usize> {
        let atom = &premise.atoms[join.at];
        let constants: [OnceCell<BoundTerm>; 3] = Default::default();
        let operand = |i: usize| BoundTerm::operand(&atom[i], &constants[i], b, &bw.truncated);
        let (s, p, o) = (operand(0)?, operand(1)?, operand(2)?);
        if join.any_predicate {
            return facts.all.slot([s.term(), p.term(), o.term()]);
        }
        let pred = facts.p.get(p.term())?;
        self.position(pred, &s, &o)
    }

    fn position(
        &mut self,
        pred: &'f PredicateFacts,
        s: &BoundTerm,
        o: &BoundTerm,
    ) -> Option<usize> {
        let (mut list, mut end, mut other) = (pred.subjects.places(&pred.rows, s), 2, o.term());
        if list.len() > MANY_FACTS {
            let of_o = pred.objects.places(&pred.rows, o);
            if of_o.len() < list.len() {
                (list, end, other) = (of_o, 0, s.term());
            }
        }
        if list.len() <= MANY_FACTS {
            return list.iter().copied().find(|&i| pred.rows[i][end] == *other);
        }
        let passed = self.passed.entry(list.as_ptr()).or_default();
        if let Some(&i) = passed.get(other) {
            return Some(i);
        }
        for &i in list.iter().rev().skip(passed.len()) {
            let term = &pred.rows[i][end];
            passed.insert(term, i);
            if term == other {
                return Some(i);
            }
        }
        None
    }
}

/// Whether the `new` facts of the second atom `k` meet fewer facts of the first than there are.
/// A match over all facts tries each of these.
fn few(
    k: usize,
    new: usize,
    premise: &Premise<'_>,
    facts: &FactIndex,
    delta: &DeltaSeeds<'_>,
) -> bool {
    let (first, atom) = (&premise.atoms[0], &premise.atoms[k]);
    let ends = (&first[0], &first[2]);
    let (1, Term::Iri(_), (Term::Var(s), Term::Var(o))) = (k, &first[1], ends) else {
        return false;
    };
    let Some(pred) = facts.p.get(&first[1]).filter(|_| s != o) else {
        return false;
    };
    let shared = [(0, 0), (0, 2), (2, 0), (2, 2)];
    let Some((i, j)) = shared.into_iter().find(|&(i, j)| atom[i] == first[j]) else {
        return false;
    };
    let mut met = new;
    delta.visit(
        &atom[1],
        || true,
        |fact| {
            if matches_constants(atom, fact) {
                let end = fact.column(i);
                met += match j {
                    0 => pred.subjects.places(&pred.rows, &end).len(),
                    _ => pred.objects.places(&pred.rows, &end).len(),
                };
            }
            met <= pred.rows.len()
        },
    )
}

fn matches_constants(atom: &[Term; 3], fact: &[Term; 3]) -> bool {
    atom.iter().zip(fact).all(|(p, t)| !is_atomic(p) || p == t)
}

/// How many new facts match the constants of `atom`.
fn new_facts(atom: &[Term; 3], delta: &DeltaSeeds<'_>) -> usize {
    let mut new = 0;
    delta.visit(
        &atom[1],
        || true,
        |fact| {
            new += usize::from(matches_constants(atom, fact));
            true
        },
    );
    new
}

#[cfg(test)]
mod tests {
    use super::super::{
        reason_n3_terms, reason_n3_terms_with_limits, tests::DELTA_CANDIDATES,
        tests::JOIN_CANDIDATES, ClosureLimits, N3Closure, NegationCycles,
    };
    use std::cell::Cell;

    thread_local! {
        /// Match these rules against all facts in every round.
        pub(super) static ALL_FACTS: Cell<bool> = const { Cell::new(false) };
    }

    const PREFIXES: &str = "@prefix : <urn:> . @prefix log: <http://www.w3.org/2000/10/swap/log#> .
        @prefix list: <http://www.w3.org/2000/10/swap/list#> .
        @prefix math: <http://www.w3.org/2000/10/swap/math#> .
        @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> . ";

    fn close(all: bool, src: &str) -> (N3Closure, usize) {
        ALL_FACTS.set(all);
        let before = JOIN_CANDIDATES.get() + DELTA_CANDIDATES.get();
        let closure = reason_n3_terms(&format!("{PREFIXES}{src}"), None);
        ALL_FACTS.set(false);
        let tried = JOIN_CANDIDATES.get() + DELTA_CANDIDATES.get() - before;
        (closure.expect("closes"), tried)
    }

    /// The facts tried when each round takes all facts, and now. Both derive the same facts in
    /// the same order.
    #[track_caller]
    fn tried(src: &str) -> (usize, usize) {
        let (old, all) = close(true, src);
        let (new, now) = close(false, src);
        assert_eq!(new.derived, old.derived);
        assert_eq!(new.facts, old.facts);
        (all, now)
    }

    /// `src` is matched against all facts whenever a fact that it reads is new.
    #[track_caller]
    fn takes_all_facts(src: &str) {
        let (all, now) = tried(src);
        assert_eq!(now, all);
    }

    #[track_caller]
    fn starts_from_new_facts(src: &str) {
        let (all, now) = tried(src);
        assert!(now < all, "{now} {all}");
    }

    fn each(n: usize, fact: impl Fn(usize) -> String) -> String {
        (0..n).map(|i| fact(i) + " .\n").collect()
    }

    fn chain(n: usize) -> String {
        each(n, |i| format!(":n{i} :next :n{}", i + 1)) + ":n0 :dist 0 .\n"
    }

    /// Conditions on a node `?y` that hold for each node of a chain.
    const CONDITIONS: [&str; 6] = [
        "?s log:notIncludes { ?y :closed true }",
        ":all :kinds ?k . ?k list:member :a",
        "( ?z { ?y :kind ?z } ?l ) log:collectAllIn ?s . ?l list:length 0",
        "( { ?y :kind ?z } { ?z :is :good } ) log:forAllIn ?s",
        ":all :parts ?c . ?c rdf:first :a",
        "?s log:includes { :all :kinds ?k }",
    ];

    const PARTS: &str =
        ":all :kinds ( :a :b ) ; :parts :c . :c rdf:first :a ; rdf:rest rdf:nil .\n";

    #[test]
    fn a_condition_inside_a_recursion_takes_time_in_step_with_the_facts() {
        let n = 100;
        let step = "{ ?x :dist ?d . ?x :next ?y . (?d 1) math:sum ?e";
        let proved = "{ ?x :to ?y } <= { ?x :next ?y } .
            { ?x :dist ?d . ?x :to ?y . (?d 1) math:sum ?e } => { ?y :dist ?e } .";
        let rules = CONDITIONS.map(|c| format!("{step} . {c} }} => {{ ?y :dist ?e }} ."));
        for rule in rules.iter().map(String::as_str).chain([proved]) {
            let (all, now) = tried(&format!("{}{PARTS}{rule}", chain(n)));
            assert!(all > n * n && now < 20 * n, "{rule}: {all} {now}");
        }
    }

    #[test]
    fn the_new_facts_can_be_those_of_a_later_join() {
        let n = 100;
        for rule in [
            "{ ?x :next ?y . ?x :dist ?d . (?d 1) math:sum ?e . ?s log:notIncludes { ?y :no 1 } }",
            "{ ?x :next ?y . ?x ?p ?d . (?d 1) math:sum ?e . ?s log:notIncludes { ?y :no 1 } }",
        ] {
            let src = format!("{}{rule} => {{ ?y :dist ?e }} .", chain(n));
            let (all, now) = tried(&src);
            assert!(all > n * n && now < 20 * n, "{rule}: {all} {now}");
        }
    }

    /// Several facts are new in each round, so that their order matters.
    fn layers(width: usize, depth: usize) -> String {
        let node = |i: usize| format!(":l{}n{}", i / width, (i * 7) % width);
        each(width * depth, |i| {
            let to = |k: usize| i / width * width + width + (i + k) % width;
            format!("{} :next {} , {}", node(i), node(to(1)), node(to(3)))
        }) + &each(width, |i| {
            format!("{} :from :s{} , :s{}", node(i), i % 3, i % 2)
        })
    }

    #[test]
    fn the_rows_come_in_the_order_of_a_match_over_all_facts() {
        let data = layers(12, 6);
        for rule in [
            "{ ?x :from ?s . ?x :next ?y . ?g log:notIncludes { ?y :no 1 } } => { ?y :from ?s } .",
            // The second join starts.
            "{ ?x :next ?y . ?x :from ?s . ?g log:notIncludes { ?y :no 1 } } => { ?y :from ?s } .",
            // Two joins start.
            "{ ?x :from ?s . ?x :from ?t . ?x :next ?y . ?g log:notIncludes { ?y :no 1 } }
                => { ?y :from ?s , ?t } .",
            // The order is that of the set of all facts.
            "{ ?x ?p ?s . ?p a :Way . ?x :next ?y } => { ?y :from ?s } . :from a :Way .",
        ] {
            starts_from_new_facts(&format!("{data}{rule}"));
        }
    }

    #[test]
    fn a_row_with_two_new_facts_comes_once() {
        let mark = "{ ?x :mark ?m . ?x :next ?y } => { ?y :mark ?m } .";
        let pair = "{ ?x :mark ?m . ?x :mark ?n . ?s log:notIncludes { ?x :no 1 } }
            => { ?x :same ?x } .";
        // A set of facts that is just full grows when a fact is inserted again.
        for more in 0..32 {
            let more = each(more, |i| format!(":f{i} :is :more"));
            tried(&format!("{}{more} :n0 :mark :m . {mark} {pair}", chain(3)));
        }
    }

    #[test]
    fn a_place_among_many_facts_of_both_ends_is_found() {
        // Each of the `:in` facts shares both ends with many others.
        let n = 20;
        let data = each(n * n, |i| format!(":g{} :in :h{}", i / n, (i * 3) % n))
            + &each(n, |i| format!(":h{i} :next :h{}", (i + 1) % n))
            + ":h0 :on 1 , 2 .";
        starts_from_new_facts(&format!(
            "{data} {{ ?g :in ?h . ?h :on ?v . ?h :next ?i . ?s log:notIncludes {{ ?i :no 1 }} }}
                => {{ ?i :on ?v . ?g :saw ?h }} ."
        ));
    }

    #[test]
    fn a_change_outside_the_joins_takes_all_facts() {
        // `:to` is proved from the facts that the rule derives. One of the old rows holds only
        // when the last of these is there.
        let src = ":a :go 1 . :b :go 2 . :n1 :next :n2 . :n2 :next :n3 . :n1 :at 1 .
            { ?x :to ?y } <= { ?z :at ?x . ?x :one ?y } . 1 :one :c .
            { ?x :go ?g . ?g :to ?y } => { ?x :found ?y } .
            { ?x :at 1 . ?x :next ?y } => { ?y :at 1 } .
            { ?x :found ?y } => { 2 :one :d . :n3 :at 2 } .";
        let (new, _) = close(false, src);
        let found = |s: &str| {
            let is = |t: &super::Term, iri: &str| matches!(t, super::Term::Iri(i) if i == iri);
            let fact = |[a, p, _]: &&[super::Term; 3]| is(a, s) && is(p, "urn:found");
            new.facts.iter().filter(fact).count()
        };
        assert_eq!((found("urn:a"), found("urn:b")), (1, 1));
        tried(src);
    }

    #[test]
    fn a_condition_sees_a_variable_only_where_an_earlier_join_binds_it() {
        let mark = "{ ?x :mark ?m . ?x :next ?y } => { ?y :mark ?m } .";
        for rule in [
            // No node with a mark is closed, but the rule asks whether any node is.
            "{ ?x :look ?f . ?f log:notIncludes { ?y :closed ?z } . ?y :mark ?w }
                => { ?y :open ?w } . :n0 :look :any . :other :closed 1 .",
            // No stored cell is this list, though the list has a first member.
            "{ ?l rdf:first ?a . ?x :mark ?l } => { ?x :has ?a } . :n0 :mark ( :p :q ) .
                :c rdf:first :p , :q , :r .",
        ] {
            tried(&format!("{}{mark} {rule} :n0 :mark :m .", chain(5)));
            takes_all_facts(&format!("{}{mark} {rule} :n0 :mark :m .", chain(5)));
        }
    }

    #[test]
    fn a_later_join_does_not_start_where_its_place_is_unknown() {
        let mark = "{ ?x :mark ?m . ?x :next ?y } => { ?y :mark ?m } .";
        for rule in [
            // Several rows for one row, each with its own member, statement or proof.
            "{ :all :kinds ?k . ?k list:member ?a . ?x :mark ?m } => { ?x ?a ?m } .
                :all :kinds ( :p :q ) .",
            "{ :all :say { ?s ?p ?o } . ?x :mark ?m . TWO }
                => { ?x ?p ?m } . :all :say { :s :p :o . :s :q :o } .",
            "{ ?x :say { ?s :is ?o } . ?x :next ?y . TWO }
                => { ?y :say { ?s :is ?o } } . :n0 :say { :s :is 1 } .",
            "{ :all :may ?a . ?x :mark ?m } => { ?x ?a ?m } .
                { :all :may ?a } <= { :all :can ?a } . :all :can :p , :q .",
            // Whether `math:sum` binds the property is not known before it is matched.
            "{ :s :sum ?t . ( ?t 1 ) math:sum ?p . :s ?p ?o . ?x :mark ?m .
                TWO } => { ?x :seen ?p } . :s :sum 1 .",
        ] {
            let rule = rule.replace("TWO", ":two :are ?t . ?t list:length 2");
            let data = ":n0 :mark :m . :two :are ( 1 2 ) .";
            takes_all_facts(&format!("{}{mark} {rule} {data}", chain(5)));
        }
    }

    #[test]
    fn many_new_facts_that_meet_many_others_do_not_start() {
        // Each new `:on` fact meets all `:in` facts of the only hub.
        let n = 20;
        let hub = |hubs: usize| {
            let step = "{ ?x :on ?h . ?x :next ?y } => { ?y :on ?h } .";
            let rule = "{ ?a :in ?h . ?x :on ?h . ?s log:notIncludes { ?x :no 1 } }
                => { ?x :meets ?a } .";
            let facts = each(n, |i| format!(":a{i} :in :h{}", i % hubs));
            let on = |i: usize| format!(":x{i} :next :x{} ; :on :h{}", i + 5, i % hubs);
            format!("{step} {rule} {facts}") + &each(5, on)
        };
        takes_all_facts(&hub(1));
        starts_from_new_facts(&hub(10));
    }

    #[test]
    fn a_run_that_counts_rows_never_makes_more() {
        let needed = |all: bool, src: &str| {
            let (mut refused, mut allowed) = (0, 1 << 16);
            while allowed - refused > 1 {
                let max_total_join_rows = (allowed + refused) / 2;
                let limits = ClosureLimits {
                    max_total_join_rows,
                    ..Default::default()
                };
                let src = format!("{PREFIXES}{src}");
                ALL_FACTS.set(all);
                let cycles = NegationCycles::Reject;
                let closed = reason_n3_terms_with_limits(&src, None, None, cycles, limits);
                ALL_FACTS.set(false);
                match closed {
                    Ok(_) => allowed = max_total_join_rows,
                    Err(error) => {
                        assert!(error.contains("max_total_join_rows"), "{error}");
                        refused = max_total_join_rows;
                    }
                }
            }
            allowed
        };
        let not = "?s log:notIncludes { ?y :no 1 }";
        // From the first join it makes part of the rows.
        let first = format!("{{ ?x :dist ?d . ?x :next ?y . {not} }} => {{ ?y :dist ?d }} .");
        let first = format!("{}{first}", chain(50));
        assert!(needed(false, &first) < needed(true, &first));
        // From another one, or from two, it could make a row more.
        let later = format!("{{ ?x :none ?y . ?x :dist ?d . {not} }} => {{ ?y :dist ?d }} .");
        let two = format!("{{ ?x :dist ?d . ?y :dist ?e . {not} }} => {{ ?x :far ?y }} .");
        for rule in [later, two] {
            let step = "{ ?x :dist ?d . ?x :next ?y } => { ?y :dist ?d } .";
            let src = format!("{}{step} {rule}", chain(6));
            assert_eq!(needed(false, &src), needed(true, &src));
        }
    }
}
