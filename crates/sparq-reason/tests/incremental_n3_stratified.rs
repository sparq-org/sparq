//! GH #2895: [`MaterializedN3Graph`] over rules that negate. After ANY sequence of inserts
//! and deletes the closure must equal a from-scratch batch run over the same base, for
//! random rule sets mixing joins, recursion, `rdf:type` classes, stratified
//! `log:notIncludes` over derived predicates, the counted builtins, and (in fallback)
//! `log:collectAllIn` and rules that derive rules. Rule sets the batch engine refuses must
//! be refused at construction.

use rustc_hash::FxHashSet;
use sparq_reason::n3::{reason_n3_terms_with_limits, ClosureLimits, NegationCycles, Term};
use sparq_reason::{reason_n3_terms, MaterializedN3Graph, N3Mode};

const PREFIXES: &str = "@prefix : <http://ex/> .\n\
     @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n\
     @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n\
     @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
     @prefix string: <http://www.w3.org/2000/10/swap/string#> .\n";

type Fact = [Term; 3];

/// Deterministic xorshift64* RNG: reproducible failures, no dev-dependency.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        ((self.next() >> 32) % n as u64) as usize
    }
    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
    fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[self.below(xs.len())]
    }
}

/// Some generated rules grow a string every round; a small term allowance refuses them
/// early, in the graph and the batch run alike.
fn limits() -> ClosureLimits {
    let mut limits = ClosureLimits::default();
    limits.max_term_bytes = 1 << 10;
    limits
}

/// Facts written in N3, as terms (the parser is the one the rules go through).
fn facts(src: &str) -> Vec<Fact> {
    reason_n3_terms(&format!("{PREFIXES}{src}"), None)
        .expect("facts parse")
        .facts
}

/// The closure of a from-scratch batch run, `None` when the batch engine refuses it.
fn batch(rules: &str, base: &FxHashSet<String>) -> Option<FxHashSet<Fact>> {
    let src = base
        .iter()
        .fold(format!("{PREFIXES}{rules}"), |src, f| src + f + "\n");
    let closure =
        reason_n3_terms_with_limits(&src, None, None, NegationCycles::Reject, limits()).ok()?;
    Some(closure.facts.iter().map(normal).collect())
}

/// `log:collectAllIn` collects in store order, which a run does not specify: compare its
/// lists as multisets.
fn normal(f: &Fact) -> Fact {
    f.clone().map(|t| match t {
        Term::List(mut ms) => {
            ms.sort_by_key(|m| format!("{m:?}"));
            Term::List(ms)
        }
        t => t,
    })
}

fn assert_matches(g: &MaterializedN3Graph, rules: &str, base: &FxHashSet<String>, at: &str) {
    let want = batch(rules, base);
    assert_eq!(
        g.stratification_warning().is_some(),
        want.is_none(),
        "{at}: refusal"
    );
    // A refused run fails closed: the base alone.
    let want = want.unwrap_or_else(|| base.iter().flat_map(|f| facts(f)).collect());
    let held: FxHashSet<Fact> = g.closure().iter().map(normal).collect();
    let missing: Vec<_> = want.difference(&held).take(4).collect();
    let extra: Vec<_> = held.difference(&want).take(4).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "{at} ({:?}): closure differs from a fresh run\n missing {missing:?}\n extra {extra:?}\n\
         rules:\n{rules}\nbase: {base:#?}",
        g.mode()
    );
    assert_eq!(g.len(), g.closure().len(), "{at}: len");
}

/// Predicates of the generated rules, lowest first. Most rules read lower predicates and
/// conclude higher ones, so most generated negations are stratifiable.
const PREDS: [&str; 7] = [":p0", ":p1", ":p2", ":p3", ":p4", ":p5", ":p6"];
const NODES: [&str; 7] = [":a", ":b", ":c", ":d", ":e", ":f", ":g"];
const CLASSES: [&str; 3] = [":C0", ":C1", ":C2"];
const VARS: [&str; 5] = ["?x", "?x", "?y", "?y", "?z"];
/// Other objects: literals that differ only by datatype, language or lexical form (some
/// naming a node), a blank node, a list and a triple term.
const VALUES: [&str; 11] = [
    "_:n",
    "true",
    "(:a \"x\")",
    "<<( :a :p0 :b )>>",
    "\"http://ex/a\"",
    "\"http://ex/a\"@en",
    "\"http://ex/b\"^^:dt",
    "\"1\"^^xsd:integer",
    "\"01\"^^xsd:integer",
    "\"a b\"",
    "\"\"",
];

fn var_or(rng: &mut Rng, consts: &[&str]) -> String {
    let consts = if rng.one_in(12) { consts } else { &VARS };
    rng.pick(consts).into()
}

/// A pattern over a predicate of level `lo..hi`, sometimes an `rdf:type` atom.
fn atom(rng: &mut Rng, lo: usize, hi: usize) -> String {
    let s = var_or(rng, &NODES);
    if rng.one_in(6) {
        let class = if rng.one_in(6) {
            "?z"
        } else {
            CLASSES[rng.below(3)]
        };
        return format!("{s} a {class}");
    }
    let o = var_or(rng, &NODES);
    format!("{s} {} {o}", PREDS[lo + rng.below(hi - lo)])
}

fn builtin(rng: &mut Rng) -> &'static str {
    rng.pick(&[
        "?u log:uri ?y",
        "?x log:uri ?u",
        "?x log:uri ?y",
        "?y log:uri ?z",
        "?x log:notEqualTo ?y",
        "?y log:equalTo ?z",
        "(\"http://ex/\" ?y) string:concatenation ?u",
        "(?y \"^(h[a-z:/]*).*$\") string:scrape ?u",
        "?y string:encodeForUri ?u",
    ])
}

/// A rule concluding into `level`; `derived` holds the levels concluded by rules before it.
fn rule(rng: &mut Rng, level: usize, derived: &[usize]) -> String {
    let below: Vec<usize> = derived.iter().copied().filter(|&d| d < level).collect();
    let lower = |rng: &mut Rng| match below.len() {
        0 => PREDS[rng.below(level)],
        _ if rng.one_in(3) => PREDS[rng.below(level)],
        n => PREDS[below[rng.below(n)]],
    };
    if rng.one_in(2) {
        // A plain shape, so that most sets hold a guard whose truth the facts decide.
        let (join, o) = match rng.below(3) {
            0 => (format!(" . ?y {} ?z", PREDS[level]), "?z"),
            1 => (format!(" . ?y {} ?z", lower(rng)), "?z"),
            _ => (String::new(), "?y"),
        };
        let guard = match rng.below(3) {
            0 => String::new(),
            1 => format!(" . ?S log:notIncludes {{ ?x {} {o} }}", lower(rng)),
            _ => format!(" . ?S log:notIncludes {{ {o} {} ?w }}", lower(rng)),
        };
        let (p, head) = (lower(rng), PREDS[level]);
        return format!("{{ ?x {p} ?y{join}{guard} }} => {{ ?x {head} {o} }} .\n");
    }
    let mut premise = vec![format!("?x {} ?y", lower(rng))];
    for _ in 0..rng.below(4).saturating_sub(1) {
        let hi = if rng.one_in(3) { level + 1 } else { level };
        premise.push(match rng.below(5) {
            0 => atom(rng, 0, hi),
            n => format!("{} {} ?z", ["?x", "?y"][n % 2], PREDS[rng.below(hi)]),
        });
    }
    for k in 0..rng.below(4).saturating_sub(1) {
        let mut inner = vec![match rng.below(4) {
            0 => format!("?x {} ?y", lower(rng)),
            1 => format!("?y {} ?w", lower(rng)),
            2 => format!("?w {} ?x", lower(rng)),
            _ => atom(rng, 0, level + 1),
        }];
        if rng.one_in(3) {
            inner.push(format!("?w {} ?v", lower(rng)));
        }
        // Two scopes may share their variable.
        let scope = if rng.one_in(2) { 0 } else { k };
        premise.push(format!("?S{scope} log:notIncludes {{ {} }}", inner.join(" . ")));
    }
    let computes = rng.one_in(3);
    if computes {
        premise.insert(rng.below(premise.len() + 1), builtin(rng).into());
    }
    let head = |rng: &mut Rng, p: usize| {
        let o = if computes && rng.one_in(2) {
            "?u".into()
        } else {
            var_or(rng, &NODES)
        };
        format!(
            "{} {} {o}",
            rng.pick(&["?x", "?x", "?y", "?z", ":a"]),
            PREDS[p]
        )
    };
    let mut conclusion = vec![head(rng, level)];
    if rng.one_in(3) {
        conclusion.push(if rng.one_in(2) {
            let above = level + rng.below(PREDS.len() - level);
            head(rng, above)
        } else {
            let class = if rng.one_in(8) {
                "?y"
            } else {
                CLASSES[rng.below(3)]
            };
            format!("?x a {class}")
        });
    }
    format!(
        "{{ {} }} => {{ {} }} .\n",
        premise.join(" . "),
        conclusion.join(" . ")
    )
}

fn rule_set(rng: &mut Rng) -> String {
    let mut out = String::new();
    let mut derived = Vec::new();
    for k in 0..2 + rng.below(6) {
        let level = 1 + (k + rng.below(3)) % (PREDS.len() - 1);
        out += &rule(rng, level, &derived);
        derived.push(level);
    }
    if rng.one_in(12) {
        out += "{ ?x :p1 ?y . (?v { ?x :p2 ?v } ?l) log:collectAllIn ?S } => { ?x :p6 ?l } .\n";
    }
    if rng.one_in(12) {
        out += "{ ?x :p1 :a } => { { ?s :p2 ?x } => { ?s :p6 ?x } } .\n";
    }
    out
}

fn random_fact(rng: &mut Rng) -> String {
    let s = rng.pick(&NODES);
    if rng.one_in(8) {
        return format!("{s} a {} .", CLASSES[rng.below(3)]);
    }
    // Any predicate, derived ones included: a fact can be both asserted and derived.
    let p = if rng.one_in(3) {
        rng.below(PREDS.len())
    } else {
        rng.below(3)
    };
    let o = if rng.one_in(5) {
        rng.pick(&VALUES)
    } else {
        rng.pick(&NODES)
    };
    format!("{s} {} {o} .", PREDS[p])
}

/// What a schedule covered, so the test cannot pass by never meeting the case.
#[derive(Default, Debug)]
struct Coverage {
    counting: usize,
    fallback: usize,
    refused: usize,
    /// Counting-mode inserts after which a derived fact was gone, and deletes that added one.
    insert_retracted: usize,
    delete_added: usize,
}

fn differential(seed: u64, cases: usize, steps: usize) -> Coverage {
    let mut rng = Rng(seed);
    let mut seen = Coverage::default();
    for case in 0..cases {
        let rules = rule_set(&mut rng);
        let doc = format!("{PREFIXES}{rules}");
        let mut base: FxHashSet<String> =
            (0..rng.below(30)).map(|_| random_fact(&mut rng)).collect();
        let initial: Vec<Fact> = base.iter().flat_map(|f| facts(f)).collect();
        let mut g = match MaterializedN3Graph::with_limits(&doc, &initial, limits()) {
            Ok(g) => g,
            Err(e) => {
                assert!(batch(&rules, &base).is_none(), "case {case}: {e}\n{rules}");
                seen.refused += 1;
                continue;
            }
        };
        assert_matches(&g, &rules, &base, &format!("case {case}, initial"));
        for step in 0..steps {
            let inserting = rng.one_in(2);
            let delta: Vec<String> = (0..1 + rng.below(3))
                .map(|_| match base.iter().nth(rng.below(base.len().max(1))) {
                    Some(f) if inserting == rng.one_in(6) => f.clone(),
                    _ => random_fact(&mut rng),
                })
                .collect();
            let terms: Vec<Fact> = delta.iter().flat_map(|f| facts(f)).collect();
            let before: FxHashSet<Fact> = g.closure().into_iter().collect();
            let counting = g.mode() == N3Mode::Counting;
            if inserting {
                g.insert(&terms);
                base.extend(delta);
            } else {
                g.delete(&terms);
                delta.iter().for_each(|f| {
                    base.remove(f);
                });
            }
            assert_matches(
                &g,
                &rules,
                &base,
                &format!("case {case}, step {step}, {terms:?}"),
            );
            if counting && g.mode() == N3Mode::Counting {
                seen.counting += 1;
                let after: FxHashSet<Fact> = g.closure().into_iter().collect();
                seen.insert_retracted += usize::from(inserting && !before.is_subset(&after));
                seen.delete_added += usize::from(!inserting && !after.is_subset(&before));
            } else {
                seen.fallback += 1;
            }
        }
    }
    seen
}

#[test]
fn random_rule_sets_match_a_fresh_run_after_every_mutation() {
    let seen = differential(0x2895_2026_1224_0001, 300, 12);
    assert!(
        seen.counting > 1000
            && seen.fallback > 100
            && seen.refused > 10
            && seen.insert_retracted > 20
            && seen.delete_added > 20,
        "{seen:?}"
    );
}

/// `log:uri` reads a literal of any datatype or language as the IRI it names, but an IRI's
/// own text is an `xsd:string`. Which direction applies follows the premise's written
/// order, whichever atom a delta starts from.
#[test]
fn log_uri_direction_does_not_depend_on_the_delta() {
    let doc = [":a :l \"http://ex/i\"@en .", ":i :q :o ."];
    for (rule, derives) in [
        (
            "{ ?d :l ?t . ?i log:uri ?t . ?i :q ?o } => { ?d :r ?o } .",
            true,
        ),
        (
            "{ ?d :l ?t . ?i :q ?o . ?i log:uri ?t } => { ?d :r ?o } .",
            false,
        ),
    ] {
        for order in [[0, 1], [1, 0]] {
            let mut base = FxHashSet::default();
            let mut g = MaterializedN3Graph::new(&format!("{PREFIXES}{rule}"), &[]).expect("rules");
            assert_eq!(g.mode(), N3Mode::Counting);
            for i in order {
                g.insert(&facts(doc[i]));
                base.insert(doc[i].to_string());
                assert_matches(&g, rule, &base, &format!("{rule} {order:?}"));
            }
            assert_eq!(g.len(), 2 + usize::from(derives), "{rule} {order:?}");
            assert_eq!(g.mode(), N3Mode::Counting);
        }
    }
}

/// A variable written inside a triple term counts as an input of the builtin around it.
#[test]
fn a_builtin_waits_for_the_variables_of_a_triple_term() {
    let rule = "{ ?x :p ?y . ?t log:equalTo <<( ?x :p ?y )>> . ?z :q ?t } => { ?x :r ?z } .";
    let mut base = FxHashSet::default();
    let mut g = MaterializedN3Graph::new(&format!("{PREFIXES}{rule}"), &[]).expect("rules");
    for fact in [":a :p :b .", ":z :q <<( :a :p :b )>> .", ":z :q :other ."] {
        g.insert(&facts(fact));
        base.insert(fact.to_string());
        assert_matches(&g, rule, &base, fact);
    }
    assert_eq!(g.len(), 4);
}

/// Mutate `g` one fact at a time, each step checked against a fresh run, and require that
/// no step rebuilt.
fn walk(rules: &str, initial: &[&str], steps: &[(char, &str)]) -> MaterializedN3Graph {
    let mut base: FxHashSet<String> = initial.iter().map(|f| f.to_string()).collect();
    let terms: Vec<Fact> = initial.iter().flat_map(|f| facts(f)).collect();
    let mut g = MaterializedN3Graph::new(&format!("{PREFIXES}{rules}"), &terms).expect("rules");
    assert_eq!(g.fallback_reason(), None);
    assert_matches(&g, rules, &base, "initial");
    for &(op, fact) in steps {
        if op == '+' {
            assert_eq!(g.insert(&facts(fact)), 1, "{fact}");
            base.insert(fact.into());
        } else {
            assert_eq!(g.delete(&facts(fact)), 1, "{fact}");
            base.remove(fact);
        }
        assert_matches(&g, rules, &base, &format!("{op}{fact}"));
    }
    assert_eq!(g.full_rebuilds(), 0, "{rules}");
    g
}

/// Negation inside a recursive component, over a predicate with its own rules: reachability
/// around blocked nodes. Blocking a node retracts everything reached only through it.
#[test]
fn a_guard_inside_a_recursive_component_is_maintained_in_both_directions() {
    let rules = "{ ?x :edge ?y } => { ?x :reach ?y } .\n\
         { ?n :banned ?by . ?by :active true } => { ?n :blocked true } .\n\
         { ?x :reach ?y . ?y :edge ?z . ?S log:notIncludes { ?y :blocked ?b } }\n\
           => { ?x :reach ?z } .\n\
         { ?x :node ?y . ?S log:notIncludes { :n0 :reach ?x } } => { ?x :lost true } .\n";
    let initial = [
        ":n0 :edge :n1 .",
        ":n1 :edge :n2 .",
        ":n2 :edge :n3 .",
        ":n3 :edge :n1 .",
        ":n3 :node :n3 .",
        ":n1 :banned :admin .",
    ];
    walk(
        rules,
        &initial,
        &[
            ('+', ":admin :active true ."),
            ('+', ":n0 :edge :n3 ."),
            ('-', ":n0 :edge :n1 ."),
            ('-', ":admin :active true ."),
            ('+', ":n0 :reach :n2 ."),
            ('-', ":n0 :edge :n3 ."),
            ('-', ":n0 :reach :n2 ."),
        ],
    );
}

/// Two scopes of a rule may share their variable, as long as it names nothing else.
#[test]
fn scopes_may_share_their_variable() {
    let free = "{ ?x :node ?n . ?S log:notIncludes { ?x :cut ?c } . \
                ?S log:notIncludes { ?y :blocks ?x } } => { ?x :free true } .\n";
    walk(
        &format!("{{ ?x :wall ?y }} => {{ ?x :blocks ?y }} .\n{free}"),
        &[":a :node :a .", ":b :node :b ."],
        &[
            ('+', ":a :cut :c ."),
            ('+', ":b :wall :a ."),
            ('-', ":a :cut :c ."),
            ('-', ":b :wall :a ."),
        ],
    );
    for used in ["{ ?S :blocks ?x }", "{ ?x :cut ?c } . ?S :node ?m", "{ ?x :cut ?c } . ?x :in ?S"] {
        let rule = free.replacen("{ ?y :blocks ?x }", used, 1);
        let g = MaterializedN3Graph::new(&format!("{PREFIXES}{rule}"), &[]).expect("rules");
        let reason = g.fallback_reason().unwrap_or_default();
        assert!(reason.contains("notIncludes subject ?S is used elsewhere"), "{used}: {reason}");
    }
}

/// Classes of `rdf:type` are strata of their own; a rule that reads its class from the data
/// stays one component with whatever it could conclude.
#[test]
fn negation_between_classes_is_maintained() {
    walk(
        "{ ?x a :A } => { ?x a :B } .\n\
         { ?x a :Item . ?S log:notIncludes { ?x a :B } } => { ?x a :Free } .\n",
        &[":i a :Item ."],
        &[
            ('+', ":i a :A ."),
            ('+', ":i a :B ."),
            ('-', ":i a :A ."),
            ('-', ":i a :B ."),
        ],
    );
    // `?x a ?c` can conclude class `:B` too, from outside the rule that already does.
    let any = "{ ?x a :A . ?x :kind ?c } => { ?x a ?c } .\n";
    let one = "{ ?x :p ?y } => { ?x a :B } .\n";
    for rules in [format!("{any}{one}"), format!("{one}{any}")] {
        walk(
            &rules,
            &[":i a :A .", ":i :kind :B ."],
            &[
                ('+', ":i :p :o ."),
                ('-', ":i :kind :B ."),
                ('+', ":i :kind :B ."),
                ('-', ":i :p :o ."),
            ],
        );
    }
}

/// A recursive rule that also concludes outside its component: both parts are maintained.
#[test]
fn a_recursive_rule_with_an_outside_conclusion_is_maintained() {
    walk(
        "{ ?x :t ?y . ?y :t ?z } => { ?x :t ?z . ?x :via ?y } .\n\
         { ?x :node ?n . ?S log:notIncludes { ?x :via ?y } } => { ?x :leaf true } .\n",
        &[":a :t :b .", ":a :node :a ."],
        &[
            ('+', ":b :t :c ."),
            ('+', ":a :t :c ."),
            ('-', ":b :t :c ."),
            ('-', ":a :t :b ."),
        ],
    );
}

/// Cutting the loop takes out most of the closure, so the component is rebuilt; cutting the
/// chain behind it takes out little. The rules above see the same net change either way.
#[test]
fn a_component_that_loses_much_or_little_is_maintained() {
    let rules = "{ ?a :sub ?b . ?S log:notIncludes { ?a :cut ?c } } => { ?a :under ?b } .\n\
         { ?a :spare ?b . ?a :cut ?c } => { ?a :under ?b } .\n\
         { ?a :under ?b . ?b :under ?c } => { ?a :under ?c } .\n\
         { ?a :under ?b . ?b :mark ?m } => { ?a :sees ?m } .\n\
         { ?a :mark ?m . ?S log:notIncludes { ?a :under :n0 } } => { ?a :free true } .\n";
    let mut initial: Vec<String> = (0..7)
        .map(|i| format!(":n{i} :sub :n{} .", i + 1))
        .collect();
    initial.extend((0..9).map(|i| format!(":n{i} :mark {i} .")));
    initial.push(":n4 :sub :n0 .".into());
    initial.push(":n4 :spare :n8 .".into());
    let initial: Vec<&str> = initial.iter().map(String::as_str).collect();
    walk(
        rules,
        &initial,
        &[
            ('-', ":n6 :sub :n7 ."),
            ('+', ":n6 :sub :n7 ."),
            ('-', ":n4 :sub :n0 ."),
            ('+', ":n4 :sub :n0 ."),
            ('+', ":n4 :cut true ."),
            ('-', ":n4 :cut true ."),
            // Derived around the loop first, then asserted too: it stays without the loop.
            ('+', ":n3 :under :n1 ."),
            ('+', ":n4 :cut true ."),
            ('-', ":n3 :under :n1 ."),
        ],
    );
}

/// A small change deep below a large materialization is carried through every stratum
/// without a rebuild.
#[test]
fn small_updates_on_a_large_stratified_closure_do_not_rebuild() {
    let rules = "{ ?d :in ?f . ?f :lockedBy ?u } => { ?d :locked ?u } .\n\
         { ?d :in ?f . ?S log:notIncludes { ?d :locked ?u } } => { ?d :open ?f } .\n\
         { ?f :kind :Folder . ?S log:notIncludes { ?d :open ?f } } => { ?f :sealed true } .\n";
    let docs = (0..3000).map(|i| format!(":d{i} :in :f{} .\n", i % 300));
    let folders = (0..300).map(|i| format!(":f{i} :kind :Folder .\n"));
    let base = facts(&docs.chain(folders).collect::<String>());
    let mut g = MaterializedN3Graph::new(&format!("{PREFIXES}{rules}"), &base).expect("rules");
    let before: FxHashSet<Fact> = g.closure().into_iter().collect();
    assert_eq!(before.len(), 3300 + 3000);
    let lock = facts(":f7 :lockedBy :u .");
    g.insert(&lock);
    // The lock and `:f7 :sealed`; ten documents trade `:open` for `:locked`.
    assert_eq!(g.len(), before.len() + 2);
    assert!(g.contains(&facts(":f7 :sealed true .")[0]));
    assert!(!g.contains(&facts(":d7 :open :f7 .")[0]));
    g.delete(&lock);
    assert_eq!(g.closure().into_iter().collect::<FxHashSet<_>>(), before);
    assert_eq!((g.mode(), g.full_rebuilds()), (N3Mode::Counting, 0));
}
