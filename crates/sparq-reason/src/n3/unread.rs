//! Variables that nothing reads after the join that binds them.
//!
//! `{ ?x :kind ?k . ?y :kind ?k } => { ?k a :Used }` matches each pair of nodes of a kind, and
//! all pairs of one kind draw the same conclusion. Neither `?x` nor `?y` is read again, so two
//! things save the pairs:
//!
//! * A join that binds only such variables tells whether there is a fact, and one is enough.
//! * After any other join, the rows that agree in all variables that are still read are the
//!   same for the rest of the premise and for the conclusion. The first one stays.
//!
//! The conclusions are drawn in the same order, because the first of the equal ones stays the
//! first. A premise with an atom that can read more of a row than the variables that it names,
//! such as a scoped formula, keeps all rows. So does a run that records proofs, and so does a
//! closure inside a rule: its facts become a formula, which holds them in an order that depends
//! on how often each was derived.

use super::{
    bounded::Truncation, join_order, reads_outside_joins, relation, variables, Binding, BwCtx,
    Func, FxHashSet, Relation, Term,
};

/// Rows are only left out when that may leave less than one in this many.
const LOOK: usize = 8;

/// The variables of a premise that are not read again.
pub(super) struct Unread {
    /// For each atom the variables that nothing else reads.
    own: Vec<Vec<String>>,
    /// For each atom the variables that no later atom reads, nor the conclusion.
    done: Vec<Vec<String>>,
}

impl Unread {
    /// `None` when the rows of `premise` are to be kept as they are. The conclusion reads the
    /// variables `conclusion`.
    pub(super) fn of(premise: &[[Term; 3]], conclusion: &[String], bw: &BwCtx) -> Option<Unread> {
        #[cfg(test)]
        if tests::KEEP_ALL.get() {
            return None;
        }
        if premise.len() < 2 || !premise.iter().all(|atom| reads_what_it_names(atom, bw)) {
            return None;
        }
        let read: Vec<Vec<String>> = premise.iter().map(variables).collect();
        let unread = |at: usize, elsewhere: &dyn Fn(usize) -> bool| -> Vec<String> {
            let other = |v: &String| {
                let mut atoms = read.iter().enumerate();
                conclusion.contains(v) || atoms.any(|(i, vars)| elsewhere(i) && vars.contains(v))
            };
            read[at].iter().filter(|v| !other(v)).cloned().collect()
        };
        let atoms = 0..premise.len();
        let own: Vec<_> = atoms.clone().map(|at| unread(at, &|i| i != at)).collect();
        let done: Vec<_> = atoms.map(|at| unread(at, &|i| i > at)).collect();
        // What the last atom ends saves nothing, unless one match of it is enough.
        let (last, before) = done.split_last()?;
        (!last.is_empty() || before.iter().any(|vars| !vars.is_empty()))
            .then_some(Unread { own, done })
    }

    /// Whether one match of `atom`, the join `at`, is enough for `row`.
    pub(super) fn once(&self, at: usize, atom: &[Term; 3], row: &Binding) -> bool {
        let own = &self.own[at];
        !own.is_empty()
            && [&atom[0], &atom[2]].into_iter().all(|t| match t {
                Term::Var(v) => own.contains(v) || row.get(v).is_some(),
                _ => true,
            })
    }

    /// Keep one of the `rows` that are the same for the atoms after `last`.
    pub(super) fn merge(&self, rows: &mut Vec<Binding>, last: usize, run: &Truncation) {
        let done = self.done[..=last].iter().flatten();
        keep_first(rows, |v| !done.clone().any(|d| d == v), run);
    }

    /// The same for the rows that the new facts of the join `at` start. The atoms before it are
    /// still to be matched.
    pub(super) fn merge_started(&self, rows: &mut Vec<Binding>, at: usize, run: &Truncation) {
        keep_first(rows, |v| !self.own[at].iter().any(|d| d == v), run);
    }
}

/// Keep the first of the `rows` that are the same in all variables that are `read`.
///
/// When the first ones are all different, at least one row in [`LOOK`] is, and the others are not
/// worth a look.
#[expect(
    clippy::mutable_key_type,
    reason = "the cached fingerprint is a pure function of the immutable term and never affects equality"
)]
fn keep_first(rows: &mut Vec<Binding>, read: impl Fn(&str) -> bool, run: &Truncation) {
    if rows.len() < 2 {
        return;
    }
    let names = rows[0].map.keys().cloned();
    let (read, unread): (Vec<_>, Vec<_>) = names.partition(|v| read(v));
    if unread.is_empty() {
        return;
    }
    let mut seen = FxHashSet::default();
    let mut first = Vec::with_capacity(rows.len());
    let mut all = true;
    for (at, row) in rows.iter().enumerate() {
        if all && at > LOOK + rows.len() / LOOK || !run.tick(row.len()) {
            return;
        }
        // A row with other variables stays.
        let same = row.len() == rows[0].len() && unread.iter().all(|v| row.get(v).is_some());
        let values: Option<Vec<_>> = read.iter().map(|v| row.map.get(v)).collect();
        let new = !same || values.is_none_or(|values| seen.insert(values));
        first.push(new);
        all &= new;
    }
    let mut first = first.into_iter();
    rows.retain(|_| first.next().unwrap_or(true));
    for row in rows {
        for v in &unread {
            row.map.remove(v);
        }
    }
}

/// Whether `atom` reads only the variables of a row that it names: a join that compares terms,
/// or a builtin that computes with values.
fn reads_what_it_names(atom: &[Term; 3], bw: &BwCtx) -> bool {
    match relation(&atom[1]) {
        Relation::Stored => join_order::is_plain_join(atom, bw),
        Relation::Builtin(_) => true,
        Relation::Func(f) => {
            let reads_formulas = matches!(
                f,
                Func::Conjunction
                    | Func::LogConclusion
                    | Func::ParsedAsN3
                    | Func::Semantics
                    | Func::Content
                    | Func::MemberCount
            );
            !reads_formulas && !reads_outside_joins(atom)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        bounded::Truncation, reason_n3_proof_run, reason_n3_query_terms, reason_n3_terms,
        reason_n3_terms_with_limits, tests::DELTA_CANDIDATES, tests::JOIN_CANDIDATES, Binding,
        BoundTerm, ClosureLimits, N3Closure, NegationCycles, Term,
    };
    use super::{keep_first, Unread};
    use sparq_core::dict::Dict;
    use std::cell::Cell;
    use std::fmt::Write;

    thread_local! {
        pub(super) static KEEP_ALL: Cell<bool> = const { Cell::new(false) };
    }

    const PREFIXES: &str = "@prefix : <urn:> . @prefix log: <http://www.w3.org/2000/10/swap/log#> .
        @prefix math: <http://www.w3.org/2000/10/swap/math#> .
        @prefix string: <http://www.w3.org/2000/10/swap/string#> . ";

    fn with<T>(keep_all: bool, run: impl FnOnce() -> T) -> (T, usize) {
        KEEP_ALL.set(keep_all);
        let before = JOIN_CANDIDATES.get() + DELTA_CANDIDATES.get();
        let result = run();
        KEEP_ALL.set(false);
        (
            result,
            JOIN_CANDIDATES.get() + DELTA_CANDIDATES.get() - before,
        )
    }

    /// The facts tried when all rows are kept, and now. Both derive the same facts in the same
    /// order.
    #[track_caller]
    fn tried(src: &str) -> (usize, usize) {
        let src = format!("{PREFIXES}{src}");
        let close = || reason_n3_terms(&src, None).unwrap_or_else(|e| panic!("{e}: {src}"));
        let (old, all) = with(true, close);
        let (new, now) = with(false, close);
        assert_eq!(new.derived, old.derived, "{src}");
        assert_eq!(sorted(new.facts), sorted(old.facts), "{src}");
        (all, now)
    }

    /// The order of all facts depends on how often the set of them has grown, which a second
    /// copy of a conclusion can bring about.
    fn sorted(facts: Vec<[Term; 3]>) -> Vec<String> {
        let mut facts: Vec<_> = facts.iter().map(|fact| format!("{fact:?}")).collect();
        facts.sort_unstable();
        facts
    }

    fn each(n: usize, fact: impl Fn(usize) -> String) -> String {
        (0..n).map(|i| fact(i) + " .\n").collect()
    }

    fn data(n: usize) -> String {
        each(n, |i| {
            format!(
                ":s{i} :kind :k{} ; :size {i} ; :next :s{} ; :all :one",
                i % 4,
                (i * 7 + 1) % n
            )
        }) + &each(n / 10, |i| format!(":s{} :rare :yes", i * 10))
    }

    #[test]
    fn rules_take_time_in_step_with_the_facts() {
        let n = 200;
        for rule in [
            "{ ?x :kind ?k . ?y :kind ?k } => { ?k a :Used }",
            "{ ?x :all :one . ?y :all :one } => { :a :b :c }",
            "{ ?x :all ?o . ?y :all ?o } => { :a :b :c }",
            "{ ?x :size ?v . ?v math:lessThan 1000 . ?y :rare :yes } => { ?x :ok true }",
            "{ ?y :rare :yes . ?x :size ?v . ?v math:lessThan 1000 } => { ?x :ok true }",
            "{ ?x :kind ?k . ?y :kind ?k . ?y :next ?z . ?z :kind ?j } => { ?k :to ?j }",
            "{ ?x :kind ?k . ?x :size ?v . ?y :kind ?k . ?y :size ?w } => { ?k a :Used }",
            "{ ?x :kind ?k . ?y :kind ?k } => { ?k :new [ a :Node ] }",
            "{ ?x :size ?v . ( ?v 0 ) math:product ?w . ?y :size ?w . ?z :kind ?k } => { ?k :is ?w }",
            // The new facts of a later round start the rows.
            "{ ?x :kind ?k } => { ?x :sort ?k } . { ?x :sort ?k . ?y :sort ?k } => { ?k a :Used }",
            "{ ?x :kind ?k } => { ?x :sort ?k } .
                { ?x :sort ?k . ?y :sort ?k . ?y :rare ?r } => { ?k :with ?r }",
            // A join that needs one match is not worth another order.
            "{ ?x :kind ?k . ?y :kind ?k . ?z :rare ?r . ?z :size ?v } => { ?k :with ?v }",
            // The joins change places.
            "{ ?x :size ?v . ?y :all ?o . ?z :all ?o . ?x :rare ?r . ?x :next ?y } => { ?x :ok ?r }",
            "{ ?x :all ?o . ?y :all ?o . ?x :next ?y . ?x :kind ?k . ?k log:notEqualTo :k0 .
                ?z :kind ?k . ?z :size ?v } => { ?k :with ?v }",
        ] {
            let (all, now) = tried(&format!("{}{rule} .", data(n)));
            assert!(all > n * n / 8 && now < 20 * n, "{rule}: {all} {now}");
        }
    }

    #[test]
    fn other_rows_stay() {
        let n = 40;
        // The facts of a closure inside a rule are the parts of a formula. Its joins change
        // places too.
        let inside = format!(
            "{{ {{ {} {{ ?x :all ?o . ?y :all ?o . ?x :next ?y . ?x :kind ?k . ?z :kind ?k .
                ?k log:notEqualTo :k0 . ?w :kind ?k }} => {{ ?k a :Used }} }}
                log:conclusion ?c }} => {{ :all :have ?c }} .",
            data(n)
        );
        let (all, now) = tried(&inside);
        assert!(all == now && all > 0, "{all} {now}");
        for rule in [
            // Everything is read.
            "{ ?x :kind ?k . ?y :kind ?k } => { ?x :same ?y }",
            "{ ?x :kind ?k . ?y :kind ?k . ?x log:notEqualTo ?y } => { ?x :same ?y }",
            // The list has one item for each row.
            "{ ( ?k { ?x :kind ?k . ?y :kind ?k } ?l ) log:collectAllIn ?s } => { :all :are ?l }",
            "{ { :a :p 1 . :b :p 1 . :c :p 1 . { ?x :p ?k . ?y :p ?k } => { ?k a :Used } }
                log:conclusion ?c } => { :all :have ?c }",
            // The scoped formula could name any variable.
            "{ ?x :kind ?k . ?y :kind ?k . ?s log:notIncludes { ?k :no 1 } } => { ?k a :Used }",
        ] {
            let (all, now) = tried(&format!("{}{rule} .", data(n)));
            assert_eq!(all, now, "{rule}");
        }
        // A backward rule can prove one of the atoms.
        let proved = "{ ?a :kind ?b } <= { ?b :of ?a } . :k0 :of :s1 .
            { ?x :kind ?k . ?y :kind ?k } => { ?k a :Used } .";
        let (all, now) = tried(&format!("{}{proved}", data(n)));
        assert_eq!(all, now);
    }

    /// One match of a join that binds the same variable twice is enough, not one fact.
    #[test]
    fn a_fact_that_does_not_match_is_not_enough() {
        let data = ":a :p :b , :c , :a . :d :p :e . :x :q :y .";
        let rule =
            "{ ?s :q ?o . ?v :p ?v } => { ?s :found 1 } . { ?v :p ?v } => { :one :loop 1 } .";
        let close = |src: &str| reason_n3_terms(&format!("{PREFIXES}{src}"), None).expect("closes");
        assert_eq!(close(&format!("{data} {rule}")).derived.len(), 2);
    }

    /// A universal of the premise is not a value that a fact happens to have, so the first
    /// match is not always the one that counts.
    #[test]
    fn a_premise_with_universals_reads_all_matches() {
        let rule = "{ @forAll :u . ?s :q ?o . :u :p ?v } => { ?s :found 1 } .";
        for (facts, found) in [(":a :p 1 .", 0), ("@forAll :w . :a :p 1 . :w :p 1 .", 1)] {
            let src = format!("{PREFIXES}{facts} :x :q :y . {rule}");
            let derived = reason_n3_terms(&src, None).expect("closes").derived;
            assert_eq!(derived.len(), found, "{derived:?}");
        }
    }

    #[test]
    fn the_first_of_the_equal_rows_stays() {
        let run = Truncation::top_level();
        let row = |of: &[(&str, &str)]| {
            let mut row = Binding::default();
            for (v, value) in of {
                let value = BoundTerm::Inline(Term::Iri((*value).to_owned()));
                row.map.insert((*v).into(), value);
            }
            row
        };
        let names = |of: &[&[&str]]| -> Vec<Vec<String>> {
            let list = |vars: &&[&str]| vars.iter().map(|v| (*v).to_owned()).collect();
            of.iter().map(list).collect()
        };
        let unread = Unread {
            own: names(&[&["x"], &[], &["w"]]),
            done: names(&[&["x"], &["y", "k"], &["w"]]),
        };
        let rows = [
            row(&[("x", "1"), ("y", "1"), ("k", "a"), ("z", "2")]),
            row(&[("x", "2"), ("y", "2"), ("k", "a"), ("z", "1")]),
            row(&[("x", "3"), ("y", "1"), ("k", "a"), ("z", "2")]),
            row(&[("x", "4"), ("y", "2"), ("k", "b"), ("z", "2")]),
            // Rows with other variables.
            row(&[("v", "1"), ("k", "a"), ("y", "2")]),
            row(&[("v", "2"), ("k", "a"), ("y", "2")]),
            row(&[("v", "2"), ("k", "a"), ("y", "1"), ("z", "2")]),
            row(&[("x", "5"), ("y", "1"), ("k", "a"), ("z", "2"), ("v", "3")]),
            row(&[("x", "6"), ("y", "1"), ("k", "a"), ("v", "3")]),
        ];
        let left = |merge: &dyn Fn(&mut Vec<Binding>)| {
            let mut rows = rows.to_vec();
            merge(&mut rows);
            rows.iter().map(show).collect::<Vec<_>>()
        };
        assert_eq!(
            left(&|rows| unread.merge(rows, 0, &run)),
            [
                "k=a y=1 z=2",
                "k=a y=2 z=1",
                "k=b y=2 z=2",
                "k=a v=1 y=2",
                "k=a v=2 y=2",
                "k=a v=2 y=1 z=2",
                "k=a v=3 y=1 z=2",
                "k=a v=3 y=1"
            ]
        );
        assert_eq!(
            left(&|rows| unread.merge(rows, 1, &run)),
            ["z=2", "z=1", "v=1", "v=2", "v=2 z=2", "v=3 z=2", "v=3"]
        );
        // Atoms before it still read `?y` and `?k`.
        assert_eq!(
            left(&|rows| unread.merge_started(rows, 1, &run)),
            left(&|_| {})
        );
        let late = Truncation::top_level_with(ClosureLimits {
            deadline: Some(std::time::Instant::now()),
            ..Default::default()
        });
        for _ in 0..1000 {
            left(&|rows| unread.merge(rows, 0, &late));
        }
        assert!(late.refusal().is_some_and(|e| e.contains("deadline")));
    }

    #[test]
    fn rows_that_differ_are_left_alone() {
        let run = Truncation::top_level();
        for (different, left) in [(1000, 1000), (100, 100), (1, 1)] {
            let mut rows: Vec<_> = (0..1000)
                .map(|i| {
                    let mut row = Binding::default();
                    for (v, of) in [("x", i), ("k", i % different)] {
                        let value = BoundTerm::Inline(Term::Iri(of.to_string()));
                        row.map.insert(v.into(), value);
                    }
                    row
                })
                .collect();
            keep_first(&mut rows, |v| v == "k", &run);
            assert_eq!(rows.len(), left);
            // They keep all their variables then.
            assert_eq!(rows[0].len(), 1 + usize::from(left == 1000));
        }
    }

    fn show(row: &Binding) -> String {
        let mut parts: Vec<_> = row
            .iter()
            .map(|(v, value)| match value {
                Term::Iri(iri) => format!("{v}={iri}"),
                other => panic!("{other:?}"),
            })
            .collect();
        parts.sort_unstable();
        parts.join(" ")
    }

    /// Small random numbers from a seed.
    struct Random(u64);

    impl Random {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 20) as usize % n
        }

        fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
            of[self.below(of.len())]
        }

        fn data(&mut self) -> String {
            let mut src = String::new();
            let values = [
                ":a",
                ":b",
                ":c",
                ":d",
                "1",
                "1.0",
                "\"1\"",
                "( :a )",
                "{ :a :b :c }",
                "{ :a :b ?v }",
            ];
            let values = &values[..if self.below(2) == 0 { 7 } else { 10 }];
            // With many nodes a wrong fact is seldom one that is there anyway.
            let nodes = &[":a", ":b", ":c", ":d", ":e", ":f", ":g", ":h", ":i", ":j"];
            let nodes = &nodes[..if self.below(2) == 0 { 4 } else { 10 }];
            for _ in 0..30 {
                let of = [nodes, values][self.below(2)];
                let (s, o) = (self.pick(nodes), self.pick(of));
                let p = self.pick(&[":p0", ":p1", ":p2", ":later"]);
                writeln!(src, "{s} {p} {o} .").expect("written");
            }
            src
        }

        fn rules(&mut self) -> String {
            let mut src = String::new();
            let vars = ["?x", "?y", "?z", "?w", "?v"];
            for _ in 0..1 + self.below(3) {
                let mut atoms = Vec::new();
                for _ in 0..2 + self.below(3) {
                    let (s, o) = (self.pick(&vars), self.pick(&vars));
                    let p = self.below(4);
                    atoms.push(match self.below(24) {
                        0 => format!(":all log:notIncludes {{ {s} :p{p} {o} }}"),
                        1 => format!("{s} log:notEqualTo {o}"),
                        2 => format!("{s} log:equalTo {o}"),
                        3 => format!("( {s} {{ {s} :p{p} {o} }} ?l ) log:collectAllIn ?s"),
                        4 => format!("{s} :p{p} ( {o} )"),
                        5 => format!("( {s} {o} ) string:concatenation ?v"),
                        6 => format!("{s} math:notLessThan 1"),
                        7 => format!("{s} :p{p} :a"),
                        _ => format!("{s} :p{p} {o}"),
                    });
                }
                let (s, o) = (self.pick(&vars[..3]), self.pick(&vars[..3]));
                let head = match self.below(10) {
                    // The names of new nodes follow the order of the rows.
                    0 => format!("{s} :new [ :of {o} ]"),
                    1 => format!(":all :lists ( {s} {o} )"),
                    2 => format!(":all :holds {{ {s} :b {o} }}"),
                    3 => ":all :found 1".to_owned(),
                    4 => format!("{s} a :Found"),
                    _ => format!("{s} :p{} {o}", self.below(4)),
                };
                writeln!(src, "{{ {} }} => {{ {head} }} .", atoms.join(" . ")).expect("written");
            }
            // Many new facts in the second round.
            src += "{ ?a :later ?b } => { ?a :p1 ?b } .\n";
            if self.below(6) == 0 {
                src += "{ ?a :p3 ?b } <= { ?b :p1 ?a } .\n";
            }
            src
        }
    }

    #[test]
    fn random_rules_derive_the_same_facts_in_the_same_order() {
        let read = |name: &str, default: u64| {
            std::env::var(name).map_or(default, |n| n.parse().expect("a number"))
        };
        let (count, start) = (read("UNREAD", 600), read("UNREAD_SEED", 1));
        let (mut fewer, mut total) = (0, 0);
        for seed in start..start + count {
            let mut random = Random(seed * 0x9E37_79B9);
            let (data, rules) = (random.data(), random.rules());
            let src = format!("{PREFIXES}{data}{rules}");
            let run = |keep_all: bool| {
                with(keep_all, || {
                    let closed = reason_n3_terms(&src, None).map(|c| (c.derived, sorted(c.facts)));
                    let (data, query) = (format!("{PREFIXES}{data}"), format!("{PREFIXES}{rules}"));
                    let found = reason_n3_query_terms(&data, &query);
                    let proof = reason_n3_proof_run(&mut Dict::new(), &src);
                    (closed, found, proof.map(|run| format!("{run:?}")))
                })
            };
            let ((old, all), (new, now)) = (run(true), run(false));
            if old.0.is_ok() {
                assert!(new == old, "{src}");
                total += 1;
                fewer += usize::from(now < all);
            }
        }
        println!("{fewer} of {total} tried fewer facts");
        assert!(fewer > total / 6, "{fewer} of {total}");
    }

    /// A run that ends within its limits when it keeps all rows does so now.
    #[test]
    fn no_limit_refuses_a_run_that_it_allowed() {
        let close = |src: &str, max_join_rows: usize| -> Result<N3Closure, String> {
            let limits = ClosureLimits {
                max_join_rows,
                ..Default::default()
            };
            reason_n3_terms_with_limits(src, None, None, NegationCycles::Reject, limits)
        };
        for seed in 1..=100 {
            let mut random = Random(seed * 0x51_7CC1);
            let src = format!("{PREFIXES}{}{}", random.data(), random.rules());
            let (mut refused, mut allowed) = (0, 1 << 16);
            while allowed - refused > 1 {
                let rows = (allowed + refused) / 2;
                match with(true, || close(&src, rows)).0 {
                    Ok(_) => allowed = rows,
                    Err(_) => refused = rows,
                }
            }
            let Ok(old) = with(true, || close(&src, allowed)).0 else {
                continue;
            };
            let new = close(&src, allowed).unwrap_or_else(|e| panic!("{e}: {src}"));
            assert_eq!(new.derived, old.derived, "{src}");
        }
    }
}
