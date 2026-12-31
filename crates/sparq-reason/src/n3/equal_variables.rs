//! `?y log:equalTo ?z` between two variables of a premise.
//!
//! The equality is tested once both variables have a value. In
//! `{ ?x :next ?y . ?z :kind ?k . ?y log:equalTo ?z }` the second join then pairs each `?y` with
//! each `?z`, and the test keeps one pair of many. But a row can only pass if `?z` has the value
//! that `?y` has, so the join that binds `?z` starts from this value, as it does when both
//! places have the same variable.
//!
//! Other rows would fail the test and nothing else. The rows that are left out have an atomic
//! term in each of the two variables, and two different ones are never equal later. All atoms
//! before the join leave `?z` unread, and the join itself only compares terms
//! ([`super::join_order::is_plain_join`]).

use super::{
    builtin, is_atomic, quoted_universal, variables, Binding, BoundTerm, Builtin, FactIndex, Term,
};
use std::ops::Range;
use std::rc::Rc;

/// A variable that has the value of another one.
pub(super) struct EqualVariable {
    known: Rc<str>,
    variable: Rc<str>,
    /// The first atom that mentions `variable`.
    at: usize,
}

/// The equalities of `premise` between two variables.
pub(super) fn equal_variables(premise: &[[Term; 3]]) -> Vec<EqualVariable> {
    let mut found = Vec::new();
    #[cfg(test)]
    if tests::AS_WRITTEN.get() {
        return found;
    }
    for atom in premise {
        let [Term::Var(a), p, Term::Var(b)] = atom else {
            continue;
        };
        if a == b
            || builtin(p) != Some(Builtin::LogEq)
            || [a, b].iter().any(|v| quoted_universal(v))
        {
            continue;
        }
        for (known, variable) in [(a, b), (b, a)] {
            let first = premise
                .iter()
                .position(|atom| variables(atom).contains(variable));
            found.extend(first.map(|at| EqualVariable {
                known: known.as_str().into(),
                variable: variable.as_str().into(),
                at,
            }));
        }
    }
    found
}

/// Bind in `rows` what the plain joins `from` would bind to the value of a known variable.
pub(super) fn bind(
    equal: &[EqualVariable],
    from: Range<usize>,
    premise: &[[Term; 3]],
    facts: &FactIndex,
    rows: &mut [Binding],
) {
    for e in equal.iter().filter(|e| from.contains(&e.at)) {
        let stored = facts.p.get(&premise[e.at][1]);
        if stored.is_some_and(|stored| stored.has_non_atomic_terms) {
            continue;
        }
        for row in rows.iter_mut() {
            // Lists and formulas equal no atomic term, and long ones take long to look up.
            let value = row.map.get(&e.known).filter(|v| is_atomic(v.term()));
            if let Some(value) = value.filter(|_| !row.map.contains_key(&e.variable)) {
                let value: BoundTerm = value.clone();
                row.map.insert(e.variable.clone(), value);
                #[cfg(test)]
                tests::BOUND.set(tests::BOUND.get() + 1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{reason_n3_proof_run, reason_n3_terms, tests::JOIN_CANDIDATES, N3Closure};
    use sparq_core::dict::Dict;
    use std::cell::Cell;
    use std::fmt::Write;

    thread_local! {
        /// The values that joins started from.
        pub(super) static BOUND: Cell<usize> = const { Cell::new(0) };
        /// Only test the equalities.
        pub(super) static AS_WRITTEN: Cell<bool> = const { Cell::new(false) };
    }

    const PREFIXES: &str = "@prefix : <urn:> . @prefix log: <http://www.w3.org/2000/10/swap/log#> .
        @prefix math: <http://www.w3.org/2000/10/swap/math#> . ";

    fn close(as_written: bool, src: &str) -> (N3Closure, usize) {
        AS_WRITTEN.set(as_written);
        let before = JOIN_CANDIDATES.get();
        let closure = reason_n3_terms(&format!("{PREFIXES}{src}"), None);
        AS_WRITTEN.set(false);
        (
            closure.unwrap_or_else(|e| panic!("{e}: {src}")),
            JOIN_CANDIDATES.get() - before,
        )
    }

    /// The facts that joins tried when the equalities are only tested, and now. Both derive the
    /// same facts in the same order.
    #[track_caller]
    fn tried(src: &str) -> (usize, usize) {
        let (old, written) = close(true, src);
        let (new, now) = close(false, src);
        assert_eq!(new.derived, old.derived, "{src}");
        assert_eq!(new.facts, old.facts, "{src}");
        (written, now)
    }

    fn each(n: usize, fact: impl Fn(usize) -> String) -> String {
        (0..n).map(|i| fact(i) + " .\n").collect()
    }

    #[test]
    fn a_join_starts_from_the_equal_variable() {
        let n = 100;
        let data = each(n, |i| {
            format!(
                ":s{i} a :Node ; :next :s{} ; :kind :k{i} . :k{i} a :Kind",
                (i * 7 + 1) % n
            )
        });
        for premise in [
            "?x :next ?y . ?z :kind ?k . ?y log:equalTo ?z",
            "?x :next ?y . ?z :kind ?k . ?z log:equalTo ?y",
            "?y log:equalTo ?z . ?x :next ?y . ?z :kind ?k",
            "?z :kind ?k . ?x :next ?y . ?y log:equalTo ?z",
            // The value goes on to a third variable.
            "?x :next ?y . ?z :kind ?j . ?w :kind ?k . ?y log:equalTo ?z . ?z log:equalTo ?w",
            // The joins change places: the atom with `?z` is not the next one, or not yet the
            // next one when `?y` gets its value.
            "?x :next ?y . ?x log:notEqualTo :k3 . ?k a :Kind . ?z :kind ?k . ?y log:equalTo ?z",
            "?x a :Node . ?k a :Kind . ?x :next ?y . ?z :kind ?k . ?y log:equalTo ?z",
            // Another atom between the joins.
            "?x :next ?y . ?x :kind ?j . ?j log:notEqualTo :k3 . ?z :kind ?k . ?y log:equalTo ?z",
        ] {
            let (written, now) = tried(&format!("{data}{{ {premise} }} => {{ ?x :to ?k }} ."));
            assert!(
                written >= n * n / 2 && now < 10 * n,
                "{premise}: {written} {now}"
            );
        }
    }

    #[test]
    fn only_joins_that_compare_terms_start_from_it() {
        let n = 30;
        let data = each(n, |i| format!(":s{i} :next :s{} ; :size {i}", (i + 1) % n))
            + ":s1 :size 1.0 . :s2 :parts ( :s1 ) . :s3 :parts :s4 . :s3 :holds { :a :b ?free } .\n";
        for premise in [
            // A computed value and one that is equal as a number.
            "?x :size ?y . ( ?y 0.0 ) math:sum ?z . ?y log:equalTo ?z",
            // Equal as numbers, but not the same term.
            "?x :size ?y . ?z :size ?w . ?y math:equalTo ?w",
            // A predicate that has facts with lists or formulas.
            "?x :next ?y . ?z :parts ?k . ?y log:equalTo ?z",
            "?x :next ?y . ?z :holds ?k . ?y log:equalTo ?z",
            // A scoped atom reads the variable before a join binds it.
            "?x :next ?y . :all log:notIncludes { ?z :none ?y } . ?z :size ?k . ?y log:equalTo ?z",
            // No join binds it.
            "?x :next ?y . ?y log:equalTo ?z",
            "?x :next ?y . ?y log:equalTo ?y",
        ] {
            let (written, now) = tried(&format!("{data}{{ {premise} }} => {{ ?x :to 1 }} ."));
            assert_eq!(written, now, "{premise}");
        }
        // A backward rule can prove the second atom.
        let proved = "{ ?a :size ?b } <= { ?b :made ?a } . 7 :made :s7 .
            { ?x :next ?y . ?z :size ?k . ?y log:equalTo ?z } => { ?x :to ?k } .";
        let (written, now) = tried(&format!("{data}{proved}"));
        assert_eq!(written, now);
        // The proofs of a backward rule count their steps.
        let nested = "{ ?x :to ?k } <= { ?x :next ?y . ?z :size ?k . ?y log:equalTo ?z } .
            { ?x :to 1 } => { ?x :is :first } .";
        let (written, now) = tried(&format!("{data}{nested}"));
        assert_eq!(written, now);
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

        fn document(&mut self) -> String {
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
            // Half of the documents have only atomic terms.
            let values = &values[..if self.below(2) == 0 { 7 } else { 10 }];
            for _ in 0..30 {
                let s = self.pick(&[":a", ":b", ":c", ":d"]);
                let p = self.pick(&[":p0", ":p1", ":p2", ":later"]);
                writeln!(src, "{s} {p} {} .", self.pick(values)).expect("written");
            }
            let vars = ["?x", "?y", "?z", "?w"];
            for _ in 0..1 + self.below(3) {
                let mut atoms = vec![
                    format!("?x :p{} ?y", self.below(3)),
                    format!("?z :p{} ?w", self.below(3)),
                ];
                for _ in 0..self.below(3) {
                    let (s, o) = (self.pick(&vars), self.pick(&vars));
                    let p = self.below(4);
                    // A scope without a value is read last.
                    let scope = self.pick(&["?s", ":all"]);
                    let atom = match self.below(12) {
                        0 => format!("{scope} log:notIncludes {{ {s} :p{p} {o} }}"),
                        1 => format!("{scope} log:includes {{ {s} :p{p} {o} }}"),
                        2 => format!("{s} log:notEqualTo {o}"),
                        3 => format!("( {s} {{ {s} :p{p} {o} }} ?l ) log:collectAllIn {scope}"),
                        4 => format!("{s} :p{p} ( {o} )"),
                        _ => format!("{s} :p{p} {o}"),
                    };
                    atoms.insert(self.below(atoms.len() + 1), atom);
                }
                for _ in 0..1 + self.below(2) {
                    let (a, b) = (self.pick(&["?x", "?y"]), self.pick(&["?z", "?w", "?x"]));
                    atoms.insert(self.below(atoms.len() + 1), format!("{a} log:equalTo {b}"));
                }
                let (s, o) = (self.pick(&vars), self.pick(&vars));
                let head = match self.below(4) {
                    // The names of new nodes follow the order of the rows.
                    0 => format!("{s} :new [ :of {o} ]"),
                    1 => format!(":all :lists ( {s} {o} )"),
                    _ => format!("{s} :p{} {o}", self.below(4)),
                };
                writeln!(src, "{{ {} }} => {{ {head} }} .", atoms.join(" . ")).expect("written");
            }
            // Many new facts in the second round.
            src += "{ ?a :later ?b } => { ?a :p1 ?b } .\n";
            if self.below(4) == 0 {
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
        let (count, start) = (read("EQUAL", 600), read("EQUAL_SEED", 1));
        let (mut used, mut total) = (0, 0);
        for seed in start..start + count {
            let src = Random(seed * 0x9E37_79B9).document();
            let run = |as_written: bool| {
                AS_WRITTEN.set(as_written);
                let src = format!("{PREFIXES}{src}");
                let closed = reason_n3_terms(&src, None).map(|c| (c.derived, c.facts));
                let proof = reason_n3_proof_run(&mut Dict::new(), &src);
                AS_WRITTEN.set(false);
                (closed, proof.map(|run| format!("{run:?}")))
            };
            let old = run(true);
            BOUND.set(0);
            let new = run(false);
            // Rows that fail later can no longer make a run fail.
            if old.0.is_ok() {
                assert!(new == old, "{src}");
                total += 1;
                used += usize::from(BOUND.get() > 0);
            }
        }
        println!("{used} of {total} started from an equal variable");
        assert!(used > total / 4, "{used} of {total}");
    }
}
