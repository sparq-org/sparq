//! A page over private rows needs an ORDER BY key that can differ between
//! rows. Follow each key to the operands it reads and see whether the
//! query leaves one of them free. This catches cuts whose order is
//! constant by accident. Whether ties are complete is checked elsewhere.
//! Nothing here affects the compiled program.
use super::*;
use crate::plan::{Expr, Scope};
use oxrdf::Term;
use spargebra::algebra::Function;
use std::collections::BTreeSet;

mod pins;

fn known(b: Result<Bit>) -> bool {
    b.is_ok_and(|b| b == Bit::TRUE)
}

// Whether distinct RDF terms can compare equal to this one.
fn respelled(x: &Cell) -> bool {
    known(x.numeric())
        || [BOOL, DATE, DATETIME, LOCAL_TIME]
            .iter()
            .any(|k| known(x.is(*k)))
}

fn within_i64(x: &Cell) -> bool {
    use ark_ff::PrimeField;
    let limit = Fr::from(1u128 << 63) * Fr::from(SCALE);
    x.value
        .value()
        .is_ok_and(|v| (v + limit).into_bigint() < (limit + limit).into_bigint())
}

/// What one variable or expression supplies across the rows of a node.
#[derive(Clone)]
enum Operand {
    // The same cell on every row, where the query determines it. Without
    // the flag its spelling can vary while its value stays the same.
    Fixed(Option<Cell>, bool),
    // Always a number, not fixed by the query.
    Number,
    Free,
}
use Operand::{Fixed, Free, Number};

type Operands = BTreeMap<Var, Operand>;

impl Operand {
    fn unbound() -> Self {
        Fixed(Some(Cell::empty()), true)
    }
    fn constant() -> Self {
        Fixed(None, true)
    }
    fn varies(&self) -> bool {
        !matches!(self, Fixed(..))
    }
    fn exact(&self) -> bool {
        matches!(self, Fixed(_, true))
    }
    fn cell(&self) -> Option<&Cell> {
        match self {
            Fixed(x, _) => x.as_ref(),
            _ => None,
        }
    }
    // Known on every row. None if the query does not determine it.
    fn bound(&self) -> Option<bool> {
        match self {
            Number => Some(true),
            _ => self.cell().map(|x| known(x.bound())),
        }
    }
    fn numeric(&self) -> bool {
        matches!(self, Number) || self.cell().is_some_and(|x| known(x.numeric()))
    }

    // Both sides describe the same binding, as after a natural join.
    fn meet(a: Self, b: Self) -> Self {
        let rank = |x: &Self| match (x.bound(), x) {
            (Some(true), Fixed(_, exact)) => u8::from(!exact),
            (_, Number) => 2,
            (_, Free) => 3,
            (None, _) => 4,
            _ => 5,
        };
        if rank(&b) < rank(&a) {
            b
        } else {
            a
        }
    }

    // Rows come from either side, as in a UNION.
    fn either(a: &Self, b: &Self) -> Self {
        if let (Some(x), Some(y)) = (a.cell(), b.cell()) {
            if known(x.id.is_eq(&y.id)) {
                return Fixed(Some(x.clone()), a.exact() && b.exact());
            }
            let equal = x.compare(&Comparison::Eq, y, &Bit::TRUE);
            if equal.is_ok_and(|t| t.yes() == Bit::TRUE) {
                return Fixed(Some(x.clone()), false);
            }
        }
        if a.numeric() && b.numeric() {
            Number
        } else {
            Free
        }
    }
}

struct Rule {
    ids: Vec<usize>,
    profile: u64,
    // Holds the query constants only.
    db: Database,
}

impl Rule {
    fn new(params: &[Term], profile: u64) -> Self {
        let mut seen = std::collections::HashMap::new();
        let cell = |t| {
            let [id, kind, value] = promotion::encode(t).expect("admitted").map(Wire::Constant);
            Cell {
                id,
                kind,
                value,
                sure: true,
            }
        };
        Self {
            ids: params
                .iter()
                .enumerate()
                .map(|(i, t)| *seen.entry(t).or_insert(i))
                .collect(),
            profile,
            db: Database {
                params: params.iter().map(cell).collect(),
                ..Default::default()
            },
        }
    }

    // Follow bindings through one scope. A filter can fix an operand
    // that an earlier BIND has already read.
    fn rows(&self, node: &Node) -> Operands {
        let trace = pins::Trace::new(node, &self.db.params, &self.ids);
        let pin = |b, x| match trace.pins.get(&b) {
            Some(pin) => Operand::meet(x, pin.clone()),
            None => x,
        };
        let mut vars: Operands = self
            .source(trace.source)
            .into_iter()
            .map(|(v, x)| (v, pin(pins::Binding::Source(v), x)))
            .collect();
        for (step, node) in trace.steps.iter().enumerate().rev() {
            match &node.op {
                Op::Extend(v, e, child) => {
                    let x = self.expr(e, &vars, &child.guaranteed());
                    // A copy already carries the restriction of its origin.
                    vars.insert(*v, pin(pins::Binding::Computed(step), x));
                }
                Op::Project(_) => vars.retain(|v, _| node.schema.contains(v)),
                _ => (),
            }
        }
        vars
    }

    fn source(&self, node: &Node) -> Operands {
        let missing = Operand::unbound();
        let mut vars = match &node.op {
            Op::Values(rows) => node
                .schema
                .iter()
                .map(|v| (*v, self.column(rows, *v)))
                .collect(),
            Op::Scan(page, atoms) => {
                let quantity = PAGES
                    .get(*page)
                    .is_some_and(|(name, _)| quantity(name, self.profile));
                let mut vars = Operands::new();
                for (i, atom) in atoms.iter().enumerate() {
                    if let Atom::Var(v) = atom {
                        let x = if i == 2 && quantity { Number } else { Free };
                        let old = vars.remove(v).unwrap_or(Free);
                        vars.insert(*v, Operand::meet(old, x));
                    }
                }
                vars
            }
            Op::Binary(Binary::Minus | Binary::Semi, a, _) | Op::Slice(_, _, _, a) => self.rows(a),
            Op::Binary(op, a, b) => {
                let (left, right) = (self.rows(a), self.rows(b));
                let merge = |v| {
                    let l = left.get(v).unwrap_or(&missing);
                    let r = right.get(v).unwrap_or(&missing);
                    match op {
                        Binary::Join => Operand::meet(l.clone(), r.clone()),
                        Binary::Union => Operand::either(l, r),
                        // The right side can be absent from some rows.
                        _ if l.bound() == Some(true) || r.bound() == Some(false) => l.clone(),
                        _ => Free,
                    }
                };
                node.schema.iter().map(|v| (*v, merge(v))).collect()
            }
            Op::Hide(v, _, a) => {
                let mut vars = self.rows(a);
                vars.remove(v);
                vars
            }
            Op::Graph(name, a) => {
                let mut vars = self.rows(a);
                if let Atom::Var(g) = name {
                    // What is constant in one graph can differ in another.
                    for x in vars.values_mut() {
                        if matches!(x, Fixed(None, _)) {
                            *x = Free;
                        }
                    }
                    let inner = vars.remove(g).unwrap_or(Free);
                    vars.insert(*g, Operand::meet(inner, Free));
                }
                vars
            }
            Op::Group(keys, aggregates, a) => {
                let child = self.rows(a);
                let key = |v| child.get(v).unwrap_or(&missing);
                let single = keys.iter().all(|v| key(v).exact());
                let mut vars: Operands = keys.iter().map(|v| (*v, key(v).clone())).collect();
                for aggregate in aggregates {
                    let choice = matches!(aggregate.name, F::Min | F::Max | F::Sample);
                    let x = match &aggregate.arg {
                        _ if single => Operand::constant(),
                        Some(e) if choice => self.expr(e, &child, &Scope::new()),
                        _ if aggregate.name == F::Count => Number,
                        _ => Free,
                    };
                    vars.insert(aggregate.out, x);
                }
                vars
            }
            _ => node.schema.iter().map(|v| (*v, Free)).collect(),
        };
        if node.live <= 1 {
            // A single row cannot differ from itself, in value or spelling.
            vars.values_mut()
                .filter(|x| x.varies() || !x.exact())
                .for_each(|x| *x = Operand::constant());
        }
        vars
    }

    fn column(&self, rows: &[Vec<(Var, Atom)>], v: Var) -> Operand {
        rows.iter()
            .map(|row| match row.iter().find(|(name, _)| *name == v) {
                Some((_, Atom::Param(i))) => Fixed(Some(self.db.params[*i].clone()), true),
                Some(_) => Free,
                None => Operand::unbound(),
            })
            .reduce(|a, b| Operand::either(&a, &b))
            .unwrap_or_else(Operand::unbound)
    }

    // Evaluate one operator on constants.
    fn apply(&self, cells: &[&Operand], op: impl FnOnce(Vec<Expr>) -> Expr) -> Option<Cell> {
        let mut row = Row::unit();
        for (i, x) in cells.iter().enumerate() {
            row.cells.insert(i, x.cell()?.clone());
        }
        let args = (0..cells.len()).map(|i| Expr::Term(Atom::Var(i))).collect();
        self.db.expr(&op(args), &row, None).ok()
    }

    // An operator that reads only values, never their spelling.
    fn number(&self, args: &[&Operand], op: impl FnOnce(Vec<Expr>) -> Expr) -> Operand {
        let exact = args.iter().all(|x| x.exact());
        if exact && args.iter().any(|x| x.cell().is_none()) {
            return Operand::constant();
        }
        match self.apply(args, op) {
            Some(x) if exact => Fixed(Some(x), true),
            // Beyond a signed 64-bit integer the engine rounds integers
            // but not decimals, so the spelling counts again.
            Some(x) if within_i64(&x) => Fixed(Some(x), false),
            None if exact => Operand::constant(),
            _ => Free,
        }
    }

    fn expr(&self, e: &Expr, vars: &Operands, sure: &Scope) -> Operand {
        use Function::*;
        let eval = |x| self.expr(x, vars, sure);
        match e {
            Expr::Term(Atom::Param(i)) => Fixed(Some(self.db.params[*i].clone()), true),
            Expr::Term(Atom::Var(v)) => vars.get(v).cloned().unwrap_or_else(Operand::unbound),
            Expr::Truth(t) => self.test(t, vars, sure),
            Expr::If(t, a, b) => {
                let t = self.test(t, vars, sure);
                match t.cell() {
                    Some(x) if known(x.bound()) => eval(if known(x.value.is_eq(&constant(0))) {
                        b
                    } else {
                        a
                    }),
                    Some(_) => Operand::unbound(),
                    None if t.varies() => Free,
                    None => {
                        let (a, b) = (eval(a), eval(b));
                        if a.exact() && b.exact() {
                            Operand::constant()
                        } else {
                            Free
                        }
                    }
                }
            }
            Expr::Coalesce(xs) => {
                let mut out = Operand::unbound();
                for e in xs {
                    let x = eval(e);
                    out = match out.bound() {
                        Some(false) => x,
                        _ if out.exact() && x.exact() => Operand::constant(),
                        _ => Free,
                    };
                    let copied = matches!(e, Expr::Term(Atom::Var(v)) if sure.contains(v));
                    if copied || out.bound() == Some(true) {
                        break;
                    }
                }
                out
            }
            Expr::Plus(a) => match eval(a) {
                Fixed(Some(x), exact) => {
                    let ok = known(x.numeric());
                    Fixed(Some(if ok { x } else { Cell::empty() }), exact)
                }
                x => x,
            },
            Expr::Math(op, a, b, _) => {
                let (a, b) = (eval(a), eval(b));
                if a.varies() || b.varies() {
                    if *op == '/' || !a.numeric() || !b.numeric() {
                        return Free;
                    }
                    // Zero times any number is zero, in some spelling.
                    return match a.cell().or(b.cell()) {
                        Some(x) if *op == '*' && known(x.value.is_eq(&constant(0))) => {
                            Fixed(Some(x.clone()), false)
                        }
                        _ => Number,
                    };
                }
                self.number(&[&a, &b], |mut xs| {
                    let b = Box::new(xs.pop().expect("two operands"));
                    let a = Box::new(xs.pop().expect("two operands"));
                    Expr::Math(*op, a, b, Default::default())
                })
            }
            Expr::Call(f, args) => {
                let args: Vec<_> = args.iter().map(eval).collect();
                let args: Vec<_> = args.iter().collect();
                let call = |xs| Expr::Call(f.clone(), xs);
                match (f, args.as_slice()) {
                    (IsNumeric | IsLiteral | IsIri | IsBlank, [Number]) => {
                        self.number(&[&Fixed(Some(expressions::zero()), true)], call)
                    }
                    (Abs | Ceil | Floor | Round, [Number]) => Number,
                    (
                        Abs | Ceil | Floor | Round | Custom(_) | IsNumeric | IsLiteral | IsIri
                        | IsBlank,
                        [Fixed(..)],
                    ) => self.number(&args, call),
                    _ if args.iter().all(|x| x.exact()) => self.number(&args, call),
                    _ => Free,
                }
            }
        }
    }

    // The value of a test as a term. An error leaves it unbound.
    fn test(&self, t: &Test, vars: &Operands, sure: &Scope) -> Operand {
        let eval = |x| self.expr(x, vars, sure);
        let test = |x| self.test(x, vars, sure);
        let ebv = |x| Box::new(Test::Ebv(x));
        let truth = |x| Fixed(Some(expressions::truth(x)), true);
        let decide = |args: &[&Operand], op: &dyn Fn(Vec<Expr>) -> Test| {
            if args.iter().any(|x| x.varies()) {
                return Free;
            }
            Fixed(self.apply(args, |xs| Expr::Truth(Box::new(op(xs)))), true)
        };
        match t {
            Test::Exists(n) => {
                let mut read = Scope::new();
                n.uses(&mut read);
                if read.iter().filter_map(|v| vars.get(v)).all(Operand::exact) {
                    Operand::constant()
                } else {
                    Free
                }
            }
            Test::Bound(v) => match vars.get(v).map_or(Some(false), Operand::bound) {
                Some(x) => truth(x),
                None if sure.contains(v) => truth(true),
                None if vars[v].varies() => Free,
                None => Operand::constant(),
            },
            Test::Not(a) => decide(&[&test(a)], &|mut xs| Test::Not(ebv(xs.remove(0)))),
            Test::And(a, b) | Test::Or(a, b) => {
                let (a, b) = (test(a), test(b));
                let or = matches!(t, Test::Or(..));
                // One side can settle the test.
                let settles = |x: &Operand| {
                    x.cell()
                        .is_some_and(|x| known(x.id.is_eq(&expressions::truth(or).id)))
                };
                if settles(&a) || settles(&b) {
                    return truth(or);
                }
                decide(&[&a, &b], &|mut xs| {
                    let (b, a) = (xs.pop().map(ebv), xs.pop().map(ebv));
                    let (a, b) = (a.expect("two operands"), b.expect("two operands"));
                    if or {
                        Test::Or(a, b)
                    } else {
                        Test::And(a, b)
                    }
                })
            }
            Test::Ebv(a) => decide(&[&eval(a)], &|mut xs| Test::Ebv(xs.remove(0))),
            Test::Compare(cmp, a, b, _) => {
                let (a, b) = (eval(a), eval(b));
                if matches!(cmp, Comparison::Same) && !(a.exact() && b.exact()) {
                    return Free;
                }
                decide(&[&a, &b], &|mut xs| {
                    let b = xs.pop().expect("two operands");
                    Test::Compare(cmp.clone(), xs.remove(0), b, Default::default())
                })
            }
            Test::In(a, items) => {
                let args: Vec<_> = std::iter::once(a).chain(items).map(eval).collect();
                decide(&args.iter().collect::<Vec<_>>(), &|mut xs| {
                    Test::In(xs.remove(0), xs)
                })
            }
        }
    }
}

impl Expr {
    fn uses(&self, out: &mut Scope) {
        match self {
            Self::Term(a) => out.extend(a.variable()),
            Self::Truth(t) => t.uses(out),
            Self::Plus(a) => a.uses(out),
            Self::If(t, a, b) => {
                t.uses(out);
                a.uses(out);
                b.uses(out);
            }
            Self::Math(_, a, b, _) => {
                a.uses(out);
                b.uses(out);
            }
            Self::Coalesce(xs) | Self::Call(_, xs) => xs.iter().for_each(|x| x.uses(out)),
        }
    }
}

impl Test {
    fn uses(&self, out: &mut Scope) {
        match self {
            Self::Exists(n) => n.uses(out),
            Self::Not(a) => a.uses(out),
            Self::And(a, b) | Self::Or(a, b) => {
                a.uses(out);
                b.uses(out);
            }
            Self::Compare(_, a, b, _) => {
                a.uses(out);
                b.uses(out);
            }
            Self::Ebv(a) => a.uses(out),
            Self::Bound(v) => {
                out.insert(*v);
            }
            Self::In(a, xs) => {
                a.uses(out);
                xs.iter().for_each(|x| x.uses(out));
            }
        }
    }
}

impl Node {
    // Every variable named at or below this node. An EXISTS can only name
    // an outer variable to read it, admission rejects a reused name.
    fn uses(&self, out: &mut Scope) {
        out.extend(&self.schema);
        match &self.op {
            Op::Scan(..) | Op::Values(_) => (),
            Op::Binary(kind, a, b) => {
                a.uses(out);
                b.uses(out);
                if let Binary::Optional(Some(t)) = kind {
                    t.uses(out);
                }
            }
            Op::Filter(t, a) => {
                t.uses(out);
                a.uses(out);
            }
            Op::Extend(_, e, a) => {
                e.uses(out);
                a.uses(out);
            }
            Op::Order(keys, a) => {
                keys.iter().for_each(|(e, _)| e.uses(out));
                a.uses(out);
            }
            Op::Group(_, aggregates, a) => {
                aggregates
                    .iter()
                    .filter_map(|x| x.arg.as_ref())
                    .for_each(|e| e.uses(out));
                a.uses(out);
            }
            Op::Closure(s, o, _, _, _, _, a) => {
                out.extend(s.variable());
                out.extend(o.variable());
                a.uses(out);
            }
            Op::Graph(name, a) => {
                out.extend(name.variable());
                a.uses(out);
            }
            Op::Project(a)
            | Op::Distinct(_, a)
            | Op::Slice(_, _, _, a)
            | Op::Hide(_, _, a)
            | Op::Construct(_, a) => a.uses(out),
        }
    }

    /// Check the input of an observable cut over private rows. The order
    /// must have a key that the query does not fix to one value.
    pub(in crate::plan) fn row_order(
        &self,
        params: &[Term],
        profile: u64,
    ) -> std::result::Result<(), &'static str> {
        let mut a = self;
        if let Op::Distinct(_, inner) = &a.op {
            a = inner;
        }
        if let Op::Project(inner) = &a.op {
            a = inner;
        }
        let Op::Order(keys, input) = &a.op else {
            return Err("unordered slice may distinguish private members");
        };
        let rule = Rule::new(params, profile);
        let (vars, sure) = (rule.rows(input), input.guaranteed());
        if keys
            .iter()
            .any(|(e, _)| rule.expr(e, &vars, &sure).varies())
        {
            Ok(())
        } else {
            Err("private slice ORDER BY key variation not established")
        }
    }
}
