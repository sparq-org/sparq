//! Looking facts up by subject or object where the predicate is not known.
//!
//! `{ ?x :same ?y . ?x ?p ?v } => { ?y ?p ?v }` asks for all facts of a subject. Each predicate
//! has its own posting lists ([`super::PredicateFacts`]), so without this index the join tries
//! every fact there is for each row.

use super::{fact_set::HashedFact, BoundTerm, FactIndex, PredicateFacts, SharedFact, Term};
use rustc_hash::FxHashMap;
use std::cell::{Cell, RefCell};

/// Scans may try this many facts, or each fact once, before the index is built.
const MANY: usize = 64;

/// The rows of every predicate in one index. It is built when scans have cost as much, and a
/// lookup adds the facts that were derived since the last one.
#[derive(Default)]
pub(super) struct AnyPredicate {
    index: RefCell<Index>,
    /// The facts that scans tried, or `usize::MAX` once the index is used.
    tried: Cell<usize>,
}

#[derive(Default)]
struct Index {
    facts: PredicateFacts,
    hashes: Vec<u64>,
    /// How many rows of each predicate are in `facts`.
    seen: FxHashMap<Term, usize>,
}

impl Index {
    fn catch_up(&mut self, facts: &FactIndex) {
        if self.facts.rows.len() == facts.all.len() {
            return;
        }
        for (p, pred) in &facts.p {
            let seen = self.seen.get(p).copied().unwrap_or_default();
            if seen == pred.rows.len() {
                continue;
            }
            for row in &pred.rows[seen..] {
                self.hashes.push(HashedFact::from(row.clone()).hash());
                self.facts.append(row.clone());
            }
            self.seen.insert(p.clone(), pred.rows.len());
        }
        debug_assert_eq!(self.facts.rows.len(), facts.all.len());
    }
}

impl FactIndex {
    /// Whether to look up the facts with a known subject `s` or object `o` in the index.
    /// Otherwise all facts are to be tried.
    pub(super) fn looks_up_any_predicate(&self, s: &BoundTerm, o: &BoundTerm) -> bool {
        #[cfg(test)]
        if tests::SCAN.get() {
            return false;
        }
        if !s.term().is_ground() && !o.term().is_ground() {
            return false;
        }
        let tried = self.any.tried.get();
        if tried >= MANY.max(self.all.len()) {
            // From now on, also when there are more facts.
            self.any.tried.set(usize::MAX);
            return true;
        }
        self.any.tried.set(tried + self.all.len());
        false
    }

    /// The facts of any predicate with subject `s` and object `o` where these are known, in the
    /// order of a scan over all facts. At least one of them is known.
    pub(super) fn of_any_predicate(&self, s: &BoundTerm, o: &BoundTerm) -> Vec<&SharedFact> {
        let mut index = self.any.index.borrow_mut();
        index.catch_up(self);
        let Index { facts, hashes, .. } = &*index;
        let known = |key: &BoundTerm| key.term().is_ground();
        let of_s = known(s).then(|| facts.subjects.places(&facts.rows, s));
        let of_o = known(o).then(|| facts.objects.places(&facts.rows, o));
        let places = match (of_s, of_o) {
            (Some(s), Some(o)) if o.len() < s.len() => o,
            (Some(places), _) | (None, Some(places)) => places,
            (None, None) => return self.all.iter().collect(),
        };
        let rows = places.iter().map(|&i| (hashes[i], facts.rows[i].clone()));
        self.all.in_scan_order(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        reason_n3_terms,
        tests::{JOIN_CANDIDATES, SHARED_HASHES},
        N3Closure,
    };
    use super::*;
    use std::fmt::Write;

    thread_local! {
        /// Try all facts, as without the index.
        pub(super) static SCAN: Cell<bool> = const { Cell::new(false) };
    }

    /// The closure and how many facts its joins tried.
    fn close(scan: bool, src: &str) -> (N3Closure, usize) {
        let src = format!("@prefix : <urn:> . {src}");
        let before = JOIN_CANDIDATES.get();
        SCAN.set(scan);
        let closure = reason_n3_terms(&src, None);
        SCAN.set(false);
        (closure.expect("closes"), JOIN_CANDIDATES.get() - before)
    }

    /// The facts tried by a scan and now. Both derive the same facts in the same order.
    #[track_caller]
    fn tried(src: &str) -> (usize, usize) {
        let (old, scanned) = close(true, src);
        let (new, now) = close(false, src);
        assert_eq!(new.derived, old.derived, "{src}");
        assert_eq!(new.facts, old.facts, "{src}");
        (scanned, now)
    }

    fn each(n: usize, fact: impl Fn(usize) -> String) -> String {
        (0..n).map(|i| fact(i) + " .\n").collect()
    }

    #[test]
    fn a_known_subject_or_object_is_looked_up() {
        let n = 100;
        let data = each(n, |i| {
            format!(":a{i} :same :b{i} ; :p{} :v{i} ; :in :all", i % 7)
        });
        for rule in [
            "{ ?x :same ?y . ?x ?p ?v } => { ?y :has ?v } .",
            "{ ?x :same ?y . ?z ?p ?y } => { ?z :to ?x } .",
            "{ ?x :same ?y . ?x ?p ?y } => { ?x :by ?p } .",
            // Each round derives facts for the next lookup.
            "{ ?x :same ?y . ?x ?p ?v } => { ?y ?p ?v } . { ?x :same ?y } => { ?y :same ?x } .",
        ] {
            let (scanned, now) = tried(&format!("{data} {rule}"));
            assert!(
                scanned > 3 * n * n && now < 100 * n,
                "{rule} {scanned} {now}"
            );
        }
    }

    /// `:all` has a hundred facts and `:v7` one.
    #[test]
    fn the_end_with_fewer_facts_is_looked_up() {
        let n = 100;
        let data = each(n, |i| {
            format!(":all :one :v{i} . :w{i} :two :all . :go :to :v{i}, :w{i}")
        });
        for rule in [
            "{ :go :to ?x . :all ?p ?x } => { ?x :by ?p } .",
            "{ :go :to ?x . ?x ?p :all } => { ?x :by ?p } .",
        ] {
            let (_, now) = tried(&format!("{data} {rule}"));
            assert!(now < 30 * n, "{rule} {now}");
        }
    }

    #[test]
    fn a_single_lookup_builds_no_index() {
        let data = each(100, |i| format!(":a{i} :p{} :v{i}", i % 7));
        let facts = FactIndex::from_iter(
            reason_n3_terms(&format!("@prefix : <urn:> . {data}"), None)
                .expect("closes")
                .facts,
        );
        let ends = [Term::Iri("urn:a3".into()), Term::Var("o".into())].map(BoundTerm::new);
        let [s, o] = &ends;
        assert!(!facts.looks_up_any_predicate(o, o));
        assert!(!facts.looks_up_any_predicate(s, o));
        assert!(facts.looks_up_any_predicate(s, o));
        assert!(!facts.looks_up_any_predicate(o, o));
        assert_eq!(facts.of_any_predicate(s, o).len(), 1);
    }

    /// The long text in the pattern is the same for every row.
    #[test]
    fn the_fixed_part_of_a_list_is_hashed_once() {
        let long = "long ".repeat(200);
        let data = each(100, |i| format!(":a{i} :owner :b{i}"));
        let src = format!(
            "{data} :one :source ( :b7 \"{long}\" ) .
             {{ ?x :owner ?y . ?z ?p ( ?y \"{long}\" ) }} => {{ ?x :from ?z }} ."
        );
        let before = SHARED_HASHES.get();
        assert_eq!(close(false, &src).0.derived.len(), 1);
        assert!(SHARED_HASHES.get() - before < 20);
    }

    /// The order of a scan depends on the size of the table and on what it held before.
    #[test]
    fn a_lookup_keeps_the_order_of_a_scan() {
        let iri = |name: String| Term::Iri(format!("urn:{name}"));
        let mut facts = FactIndex::default();
        for i in 0..3000 {
            facts.insert(SharedFact::new([
                iri(format!("s{}", i % 11)),
                iri(format!("p{}", i % 7)),
                iri(format!("o{}", i * i % 101)),
            ]));
            if i % 37 != 0 {
                continue;
            }
            let var = || BoundTerm::new(Term::Var("v".into()));
            let s = || BoundTerm::new(iri(format!("s{}", i % 11)));
            let o = || BoundTerm::new(iri(format!("o{}", i * i % 101)));
            for (s, o) in [(s(), var()), (var(), o()), (s(), o())] {
                let same =
                    |known: &BoundTerm, t: &Term| !known.term().is_ground() || known.term() == t;
                let found = facts.of_any_predicate(&s, &o);
                let found = found
                    .into_iter()
                    .filter(|f| same(&s, &f[0]) && same(&o, &f[2]));
                let scanned = facts
                    .all
                    .iter()
                    .filter(|f| same(&s, &f[0]) && same(&o, &f[2]));
                assert!(found.eq(scanned));
            }
        }
    }

    #[test]
    fn random_rules_derive_the_same_facts_in_the_same_order() {
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut below = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 20) as usize % n
        };
        let mut fewer = 0;
        for _ in 0..300 {
            let mut src = String::new();
            for _ in 0..60 {
                writeln!(src, ":n{} :n{} :n{} .", below(8), below(4), below(8)).expect("written");
            }
            for _ in 0..1 + below(3) {
                let mut term = |known: usize, of: usize| match below(of) {
                    k if k < known => format!(":n{}", below(4)),
                    _ => format!("?{}", ["x", "y", "z"][below(3)]),
                };
                let mut atom = || [term(1, 8), term(1, 2), term(1, 5)].join(" ");
                let premise = [atom(), atom(), atom()].join(" . ");
                let vars: Vec<&str> = ["?x", "?y", "?z"]
                    .into_iter()
                    .filter(|v| premise.contains(v))
                    .collect();
                let (s, o) = match vars.len() {
                    0 => (":n1", ":n2"),
                    n => (vars[below(n)], vars[below(n)]),
                };
                let head = match below(3) {
                    // The names of new nodes follow the order of the rows.
                    0 => format!("[ :of {o} ] :is 1"),
                    _ => format!("{s} :n{} {o}", below(5)),
                };
                writeln!(src, "{{ {premise} }} => {{ {head} }} .").expect("written");
            }
            let (scanned, now) = tried(&src);
            fewer += usize::from(now < scanned);
        }
        assert!(fewer > 80, "{fewer}");
    }
}
