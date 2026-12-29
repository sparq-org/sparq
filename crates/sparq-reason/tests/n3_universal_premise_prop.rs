//! GH #6882: random documents whose rule premises declare their own universals.
//!
//! * `a_firing_is_entailed`: a model check. Every stored universal is expanded over a
//!   small domain with two fresh constants, and `∀x. P(x, y)` needs one choice of `y`, free
//!   of the fresh constants, that proves the atoms with a fresh constant for each `x`.
//!   The document closed as a formula by `log:supports` must give the same answer.
//! * the text, incremental and compiled engines derive the same closures.

use sparq_reason::n3::Term;
use sparq_reason::{reason_n3_terms, MaterializedN3Graph};
use std::collections::BTreeSet;

const PREFIX: &str = "@prefix : <http://ex/>. @prefix log: <http://www.w3.org/2000/10/swap/log#>.";

/// Deterministic xorshift64*, as in the other property tests of this crate.
struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) % n as u64) as usize
    }
    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len())]
    }
}

/// A term of the generated fragment. Names starting with `z` are the document's
/// universals, `x` the premise's, `?` ordinary variables, `_:` blanks, `#` fresh constants.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum T {
    Name(String),
    /// `( name :a )`
    List(String),
    /// A blank's witness for one value of each document universal.
    Witness(String),
}
type Atom = [T; 3];

fn name(s: &str) -> T {
    T::Name(s.into())
}

impl std::fmt::Display for T {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n3 = |n: &str| match n.starts_with(['?', '_']) {
            true => n.to_string(),
            false => format!(":{n}"),
        };
        match self {
            T::Name(n) => write!(f, "{}", n3(n)),
            T::List(n) => write!(f, "( {} :a )", n3(n)),
            T::Witness(_) => unreachable!("only in the expansion"),
        }
    }
}

fn atoms(ts: &[Atom]) -> String {
    ts.iter()
        .map(|[s, p, o]| format!("{s} {p} {o}. "))
        .collect()
}

fn term(r: &mut Rng, names: &[&str]) -> T {
    let n = r.pick(names);
    match r.below(9) {
        0 if !n.starts_with('_') => T::List(n.into()),
        _ => name(n),
    }
}

fn row(r: &mut Rng, names: &[&str], predicates: &[&str]) -> Atom {
    [term(r, names), name(r.pick(predicates)), term(r, names)]
}

fn hits(facts: &[[Term; 3]]) -> bool {
    facts
        .iter()
        .any(|f| f[0] == Term::Iri("http://ex/hit".into()))
}

/// Every instance of the facts over the domain. The fresh constants `#1` and `#2` stand for
/// the premise's `x1` and `x2`.
fn expansion(facts: &[Atom]) -> BTreeSet<Atom> {
    const DOMAIN: [&str; 6] = ["a", "b", "c", "d", "#1", "#2"];
    let mut out = BTreeSet::new();
    for z1 in DOMAIN {
        for z2 in DOMAIN {
            let value = |n: &str| match n {
                "z1" => z1.to_string(),
                "z2" => z2.to_string(),
                _ => n.to_string(),
            };
            out.extend(facts.iter().map(|f| {
                f.each_ref().map(|t| match t {
                    T::Name(n) if n.starts_with('_') => T::Witness(format!("{n} {z1} {z2}")),
                    T::Name(n) => T::Name(value(n)),
                    T::List(n) => T::List(value(n)),
                    T::Witness(_) => unreachable!(),
                })
            }));
        }
    }
    out
}

/// Does one choice of the ordinary variables, free of the fresh constants, prove `premise`?
fn entailed(premise: &[Atom], rows: &BTreeSet<Atom>, bound: &[(String, T)]) -> bool {
    let Some((atom, rest)) = premise.split_first() else {
        return true;
    };
    let fresh = |t: &T| matches!(t, T::Name(n) | T::List(n) | T::Witness(n) if n.contains('#'));
    rows.iter().any(|row| {
        let mut b = bound.to_vec();
        atom.iter().zip(row).all(|(pat, value)| {
            // A member name inside a list pattern matches the same position of a list value.
            let (n, value) = match (pat, value) {
                (T::Name(n), v) => (n, v.clone()),
                (T::List(n), T::List(v)) => (n, T::Name(v.clone())),
                _ => return false,
            };
            if let Some(i) = n.strip_prefix('x') {
                return value == T::Name(format!("#{i}"));
            }
            if !n.starts_with('?') {
                return value == T::Name(n.clone());
            }
            match b.iter().find(|(k, _)| k == n) {
                Some((_, old)) => *old == value,
                None => {
                    b.push((n.clone(), value.clone()));
                    !fresh(&value)
                }
            }
        }) && entailed(rest, rows, &b)
    })
}

/// Is `fact` the statement `atom` up to a one-to-one renaming of universals? For a premise
/// with no ordinary variable this decides what the engine documents that it proves.
fn renames(atom: &Atom, fact: &Atom) -> bool {
    let mut sent: Vec<(&str, &str)> = Vec::new();
    atom.iter().zip(fact).all(|(a, f)| {
        let (a, f) = match (a, f) {
            (T::Name(a), T::Name(f)) | (T::List(a), T::List(f)) => (a.as_str(), f.as_str()),
            _ => return false,
        };
        if !a.starts_with('x') {
            return a == f;
        }
        let known = sent.iter().find(|(x, z)| *x == a || *z == f).copied();
        if known.is_none() {
            sent.push((a, f));
        }
        f.starts_with('z') && known.is_none_or(|pair| pair == (a, f))
    })
}

#[test]
fn a_firing_is_entailed() {
    let mut r = Rng(0x6882);
    let (mut fired, mut refuted, mut exact) = (0, 0, 0);
    for case in 0..6000 {
        let facts: Vec<Atom> = (0..1 + r.below(5))
            .map(|_| {
                row(
                    &mut r,
                    &["z1", "z1", "z2", "z2", "a", "b", "_:n"],
                    &["p", "q"],
                )
            })
            .collect();
        let ordinary = r.below(3) > 0;
        let names: &[&str] = match ordinary {
            true => &["x1", "x1", "x2", "?u", "?v", "a"],
            false => &["x1", "x1", "x2", "a", "b"],
        };
        let predicates: &[&str] = if ordinary {
            &["p", "p", "q", "q", "?p"]
        } else {
            &["p", "q"]
        };
        let premise: Vec<Atom> = (0..1 + r.below(3))
            .map(|_| row(&mut r, names, predicates))
            // A list under a variable predicate is refused as a list relation's subject.
            .filter(|a| !matches!(a, [T::List(_), T::Name(p), _] if p == "?p"))
            .collect();
        if !atoms(&premise).contains(":x") {
            continue;
        }
        // The facts stay asserted beside a backward rule on another predicate, in half the
        // cases where no variable predicate could reach it.
        let backward = match r.below(2) == 0 && !atoms(&premise).contains("?p") {
            true => "{ ?s :t ?o } <= { ?s :p ?o }.",
            false => "",
        };
        let body = format!(
            "@forAll :z1, :z2. {} {{ @forAll :x1, :x2. {} }} => {{ :hit :by :rule }}. {backward}",
            atoms(&facts),
            atoms(&premise)
        );
        let src = format!("{PREFIX} {body}");
        let fires = hits(
            &reason_n3_terms(&src, None)
                .unwrap_or_else(|e| panic!("{case}: {e}\n{src}"))
                .facts,
        );
        let holds = entailed(&premise, &expansion(&facts), &[]);
        assert!(!fires || holds, "{case}: not entailed\n{src}");
        if !ordinary {
            let proved = premise.iter().all(|a| facts.iter().any(|f| renames(a, f)));
            assert_eq!(fires, proved, "{case}\n{src}");
            exact += usize::from(proved);
        }
        fired += usize::from(fires);
        // The same document closed as a formula, whose universals are then its own.
        let closed = format!(
            "{PREFIX} :k :is {{ {body} }}. \
             {{ :k :is ?f. ?f log:supports {{ :hit :by :rule }} }} => {{ :hit :in :closure }}."
        );
        let closed = reason_n3_terms(&closed, None).unwrap().facts;
        assert_eq!(hits(&closed), fires, "{case}: closure\n{src}");
        refuted += usize::from(!holds);
        let graph = MaterializedN3Graph::new(&src, &[]).unwrap();
        assert_eq!(hits(&graph.closure()), fires, "{case}: incremental\n{src}");
    }
    assert!(
        fired > 300 && refuted > 300 && exact > 50,
        "{fired} {refuted} {exact}"
    );
}

fn iri(n: &str) -> Term {
    Term::Iri(format!("http://ex/{n}"))
}

/// Rules over the ground predicates `p` and `q` and the derived `d` and `e`, with a mix of
/// quantified premises and formula-scoped universals in containment patterns.
fn rule(r: &mut Rng, k: usize) -> String {
    let atom = |r: &mut Rng, names: &[&str], predicates: &[&str]| {
        let [s, p, o] = [r.pick(names), r.pick(predicates), r.pick(names)].map(name);
        atoms(&[[s, p, o]])
    };
    let plain = atom(r, &["?s", "?o", "a"], &["p", "q", "d"]);
    let inner = atom(r, &["x1", "x1", "?s", "b"], &["p", "q"]);
    let quantified = atom(r, &["x1", "x1", "?s", "b"], &["p", "q", "d"]);
    match r.below(5) {
        0 => "{ ?s :p ?o } => { ?s :d ?o }.".into(),
        1 => format!("{{ {plain} }} => {{ :plain{k} :by :rule }}."),
        2 => format!("{{ {plain} ?g log:notIncludes {{ @forAll :x1. {inner} }} }} => {{ :absent{k} :by :rule }}."),
        3 => format!("{{ {plain} ?g log:includes {{ @forAll :x1. {inner} }} }} => {{ :present{k} :by :rule }}."),
        _ => format!("{{ @forAll :x1. {plain} {quantified} }} => {{ :hit{k} :by :rule }}."),
    }
}

fn closure_set(facts: &[[Term; 3]]) -> BTreeSet<String> {
    facts.iter().map(|f| format!("{f:?}")).collect()
}

#[test]
fn incremental_updates_match_the_text_engine() {
    let mut r = Rng(0x7051);
    let mut quantified = 0;
    for case in 0..400 {
        let mut rules: String = (0..1 + r.below(4)).map(|k| rule(&mut r, k)).collect();
        // A stored universal can support the quantified premises of any of the rules.
        if r.below(2) == 0 {
            let fact = ["z1", r.pick(&["p", "q"]), r.pick(&["z1", "a", "b"])].map(name);
            rules = format!("@forAll :z1. {}{rules}", atoms(&[fact]));
        }
        quantified += usize::from(rules.contains(":hit"));
        let doc = format!("{PREFIX} {rules}");
        let mut graph =
            MaterializedN3Graph::new(&doc, &[]).unwrap_or_else(|e| panic!("{e}\n{doc}"));
        let mut base: Vec<[&str; 3]> = Vec::new();
        for _ in 0..6 {
            let fact = [
                r.pick(&["a", "b", "c"]),
                r.pick(&["p", "q"]),
                r.pick(&["a", "b", "c"]),
            ];
            match base.iter().position(|f| *f == fact) {
                Some(i) => {
                    base.remove(i);
                    graph.delete(&[fact.map(iri)]);
                }
                None => {
                    base.push(fact);
                    graph.insert(&[fact.map(iri)]);
                }
            }
            let facts: String = base.iter().map(|f| atoms(&[f.map(name)])).collect();
            let src = format!("{doc} {facts}");
            let text = reason_n3_terms(&src, None).unwrap().facts;
            assert_eq!(
                closure_set(&graph.closure()),
                closure_set(&text),
                "{case}\n{src}"
            );
        }
    }
    assert!(quantified > 100, "{quantified}");
}

#[cfg(feature = "compiled-rules")]
#[test]
fn compiled_rules_match_the_text_engine() {
    use sparq_reason::n3::compiled::{compile, eval, intern_facts};
    let mut r = Rng(0x7519);
    let (mut quantified, mut scoped) = (0, 0);
    for case in 0..1500 {
        let rules: String = (0..1 + r.below(4)).map(|k| rule(&mut r, k)).collect();
        let facts: String = (0..r.below(6))
            .map(|_| {
                atoms(&[[
                    r.pick(&["a", "b", "c"]),
                    r.pick(&["p", "q"]),
                    r.pick(&["a", "b", "c"]),
                ]
                .map(name)])
            })
            .collect();
        let doc = format!("{PREFIX} {rules}");
        let compiled = compile(&doc).unwrap_or_else(|e| panic!("{e}\n{doc}"));
        let mut dict = sparq_core::dict::Dict::new();
        let ids = intern_facts(&mut dict, &format!("{PREFIX} {facts}")).unwrap();
        let got: BTreeSet<_> = eval(&mut dict, &ids, &compiled)
            .unwrap()
            .into_iter()
            .collect();
        let src = format!("{doc} {facts}");
        let want: BTreeSet<_> = reason_n3_terms(&src, None)
            .unwrap()
            .facts
            .iter()
            .map(|f| {
                f.each_ref().map(|t| match t {
                    Term::Iri(i) => dict.intern_iri(i),
                    other => panic!("not an IRI: {other:?}"),
                })
            })
            .collect();
        assert_eq!(got, want, "{case}\n{src}");
        quantified += usize::from(rules.contains(":hit"));
        scoped += usize::from(rules.contains(":absent") || rules.contains(":present"));
    }
    assert!(quantified > 300 && scoped > 300, "{quantified} {scoped}");
}
