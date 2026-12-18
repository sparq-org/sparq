//! Use necessary conditions to propose scan terms. Every example is
//! checked against the original FILTER in scope, even without a pin.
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

    // Try the written terms before generated peers. Filter and deduplicate
    // before consuming any of the five slots, including the initial slot.
    pub fn examples<'a>(
        &self,
        params: &'a [Term],
        db: &Database,
        terms: impl Iterator<Item = &'a Term>,
        object: impl Fn(&Term) -> Option<Example>,
    ) -> Vec<Example> {
        let Some(i) = self.fixed() else { return vec![] };
        let peers = peers(&params[i]);
        let mut candidates = self
            .spellings
            .iter()
            .map(|&i| &params[i])
            .chain(terms)
            .filter_map(&object)
            .chain(peers.iter().filter_map(&object))
            .filter(|x| self.accepts(&x.cell, db).unwrap_or(false));
        let mut cells: Vec<_> = candidates.next().into_iter().collect();
        add_examples(&mut cells, candidates);
        cells
    }
}

// A numeric value can have many spellings. Bound attempts independently
// of the number that survive exclusions, width and scale checks.
fn peers(term: &Term) -> Vec<Term> {
    use oxrdf::vocab::xsd;
    let Term::Literal(l) = term else {
        return vec![];
    };
    if !matches!(l.datatype(), xsd::INTEGER | xsd::DECIMAL) {
        return vec![];
    }
    let text = l.value();
    let sign = &text[..usize::from(text.starts_with(['+', '-']))];
    let digits = &text[sign.len()..];
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let whole = whole.trim_start_matches('0');
    let whole = if whole.is_empty() { "0" } else { whole };
    let fraction = fraction.trim_end_matches('0');
    let mut result = Vec::new();
    for n in 0..8 {
        let zeros = "0".repeat(n);
        if fraction.is_empty() {
            result.push(
                Literal::new_typed_literal(format!("{sign}{zeros}{whole}"), xsd::INTEGER).into(),
            );
            result.push(
                Literal::new_typed_literal(format!("{sign}{whole}.0{zeros}"), xsd::DECIMAL).into(),
            );
        } else {
            result.push(
                Literal::new_typed_literal(
                    format!("{sign}{zeros}{whole}.{fraction}"),
                    xsd::DECIMAL,
                )
                .into(),
            );
            if fraction.len() + n < 18 {
                result.push(
                    Literal::new_typed_literal(
                        format!("{sign}{whole}.{fraction}0{zeros}"),
                        xsd::DECIMAL,
                    )
                    .into(),
                );
            }
        }
    }
    result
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
    predicates: BTreeMap<Binding, [Option<Facts>; 2]>,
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

    // None means this outcome is impossible, including for a test whose
    // lookup is unavailable. An empty map means no known restriction.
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
        let (cmp, left, right) = match test {
            Test::And(a, b) | Test::Or(a, b) => {
                return Self::combine(
                    self.facts(a, negated),
                    self.facts(b, negated),
                    matches!(test, Test::Or(..)) != negated,
                );
            }
            Test::Not(a) => return self.facts(a, !negated),
            Test::Ebv(e) => {
                return self
                    .atom(e)
                    .and_then(|v| self.predicates.get(&v))
                    .map(|p| p[usize::from(negated)].clone())
                    .unwrap_or_else(|| Some(Facts::new()));
            }
            Test::Compare(cmp, a, b) => (cmp, self.atom(a), self.atom(b)),
            Test::In(a, xs) => {
                return xs
                    .iter()
                    .map(|x| self.comparison(&Comparison::Eq, self.atom(a), self.atom(x), negated))
                    .reduce(|a, b| Self::combine(a, b, !negated))
                    .unwrap_or_else(|| Some(Facts::new()));
            }
            Test::Exists(_) | Test::Bound(_) => return Some(Facts::new()),
        };
        self.comparison(cmp, left, right, negated)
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
        // A test BIND produces only the canonical true or false term.
        // Prune impossible identities before intersecting OR branches.
        if let Some(pred) = self.predicates.get(&v) {
            let outcome = match &self.params[id] {
                Term::Literal(l)
                    if matches!(cmp, Comparison::Eq)
                        || (matches!(cmp, Comparison::Same)
                            && matches!(l.value(), "true" | "false")) =>
                {
                    crate::plan::boolean_value(l)
                }
                _ => None,
            };
            if let Some(b) = outcome {
                Self::merge(&mut facts, pred[usize::from(b == negated)].clone()?, false);
            } else if side == Identity {
                return None;
            }
        }
        Some(facts)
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

fn restrictions(facts: Facts, params: &[Term]) -> BTreeMap<Var, Pin> {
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
        pins.entry(v).or_default().checks.push((side, ids));
    }
    // A scan can use fixed source terms directly. Evaluate computed
    // restrictions on each example instead of trying to invert them.
    pins.into_iter()
        .filter_map(|(v, mut pin)| {
            let Binding::Source(v) = v else { return None };
            pin.spellings.sort_by_cached_key(|&i| params[i].to_string());
            Some((v, pin))
        })
        .collect()
}

// Collect the common path once per order. Resolve constants and copies
// before combining facts, including across separate filters.
pub(super) struct Trace<'a> {
    pub source: &'a Node,
    pub steps: Vec<&'a Node>,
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
                    steps.push(source);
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
        if steps.iter().any(|n| matches!(n.op, Op::Filter(..))) {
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
            for (step, node) in steps.iter().enumerate().rev() {
                match &node.op {
                    Op::Extend(v, expr, _) => env.extend(*v, expr, step),
                    Op::Project(_) => env.names.retain(|v, _| node.schema.contains(v)),
                    Op::Filter(test, _) => {
                        Bindings::merge(&mut facts, env.facts(test, false)?, false)
                    }
                    _ => unreachable!(),
                }
            }
            if matches!(source.op, Op::Scan(..)) {
                pins = restrictions(facts, params);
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
