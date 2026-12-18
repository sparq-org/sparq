//! Facts common to every successful branch of a FILTER. Restrict the
//! public examples only. No simplification here changes query execution.
use super::*;
use std::collections::HashMap;

type Pins = BTreeMap<Var, usize>;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Side {
    Lower,
    Upper,
}

// An equality supplies both inclusive bounds. Use the same parameter
// representative only for identical RDF terms, never just numeric peers.
type Facts = BTreeSet<(Var, usize, Side)>;

struct Bindings {
    ids: Vec<usize>,
    constants: Pins,
}

impl Bindings {
    fn atom(&self, e: &Expr) -> Option<Atom> {
        match e {
            Expr::Term(Atom::Param(i)) => self.ids.get(*i).copied().map(Atom::Param),
            Expr::Term(Atom::Var(v)) => Some(match self.constants.get(v) {
                Some(i) => Atom::Param(*i),
                None => Atom::Var(*v),
            }),
            _ => None,
        }
    }

    fn facts(&self, test: &Test) -> Facts {
        let (cmp, left, right) = match test {
            Test::And(a, b) => {
                let mut both = self.facts(a);
                both.extend(self.facts(b));
                return both;
            }
            Test::Or(a, b) => {
                let mut common = self.facts(a);
                let other = self.facts(b);
                common.retain(|fact| other.contains(fact));
                return common;
            }
            Test::Not(a) => {
                // In particular, !(?x != c) lowers to two negations.
                return match a.as_ref() {
                    Test::Not(inner) => self.facts(inner),
                    _ => Facts::new(),
                };
            }
            Test::Compare(cmp, a, b) => (cmp, self.atom(a), self.atom(b)),
            Test::In(a, xs) => {
                let Some(first) = xs.first().and_then(|x| self.atom(x)) else {
                    return Facts::new();
                };
                if !xs[1..]
                    .iter()
                    .all(|x| self.atom(x).as_ref() == Some(&first))
                {
                    return Facts::new();
                }
                (&Comparison::Eq, self.atom(a), Some(first))
            }
            Test::Exists(_) | Test::Ebv(_) | Test::Bound(_) => return Facts::new(),
        };
        let (v, id, reversed) = match (left, right) {
            (Some(Atom::Var(v)), Some(Atom::Param(i))) => (v, i, false),
            (Some(Atom::Param(i)), Some(Atom::Var(v))) => (v, i, true),
            _ => return Facts::new(),
        };
        let lower = (v, id, Side::Lower);
        let upper = (v, id, Side::Upper);
        match cmp {
            Comparison::Same | Comparison::Eq => Facts::from([lower, upper]),
            Comparison::Ge => Facts::from([if reversed { upper } else { lower }]),
            Comparison::Le => Facts::from([if reversed { lower } else { upper }]),
            Comparison::Gt | Comparison::Lt => Facts::new(),
        }
    }
}

// Collect the common path once per order. Resolve literal bindings in
// execution order. Key analysis then walks back through the same scopes.
pub(super) struct Trace<'a> {
    pub source: &'a Node,
    pub steps: Vec<(&'a Node, Pins)>,
}

impl<'a> Trace<'a> {
    pub fn new(mut source: &'a Node, params: &[Term]) -> Self {
        let mut steps = Vec::new();
        loop {
            match &source.op {
                Op::Extend(_, _, inner) | Op::Project(inner) | Op::Filter(_, inner) => {
                    steps.push((source, Pins::new()));
                    source = inner;
                }
                Op::Distinct(_, inner) | Op::Order(_, inner) | Op::Slice(_, _, _, inner) => {
                    source = inner;
                }
                _ => break,
            }
        }
        if steps.iter().any(|(n, _)| matches!(n.op, Op::Filter(..))) {
            // Compiler parameter slots are per occurrence. Compare terms
            // locally without rewriting the plan or its parameter layout.
            let mut seen = HashMap::new();
            let ids = params
                .iter()
                .enumerate()
                .map(|(i, t)| *seen.entry(t).or_insert(i))
                .collect();
            let mut env = Bindings {
                ids,
                constants: Pins::new(),
            };
            for (node, pins) in steps.iter_mut().rev() {
                match &node.op {
                    Op::Extend(v, expr, _) => {
                        if let Some(Atom::Param(id)) = env.atom(expr) {
                            env.constants.insert(*v, id);
                        } else {
                            env.constants.remove(v);
                        }
                    }
                    Op::Project(_) => env.constants.retain(|v, _| node.schema.contains(v)),
                    Op::Filter(test, _) => {
                        let facts = env.facts(test);
                        for &(v, id, side) in &facts {
                            if side == Side::Lower && facts.contains(&(v, id, Side::Upper)) {
                                pins.insert(v, id);
                            }
                        }
                    }
                    _ => unreachable!("only binding, projection and filter steps are retained"),
                }
            }
        }
        Self { source, steps }
    }
}
