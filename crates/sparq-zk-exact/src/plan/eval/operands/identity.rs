//! Normalize the parameter slots on a scratch copy for the example
//! budget. Preserve variable scopes, exact RDF terms and all other data.
use super::*;

pub(super) fn of(expr: &Expr, ids: &[usize]) -> Expr {
    let mut copy = expr.clone();
    Slots(ids).expr(&mut copy);
    copy
}

struct Slots<'a>(&'a [usize]);

impl Slots<'_> {
    fn atom(&self, atom: &mut Atom) {
        if let Atom::Param(i) = atom {
            if let Some(id) = self.0.get(*i) {
                *i = *id;
            }
        }
    }

    fn expr(&self, e: &mut Expr) {
        match e {
            Expr::Term(a) => self.atom(a),
            Expr::Plus(a) => self.expr(a),
            Expr::Math(_, a, b, _) => {
                self.expr(a);
                self.expr(b);
            }
            Expr::Truth(t) => self.test(t),
            Expr::If(t, a, b) => {
                self.test(t);
                self.expr(a);
                self.expr(b);
            }
            Expr::Coalesce(xs) | Expr::Call(_, xs) => {
                for x in xs {
                    self.expr(x);
                }
            }
        }
    }

    fn test(&self, t: &mut Test) {
        match t {
            Test::Exists(n) => self.node(n),
            Test::Not(a) => self.test(a),
            Test::And(a, b) | Test::Or(a, b) => {
                self.test(a);
                self.test(b);
            }
            Test::Compare(_, a, b) => {
                self.expr(a);
                self.expr(b);
            }
            Test::Ebv(x) => self.expr(x),
            Test::Bound(_) => (),
            Test::In(a, xs) => {
                self.expr(a);
                for x in xs {
                    self.expr(x);
                }
            }
        }
    }

    fn node(&self, n: &mut Node) {
        if let Some(graph) = &mut n.graph {
            self.atom(graph);
        }
        let child = match &mut n.op {
            Op::Scan(_, atoms) => {
                for atom in atoms {
                    self.atom(atom);
                }
                return;
            }
            Op::Values(rows) => {
                for (_, a) in rows.iter_mut().flatten() {
                    self.atom(a);
                }
                return;
            }
            Op::Binary(op, l, r) => {
                if let Binary::Optional(Some(t)) = op {
                    self.test(t);
                }
                self.node(l);
                r
            }
            Op::Filter(t, a) => {
                self.test(t);
                a
            }
            Op::Project(a) | Op::Distinct(_, a) | Op::Slice(_, _, _, a) => a,
            Op::Extend(_, x, a) => {
                self.expr(x);
                a
            }
            Op::Order(keys, a) => {
                for (x, _) in keys {
                    self.expr(x);
                }
                a
            }
            Op::Hide(_, atoms, a) => {
                for atom in atoms {
                    self.atom(atom);
                }
                a
            }
            Op::Closure(s, o, _, _, _, _, a) => {
                self.atom(s);
                self.atom(o);
                a
            }
            Op::Construct(items, a) => {
                for part in items.iter_mut().flatten() {
                    if let Template::Value(atom) = part {
                        self.atom(atom);
                    }
                }
                a
            }
            Op::Group(_, aggs, a) => {
                for agg in aggs {
                    if let Some(arg) = &mut agg.arg {
                        self.expr(arg);
                    }
                }
                a
            }
            Op::Graph(g, a) => {
                self.atom(g);
                a
            }
        };
        self.node(child);
    }
}
