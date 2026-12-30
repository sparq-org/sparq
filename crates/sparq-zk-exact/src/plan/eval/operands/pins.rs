//! Which bindings a FILTER fixes on every row it keeps. Only conditions
//! that hold in every alternative count. Nothing is evaluated here.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Side {
    // One of the listed terms, spelling included.
    Identity,
    // Inclusive bounds. Equality supplies both.
    Lower,
    Upper,
    // The known outcome of a test bound by BIND.
    Holds,
    Fails,
}

// Terms that compare equal share a class. An unordered term has its own.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
    Term(usize),
    Number(Fr),
    DateTime(Fr),
    Comparable(Fr, Fr),
}

// Resolve every occurrence at the point where it is used. A projected
// alias can keep its original source even after that name is rebound.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Binding {
    Source(Var),
    Computed(usize),
    Param(usize),
    Unbound,
}

// One entry per necessary condition, with the terms that supplied it.
type Facts = BTreeMap<(Binding, Side, Class), BTreeSet<usize>>;

fn class(x: &Cell, id: usize) -> Class {
    match (x.kind.value(), x.value.value()) {
        (Ok(_), Ok(value)) if known(x.numeric()) => Class::Number(value),
        (Ok(_), Ok(value)) if known(x.date_time()) => Class::DateTime(value),
        (Ok(kind), Ok(value)) if known(x.comparable(x)) => Class::Comparable(kind, value),
        _ => Class::Term(id),
    }
}

struct Bindings<'a> {
    params: &'a [Cell],
    ids: &'a [usize],
    names: BTreeMap<Var, Binding>,
    predicates: BTreeMap<Binding, [Option<Facts>; 2]>,
}

impl Bindings<'_> {
    fn atom(&self, e: &Expr) -> Option<Binding> {
        match e {
            Expr::Term(Atom::Param(i)) => Some(Binding::Param(self.ids[*i])),
            Expr::Term(Atom::Var(v)) => {
                Some(self.names.get(v).copied().unwrap_or(Binding::Unbound))
            }
            Expr::Coalesce(xs) if xs.len() == 1 => self.atom(&xs[0]),
            _ => None,
        }
    }

    fn merge(a: &mut Facts, b: Facts, common: bool) {
        if common {
            a.retain(|key, _| b.contains_key(key));
        }
        for (key, ids) in b {
            if let Some(old) = a.get_mut(&key) {
                if key.1 == Side::Identity && !common {
                    old.retain(|i| ids.contains(i));
                } else {
                    old.extend(ids);
                }
            } else if !common {
                a.insert(key, ids);
            }
        }
    }

    // None means this outcome is impossible. An empty map means no
    // known restriction.
    fn combine(a: Option<Facts>, b: Option<Facts>, either: bool) -> Option<Facts> {
        match (a, b) {
            (Some(mut a), Some(b)) => {
                Self::merge(&mut a, b, either);
                Some(a)
            }
            (a, b) if either => a.or(b),
            _ => None,
        }
    }

    fn facts(&self, test: &Test, negated: bool) -> Option<Facts> {
        let equal = |a, b| self.comparison(&Comparison::Eq, a, b, negated);
        match test {
            Test::And(a, b) | Test::Or(a, b) => Self::combine(
                self.facts(a, negated),
                self.facts(b, negated),
                matches!(test, Test::Or(..)) != negated,
            ),
            Test::Not(a) => self.facts(a, !negated),
            Test::Ebv(e) => self
                .atom(e)
                .and_then(|v| self.predicates.get(&v))
                .map_or_else(|| Some(Facts::new()), |p| p[usize::from(negated)].clone()),
            Test::Compare(cmp, a, b, _) => {
                self.comparison(cmp, self.atom(a), self.atom(b), negated)
            }
            Test::In(a, xs) => xs
                .iter()
                .map(|x| equal(self.atom(a), self.atom(x)))
                .reduce(|a, b| Self::combine(a, b, !negated))
                .unwrap_or_else(|| Some(Facts::new())),
            Test::Exists(_) | Test::Bound(_) => Some(Facts::new()),
        }
    }

    fn comparison(
        &self,
        cmp: &Comparison,
        left: Option<Binding>,
        right: Option<Binding>,
        negated: bool,
    ) -> Option<Facts> {
        let (v, id, reversed) = match (left, right) {
            (Some(Binding::Param(_)), Some(Binding::Param(_))) => return Some(Facts::new()),
            (Some(v), Some(Binding::Param(i))) => (v, i, false),
            (Some(Binding::Param(i)), Some(v)) => (v, i, true),
            _ => return Some(Facts::new()),
        };
        // A negated strict bound is inclusive in the other direction.
        // Nothing else that is negated can fix a value.
        let sides: &[Side] = match cmp {
            Comparison::Same if !negated => &[Side::Identity, Side::Lower, Side::Upper],
            Comparison::Eq if !negated => &[Side::Lower, Side::Upper],
            Comparison::Ge | Comparison::Le if !negated => {
                if matches!(cmp, Comparison::Ge) != reversed {
                    &[Side::Lower]
                } else {
                    &[Side::Upper]
                }
            }
            Comparison::Gt | Comparison::Lt if negated => {
                if matches!(cmp, Comparison::Lt) != reversed {
                    &[Side::Lower]
                } else {
                    &[Side::Upper]
                }
            }
            _ => &[],
        };
        let value = class(&self.params[id], id);
        let mut facts: Facts = sides
            .iter()
            .map(|side| ((v, *side, value), [id].into()))
            .collect();
        // A test bound by BIND produces only the canonical true or false
        // term. Drop impossible identities before joining alternatives.
        if let Some(pred) = self.predicates.get(&v) {
            let x = &self.params[id];
            let canonical = [false, true]
                .into_iter()
                .find(|b| known(x.id.is_eq(&expressions::truth(*b).id)));
            let outcome = match cmp {
                Comparison::Same => canonical,
                Comparison::Eq if known(x.is(BOOL)) => Some(!known(x.value.is_eq(&constant(0)))),
                _ => None,
            };
            if let Some(b) = outcome {
                Self::merge(&mut facts, pred[usize::from(b == negated)].clone()?, false);
            } else if matches!(cmp, Comparison::Same) && !negated {
                return None;
            }
        }
        Some(facts)
    }

    fn extend(&mut self, v: Var, expr: &Expr, step: usize) {
        let origin = self.atom(expr).unwrap_or(Binding::Computed(step));
        if let Expr::Truth(test) = expr {
            let facts = [(false, Side::Holds), (true, Side::Fails)].map(|(negated, side)| {
                let mut facts = self.facts(test, negated)?;
                facts.insert((origin, side, Class::Term(0)), BTreeSet::new());
                Some(facts)
            });
            self.predicates.insert(origin, facts);
        }
        self.names.insert(v, origin);
    }
}

/// The operators in one scope that only mask, copy or extend rows, and
/// what the filters among them fix.
pub(super) struct Trace<'a> {
    pub source: &'a Node,
    pub steps: Vec<&'a Node>,
    pub pins: BTreeMap<Binding, Operand>,
}

impl<'a> Trace<'a> {
    pub fn new(mut source: &'a Node, params: &[Cell], ids: &[usize]) -> Self {
        // A singleton VALUES with no supplied cells is the join unit.
        let unit = |n: &Node| matches!(&n.op, Op::Values(rows) if matches!(rows.as_slice(), [row] if row.is_empty()));
        let mut steps = Vec::new();
        loop {
            match &source.op {
                Op::Extend(_, _, inner) | Op::Project(inner) | Op::Filter(_, inner) => {
                    steps.push(source);
                    source = inner;
                }
                // Keep a page of one row. Its cells cannot vary.
                Op::Slice(_, _, _, inner) if source.live > 1 => source = inner,
                Op::Distinct(_, inner) | Op::Order(_, inner) => source = inner,
                Op::Binary(Binary::Join, a, b) if unit(a) => source = b,
                Op::Binary(Binary::Join, a, b) if unit(b) => source = a,
                _ => break,
            }
        }
        let mut env = Bindings {
            params,
            ids,
            names: source
                .schema
                .iter()
                .map(|&v| (v, Binding::Source(v)))
                .collect(),
            predicates: BTreeMap::new(),
        };
        // Resolve constants and copies before combining separate filters.
        let mut facts = Facts::new();
        for (step, node) in steps.iter().enumerate().rev() {
            match &node.op {
                Op::Extend(v, expr, _) => env.extend(*v, expr, step),
                Op::Project(_) => env.names.retain(|v, _| node.schema.contains(v)),
                // A filter that can never hold keeps no row to compare.
                // Leave its bindings alone, the answer is then empty.
                Op::Filter(test, _) => {
                    if let Some(more) = env.facts(test, false) {
                        Bindings::merge(&mut facts, more, false);
                    }
                }
                _ => unreachable!(),
            }
        }
        let mut pins = BTreeMap::new();
        for (&(v, side, class), ids) in &facts {
            let pin = match side {
                Side::Holds | Side::Fails => {
                    Operand::Fixed(Some(expressions::truth(side == Side::Holds)), true)
                }
                Side::Identity if ids.len() == 1 => {
                    Operand::Fixed(ids.first().map(|&i| params[i].clone()), true)
                }
                Side::Lower if facts.contains_key(&(v, Side::Upper, class)) => {
                    let x = params[*ids.first().expect("a bound has a term")].clone();
                    let exact = !respelled(&x);
                    Operand::Fixed(Some(x), exact)
                }
                _ => continue,
            };
            let old = pins.remove(&v);
            pins.insert(v, old.map_or(pin.clone(), |old| Operand::meet(old, pin)));
        }
        Self {
            source,
            steps,
            pins,
        }
    }
}
