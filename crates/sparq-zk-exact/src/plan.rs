//! Bounded algebra. Each physical row is one possible occurrence with a live
//! bit. Indices refer to lexical variables or to statement-bound term slots.
//! No RDF value or wallet observation participates in matrix selection.
use crate::{Error, Result};
use oxrdf::{Term, Variable};
use spargebra::{
    algebra::{
        AggregateExpression as A, AggregateFunction as F, Expression as E, GraphPattern as G,
    },
    term::{NamedNodePattern as N, TermPattern as T},
    Query, SparqlParser,
};
use sparq_merkle_suite::columns::table::{self, PAGES};
use std::collections::{BTreeMap, BTreeSet};

mod eval;
mod release;
pub(crate) use eval::Database;
pub(crate) use release::Release;
pub use release::Select;

type Var = usize;
type Scope = BTreeSet<Var>;
const NO: Error = Error::UnsupportedQuery;
#[derive(Debug, Clone, PartialEq)]
enum Atom {
    Var(Var),
    Param(usize),
}
#[derive(Debug, Clone, PartialEq)]
enum Comparison {
    Same,
    Eq,
    Lt,
    Le,
    Gt,
    Ge,
}
#[derive(Debug, Clone, PartialEq)]
enum Test {
    False,
    Ebv(Atom),
    Bound(Var),
    Compare(Comparison, Atom, Atom),
    Not(Box<Test>),
    And(Box<Test>, Box<Test>),
    Or(Box<Test>, Box<Test>),
    Exists(Box<Node>),
}
#[derive(Debug, Clone, PartialEq)]
struct Aggregate {
    out: Var,
    name: F,
    arg: Option<Atom>,
    distinct: bool,
}
#[derive(Debug, Clone, PartialEq)]
enum Binary {
    Join,
    Optional(Option<Test>),
    Minus,
    Union,
}
#[derive(Debug, Clone, PartialEq)]
enum Op {
    Values(Vec<Vec<(Var, Atom)>>),
    Scan(usize, [Atom; 3]),
    Binary(Binary, Box<Node>, Box<Node>),
    Filter(Test, Box<Node>),
    Project(Box<Node>),
    Extend(Var, Atom, Box<Node>),
    Group(Vec<Var>, Vec<Aggregate>, Box<Node>),
    Graph(Atom, Box<Node>),
}
#[derive(Debug, Clone, PartialEq)]
enum Multiplicity {
    Occurrences,
    Cartesian,
    MatchesOrLeft,
    SurvivingLeft,
    Sum,
    PerGroup,
    PerGraph,
}
#[derive(Debug, Clone, PartialEq)]
struct Node {
    inputs: Vec<Scope>,
    schema: Scope,
    bound: usize,
    graph: Option<Atom>,
    correlation: Scope,
    reads: BTreeSet<usize>,
    multiplicity: Multiplicity,
    op: Op,
}
#[derive(Debug, Clone)]
pub(crate) struct Program {
    root: Node,
    params: Vec<Term>,
    pub names: Option<Vec<String>>,
    pub source: String,
    pub limit: usize,
    output: Vec<Var>,
    slots: usize,
}

// Names, term values and the original spelling are statement parameters.
// All control flow, including UNDEF positions, is structural.
impl PartialEq for Program {
    fn eq(&self, b: &Self) -> bool {
        self.root == b.root
            && self.output == b.output
            && self.limit == b.limit
            && self.slots == b.slots
            && self.names.is_some() == b.names.is_some()
            && self.params.len() == b.params.len()
    }
}
impl Eq for Program {}

struct Compiler {
    slots: usize,
    vars: BTreeMap<String, Var>,
    params: Vec<Term>,
    work: usize,
    nodes: usize,
}
#[derive(Clone, Default)]
struct Context {
    graph: Option<Atom>,
    outer: Scope,
}
impl Compiler {
    fn var(&mut self, v: &Variable) -> Var {
        self.index(v.as_str().into())
    }
    fn index(&mut self, s: String) -> Var {
        let next = self.vars.len();
        *self.vars.entry(s).or_insert(next)
    }
    fn param(&mut self, t: Term) -> Result<Atom> {
        table::encode(&t).map_err(|_| NO)?;
        self.params.push(t);
        Ok(Atom::Param(self.params.len() - 1))
    }
    fn term(&mut self, t: &T) -> Result<Atom> {
        match t {
            T::Variable(v) => Ok(Atom::Var(self.var(v))),
            T::NamedNode(i) => self.param(i.clone().into()),
            T::Literal(l) => self.param(l.clone().into()),
            T::BlankNode(b) => Ok(Atom::Var(self.index(format!("_:{}", b.as_str())))),
            _ => Err(NO),
        }
    }
    fn named(&mut self, n: &N) -> Result<Atom> {
        match n {
            N::Variable(v) => Ok(Atom::Var(self.var(v))),
            N::NamedNode(i) => self.param(i.clone().into()),
        }
    }
    fn atom(&mut self, e: &E) -> Result<Atom> {
        match e {
            E::Variable(v) => Ok(Atom::Var(self.var(v))),
            E::Literal(l) => self.param(l.clone().into()),
            E::NamedNode(i) => self.param(i.clone().into()),
            _ => Err(NO),
        }
    }
    fn charge(&mut self, n: usize) -> Result<()> {
        self.work = self.work.saturating_add(n);
        if self.work > 100_000 || self.nodes > 96 {
            Err(Error::Capacity)
        } else {
            Ok(())
        }
    }
    fn operand(&mut self, e: &E, ordered: bool) -> Result<Atom> {
        if let E::Literal(l) = e {
            let [_, kind, _] = table::encode(&l.clone().into()).map_err(|_| NO)?;
            if kind == table::OTHER.into()
                || (ordered && (kind == table::LONG.into() || kind == table::LANG_LONG.into()))
            {
                return Err(NO);
            }
        }
        self.atom(e)
    }
    fn test(&mut self, e: &E, c: &Context, n: usize) -> Result<Test> {
        self.charge(n)?;
        Ok(match e {
            E::Exists(g) => {
                let before = self.work;
                let node = self.node(g, c)?;
                self.charge((self.work - before).saturating_mul(n.saturating_sub(1)))?;
                Test::Exists(Box::new(node))
            }
            E::Not(a) => Test::Not(Box::new(self.test(a, c, n)?)),
            E::And(a, b) => Test::And(Box::new(self.test(a, c, n)?), Box::new(self.test(b, c, n)?)),
            E::Or(a, b) => Test::Or(Box::new(self.test(a, c, n)?), Box::new(self.test(b, c, n)?)),
            E::In(a, items) => {
                if items.len() > 32 {
                    return Err(Error::Capacity);
                }
                self.charge(items.len() * n)?;
                let left = self.operand(a, false)?;
                let mut t = Test::False;
                for b in items {
                    let cmp = Test::Compare(Comparison::Eq, left.clone(), self.operand(b, false)?);
                    t = Test::Or(Box::new(t), Box::new(cmp));
                }
                t
            }
            E::Bound(v) => Test::Bound(self.var(v)),
            E::SameTerm(a, b)
            | E::Equal(a, b)
            | E::Less(a, b)
            | E::LessOrEqual(a, b)
            | E::Greater(a, b)
            | E::GreaterOrEqual(a, b) => {
                let cmp = match e {
                    E::SameTerm(..) => Comparison::Same,
                    E::Equal(..) => Comparison::Eq,
                    E::Less(..) => Comparison::Lt,
                    E::LessOrEqual(..) => Comparison::Le,
                    E::Greater(..) => Comparison::Gt,
                    _ => Comparison::Ge,
                };
                if !matches!(cmp, Comparison::Same | Comparison::Eq) {
                    self.charge(40 * n)?;
                }
                let ordered = !matches!(cmp, Comparison::Eq);
                let (lhs, rhs) = if matches!(cmp, Comparison::Same) {
                    (self.atom(a)?, self.atom(b)?)
                } else {
                    (self.operand(a, ordered)?, self.operand(b, ordered)?)
                };
                Test::Compare(cmp, lhs, rhs)
            }
            _ => Test::Ebv(self.operand(e, false)?),
        })
    }
    fn build(
        &mut self,
        c: &Context,
        op: Op,
        schema: Scope,
        bound: usize,
        multiplicity: Multiplicity,
    ) -> Result<Node> {
        self.nodes += 1;
        self.charge(bound)?;
        if bound > 8192 || schema.len() > 16 {
            return Err(Error::Capacity);
        }
        let mut inputs = vec![];
        let mut reads = BTreeSet::new();
        let mut collect = |child: &Node| {
            inputs.push(child.schema.clone());
            reads.extend(&child.reads);
        };
        match &op {
            Op::Scan(i, _) => {
                // Credential names are fresh blanks. Only the issuer
                // graph can satisfy an IRI-named GRAPH.
                if !matches!(c.graph, Some(Atom::Param(_))) {
                    reads.insert(*i);
                }
            }
            Op::Values(_) => (),
            Op::Binary(kind, l, r) => {
                collect(l);
                collect(r);
                if let Binary::Optional(Some(t)) = kind {
                    t.reads(&mut reads);
                }
            }
            Op::Filter(t, a) => {
                collect(a);
                t.reads(&mut reads);
            }
            Op::Graph(_, a) | Op::Project(a) | Op::Extend(_, _, a) | Op::Group(_, _, a) => {
                collect(a)
            }
        }
        Ok(Node {
            op,
            schema,
            bound,
            inputs,
            multiplicity,
            reads,
            graph: c.graph.clone(),
            correlation: c.outer.clone(),
        })
    }
    fn binary(&mut self, c: &Context, l: Node, r: Node, kind: Binary) -> Result<Node> {
        let pairs = l.bound * r.bound;
        let (bound, m) = match &kind {
            Binary::Union => (l.bound + r.bound, Multiplicity::Sum),
            Binary::Minus => {
                self.charge(pairs)?;
                (l.bound, Multiplicity::SurvivingLeft)
            }
            Binary::Join => (pairs, Multiplicity::Cartesian),
            Binary::Optional(_) => (pairs + l.bound, Multiplicity::MatchesOrLeft),
        };
        let schema = if matches!(kind, Binary::Minus) {
            l.schema.clone()
        } else {
            &l.schema | &r.schema
        };
        self.build(
            c,
            Op::Binary(kind, Box::new(l), Box::new(r)),
            schema,
            bound,
            m,
        )
    }
    fn filter(&mut self, c: &Context, expr: &E, a: Node) -> Result<Node> {
        let ctx = Context {
            outer: &a.schema | &c.outer,
            ..c.clone()
        };
        let test = self.test(expr, &ctx, a.bound)?;
        let schema = a.schema.clone();
        let bound = a.bound;
        self.build(
            c,
            Op::Filter(test, Box::new(a)),
            schema,
            bound,
            Multiplicity::Occurrences,
        )
    }
    fn node(&mut self, g: &G, c: &Context) -> Result<Node> {
        use Multiplicity::*;
        match g {
            G::Bgp { patterns } => {
                let mut prev = None;
                for p in patterns {
                    let page = match &p.predicate {
                        N::NamedNode(i) => PAGES
                            .iter()
                            .position(|(name, _)| *name == i.as_str())
                            .unwrap_or(0),
                        _ => 0,
                    };
                    let atoms = [
                        self.term(&p.subject)?,
                        self.named(&p.predicate)?,
                        self.term(&p.object)?,
                    ];
                    let schema = atoms.iter().filter_map(Atom::variable).collect();
                    let bound = match c.graph {
                        Some(Atom::Param(_)) => self.slots,
                        Some(Atom::Var(_)) => PAGES[page].1,
                        None => PAGES[page].1 * self.slots,
                    };
                    let scan = self.build(
                        c,
                        Op::Scan(page, atoms),
                        schema,
                        bound.max(self.slots),
                        Occurrences,
                    )?;
                    prev = Some(if let Some(l) = prev {
                        self.binary(c, l, scan, Binary::Join)?
                    } else {
                        scan
                    });
                }
                if let Some(a) = prev {
                    Ok(a)
                } else {
                    self.build(c, Op::Values(vec![vec![]]), Scope::new(), 1, Occurrences)
                }
            }
            G::Values {
                variables,
                bindings,
            } => {
                let vars: Vec<_> = variables.iter().map(|v| self.var(v)).collect();
                let schema: Scope = vars.iter().copied().collect();
                if schema.len() != vars.len() {
                    return Err(NO);
                }
                let mut rows = vec![];
                for row in bindings {
                    let mut out = vec![];
                    for (&v, value) in vars.iter().zip(row) {
                        if let Some(t) = value {
                            out.push((v, self.param(t.clone().into())?));
                        }
                    }
                    rows.push(out);
                }
                self.build(c, Op::Values(rows), schema, bindings.len(), Occurrences)
            }
            G::Join { left, right }
            | G::Minus { left, right }
            | G::Union { left, right }
            | G::LeftJoin { left, right, .. } => {
                let l = self.node(left, c)?;
                let r = self.node(right, c)?;
                let op = match g {
                    G::Union { .. } => Binary::Union,
                    G::Minus { .. } => Binary::Minus,
                    G::LeftJoin { expression, .. } => {
                        let ctx = Context {
                            outer: &(&l.schema | &r.schema) | &c.outer,
                            ..c.clone()
                        };
                        Binary::Optional(
                            expression
                                .as_ref()
                                .map(|e| self.test(e, &ctx, l.bound * r.bound))
                                .transpose()?,
                        )
                    }
                    _ => Binary::Join,
                };
                self.binary(c, l, r, op)
            }
            G::Filter { expr, inner } => {
                let a = self.node(inner, c)?;
                // A scan binds its whole schema. A simple EXISTS whose
                // variables are independent of the right-only columns can
                // therefore be tested once per left occurrence. Restrict
                // this rewrite to BGP leaves (no subqueries or UNDEF).
                if let Op::Binary(Binary::Join, l, r) = &a.op {
                    let e = if let E::Not(inner) = expr {
                        inner.as_ref()
                    } else {
                        expr
                    };
                    if let E::Exists(pattern) = e {
                        if matches!(l.op, Op::Scan(..))
                            && matches!(r.op, Op::Scan(..))
                            && matches!(pattern.as_ref(), G::Bgp { .. })
                        {
                            let mut safe = true;
                            pattern.on_in_scope_variable(|v| {
                                let id = self.var(v);
                                safe &= l.schema.contains(&id) || !r.schema.contains(&id);
                            });
                            if safe {
                                let left = self.filter(c, expr, *l.clone())?;
                                return self.binary(c, left, *r.clone(), Binary::Join);
                            }
                        }
                    }
                }
                self.filter(c, expr, a)
            }
            G::Graph { name, inner } => {
                let atom = self.named(name)?;
                let start = self.work;
                let a = self.node(
                    inner,
                    &Context {
                        graph: Some(atom.clone()),
                        ..c.clone()
                    },
                )?;
                let graphs = if matches!(atom, Atom::Param(_)) {
                    1
                } else {
                    self.slots + 1
                };
                self.charge((self.work - start) * (graphs - 1))?;
                let mut schema = a.schema.clone();
                schema.extend(atom.variable());
                let bound = a.bound * graphs;
                self.build(c, Op::Graph(atom, Box::new(a)), schema, bound, PerGraph)
            }
            G::Project { inner, variables } => {
                let schema: Scope = variables.iter().map(|v| self.var(v)).collect();
                let a = self.node(
                    inner,
                    &Context {
                        outer: Scope::new(),
                        ..c.clone()
                    },
                )?;
                let bound = a.bound;
                self.build(c, Op::Project(Box::new(a)), schema, bound, Occurrences)
            }
            G::Extend {
                inner,
                expression,
                variable,
            } => {
                let a = self.node(inner, c)?;
                let mut schema = a.schema.clone();
                let var = self.var(variable);
                if !schema.insert(var) || c.outer.contains(&var) {
                    return Err(NO);
                }
                let arg = self.atom(expression)?;
                let bound = a.bound;
                self.build(
                    c,
                    Op::Extend(var, arg, Box::new(a)),
                    schema,
                    bound,
                    Occurrences,
                )
            }
            G::Group {
                inner,
                variables,
                aggregates,
            } => {
                let a = self.node(inner, c)?;
                let keys: Vec<_> = variables.iter().map(|v| self.var(v)).collect();
                let mut schema: Scope = keys.iter().copied().collect();
                let mut aggs = vec![];
                let bound = if keys.is_empty() { 1 } else { a.bound };
                self.charge(a.bound * bound)?;
                for (v, agg) in aggregates {
                    let out = self.var(v);
                    schema.insert(out);
                    let (name, arg, distinct) = match agg {
                        A::CountSolutions { distinct } => (F::Count, None, *distinct),
                        A::FunctionCall {
                            name,
                            expr,
                            distinct,
                        } if matches!(name, F::Count | F::Sum | F::Min | F::Max | F::Avg) => {
                            (name.clone(), Some(self.atom(expr)?), *distinct)
                        }
                        _ => return Err(NO),
                    };
                    self.charge(
                        a.bound
                            * bound
                            * if matches!(name, F::Min | F::Max) {
                                32
                            } else {
                                1
                            },
                    )?;
                    if distinct {
                        self.charge(a.bound * a.bound)?;
                    }
                    aggs.push(Aggregate {
                        out,
                        name,
                        arg,
                        distinct,
                    });
                }
                self.build(
                    c,
                    Op::Group(keys, aggs, Box::new(a)),
                    schema,
                    bound,
                    PerGroup,
                )
            }
            _ => Err(NO),
        }
    }
}
impl Atom {
    fn variable(&self) -> Option<Var> {
        if let Self::Var(v) = self {
            Some(*v)
        } else {
            None
        }
    }
}
impl Test {
    fn reads(&self, set: &mut BTreeSet<usize>) {
        match self {
            Self::Not(a) => a.reads(set),
            Self::And(a, b) | Self::Or(a, b) => {
                a.reads(set);
                b.reads(set);
            }
            Self::Exists(n) => set.extend(&n.reads),
            _ => (),
        }
    }
}
impl Program {
    pub fn compile(source: &str, slots: u8, max: u32) -> Result<Self> {
        if source.len() > 16384 || !(1..=4).contains(&slots) || max == 0 {
            return Err(NO);
        }
        let (pattern, names) = match SparqlParser::new().parse_query(source).map_err(|_| NO)? {
            Query::Ask {
                dataset: None,
                pattern,
                ..
            } => (pattern, None),
            Query::Select {
                dataset: None,
                pattern,
                ..
            } => {
                let G::Project { variables, .. } = &pattern else {
                    return Err(NO);
                };
                let names = variables.iter().map(|v| v.as_str().to_owned()).collect();
                (pattern, Some(names))
            }
            _ => return Err(NO),
        };
        let mut compiler = Compiler {
            slots: slots as usize,
            vars: BTreeMap::new(),
            params: vec![],
            work: 0,
            nodes: 0,
        };
        let root = compiler.node(&pattern, &Context::default())?;
        let output: Vec<_> = names.iter().flatten().map(|v| compiler.vars[v]).collect();
        let limit = if names.is_some() {
            (max as usize).min(root.bound)
        } else {
            0
        };
        compiler.charge(root.bound * limit * output.len().max(1))?;
        if limit > 256 || compiler.params.len() > 256 {
            return Err(Error::Capacity);
        }
        Ok(Self {
            root,
            params: compiler.params,
            names,
            source: source.into(),
            limit,
            output,
            slots: slots as usize,
        })
    }
}
