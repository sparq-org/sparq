//! Necessary conditions for a successful FILTER. These restrict only
//! the public examples. The compiler retains the original expressions.
use super::*;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Side {
    Identity,
    NotIdentity,
    Equal,
    NotEqual,
    Ge,
    Gt,
    Le,
    Lt,
    // Markers for a possible value pin. Equality also supplies both
    // markers for terms that have no ordering relation.
    Lower,
    Upper,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
    Term(usize),
    Number(Fr),
    Comparable(Fr, Fr),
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

// One entry per necessary condition, never a product of alternatives.
// Keep the spellings as well as the comparison class. For an identity
// test they form the exact allowed set. Elsewhere they supply examples.
type Facts = BTreeMap<(Binding, Side, Class), BTreeSet<usize>>;

#[derive(Default)]
pub(super) struct Pin {
    checks: Vec<(Side, BTreeSet<usize>)>,
    spellings: Vec<usize>,
}

impl Pin {
    pub fn fixed(&self) -> Option<usize> {
        self.spellings.first().copied()
    }

    pub fn indices(&self) -> impl Iterator<Item = usize> + '_ {
        self.checks
            .iter()
            .flat_map(|(_, ids)| ids.iter().copied())
            .chain(self.spellings.iter().copied())
    }

    pub fn accepts(&self, x: &Cell, db: &Database) -> Result<bool> {
        for (side, ids) in &self.checks {
            if *side == Side::Identity {
                let mut hit = false;
                for &id in ids {
                    if x.compare(&Comparison::Same, &db.params[id], &Bit::TRUE)?
                        .yes()
                        .value()?
                    {
                        hit = true;
                        break;
                    }
                }
                if !hit {
                    return Ok(false);
                }
                continue;
            }
            let cmp = match side {
                Side::Equal | Side::NotEqual => Comparison::Eq,
                Side::NotIdentity => Comparison::Same,
                Side::Ge => Comparison::Ge,
                Side::Gt => Comparison::Gt,
                Side::Le => Comparison::Le,
                Side::Lt => Comparison::Lt,
                _ => unreachable!(),
            };
            // All spellings of the same class give the same comparison.
            // A negated expression error still does not pass a filter.
            let check = x.compare(&cmp, &db.params[*ids.first().unwrap()], &Bit::TRUE)?;
            let passes = match side {
                Side::NotEqual | Side::NotIdentity => check.no(),
                _ => check.yes(),
            };
            if !passes.value()? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    // Prefer written identities to a synthetic peer. Check every candidate,
    // including the first, against all restrictions before forming a page.
    pub fn examples(&self, params: &[Term], db: &Database, inputs: &Inputs) -> Vec<Cell> {
        use oxrdf::vocab::xsd;
        let Some(i) = self.fixed() else { return vec![] };
        let peer = match &params[i] {
            Term::Literal(l) if l.datatype() == xsd::INTEGER => Some(Literal::new_typed_literal(
                format!("{}.0", l.value()),
                xsd::DECIMAL,
            )),
            Term::Literal(l) if l.datatype() == xsd::DECIMAL => {
                let (whole, part) = l.value().split_once('.').unwrap_or((l.value(), ""));
                if part.bytes().all(|b| b == b'0') {
                    Some(Literal::new_typed_literal(whole, xsd::INTEGER))
                } else {
                    let mut value = l.value().to_owned();
                    if part.len() == 18 {
                        value.insert(usize::from(value.starts_with(['+', '-'])), '0');
                    } else {
                        value.push('0');
                    }
                    Some(Literal::new_typed_literal(value, xsd::DECIMAL))
                }
            }
            _ => None,
        }
        .filter(|l| quantity_key(l).is_some())
        .and_then(|literal| cell(&literal.into()));
        let mut candidates = self
            .spellings
            .iter()
            .chain(&inputs.params)
            .map(|&i| &db.params[i])
            .chain(peer.iter())
            .filter(|x| self.accepts(x, db).unwrap_or(false));
        let mut cells: Vec<_> = candidates.next().cloned().into_iter().collect();
        add_examples(&mut cells, candidates);
        cells
    }
}

fn class(term: &Term, id: usize) -> Class {
    if let Some(x) = cell(term) {
        if let Ok(value) = x.value.value() {
            if x.numeric().is_ok_and(|n| n == Bit::TRUE) {
                return Class::Number(value);
            }
            if x.comparable(&x, &Bit::TRUE).is_ok_and(|ok| ok == Bit::TRUE) {
                if let Ok(kind) = x.kind.value() {
                    return Class::Comparable(kind, value);
                }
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

    fn facts(&self, test: &Test, negated: bool) -> Facts {
        let (cmp, left, right) = match test {
            Test::And(a, b) | Test::Or(a, b) => {
                let mut facts = self.facts(a, negated);
                let common = matches!(test, Test::Or(..)) != negated;
                Self::merge(&mut facts, self.facts(b, negated), common);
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
            Test::In(a, xs) => {
                let mut alternatives = xs
                    .iter()
                    .map(|x| self.comparison(&Comparison::Eq, self.atom(a), self.atom(x), negated));
                let mut common = alternatives.next().unwrap_or_default();
                for other in alternatives {
                    Self::merge(&mut common, other, !negated);
                }
                return common;
            }
            Test::Exists(_) | Test::Bound(_) => return Facts::new(),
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
        use Side::*;
        let side = match cmp {
            Comparison::Same if negated => NotIdentity,
            Comparison::Same => Identity,
            Comparison::Eq if negated => NotEqual,
            Comparison::Eq => Equal,
            Comparison::Ge | Comparison::Le | Comparison::Gt | Comparison::Lt => {
                let lower = matches!(cmp, Comparison::Ge | Comparison::Gt) ^ reversed ^ negated;
                let inclusive = matches!(cmp, Comparison::Ge | Comparison::Le) ^ negated;
                match (lower, inclusive) {
                    (true, true) => Ge,
                    (true, false) => Gt,
                    (false, true) => Le,
                    (false, false) => Lt,
                }
            }
        };
        let mut facts = Facts::new();
        let mut add = |side, class| {
            facts.entry((v, side, class)).or_default().insert(id);
        };
        add(
            side,
            if side == NotIdentity {
                Class::Term(id)
            } else {
                value
            },
        );
        if side == Identity {
            add(Equal, value);
        }
        if matches!(side, Identity | Equal | Ge) {
            add(Lower, value);
        }
        if matches!(side, Identity | Equal | Le) {
            add(Upper, value);
        }
        // A test BIND produces a canonical Boolean. A negated identity
        // with a noncanonical spelling does not force either outcome.
        if matches!(cmp, Comparison::Same | Comparison::Eq) {
            if let (Some(pred), Term::Literal(l)) = (self.predicates.get(&v), &self.params[id]) {
                if let Some(b) = crate::plan::boolean_value(l) {
                    if matches!(cmp, Comparison::Eq) || matches!(l.value(), "true" | "false") {
                        Self::merge(&mut facts, pred[usize::from(b == negated)].clone(), false);
                    }
                }
            }
        }
        facts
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

fn restrictions(facts: Facts, params: &[Term], values: bool) -> BTreeMap<Binding, Pin> {
    let mut pins = BTreeMap::<Binding, Pin>::new();
    for (&(v, side, class), ids) in &facts {
        if side == Side::Lower {
            if let Some(upper) = facts.get(&(v, Side::Upper, class)) {
                let pin = pins.entry(v).or_default();
                pin.spellings.extend(ids.union(upper).copied());
                if !facts.contains_key(&(v, Side::Equal, class)) {
                    pin.checks.push((Side::Equal, ids.clone()));
                }
            }
        }
    }
    for ((v, side, _), ids) in facts {
        if matches!(side, Side::Lower | Side::Upper) {
            continue;
        }
        // VALUES already supplies the examples, so even an unmatched
        // comparison can constrain the whole row. Scans need a fixed value.
        if values || pins.contains_key(&v) {
            pins.entry(v).or_default().checks.push((side, ids));
        }
    }
    for pin in pins.values_mut() {
        pin.spellings.sort_by_cached_key(|&i| params[i].to_string());
    }
    pins
}

// Collect the common path once per order. Resolve constants and copies
// before combining facts, including across separate filters.
pub(super) struct Trace<'a> {
    pub source: &'a Node,
    pub steps: Vec<(&'a Node, Option<Pin>)>,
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
                    steps.push((source, None));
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
                    Op::Filter(test, _) => {
                        Bindings::merge(&mut facts, env.facts(test, false), false)
                    }
                    _ => unreachable!(),
                }
            }
            let values = matches!(source.op, Op::Values(_));
            for (origin, pin) in restrictions(facts, params, values) {
                match origin {
                    Binding::Source(v) => {
                        pins.insert(v, pin);
                    }
                    Binding::Computed(step) => steps[step].1 = Some(pin),
                    // Param/Param comparisons never create a fact.
                    Binding::Unbound | Binding::Param(_) => return None,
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
