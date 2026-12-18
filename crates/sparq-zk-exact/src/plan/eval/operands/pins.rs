//! Necessary conditions for a successful FILTER. These restrict only
//! the public examples. The compiler retains the original expressions.
use super::*;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Side {
    Identity,
    Lower,
    Upper,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
    Term(usize),
    Number(Fr),
}

// Resolve every occurrence at the point where it is used. A projected
// alias can keep its original source even after that name is rebound.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Binding {
    Source(Var),
    Computed(usize),
    Param(usize),
    Unbound,
}

// Index by value only for inclusive bounds. Keep the written term for
// generating the example and require term identity for sameTerm.
type Facts = BTreeMap<(Binding, Side, Class), usize>;

#[derive(Clone, Copy)]
pub(super) struct Pin {
    pub index: usize,
    exact: bool,
}

impl Pin {
    // A value pin can admit several RDF spellings. Try one numeric
    // peer as well as relevant key constants, within the existing cap.
    // The evaluator and the signed row check still validate each example.
    pub fn examples(self, params: &[Term], db: &Database, inputs: &Inputs) -> Vec<Cell> {
        use oxrdf::vocab::xsd;
        let fixed = &db.params[self.index];
        let mut cells = vec![fixed.clone()];
        if self.exact {
            return cells;
        }
        let peer = match &params[self.index] {
            Term::Literal(l) if l.datatype() == xsd::INTEGER => Some(Literal::new_typed_literal(
                format!("{}.0", l.value()),
                xsd::DECIMAL,
            )),
            Term::Literal(l) if l.datatype() == xsd::DECIMAL => {
                let (whole, part) = l.value().split_once('.').unwrap_or((l.value(), ""));
                if part.bytes().all(|b| b == b'0') {
                    Some(Literal::new_typed_literal(whole, xsd::INTEGER))
                } else {
                    Some(Literal::new_typed_literal(
                        format!("{}0", l.value()),
                        xsd::DECIMAL,
                    ))
                }
            }
            _ => None,
        }
        .and_then(|literal| cell(&literal.into()));
        let candidates = inputs
            .params
            .iter()
            .map(|&i| &db.params[i])
            .chain(peer.iter());
        add_examples(
            &mut cells,
            candidates.filter(|x| self.accepts(x, fixed).unwrap_or(false)),
        );
        cells
    }

    pub fn accepts(self, value: &Cell, constant: &Cell) -> Result<bool> {
        let cmp = if self.exact {
            Comparison::Same
        } else {
            Comparison::Eq
        };
        value.compare(&cmp, constant, &Bit::TRUE)?.yes().value()
    }
}

fn class(term: &Term, id: usize) -> Class {
    if let Some(x) = cell(term) {
        if x.numeric().is_ok_and(|n| n == Bit::TRUE) {
            if let Ok(value) = x.value.value() {
                return Class::Number(value);
            }
        }
    }
    Class::Term(id)
}

struct Bindings<'a> {
    params: &'a [Term],
    ids: &'a [usize],
    names: BTreeMap<Var, Binding>,
    predicates: BTreeMap<Binding, [Facts; 2]>,
}

impl Bindings<'_> {
    fn atom(&self, e: &Expr) -> Option<Binding> {
        match e {
            Expr::Term(Atom::Param(i)) => self.ids.get(*i).copied().map(Binding::Param),
            Expr::Term(Atom::Var(v)) => {
                Some(self.names.get(v).copied().unwrap_or(Binding::Unbound))
            }
            Expr::Coalesce(xs) if xs.len() == 1 => self.atom(&xs[0]),
            _ => None,
        }
    }

    fn merge(&self, a: &mut Facts, b: Facts, common: bool) {
        if common {
            a.retain(|key, _| b.contains_key(key));
        }
        for (key, i) in b {
            if let Some(old) = a.get_mut(&key) {
                // A deterministic representative even if the conjuncts swap.
                if i != *old && self.params[i].to_string() < self.params[*old].to_string() {
                    *old = i;
                }
            } else if !common {
                a.insert(key, i);
            }
        }
    }

    fn facts(&self, test: &Test, negated: bool) -> Facts {
        let (cmp, left, right) = match test {
            Test::And(a, b) | Test::Or(a, b) => {
                let mut facts = self.facts(a, negated);
                let common = matches!(test, Test::Or(..)) != negated;
                self.merge(&mut facts, self.facts(b, negated), common);
                return facts;
            }
            Test::Not(a) => return self.facts(a, !negated),
            Test::Ebv(e) => {
                return self
                    .atom(e)
                    .and_then(|v| self.predicates.get(&v))
                    .map(|p| p[usize::from(negated)].clone())
                    .unwrap_or_default();
            }
            Test::Compare(cmp, a, b) => (cmp, self.atom(a), self.atom(b)),
            Test::In(a, xs) if !negated => {
                let mut alternatives = xs
                    .iter()
                    .map(|x| self.comparison(&Comparison::Eq, self.atom(a), self.atom(x), false));
                let mut common = alternatives.next().unwrap_or_default();
                for other in alternatives {
                    self.merge(&mut common, other, true);
                }
                return common;
            }
            Test::In(..) | Test::Exists(_) | Test::Bound(_) => return Facts::new(),
        };
        self.comparison(cmp, left, right, negated)
    }

    fn comparison(
        &self,
        cmp: &Comparison,
        left: Option<Binding>,
        right: Option<Binding>,
        negated: bool,
    ) -> Facts {
        let (v, id, reversed) = match (left, right) {
            (Some(Binding::Param(_)), Some(Binding::Param(_))) => return Facts::new(),
            (Some(v), Some(Binding::Param(i))) => (v, i, false),
            (Some(Binding::Param(i)), Some(v)) => (v, i, true),
            _ => return Facts::new(),
        };
        let value = class(&self.params[id], id);
        let lower = ((v, Side::Lower, value), id);
        let upper = ((v, Side::Upper, value), id);
        match (cmp, negated) {
            (Comparison::Same, false) => {
                Facts::from([((v, Side::Identity, Class::Term(id)), id), lower, upper])
            }
            (Comparison::Eq, false) => Facts::from([lower, upper]),
            (Comparison::Ge, false) | (Comparison::Lt, true) => {
                Facts::from([if reversed { upper } else { lower }])
            }
            (Comparison::Le, false) | (Comparison::Gt, true) => {
                Facts::from([if reversed { lower } else { upper }])
            }
            _ => Facts::new(),
        }
    }

    fn extend(&mut self, v: Var, expr: &Expr, step: usize) {
        let origin = self.atom(expr).unwrap_or(Binding::Computed(step));
        if let Expr::Truth(test) = expr {
            let facts = [self.facts(test, false), self.facts(test, true)];
            self.predicates.insert(origin, facts);
        }
        self.names.insert(v, origin);
    }
}

fn fixed(facts: &Facts) -> impl Iterator<Item = (Binding, Pin)> + '_ {
    facts.iter().filter_map(|(&(v, side, value), &index)| {
        let exact = side == Side::Identity;
        (exact || (side == Side::Lower && facts.contains_key(&(v, Side::Upper, value))))
            .then_some((v, Pin { index, exact }))
    })
}

// Collect the common path once per order. Resolve constants and copies
// before combining facts, including across separate filters.
pub(super) struct Trace<'a> {
    pub source: &'a Node,
    pub steps: Vec<(&'a Node, bool)>,
    pub pins: BTreeMap<Var, Pin>,
    pub ids: Vec<usize>,
}

impl<'a> Trace<'a> {
    pub fn new(mut source: &'a Node, params: &[Term]) -> Option<Self> {
        // A singleton VALUES with no supplied cells is the join unit.
        // It contributes neither bindings nor further examples.
        let unit = |n: &Node| matches!(&n.op, Op::Values(rows) if matches!(rows.as_slice(), [row] if row.is_empty()));
        let mut steps = Vec::new();
        loop {
            match &source.op {
                Op::Extend(_, _, inner) | Op::Project(inner) | Op::Filter(_, inner) => {
                    steps.push((source, false));
                    source = inner;
                }
                Op::Distinct(_, inner) | Op::Order(_, inner) | Op::Slice(_, _, _, inner) => {
                    source = inner;
                }
                Op::Binary(Binary::Join, a, b) if unit(a) => source = b,
                Op::Binary(Binary::Join, a, b) if unit(b) => source = a,
                _ => break,
            }
        }
        let mut seen = HashMap::new();
        let ids: Vec<_> = params
            .iter()
            .enumerate()
            .map(|(i, t)| *seen.entry(t).or_insert(i))
            .collect();
        let mut pins = BTreeMap::<Var, Pin>::new();
        if steps.iter().any(|(n, _)| matches!(n.op, Op::Filter(..))) {
            let mut env = Bindings {
                params,
                ids: &ids,
                names: source
                    .schema
                    .iter()
                    .map(|&v| (v, Binding::Source(v)))
                    .collect(),
                predicates: BTreeMap::new(),
            };
            let mut facts = Facts::new();
            for (step, (node, _)) in steps.iter().enumerate().rev() {
                match &node.op {
                    Op::Extend(v, expr, _) => env.extend(*v, expr, step),
                    Op::Project(_) => env.names.retain(|v, _| node.schema.contains(v)),
                    Op::Filter(test, _) => env.merge(&mut facts, env.facts(test, false), false),
                    _ => unreachable!(),
                }
            }
            // Identity takes precedence over value equality. Check all
            // requirements before allowing the candidate into a scan.
            for (origin, pin) in fixed(&facts) {
                let v = match origin {
                    Binding::Source(v) => v,
                    Binding::Computed(step) => {
                        steps[step].1 = true;
                        continue;
                    }
                    Binding::Unbound | Binding::Param(_) => return None,
                };
                let chosen = pins.entry(v).or_insert(pin);
                let required = if pin.exact {
                    std::mem::replace(chosen, pin)
                } else {
                    pin
                };
                if chosen.index != required.index
                    && !required
                        .accepts(
                            &cell(&params[chosen.index])?,
                            &cell(&params[required.index])?,
                        )
                        .ok()?
                {
                    return None;
                }
            }
        }
        Some(Self {
            source,
            steps,
            pins,
            ids,
        })
    }
}
