//! Bounded algebra. Each physical row is one possible occurrence with a live
//! bit. Indices refer to lexical variables or to statement-bound term slots.
//! No RDF value or wallet observation participates in matrix selection.
use crate::{Condition, Error, Result};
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
use std::sync::OnceLock;

mod bounds;
mod eval;
mod graph;
mod product;
mod projection;
mod promotion;
mod public;
pub(crate) use public::ExactQuery;
pub use public::{ClosedSelectPreview, SelectClassification};
mod resources;
mod sequence;
use sequence::Demand;
mod text;
pub use graph::Construct;
pub use resources::{Intermediate, ResourceReport, Width, WidthEncoding};
use spargebra::algebra::{Function, OrderExpression, PropertyPathExpression as Path};
mod release;
pub(crate) use eval::Database;
pub(crate) use release::Release;
pub use release::Select;

// Keep the public-sort decision and private operand analysis on the
// same signed predicate guarantees.
fn scan_blanks(predicate: &str, profile: u64) -> (bool, bool) {
    let subject = !table::ground(predicate)
        && !table::quantity(predicate, profile)
        && !table::account_iri(predicate, profile);
    let object =
        subject && predicate != table::NAME && predicate != sparq_merkle_suite::columns::DATE;
    (subject, object)
}

type Var = usize;
type Scope = BTreeSet<Var>;
const NO: Error = Error::UnsupportedQuery;
const MAX_QUERY_BYTES: usize = 16_384;
const MAX_PARAMS: usize = 256;
const MAX_ROWS: usize = 8192;
/// Statements per credential that a compacted scan can hold.
const FEW: usize = 8;
// Virtual pages from here on hold the rows of page 0 with one predicate, see
// [`eval::compact`]. They follow the lookup directories of the parameters.
const COMPACT: usize = PAGES.len() + 2 * MAX_PARAMS;
/// The parameter with the predicate of a compacted page.
fn compacted(page: usize) -> Option<usize> {
    page.checked_sub(COMPACT)
}
fn page_capacity(page: usize, profile: u64) -> usize {
    if compacted(page).is_some() {
        FEW
    } else {
        table::page_capacity(page, profile)
    }
}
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
enum Expr {
    Term(Atom),
    Truth(Box<Test>),
    If(Box<Test>, Box<Self>, Box<Self>),
    Coalesce(Vec<Self>),
    Call(Function, Vec<Self>),
    Plus(Box<Self>),
    // Filled by public domain analysis before the program is shared.
    // The flag participates in structural equality and selects the matrix.
    Math(char, Box<Self>, Box<Self>, std::sync::OnceLock<bool>),
}
#[derive(Debug, Clone, PartialEq)]
enum Test {
    In(Expr, Vec<Expr>),
    Ebv(Expr),
    Bound(Var),
    Compare(Comparison, Expr, Expr, OnceLock<()>),
    Not(Box<Test>),
    And(Box<Test>, Box<Test>),
    Or(Box<Test>, Box<Test>),
    Exists(Box<Node>),
}
#[derive(Debug, Clone, PartialEq)]
struct Aggregate {
    out: Var,
    name: F,
    solution: Scope,
    arg: Option<Expr>,
    distinct: bool,
    // Part of structural equality, so setup cannot substitute a different
    // page or the identity-only comparison for a quantity extremum.
    quantity_page: Option<usize>,
    encounter_ties: bool,
    public_sample: bool,
    // Only the site whose static bound was relaxed adds the corresponding
    // constraint. A different group in the same plan can remain unchanged.
    condition: OnceLock<Condition>,
}
#[derive(Debug, Clone, PartialEq)]
enum Binary {
    Join,
    Semi,
    Optional(Option<Test>),
    Minus,
    Union,
}
#[derive(Debug, Clone, Copy, PartialEq)]
struct ScanOrder {
    page: usize,
    subject: bool,
    // A sole object can break its own ties publicly. Other projections
    // may still need ranks when the primary key includes the subject.
    refine: bool,
}
impl ScanOrder {
    /// Words per row. With several credentials each term adds its identity.
    fn width(self, slots: usize) -> usize {
        let tie = usize::from(slots > 1);
        table::QUANTITY_WORDS + tie + usize::from(self.subject) * (table::IRI_WORDS + tie)
    }
}
#[derive(Debug, Clone, PartialEq)]
enum Op {
    Values(Vec<Vec<(Var, Atom)>>),
    Scan(usize, [Atom; 3]),
    Binary(Binary, Box<Node>, Box<Node>),
    Filter(Test, Box<Node>),
    Project(Box<Node>),
    Extend(Var, Expr, Box<Node>),
    Order(Vec<(Expr, bool)>, Box<Node>),
    Distinct(Option<ScanOrder>, Box<Node>),
    Slice(usize, usize, Option<ScanOrder>, Box<Node>),
    Hide(Var, Vec<Atom>, Box<Node>),
    Closure(Atom, Atom, Var, Var, bool, bool, Box<Node>),
    Construct(Vec<[Template; 3]>, Box<Node>),
    Group(Vec<Var>, Vec<Aggregate>, Box<Node>),
    Graph(Atom, Box<Node>),
}
#[derive(Debug, Clone, PartialEq)]
enum Template {
    Value(Atom),
    Fresh(usize),
}
#[derive(Debug, Clone, PartialEq)]
enum Multiplicity {
    Support,
    Window {
        public_input: bool,
        count_only: bool,
    },
    Reachable,
    Triples,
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
    live: usize,
    graph: Option<Atom>,
    correlation: Scope,
    reads: BTreeSet<usize>,
    multiplicity: Multiplicity,
    projection: Vec<Var>,
    // Checks on the live input to an order or cut, including fused paths.
    ground_order: OnceLock<()>,
    ground_columns: OnceLock<Vec<Var>>,
    op: Op,
}
#[derive(Debug, Clone)]
pub(crate) struct Program {
    pub conditions: Vec<Condition>,
    pub profile: u64,
    private: bool,
    root: Node,
    params: Vec<Term>,
    pub names: Option<Vec<String>>,
    pub source: String,
    pub requires_selection: bool,
    ordered: bool,
    // Complete ordered releases also need the encounter rank when
    // different subjects can be distinguished inside one numeric tie.
    release_scan: Option<ScanOrder>,
    // When primary ranks tie, only this released column may supply
    // the compact dictionary order. None requires complete ranks.
    object_tie: Option<usize>,
    public_order: Option<bool>,
    // Request-derived native suffix. Only core columns are circuit outputs.
    tail: Option<public::Tail>,
    projection: Option<projection::Projection>,
    product: Option<product::Product>,
    resolver: Option<sparq_merkle_suite::columns::reference::Resolver>,
    text: Option<text::Transform>,
    pub limit: usize,
    label_capacity: usize,
    // Which output columns can hold a blank node.
    blanks: Vec<bool>,
    output: Vec<Var>,
    slots: usize,
}

// Names, term values and the original spelling are statement parameters.
// All control flow, including UNDEF positions, is structural.
impl PartialEq for Program {
    fn eq(&self, b: &Self) -> bool {
        self.profile == b.profile
            && self.conditions == b.conditions
            && self.root == b.root
            && self.ordered == b.ordered
            && self.release_scan == b.release_scan
            && self.object_tie == b.object_tie
            && self.public_order == b.public_order
            && self.private == b.private
            && self.text.as_ref().map(text::Transform::shape)
                == b.text.as_ref().map(text::Transform::shape)
            && self.product == b.product
            && self.resolver == b.resolver
            && self.projection.as_ref().map(std::mem::discriminant)
                == b.projection.as_ref().map(std::mem::discriminant)
            && self.output == b.output
            && self.limit == b.limit
            && self.label_capacity == b.label_capacity
            && self.blanks == b.blanks
            && self.slots == b.slots
            && self.names.is_some() == b.names.is_some()
            // The relation scopes IRI constants, so their positions count.
            && self.params.len() == b.params.len()
            && self
                .params
                .iter()
                .zip(&b.params)
                .all(|(a, b)| a.is_named_node() == b.is_named_node())
    }
}
impl Eq for Program {}

impl Test {
    fn reads_values(&self) -> bool {
        match self {
            Self::Exists(n) => n.reads_values(),
            Self::Not(t) => t.reads_values(),
            Self::And(a, b) | Self::Or(a, b) => a.reads_values() || b.reads_values(),
            Self::Bound(_) | Self::Compare(Comparison::Same, Expr::Term(_), Expr::Term(_), _) => {
                false
            }
            Self::In(..) | Self::Ebv(_) | Self::Compare(..) => true,
        }
    }
}
impl Node {
    // Everything not listed as reading identities alone may read a value.
    fn reads_values(&self) -> bool {
        match &self.op {
            Op::Values(_) | Op::Scan(..) => false,
            Op::Binary(op, a, b) => {
                matches!(op, Binary::Optional(Some(t)) if t.reads_values())
                    || a.reads_values()
                    || b.reads_values()
            }
            Op::Filter(t, a) => t.reads_values() || a.reads_values(),
            Op::Extend(_, e, a) => !matches!(e, Expr::Term(_)) || a.reads_values(),
            Op::Group(_, aggs, a) => {
                aggs.iter().any(|agg| {
                    agg.name != F::Count || !matches!(agg.arg, None | Some(Expr::Term(_)))
                }) || a.reads_values()
            }
            // Signed order keys replace the values in these two.
            Op::Distinct(_, a) | Op::Slice(_, _, _, a) => a.reads_values(),
            Op::Project(a)
            | Op::Hide(_, _, a)
            | Op::Closure(.., a)
            | Op::Construct(_, a)
            | Op::Graph(_, a) => a.reads_values(),
            Op::Order(..) => true,
        }
    }
}

impl Node {
    // How many different terms a variable can take, at most. A join keeps
    // the terms that occur on both sides.
    fn distinct(&self, v: Var) -> usize {
        let count = match &self.op {
            _ if !self.schema.contains(&v) => 0,
            Op::Binary(Binary::Semi | Binary::Minus, a, _) => a.distinct(v),
            Op::Binary(op, a, b) => {
                let (left, right) = (a.distinct(v), b.distinct(v));
                let bound = |n: &Self| n.guaranteed().contains(&v);
                match op {
                    Binary::Join if bound(a) && bound(b) => left.min(right),
                    Binary::Optional(_) if bound(a) => left,
                    _ => left + right,
                }
            }
            Op::Extend(w, Expr::Term(Atom::Var(source)), a) if *w == v => a.distinct(*source),
            Op::Extend(w, ..) if *w == v => self.bound,
            Op::Group(keys, _, a) if keys.contains(&v) => a.distinct(v),
            Op::Filter(_, a)
            | Op::Extend(_, _, a)
            | Op::Project(a)
            | Op::Order(_, a)
            | Op::Distinct(_, a)
            | Op::Slice(_, _, _, a)
            | Op::Hide(_, _, a) => a.distinct(v),
            _ => self.bound,
        };
        count.min(self.bound)
    }

    // Whether a table of the query has a column for the variable.
    fn tabled(&self, v: Var) -> bool {
        self.schema.contains(&v)
            && match &self.op {
                Op::Values(_) => true,
                Op::Scan(..) | Op::Closure(..) | Op::Construct(..) => false,
                Op::Binary(_, a, b) => a.tabled(v) || b.tabled(v),
                Op::Filter(_, a)
                | Op::Extend(_, _, a)
                | Op::Project(a)
                | Op::Order(_, a)
                | Op::Distinct(_, a)
                | Op::Slice(_, _, _, a)
                | Op::Hide(_, _, a)
                | Op::Graph(_, a)
                | Op::Group(_, _, a) => a.tabled(v),
            }
    }

    // Whether each term that a variable takes is a constant of the query or
    // was computed. Then its identity, kind and value tell the term, which
    // for a signed term only the holder of its credential can do.
    fn computed(&self, v: Var) -> bool {
        match &self.op {
            Op::Values(_) => true,
            Op::Scan(..) | Op::Closure(..) | Op::Construct(..) => false,
            Op::Binary(Binary::Semi | Binary::Minus, a, _) => a.computed(v),
            Op::Binary(_, a, b) => [a, b]
                .iter()
                .all(|n| !n.schema.contains(&v) || n.computed(v)),
            Op::Extend(w, e, a) if *w == v => a.computes(e),
            Op::Graph(name, a) => *name != Atom::Var(v) && a.computed(v),
            Op::Group(_, aggs, a) => match aggs.iter().find(|agg| agg.out == v) {
                Some(agg) => match (&agg.name, &agg.arg) {
                    (F::Min | F::Max | F::Sample, Some(e)) => a.computes(e),
                    _ => true,
                },
                None => a.computed(v),
            },
            Op::Filter(_, a)
            | Op::Extend(_, _, a)
            | Op::Project(a)
            | Op::Order(_, a)
            | Op::Distinct(_, a)
            | Op::Slice(_, _, _, a)
            | Op::Hide(_, _, a) => a.computed(v),
        }
    }
    fn computes(&self, e: &Expr) -> bool {
        match e {
            Expr::Term(Atom::Param(_)) => true,
            Expr::Term(Atom::Var(v)) => self.computed(*v),
            Expr::If(_, a, b) => self.computes(a) && self.computes(b),
            Expr::Coalesce(args) => args.iter().all(|a| self.computes(a)),
            Expr::Plus(a) => self.computes(a),
            Expr::Truth(_) | Expr::Call(..) | Expr::Math(..) => true,
        }
    }
}

impl Program {
    /// Whether some scan reads page 0 in full.
    pub(crate) fn reads_whole(&self) -> bool {
        self.root.reads.contains(&0)
    }
    /// Whether some scan reads the compacted rows of a predicate.
    fn compacts(&self) -> bool {
        self.root.reads.iter().any(|p| compacted(*p).is_some())
    }
    // Whether evaluation or release looks at the comparison value of a
    // signed term. Otherwise the values only pass through the page hash.
    fn reads_values(&self) -> bool {
        self.product.is_some() || self.root.reads_values()
    }
    // Compare the parts deliberately omitted from structural equality.
    // Even a different spelling must go through a fresh matrix check.
    pub(crate) fn same_parameters(&self, other: &Self) -> bool {
        self.source == other.source
            && self.params == other.params
            && self.names == other.names
            && self.requires_selection == other.requires_selection
            && self.projection == other.projection
            && self.text == other.text
            && self.tail == other.tail
    }
}

#[cfg(test)]
impl Program {
    pub(crate) fn has_text_transform(&self) -> bool {
        self.text.is_some()
    }

    pub(crate) fn has_reference_resolver(&self) -> bool {
        self.resolver.is_some()
    }
}

#[test]
fn structurally_equal_programs_can_have_different_parameters() {
    fn check(a: &Program, b: &Program) {
        // Keep this exhaustive. A new field must be classified as
        // structural or covered by the additional parameter comparison.
        let Program {
            conditions: _,
            profile: _,
            private: _,
            root: _,
            ordered: _,
            release_scan: _,
            object_tie: _,
            public_order: _,
            tail,
            product: _,
            resolver: _,
            limit: _,
            label_capacity: _,
            blanks: _,
            output: _,
            slots: _,
            params,
            names,
            source,
            requires_selection,
            projection,
            text,
        } = a;
        assert_eq!(a, b);
        assert_eq!(params, &b.params);
        assert_eq!(names, &b.names);
        assert_eq!(source, &b.source);
        assert_eq!(tail, &b.tail);
        assert_eq!(
            usize::from(*requires_selection != b.requires_selection)
                + usize::from(*projection != b.projection)
                + usize::from(*text != b.text),
            1
        );
        assert!(!a.same_parameters(b));
    }

    let a = Program::compile(
        "SELECT ?v { ?s <urn:payments:amount> ?v }",
        1,
        256,
        sparq_merkle_suite::columns::SCHEMA,
        &mut ResourceReport::default(),
    )
    .unwrap();
    // A different tie rule changes the shape even with identical parameters.
    let mut scan = a.clone();
    scan.release_scan = Some(ScanOrder {
        page: 0,
        subject: true,
        refine: false,
    });
    let mut visible = a.clone();
    visible.object_tie = Some(0);
    for changed in [scan, visible] {
        assert!(a.same_parameters(&changed));
        assert_ne!(a, changed);
    }
    let mut b = a.clone();
    b.requires_selection = !a.requires_selection;
    check(&a, &b);
    let (mut x, mut y) = (a.clone(), a.clone());
    x.projection = Some(projection::Projection::Language("en".into()));
    y.projection = Some(projection::Projection::Language("de".into()));
    check(&x, &y);
    let (mut x, mut y) = (a.clone(), a);
    x.text = Some(text::Transform::Starts("ab".into()));
    y.text = Some(text::Transform::Starts("ac".into()));
    check(&x, &y);
}

struct Compiler<'a> {
    report: &'a mut ResourceReport,
    conditional: bool,
    /// Whether scans of page 0 keep only the rows with their predicate.
    compact: bool,
    /// Whether an order over subjects has to name `short-iri`.
    subject_condition: bool,
    profile: u64,
    slots: usize,
    vars: BTreeMap<String, Var>,
    hidden: Scope,
    mentions: Vec<Var>,
    params: Vec<Term>,
    work: usize,
    validation_work: usize,
    // Closed queries have already had every branch checked against
    // the wider closed grammar, including its selection rules.
    inspected_closed: bool,
    nodes: usize,
    named_graphs: bool,
    requires_selection: bool,
    variable_predicate: bool,
    ordered_comparison: bool,
}
/// What a lowering may do beyond the ordinary one.
#[derive(Clone, Copy, Default)]
struct Lowering {
    /// Discharge bounds on evaluated operands in the relation.
    conditional: bool,
    /// Compact page 0 for every predicate that a pattern names.
    compact: bool,
}
#[derive(Clone, Default)]
struct Context {
    graph: Option<Atom>,
    outer: Scope,
    // Names proven to be bound on each live input of this expression.
    // Scope alone also includes optional and UNDEF cells.
    guaranteed: Scope,
    basic_minus: bool,
    // Inside an EXISTS whose tested solution can have a variable. Unlike
    // `outer` this also holds in a subquery there.
    tested: bool,
}
// A fallback is transparent only if the first arm cannot be missing.
fn copy_source(e: &E) -> Option<&Variable> {
    match e {
        E::Variable(v) => Some(v),
        E::Coalesce(args) => match args.as_slice() {
            [E::Variable(v), _, ..] => Some(v),
            _ => None,
        },
        _ => None,
    }
}

// Demand and a possible public sort are chosen before constructing the
// child node. Use only transparent paths to a binding source here. The
// lowered expression must independently simplify to the same direct copy.
fn bound_copy<'a>(e: &'a E, input: &G) -> Option<&'a Variable> {
    fn guaranteed(v: &Variable, g: &G) -> bool {
        match g {
            G::Bgp { patterns } => matches!(patterns.as_slice(), [p] if
                matches!(&p.subject,T::Variable(x) if x==v)
                || matches!(&p.object,T::Variable(x) if x==v)
                || matches!(&p.predicate,N::Variable(x) if x==v)),
            G::Values {
                variables,
                bindings,
            } => variables.iter().position(|x| x == v).is_some_and(|i| {
                bindings
                    .iter()
                    .all(|row| row.get(i).is_some_and(Option::is_some))
            }),
            G::Project { inner, variables } => variables.contains(v) && guaranteed(v, inner),
            G::OrderBy { inner, .. }
            | G::Filter { inner, .. }
            | G::Slice { inner, .. }
            | G::Distinct { inner }
            | G::Reduced { inner } => guaranteed(v, inner),
            G::Extend {
                inner,
                variable,
                expression,
            } => {
                if variable == v {
                    copy_source(expression).is_some_and(|from| guaranteed(from, inner))
                } else {
                    guaranteed(v, inner)
                }
            }
            _ => false,
        }
    }
    let v = copy_source(e)?;
    guaranteed(v, input).then_some(v)
}

fn boolean_literal(e: &E) -> Option<bool> {
    let E::Literal(l) = e else { return None };
    boolean_value(l)
}
fn boolean_value(l: &oxrdf::Literal) -> Option<bool> {
    if l.datatype() != oxrdf::vocab::xsd::BOOLEAN {
        return None;
    }
    match l.value() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

// A keyless aggregate emits one row even on an empty graph.
fn group_rows(keys: &[Var], live: usize) -> usize {
    if keys.is_empty() {
        1
    } else {
        live
    }
}
impl<'a> Compiler<'a> {
    fn new(
        report: &'a mut ResourceReport,
        profile: u64,
        slots: u8,
        Lowering {
            conditional,
            compact,
        }: Lowering,
        subject_condition: bool,
    ) -> Self {
        Self {
            subject_condition,
            conditional,
            compact,
            work: report.work,
            validation_work: 0,
            inspected_closed: false,
            profile,
            report,
            slots: slots as usize,
            vars: BTreeMap::new(),
            hidden: Scope::new(),
            mentions: vec![],
            params: vec![],
            nodes: 0,
            named_graphs: false,
            requires_selection: false,
            variable_predicate: false,
            ordered_comparison: false,
        }
    }

    fn var(&mut self, v: &Variable) -> Var {
        let id = self.index(v.as_str().into());
        self.mentions.push(id);
        id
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
            T::BlankNode(b) => {
                let witness = self.index(format!("_:{}", b.as_str()));
                self.hidden.insert(witness);
                Ok(Atom::Var(witness))
            }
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
        self.report.work = self.work;
        self.report.check("work", self.work, 100_000)?;
        self.report.check("nodes", self.nodes, 96)
    }
    fn arithmetic(&mut self, n: usize, op: char) -> Result<()> {
        // Before the domain pass, cover either the fixed i64 check or
        // both operand and both result decompositions of the promoted path.
        // Division instead rounds with a 127-bit comparison. Every path
        // bounds the result cell. Products and quotients also take two
        // magnitudes and prove the quotient and both remainder inequalities.
        let conversion = if op == '/' { 127 } else { 4 * 67 };
        let division = if matches!(op, '*' | '/') {
            2 * 126 + 3 * 125
        } else {
            0
        };
        self.report.comparisons(n, conversion + division + 126)?;
        self.charge(n * 24)
    }
    fn expr(&mut self, e: &E, c: &Context, n: usize) -> Result<Expr> {
        use Function::*;
        self.charge(n.max(1))?;
        // An existence bit used as a value can change an existing row.
        self.requires_selection |= matches!(e, E::Exists(..) | E::If(..) | E::And(..) | E::Or(..));
        Ok(match e {
            E::Variable(_) | E::Literal(_) | E::NamedNode(_) => Expr::Term(self.atom(e)?),
            E::If(a, b, d) if boolean_literal(a).is_some() => {
                let (live, skipped) = if boolean_literal(a) == Some(true) {
                    (b, d)
                } else {
                    (d, b)
                };
                if !self.inspected_closed {
                    self.validate_only(|compiler| compiler.expr(skipped, c, 1).map(drop))?;
                }
                self.expr(live, c, n)?
            }
            E::If(a, b, d) => Expr::If(
                Box::new(self.test(a, c, n)?),
                Box::new(self.expr(b, c, n)?),
                Box::new(self.expr(d, c, n)?),
            ),
            // COALESCE() is a valid expression error. Leave its list empty
            // so evaluation returns an unbound cell even in a nested call.
            E::Coalesce(args) => {
                let mut live = Vec::new();
                for (i, arg) in args.iter().enumerate() {
                    // A proven direct copy has already paid for its one
                    // emitted term above. The tail still incurs validation.
                    let value = if i == 0
                        && args.len() > 1
                        && matches!(arg, E::Variable(v) if self.vars.get(v.as_str()).is_some_and(|id| c.guaranteed.contains(id)))
                    {
                        Expr::Term(self.atom(arg)?)
                    } else {
                        self.expr(arg, c, n)?
                    };
                    let total = match &value {
                        Expr::Term(Atom::Param(_)) => true,
                        Expr::Term(Atom::Var(v)) => c.guaranteed.contains(v),
                        _ => false,
                    };
                    live.push(value);
                    if total && i + 1 < args.len() {
                        // A dead fallback still has to compile. Its selection
                        // policy and scope checks apply before any wallet read.
                        self.validate_only(|compiler| {
                            for tail in &args[i + 1..] {
                                compiler.expr(tail, c, 1)?;
                            }
                            Ok(())
                        })?;
                        break;
                    }
                }
                // Only unwrap a proven total first arm after removing a tail.
                // SUM and AVG distinguish a missing bare variable from the
                // expression error raised by COALESCE(?x) on that same row.
                if live.len() == 1 && args.len() > 1 {
                    live.pop().unwrap()
                } else {
                    Expr::Coalesce(live)
                }
            }
            E::UnaryPlus(a) => Expr::Plus(Box::new(self.operand(a, false, c, n)?)),
            E::UnaryMinus(a) => {
                self.arithmetic(n, '-')?;
                let zero = Expr::Term(self.param(oxrdf::Literal::from(0).into())?);
                Expr::Math(
                    '-',
                    Box::new(zero),
                    Box::new(self.operand(a, false, c, n)?),
                    Default::default(),
                )
            }
            E::Add(a, b) | E::Subtract(a, b) | E::Multiply(a, b) | E::Divide(a, b) => {
                let op = match e {
                    E::Add(..) => '+',
                    E::Subtract(..) => '-',
                    E::Multiply(..) => '*',
                    _ => '/',
                };
                self.arithmetic(n, op)?;
                Expr::Math(
                    op,
                    Box::new(self.operand(a, false, c, n)?),
                    Box::new(self.operand(b, false, c, n)?),
                    Default::default(),
                )
            }
            E::FunctionCall(f, args) => {
                let literal = |i: usize| match args.get(i) {
                    Some(E::Literal(l)) if l.datatype() == oxrdf::vocab::xsd::STRING => {
                        Ok(l.value())
                    }
                    _ => Err(NO),
                };
                let plain_pattern = |s: &str| {
                    s.len() <= 12
                        && s.chars()
                            .all(|c| c.is_ascii_alphanumeric() || " _-".contains(c))
                };
                match (f, args.len()) {
                    (StrDt, 2) => {
                        let E::NamedNode(datatype) = &args[1] else {
                            return Err(NO);
                        };
                        if *datatype == oxrdf::vocab::rdf::LANG_STRING {
                            return Err(NO);
                        }
                        let t = oxrdf::Literal::new_typed_literal(literal(0)?, datatype.clone());
                        return Ok(Expr::Term(self.param(t.into())?));
                    }
                    (Iri, 1) => {
                        let iri = oxrdf::NamedNode::new(literal(0)?).map_err(|_| NO)?;
                        return Ok(Expr::Term(self.param(iri.into())?));
                    }
                    (Sha256 | Sha384 | Sha512, 1) => {
                        use sha2::Digest;
                        let s = literal(0)?;
                        let digest = match f {
                            Sha256 => format!("{:x}", sha2::Sha256::digest(s)),
                            Sha384 => format!("{:x}", sha2::Sha384::digest(s)),
                            _ => format!("{:x}", sha2::Sha512::digest(s)),
                        };
                        return Ok(Expr::Term(
                            self.param(oxrdf::Literal::new_simple_literal(digest).into())?,
                        ));
                    }
                    (StrLang, 2) => {
                        let tag = literal(1)?;
                        if tag.len() > 12 {
                            return Err(NO);
                        }
                        let t =
                            oxrdf::Literal::new_language_tagged_literal("", tag).map_err(|_| NO)?;
                        return Ok(Expr::Call(
                            f.clone(),
                            vec![
                                self.expr(&args[0], c, n)?,
                                Expr::Term(self.param(t.into())?),
                            ],
                        ));
                    }
                    (Regex, 2) => {
                        let pattern = literal(1)?;
                        let (op, needle) = if let Some(t) = pattern.strip_prefix('^') {
                            (StrStarts, t)
                        } else if let Some(t) = pattern.strip_suffix('$') {
                            (StrEnds, t)
                        } else {
                            (Contains, pattern)
                        };
                        if !plain_pattern(needle) {
                            return Err(NO);
                        }
                        self.charge(n * 256)?;
                        return Ok(Expr::Call(
                            op,
                            vec![
                                self.expr(&args[0], c, n)?,
                                Expr::Term(
                                    self.param(oxrdf::Literal::new_simple_literal(needle).into())?,
                                ),
                            ],
                        ));
                    }
                    _ => (),
                }
                let bits = match f {
                    Abs => 126 + 67 + 126,
                    Ceil | Floor | Round => {
                        126 + 3 * 125 + 67 + 126 + usize::from(*f == Round) * 63
                    }
                    Custom(dt) if dt.as_str() == "http://www.w3.org/2001/XMLSchema#integer" => {
                        126 + 3 * 125 + 67 + 126
                    }
                    _ => 0,
                };
                self.report.comparisons(n, bits)?;
                let cost = match (f, args.len()) {
                    (Custom(dt), 1)
                        if matches!(
                            dt.as_str(),
                            "http://www.w3.org/2001/XMLSchema#integer"
                                | "http://www.w3.org/2001/XMLSchema#boolean"
                        ) =>
                    {
                        32
                    }
                    (Replace, 3)
                        if literal(1)?.len() == 1
                            && plain_pattern(literal(1)?)
                            && literal(2)?.len() == 1
                            && plain_pattern(literal(2)?) =>
                    {
                        96
                    }
                    (EncodeForUri, 1) | (LangMatches, 2) => 256,
                    (IsIri | IsBlank | IsLiteral | IsNumeric, 1) => 1,
                    (
                        Abs | Round | Floor | Ceil | Year | Month | Day | Hours | Minutes | Seconds
                        | Tz | Timezone,
                        1,
                    ) => 32,
                    (StrLen | LCase | UCase | Str | Lang | Datatype, 1)
                    | (Contains | StrStarts | StrEnds | StrBefore | StrAfter, 2)
                    | (SubStr, 2 | 3)
                    | (Concat, 1..=8) => 128 * args.len(),
                    _ => return Err(NO),
                };
                // Reject out-of-profile public operands before compiling
                // keys. The domain pass also checks derived operands.
                for arg in args {
                    if let E::Literal(l) = arg {
                        let [_, kind, _] = table::encode(&l.clone().into()).map_err(|_| NO)?;
                        if (matches!(f, UCase | LCase) && !l.value().is_ascii())
                            || (!matches!(f, IsIri | IsBlank | IsLiteral)
                                && kind == table::OTHER.into())
                            || (!matches!(f, IsIri | IsBlank | IsLiteral | IsNumeric | Datatype)
                                && (kind == table::LONG.into() || kind == table::LANG_LONG.into()))
                            || (matches!(f, Custom(_)) && kind == table::STRING.into())
                            || (matches!(f, Str)
                                && kind != table::STRING.into()
                                && kind < table::LANG_BASE.into())
                        {
                            return Err(NO);
                        }
                    }
                    if matches!(f, Str) && matches!(arg,E::NamedNode(i) if i.as_str().len()>12) {
                        return Err(NO);
                    }
                }
                self.charge(n * cost)?;
                Expr::Call(
                    f.clone(),
                    args.iter()
                        .map(|x| self.expr(x, c, n))
                        .collect::<Result<_>>()?,
                )
            }
            E::Exists(_)
            | E::Not(_)
            | E::Or(..)
            | E::And(..)
            | E::Bound(_)
            | E::In(..)
            | E::Equal(..)
            | E::SameTerm(..)
            | E::Greater(..)
            | E::GreaterOrEqual(..)
            | E::Less(..)
            | E::LessOrEqual(..) => Expr::Truth(Box::new(self.test(e, c, n)?)),
        })
    }
    fn operand(&mut self, e: &E, ordered: bool, c: &Context, n: usize) -> Result<Expr> {
        if let E::Literal(l) = e {
            let [_, kind, _] = table::encode(&l.clone().into()).map_err(|_| NO)?;
            if ordered && (kind == table::LONG.into() || kind == table::LANG_LONG.into()) {
                let bytes = l.value().len().max(l.language().map_or(0, str::len));
                self.report
                    .check("comparison literal text bytes", bytes, table::TEXT_BYTES)?;
                return Err(NO);
            }
            if kind == table::OTHER.into() {
                return Err(NO);
            }
        }
        self.expr(e, c, n)
    }
    fn test(&mut self, e: &E, c: &Context, n: usize) -> Result<Test> {
        self.charge(n)?;
        Ok(match e {
            E::Exists(g) => {
                let before = self.work;
                let bits = self.report.comparison_bits;
                let basic_minus = matches!(g.as_ref(),G::Minus{left,right}
                    if matches!(left.as_ref(),G::Bgp{..})&&matches!(right.as_ref(),G::Bgp{..}));
                let node = self.lower_node(
                    g,
                    &Context {
                        basic_minus,
                        tested: c.tested || !c.outer.is_empty(),
                        guaranteed: Scope::new(),
                        ..c.clone()
                    },
                    None,
                    Demand::Cardinality,
                )?;
                self.report
                    .comparisons(n.saturating_sub(1), self.report.comparison_bits - bits)?;
                self.charge((self.work - before).saturating_mul(n.saturating_sub(1)))?;
                Test::Exists(Box::new(node))
            }
            E::Not(a) => {
                self.requires_selection = true;
                Test::Not(Box::new(self.test(a, c, n)?))
            }
            E::And(a, b) | E::Or(a, b) if boolean_literal(a) == Some(matches!(e, E::Or(..))) => {
                if !self.inspected_closed {
                    self.validate_only(|compiler| compiler.test(b, c, 1).map(drop))?;
                }
                self.test(a, c, n)?
            }
            E::And(a, b) => Test::And(Box::new(self.test(a, c, n)?), Box::new(self.test(b, c, n)?)),
            E::Or(a, b) => Test::Or(Box::new(self.test(a, c, n)?), Box::new(self.test(b, c, n)?)),
            E::In(a, items) => {
                if items.len() > 32 {
                    return Err(Error::Capacity);
                }
                self.charge(items.len() * n)?;
                let left = self.operand(a, false, c, n)?;
                Test::In(
                    left,
                    items
                        .iter()
                        .map(|b| self.operand(b, false, c, n))
                        .collect::<Result<_>>()?,
                )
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
                    self.ordered_comparison = true;
                    self.charge(40 * n)?;
                }
                let ordered = !matches!(cmp, Comparison::Eq);
                let (lhs, rhs) = if matches!(cmp, Comparison::Same) {
                    (self.expr(a, c, n)?, self.expr(b, c, n)?)
                } else {
                    (
                        self.operand(a, ordered, c, n)?,
                        self.operand(b, ordered, c, n)?,
                    )
                };
                Test::Compare(cmp, lhs, rhs, OnceLock::new())
            }
            _ => Test::Ebv(self.operand(e, false, c, n)?),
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
        // Conservative public admission, including nested plans and
        // comparisons on aliases of unconstrained predicate scans.
        self.variable_predicate |= matches!(op, Op::Scan(_, [_, Atom::Var(_), _]));
        self.ordered_comparison |= matches!(op, Op::Order(..));
        self.requires_selection |= matches!(
            op,
            Op::Binary(Binary::Optional(_) | Binary::Minus, ..) | Op::Group(..) | Op::Slice(..)
        );
        self.charge(bound)?;
        self.report.check("physical rows", bound, MAX_ROWS)?;
        self.report.check("variables", schema.len(), 16)?;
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
            Op::Graph(_, a)
            | Op::Project(a)
            | Op::Distinct(_, a)
            | Op::Slice(_, _, _, a)
            | Op::Construct(_, a)
            | Op::Hide(_, _, a) => collect(a),
            Op::Closure(_, _, _, _, zero, _, a) => {
                collect(a);
                if *zero
                    && matches!(&op, Op::Closure(Atom::Var(_), Atom::Var(_), ..))
                    && !matches!(c.graph, Some(Atom::Param(_)))
                {
                    reads.insert(0);
                }
            }
            Op::Extend(_, e, a) => {
                collect(a);
                e.reads(&mut reads);
            }
            Op::Order(keys, a) => {
                collect(a);
                for (e, _) in keys {
                    e.reads(&mut reads);
                }
            }
            Op::Group(_, aggs, a) => {
                collect(a);
                for e in aggs.iter().filter_map(|x| x.arg.as_ref()) {
                    e.reads(&mut reads);
                }
            }
        }
        let projection = match &op {
            Op::Distinct(_, a) | Op::Slice(_, _, _, a) => a.projection.clone(),
            _ => schema.iter().copied().collect(),
        };
        let live = match &op {
            Op::Binary(Binary::Join, a, b) => a.live * b.live,
            Op::Binary(Binary::Optional(_), a, b) => a.live * b.live.max(1),
            Op::Binary(Binary::Minus | Binary::Semi, a, _) => a.live,
            Op::Binary(Binary::Union, a, b) => a.live + b.live,
            Op::Project(a)
            | Op::Filter(_, a)
            | Op::Order(_, a)
            | Op::Distinct(_, a)
            | Op::Hide(_, _, a)
            | Op::Extend(_, _, a) => a.live,
            Op::Slice(start, end, _, a) => a.live.min(*end).saturating_sub(*start),
            Op::Group(keys, _, a) => group_rows(keys, a.live),
            Op::Graph(atom, a) => {
                let issuers = self.named_rows(a, true);
                if atom.variable().is_some() {
                    issuers + self.slots * self.named_rows(a, false)
                } else {
                    issuers
                }
            }
            Op::Construct(items, a) => items.len() * a.live,
            Op::Closure(s, o, _, _, zero, _, edge)
                if s.variable().is_none() || o.variable().is_none() =>
            {
                if s.variable().is_none() && o.variable().is_none() {
                    1
                } else {
                    edge.live + usize::from(*zero)
                }
            }
            // A nonempty cycle consumes at least one outgoing edge
            // per distinct starting node.
            Op::Closure(s, o, _, _, false, _, edge) if s == o => edge.live,
            _ => bound,
        };
        self.report.step(&op, bound, live, schema.len());
        Ok(Node {
            ground_order: OnceLock::new(),
            ground_columns: OnceLock::new(),
            live,
            projection,
            op,
            schema,
            bound,
            inputs,
            multiplicity,
            reads,
            graph: c.graph.clone(),
            // Keep the full enclosing scope even when EXISTS does not
            // mention it. A nested SAMPLE cannot assume a public input.
            correlation: c.outer.clone(),
        })
    }
    fn binary(&mut self, c: &Context, l: Node, r: Node, kind: Binary) -> Result<Node> {
        let pairs = l.bound * r.bound;
        let (bound, m) = match &kind {
            Binary::Union => (l.bound + r.bound, Multiplicity::Sum),
            Binary::Minus | Binary::Semi => {
                self.charge(pairs)?;
                (l.bound, Multiplicity::SurvivingLeft)
            }
            Binary::Join => (pairs, Multiplicity::Cartesian),
            Binary::Optional(_) => (pairs + l.bound, Multiplicity::MatchesOrLeft),
        };
        let schema = if matches!(kind, Binary::Minus | Binary::Semi) {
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
            guaranteed: a.guaranteed(),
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
    // ASK observes only nonemptiness. Remove a leaf only if a single
    // remaining relation contains every variable shared with the rest.
    // A witness in the leaf then extends the joined mapping independently
    // of all other relations. Keep a full join for a cyclic remainder.
    fn existence(&mut self, g: &G) -> Result<Option<Node>> {
        let body = match g {
            G::Project { inner, .. } => inner.as_ref(),
            other => other,
        };
        let G::Bgp { patterns } = body else {
            return Ok(None);
        };
        if patterns.len() < 2 {
            return Ok(None);
        }
        let c = Context::default();
        let mut parts = patterns
            .iter()
            .map(|p| {
                self.node(
                    &G::Bgp {
                        patterns: vec![p.clone()],
                    },
                    &c,
                )
            })
            .collect::<Result<Vec<_>>>()?;
        while parts.len() > 1 {
            let leaf = parts.iter().enumerate().find_map(|(i, a)| {
                let shared = a
                    .schema
                    .iter()
                    .copied()
                    .filter(|v| {
                        parts
                            .iter()
                            .enumerate()
                            .any(|(j, b)| i != j && b.schema.contains(v))
                    })
                    .collect::<Scope>();
                parts
                    .iter()
                    .enumerate()
                    .find(|(j, b)| i != *j && shared.is_subset(&b.schema))
                    .map(|(j, _)| (i, j))
            });
            let (i, j, op) = leaf.map_or((1, 0, Binary::Join), |(i, j)| (i, j, Binary::Semi));
            let child = parts.remove(i);
            let parent = parts.remove(j - usize::from(i < j));
            parts.push(self.binary(&c, parent, child, op)?);
        }
        Ok(parts.pop())
    }
    // Virtual page numbers encode a public parameter slot and an
    // index kind. No credential position enters the plan or setup.
    fn access(&self, page: usize, c: &Context, s: &Atom, p: &Atom) -> usize {
        if page == 0
            && self.profile == sparq_merkle_suite::columns::INDEXED_SCHEMA
            && c.graph.is_none()
        {
            if let Atom::Param(i) = p {
                return PAGES.len() + 2 * i + 1;
            }
            if let Atom::Param(i) = s {
                return PAGES.len() + 2 * i;
            }
        }
        // The issuer graph has no table to compact.
        if page == 0 && self.compact && !matches!(c.graph, Some(Atom::Param(_))) {
            if let Atom::Param(i) = p {
                // Patterns with the same predicate share one page.
                let same = |t: &Term| *t == self.params[*i];
                return COMPACT + self.params.iter().position(same).expect("own parameter");
            }
        }
        page
    }
    // GRAPH uses a shared physical layout. The issuer graph can match
    // only its fixed predicate, and each credential opens just one page.
    // Preserve that distinction through a join before adding graph totals.
    fn named_rows(&self, n: &Node, issuer: bool) -> usize {
        let rows = |child| self.named_rows(child, issuer);
        let live = match &n.op {
            Op::Scan(page, [_, predicate, _]) => {
                if issuer {
                    match predicate {
                        Atom::Param(i) if !matches!(&self.params[*i], Term::NamedNode(p) if p.as_str() == crate::admission::VERIFIED) => {
                            0
                        }
                        _ => self.slots,
                    }
                } else {
                    page_capacity(*page, self.profile)
                }
            }
            Op::Binary(kind, a, b) => match kind {
                Binary::Join => rows(a) * rows(b),
                Binary::Optional(_) => rows(a) * rows(b).max(1),
                Binary::Minus | Binary::Semi => rows(a),
                Binary::Union => rows(a) + rows(b),
            },
            Op::Project(a)
            | Op::Filter(_, a)
            | Op::Distinct(_, a)
            | Op::Extend(_, _, a)
            | Op::Hide(_, _, a)
            | Op::Order(_, a) => rows(a),
            Op::Slice(start, end, _, a) => rows(a).min(*end).saturating_sub(*start),
            Op::Group(keys, _, a) => group_rows(keys, rows(a)),
            Op::Closure(s, o, _, _, zero, _, edge)
                if s.variable().is_none() || o.variable().is_none() =>
            {
                rows(edge) + usize::from(*zero)
            }
            Op::Closure(s, o, _, _, false, _, edge) if s == o => rows(edge),
            _ => n.live,
        };
        live.min(n.live)
    }

    // GRAPH ?g also evaluates the issuer graph, including its masked
    // rows. Its width is the slot count even on a narrower payment page.
    fn scan_bound(&self, c: &Context, page: usize) -> usize {
        let capacity = page_capacity(page, self.profile);
        match c.graph {
            Some(Atom::Param(_)) => self.slots,
            Some(Atom::Var(_)) => capacity.max(self.slots),
            None => capacity * self.slots,
        }
    }
    // Each predicate is compacted once, however many patterns name it.
    fn compaction(&mut self, rows: usize) -> Result<()> {
        self.report.compaction(rows, FEW * self.slots);
        if self.report.conditions.first() != Some(&Condition::FewRows) {
            self.report.conditions.insert(0, Condition::FewRows);
        }
        self.charge(rows * eval::compact::MOVES)
    }
    // Every candidate in every physical group runs the same comparisons,
    // including dead rows and duplicate groups.
    fn aggregate_cost(&mut self, aggregate: &Aggregate, rows: usize, groups: usize) -> Result<()> {
        let candidates = rows * groups;
        let work = match aggregate.name {
            F::Sample => 8,
            F::Min | F::Max => {
                let words = aggregate
                    .quantity_page
                    .map_or(1, |_| table::QUANTITY_WORDS + usize::from(self.slots > 1));
                self.report.comparisons(candidates, (1 + words) * 250)?;
                16 * (1 + words)
            }
            F::GroupConcat { .. } => 129 + rows * 8,
            _ => 1,
        };
        self.charge(candidates.saturating_mul(work))?;
        if aggregate.distinct {
            self.charge(rows * rows)?;
        }
        Ok(())
    }
    fn node(&mut self, g: &G, c: &Context) -> Result<Node> {
        self.lower_node(g, c, None, Demand::Rows)
    }
    // A discarded expression still has to be valid in this scope. Visit it
    // once, preserving scope, node and selection checks, but do not emit
    // its parameters or count its per-row work against the real circuit.
    fn validate_order(&mut self, keys: &[OrderExpression], ctx: &Context) -> Result<()> {
        self.ordered_comparison = true;
        self.validate_only(|compiler| compiler.order_keys(keys, ctx, 1).map(drop))
    }

    // Keep compiler flags, node counts and variable mentions even for discarded
    // keys and fallbacks. Their effects on selection and scope are conservative.
    fn validate_only(&mut self, check: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        let params = self.params.len();
        let report = std::mem::take(self.report);
        let work = std::mem::take(&mut self.work);
        let checked = check(self);
        self.validation_work = self.validation_work.saturating_add(self.work);
        self.work = work;
        self.params.truncate(params);
        let discarded = std::mem::replace(self.report, report);
        if let Err(err) = checked {
            self.report.first_failure = discarded.first_failure;
            return Err(err);
        }
        self.report
            .check("order validation work", self.validation_work, 100_000)
    }

    fn order_keys(
        &mut self,
        expression: &[OrderExpression],
        ctx: &Context,
        rows: usize,
    ) -> Result<Vec<(Expr, bool)>> {
        let mut keys = vec![];
        for e in expression {
            let (expr, desc) = match e {
                OrderExpression::Asc(x) => (x, false),
                OrderExpression::Desc(x) => (x, true),
            };
            let key = self.expr(expr, ctx, rows)?;
            if let Expr::Term(Atom::Param(i)) = &key {
                let t = &self.params[*i];
                let [_, kind, _] = table::encode(t).map_err(|_| NO)?;
                if matches!(t, Term::NamedNode(iri) if iri.as_str().len() > 30)
                    || [table::LONG, table::OTHER, table::LANG_LONG, table::DURATION]
                        .into_iter()
                        .any(|k| kind == k.into())
                {
                    return Err(NO);
                }
            }
            keys.push((key, desc));
        }
        Ok(keys)
    }
    fn lower_node(
        &mut self,
        g: &G,
        c: &Context,
        template: Option<&[spargebra::term::TriplePattern]>,
        demand: Demand,
    ) -> Result<Node> {
        let count_only = demand == Demand::Cardinality;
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
                    let page = self.access(page, c, &atoms[0], &atoms[1]);
                    let schema = atoms.iter().filter_map(Atom::variable).collect();
                    let bound = self.scan_bound(c, page);
                    let scan = self.build(c, Op::Scan(page, atoms), schema, bound, Occurrences)?;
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
                    G::Minus { .. } => {
                        // A captured variable can disappear from the domain
                        // intersection after substitution, including through
                        // VALUES and nested optional patterns.
                        if !c.basic_minus
                            && l.schema
                                .intersection(&r.schema)
                                .any(|v| c.outer.contains(v))
                        {
                            return Err(NO);
                        }
                        // By the text of 2013, the tested solution of an
                        // EXISTS doesn't count for the overlap of the two
                        // domains. In the draft of SPARQL 1.2 it does, and it
                        // also restricts the tables on the right. Admit only
                        // what has the same answer by both.
                        if c.tested
                            && (!l
                                .schema
                                .iter()
                                .any(|v| !c.outer.contains(v) && l.binds(*v) && r.binds(*v))
                                || c.outer.iter().any(|v| r.tabled(*v)))
                        {
                            return Err(NO);
                        }
                        Binary::Minus
                    }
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
                self.named_graphs = true;
                let atom = self.named(name)?;
                let start = self.work;
                let bits = self.report.comparison_bits;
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
                self.report
                    .comparisons(graphs - 1, self.report.comparison_bits - bits)?;
                self.charge((self.work - start) * (graphs - 1))?;
                let mut schema = a.schema.clone();
                schema.extend(atom.variable());
                let bound = a.bound * graphs;
                self.build(c, Op::Graph(atom, Box::new(a)), schema, bound, PerGraph)
            }
            G::Path {
                subject,
                path,
                object,
            } => {
                let start = self.term(subject)?;
                let end = self.term(object)?;
                self.path(c, start, path, end)
            }
            G::OrderBy { inner, expression } => {
                // Dropping a rank does not revive a discarded inner sort.
                // A slice below DISTINCT still restores Rows for its cut.
                let a = self.lower_node(inner, c, None, demand)?;

                let ctx = Context {
                    outer: &c.outer | &a.schema,
                    guaranteed: a.guaranteed(),
                    ..c.clone()
                };
                if demand != Demand::Rows {
                    self.validate_order(expression, &ctx)?;
                    return Ok(a);
                }
                self.charge(
                    a.bound
                        .saturating_mul(a.bound)
                        .saturating_mul(16 * expression.len()),
                )?;
                let keys = self.order_keys(expression, &ctx, a.bound)?;
                let (schema, bound) = (a.schema.clone(), a.bound);
                let words: usize = keys
                    .iter()
                    .map(|(e, _)| {
                        if self.slots == 1
                            && a.subject_page(e)
                                .is_some_and(|p| table::ordered_subject(p, self.profile))
                        {
                            table::IRI_WORDS
                        } else {
                            1
                        }
                    })
                    .sum();
                self.report
                    .comparisons(bound * bound.saturating_sub(1) / 2, words * 247)?;
                self.build(c, Op::Order(keys, Box::new(a)), schema, bound, Occurrences)
            }
            // The engine elects to preserve duplicate occurrences.
            G::Reduced { inner } => self.lower_node(inner, c, None, demand),
            G::Distinct { inner } => {
                let input = if count_only {
                    Demand::Membership
                } else {
                    Demand::Rows
                };
                let a = self.lower_node(inner, c, None, input)?;
                self.distinct(c, a)
            }
            G::Slice {
                inner,
                start,
                length,
            } => {
                // An inner cut can affect DISTINCT membership even
                // when the outer consumer needs only a count.
                let input = if count_only { demand } else { Demand::Rows };
                let a = self.lower_node(inner, c, None, input)?;
                let (schema, bound) = (a.schema.clone(), a.bound);
                let end = length.map_or(bound, |len| start.saturating_add(len).min(bound));
                let mut quantity_page = None;
                let cut = *start < end && (*start != 0 || end < bound);
                if cut && count_only {
                    // Sum the live bits and compare only the thresholds
                    // that could survive the page. No term keys are used.
                    self.report
                        .comparisons(end - start, eval::order::COUNT_BITS)?;
                    self.charge(bound + end - start)?;
                } else if cut {
                    let pairs = if *start == 0 && end == 1 {
                        bound
                    } else {
                        bound * bound
                    };
                    // A template can distinguish equal objects only through
                    // variables it actually uses. Do not allocate new variable
                    // IDs or parameters ahead of normal template lowering.
                    let mut dependencies = Scope::new();
                    if let Some(items) = template {
                        for item in items {
                            for term in
                                [&item.subject, &item.predicate.clone().into(), &item.object]
                            {
                                if let T::Variable(v) = term {
                                    if let Some(id) = self.vars.get(v.as_str()) {
                                        dependencies.insert(*id);
                                    }
                                }
                            }
                        }
                    }
                    quantity_page = a.scan_order(self.profile, template.map(|_| &dependencies));
                    // Admission requires tied rows to be interchangeable
                    // unless their encounter order is authenticated.
                    let width = quantity_page.map_or(0, |key| key.width(self.slots));
                    let comparisons = if *start == 0 && end == 1 {
                        bound
                    } else {
                        bound * bound.saturating_sub(1) / 2
                    };
                    self.report.comparisons(comparisons, width * 250)?;
                    self.charge(pairs * (1 + width))?;
                }
                self.build(
                    c,
                    Op::Slice((*start).min(bound), end, quantity_page, Box::new(a)),
                    schema,
                    bound,
                    Window {
                        public_input: public::window_input(inner),
                        count_only: cut && count_only,
                    },
                )
            }
            G::Project { inner, variables } => {
                let start = self.mentions.len();
                let schema: Scope = variables.iter().map(|v| self.var(v)).collect();
                if schema.len() != variables.len() {
                    return Err(NO);
                }
                let a = self.lower_node(
                    inner,
                    &Context {
                        outer: Scope::new(),
                        ..c.clone()
                    },
                    None,
                    demand,
                )?;
                // A subquery is evaluated independently. Inside EXISTS,
                // substitution can reach even unprojected expressions.
                if self.mentions[start..].iter().any(|v| c.outer.contains(v)) {
                    return Err(NO);
                }
                let bound = a.bound;
                let mut node =
                    self.build(c, Op::Project(Box::new(a)), schema, bound, Occurrences)?;
                node.projection = variables.iter().map(|v| self.vars[v.as_str()]).collect();
                Ok(node)
            }
            G::Extend {
                inner,
                expression,
                variable,
            } => {
                // A direct copy preserves the consumer's cardinality or
                // membership demand. Other expressions inspect actual rows.
                let copy = match expression {
                    E::Variable(from) => Some(from),
                    _ => bound_copy(expression, inner),
                };
                let input = if copy.is_some() { demand } else { Demand::Rows };
                let a = self.lower_node(inner, c, None, input)?;
                let mut schema = a.schema.clone();
                let var = self.var(variable);
                if !schema.insert(var) || c.outer.contains(&var) {
                    return Err(NO);
                }
                let arg = self.expr(
                    expression,
                    &Context {
                        outer: &c.outer | &a.schema,
                        guaranteed: a.guaranteed(),
                        ..c.clone()
                    },
                    a.bound,
                )?;
                // Confirm the source used by the demand and sort prepasses.
                if let Some(from) = copy {
                    if !matches!(arg, Expr::Term(Atom::Var(v)) if self.vars.get(from.as_str()) == Some(&v))
                    {
                        return Err(NO);
                    }
                }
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
                let counts = variables.is_empty()
                    && !aggregates.is_empty()
                    && aggregates
                        .iter()
                        .all(|(_, agg)| matches!(agg, A::CountSolutions { distinct: false }));
                let input = if counts {
                    Demand::Cardinality
                } else {
                    Demand::Rows
                };
                let a = self.lower_node(inner, c, None, input)?;
                let keys: Vec<_> = variables.iter().map(|v| self.var(v)).collect();
                let mut schema: Scope = keys.iter().copied().collect();
                let ctx = Context {
                    outer: &a.schema | &c.outer,
                    ..c.clone()
                };
                let mut aggs = vec![];
                let bound = group_rows(&keys, a.bound);
                self.report.comparisons(a.bound * bound, 2 * keys.len())?;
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
                        } if matches!(
                            name,
                            F::Count
                                | F::Sum
                                | F::Min
                                | F::Max
                                | F::Avg
                                | F::Sample
                                | F::GroupConcat { .. }
                        ) =>
                        {
                            if let F::GroupConcat { separator } = name {
                                if separator.as_ref().is_some_and(|s| s.len() > 12) {
                                    return Err(NO);
                                }
                            }
                            (
                                name.clone(),
                                Some(self.expr(expr, &ctx, a.bound)?),
                                *distinct,
                            )
                        }
                        _ => return Err(NO),
                    };
                    self.ordered_comparison |= matches!(name, F::Min | F::Max);
                    // Retain pattern witnesses for matching. COUNT(DISTINCT *)
                    // compares only the visible solution mapping.
                    let solution = if distinct && arg.is_none() {
                        &a.schema - &self.hidden
                    } else {
                        Scope::new()
                    };
                    if distinct {
                        let width = if arg.is_some() { 1 } else { solution.len() };
                        self.pair_cost(a.bound, width + keys.len())?;
                    }
                    let quantity_page = public::extremum_page(inner, variables, agg, self.profile)?;
                    if let Some(page) = quantity_page {
                        // The signed key at i belongs to operand i only for
                        // a direct default-graph scan with in-place masks.
                        let Some(Expr::Term(Atom::Var(v))) = &arg else {
                            return Err(NO);
                        };
                        if a.quantity_column(*v, self.profile) != Some(page) {
                            return Err(NO);
                        }
                    }
                    let encounter_ties = public::boolean_extremum(inner, agg);
                    if encounter_ties && !a.inline_order() {
                        return Err(NO);
                    }
                    let public_sample = name == F::Sample
                        && matches!(&arg, Some(Expr::Term(Atom::Var(v))) if a.schema.contains(v))
                        && a.graph.is_none()
                        && a.correlation.is_empty()
                        && a.inline_order()
                        && public::public_sample_input(inner);
                    let aggregate = Aggregate {
                        condition: OnceLock::new(),
                        out,
                        solution,
                        name,
                        arg,
                        distinct,
                        quantity_page,
                        encounter_ties,
                        public_sample,
                    };
                    self.aggregate_cost(&aggregate, a.bound, bound)?;
                    aggs.push(aggregate);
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
impl Node {
    // Transfer only positive evidence. In particular a nullable join, a
    // failed expression or a VALUES column containing UNDEF cannot prove
    // that a later COALESCE arm is unreachable.
    fn guaranteed(&self) -> Scope {
        match &self.op {
            Op::Scan(..) => self.schema.clone(),
            // On an empty VALUES table this holds vacuously. There is
            // no live row on which a fallback could be evaluated.
            Op::Values(rows) => self
                .schema
                .iter()
                .copied()
                .filter(|v| rows.iter().all(|row| row.iter().any(|(name, _)| name == v)))
                .collect(),
            Op::Extend(v, e, child) => {
                let mut bound = child.guaranteed();
                if matches!(e, Expr::Term(Atom::Param(_)))
                    || matches!(e, Expr::Term(Atom::Var(from)) if bound.contains(from))
                {
                    bound.insert(*v);
                }
                bound
            }
            Op::Project(child) => &self.schema & &child.guaranteed(),
            Op::Order(_, child)
            | Op::Filter(_, child)
            | Op::Slice(_, _, _, child)
            | Op::Distinct(_, child) => child.guaranteed(),
            _ => Scope::new(),
        }
    }

    // Whether each solution has a value for the variable. This knows more
    // operators than `guaranteed`, which decides what the circuit checks.
    fn binds(&self, v: Var) -> bool {
        self.schema.contains(&v)
            && match &self.op {
                Op::Scan(..) | Op::Closure(..) => true,
                Op::Binary(Binary::Join, a, b) => a.binds(v) || b.binds(v),
                Op::Binary(Binary::Union, a, b) => a.binds(v) && b.binds(v),
                Op::Binary(_, a, _) => a.binds(v),
                Op::Graph(name, a) => *name == Atom::Var(v) || a.binds(v),
                Op::Extend(w, _, a) if *w != v => a.binds(v),
                Op::Extend(..) | Op::Values(_) => self.guaranteed().contains(&v),
                Op::Group(keys, _, a) => keys.contains(&v) && a.binds(v),
                Op::Construct(..) => false,
                Op::Filter(_, a)
                | Op::Project(a)
                | Op::Order(_, a)
                | Op::Distinct(_, a)
                | Op::Slice(_, _, _, a)
                | Op::Hide(_, _, a) => a.binds(v),
            }
    }

    // These operators mask or decorate each original occurrence in place.
    // Even a graph-dependent filter cannot reorder an inline VALUES table.
    fn inline_order(&self) -> bool {
        match &self.op {
            Op::Values(_) => true,
            Op::Filter(_, a) | Op::Project(a) | Op::Extend(_, _, a) | Op::Distinct(_, a) => {
                a.inline_order()
            }
            _ => false,
        }
    }

    fn inline_window(&self) -> bool {
        match &self.op {
            Op::Distinct(Some(_), _) => true,
            Op::Order(_, a) => a.inline_order(),
            Op::Filter(_, a) | Op::Project(a) | Op::Extend(_, _, a) | Op::Distinct(_, a) => {
                a.inline_window()
            }
            _ => self.inline_order(),
        }
    }

    // Filters mask rows in place. All other plans except the direct scan
    // must use their own ordering, as their physical row indices can differ.
    fn quantity_column(&self, variable: Var, profile: u64) -> Option<usize> {
        let mut scan = self;
        while let Op::Filter(_, child) = &scan.op {
            scan = child;
        }
        let Op::Scan(page, [_, Atom::Param(_), Atom::Var(object)]) = &scan.op else {
            return None;
        };
        (scan.graph.is_none()
            && variable == *object
            && PAGES
                .get(*page)
                .is_some_and(|(name, _)| table::quantity(name, profile)))
        .then_some(*page)
    }
    fn order(&self) -> Option<&[(Expr, bool)]> {
        match &self.op {
            Op::Order(keys, _) => Some(keys),
            Op::Project(a) | Op::Filter(_, a) | Op::Extend(_, _, a) => a.order(),
            Op::Slice(_, _, _, a) | Op::Distinct(_, a) => a.order(),
            _ => None,
        }
    }
}
/// What an expression can depend on.
enum Mention<'a> {
    Variable(Var),
    /// The plan of an EXISTS.
    Plan(&'a Node),
}
impl Expr {
    fn reads(&self, set: &mut BTreeSet<usize>) {
        self.nested(&mut |n| set.extend(&n.reads));
    }
    fn nested(&self, f: &mut dyn FnMut(&Node)) {
        self.mentions(&mut |m| {
            if let Mention::Plan(n) = m {
                f(n);
            }
        });
    }
    fn mentions(&self, f: &mut dyn FnMut(Mention<'_>)) {
        match self {
            Self::Truth(t) => t.mentions(f),
            Self::Plus(a) => a.mentions(f),
            Self::If(t, a, b) => {
                t.mentions(f);
                a.mentions(f);
                b.mentions(f);
            }
            Self::Coalesce(args) | Self::Call(_, args) => {
                for a in args {
                    a.mentions(f);
                }
            }
            Self::Math(_, a, b, _) => {
                a.mentions(f);
                b.mentions(f);
            }
            Self::Term(Atom::Var(v)) => f(Mention::Variable(*v)),
            Self::Term(Atom::Param(_)) => (),
        }
    }
}
impl Test {
    fn reads(&self, set: &mut BTreeSet<usize>) {
        self.nested(&mut |n| set.extend(&n.reads));
    }
    fn nested(&self, f: &mut dyn FnMut(&Node)) {
        self.mentions(&mut |m| {
            if let Mention::Plan(n) = m {
                f(n);
            }
        });
    }
    fn mentions(&self, f: &mut dyn FnMut(Mention<'_>)) {
        match self {
            Self::Not(a) => a.mentions(f),
            Self::And(a, b) | Self::Or(a, b) => {
                a.mentions(f);
                b.mentions(f);
            }
            Self::Exists(n) => f(Mention::Plan(n)),
            Self::Compare(_, a, b, _) => {
                a.mentions(f);
                b.mentions(f);
            }
            Self::In(a, items) => {
                a.mentions(f);
                for x in items {
                    x.mentions(f);
                }
            }
            Self::Ebv(a) => a.mentions(f),
            Self::Bound(v) => f(Mention::Variable(*v)),
        }
    }
    /// The variables the test depends on, unless it evaluates another plan.
    fn variables(&self) -> Option<Scope> {
        let mut set = Some(Scope::new());
        self.mentions(&mut |m| match m {
            Mention::Variable(v) => {
                if let Some(set) = &mut set {
                    set.insert(v);
                }
            }
            Mention::Plan(_) => set = None,
        });
        set
    }
}
impl Node {
    /// Pages of the default graph whose repeated triples can change the
    /// result. The rows of several credentials merge into one set of triples,
    /// so a scan has to skip the copies when `bag` holds: something above
    /// counts, ranks or releases its rows. Where only the existence of a row
    /// matters, a copy of a row changes nothing.
    fn counted(&self, bag: bool, set: &mut BTreeSet<usize>) {
        let mut nested = |n: &Node| n.counted(false, set);
        match &self.op {
            Op::Binary(Binary::Optional(Some(t)), ..) | Op::Filter(t, _) => t.nested(&mut nested),
            Op::Extend(_, e, _) => e.nested(&mut nested),
            Op::Order(keys, _) => keys.iter().for_each(|(e, _)| e.nested(&mut nested)),
            Op::Group(_, aggs, _) => {
                let args = aggs.iter().filter_map(|a| a.arg.as_ref());
                args.for_each(|e| e.nested(&mut nested));
            }
            _ => (),
        }
        match &self.op {
            Op::Values(_) => (),
            // One named graph is one credential, whose rows are distinct.
            Op::Graph(..) => (),
            Op::Scan(page, _) => {
                if bag {
                    set.insert(*page);
                }
            }
            Op::Binary(kind, a, b) => {
                a.counted(bag, set);
                b.counted(bag && !matches!(kind, Binary::Semi | Binary::Minus), set);
            }
            Op::Filter(_, a) | Op::Project(a) | Op::Hide(_, _, a) | Op::Extend(_, _, a) => {
                a.counted(bag, set)
            }
            // The first of equal rows survives. With an order its rank would
            // count the copies.
            Op::Distinct(rank, a) => a.counted(rank.is_some() || a.order().is_some(), set),
            Op::Order(_, a) | Op::Slice(_, _, _, a) | Op::Group(_, _, a) | Op::Construct(_, a) => {
                a.counted(true, set)
            }
            Op::Closure(.., edge) => {
                edge.counted(true, set);
                set.insert(0);
            }
        }
    }
}
impl Program {
    /// See [`Node::counted`]. ASK observes only whether a row exists.
    fn counted(&self) -> BTreeSet<usize> {
        let mut set = BTreeSet::new();
        self.root.counted(!self.ask(), &mut set);
        set
    }
    pub(crate) fn ordered_result(&self) -> bool {
        self.ordered
            || self.public_order.is_some()
            || self.tail.as_ref().is_some_and(public::Tail::ordered)
    }
    pub fn compile(
        source: &str,
        slots: u8,
        max: u32,
        profile: u64,
        report: &mut ResourceReport,
    ) -> Result<Self> {
        Self::compile_parsed(
            ExactQuery::parse_for(source, profile)?,
            slots,
            max,
            profile,
            report,
        )
    }

    pub(crate) fn compile_parsed(
        parsed: ExactQuery<'_>,
        slots: u8,
        max: u32,
        profile: u64,
        report: &mut ResourceReport,
    ) -> Result<Self> {
        let retried = !parsed.inspect;
        Self::alternatives(parsed, slots, max, profile, report, retried, false)
    }

    /// The same two lowerings over compacted pages. This refuses a query in
    /// which no pattern can be compacted.
    pub(crate) fn compile_compact(
        source: &str,
        slots: u8,
        max: u32,
        profile: u64,
        report: &mut ResourceReport,
    ) -> Result<Self> {
        let parsed = ExactQuery::parse_for(source, profile)?;
        if parsed.inspect {
            return Err(NO);
        }
        let program = Self::alternatives(parsed, slots, max, profile, report, true, true)?;
        if !program.compacts() {
            return Err(NO);
        }
        Ok(program)
    }

    // Give every ordinary alternative (including a native suffix or
    // closed fold) priority over any conditional lowering. Never use
    // the verifier's proposed list to choose a different circuit.
    fn alternatives(
        parsed: ExactQuery<'_>,
        slots: u8,
        max: u32,
        profile: u64,
        report: &mut ResourceReport,
        retried: bool,
        compact: bool,
    ) -> Result<Self> {
        let mut retry = report.clone();
        let source = parsed.source;
        let mut lowering = Lowering {
            conditional: false,
            compact,
        };
        let ordinary = Self::compile_once(parsed, slots, max, profile, report, lowering);
        if retried && matches!(ordinary, Err(NO)) {
            let parsed = ExactQuery::parse_for(source, profile)?;
            lowering.conditional = true;
            if let Ok(program) =
                Self::compile_once(parsed, slots, max, profile, &mut retry, lowering)
            {
                *report = retry;
                return Ok(program);
            }
        }
        ordinary
    }

    fn compile_once(
        parsed: ExactQuery<'_>,
        slots: u8,
        max: u32,
        profile: u64,
        report: &mut ResourceReport,
        lowering: Lowering,
    ) -> Result<Self> {
        // One credential sorts by its signed subject words. Over several, the
        // sort key refuses an IRI above 30 bytes.
        let subject_condition = slots > 1;
        if !(1..=4).contains(&slots) || max == 0 {
            return Err(NO);
        }
        let ExactQuery {
            source,
            mut query,
            versions,
            inspect,
            sliced,
        } = parsed;
        let wide = profile != sparq_merkle_suite::columns::SCHEMA;
        let closed = if wide && inspect {
            Some(public::inspect(&query, &versions, report)?)
        } else {
            None
        };
        let public_order = match &mut query {
            Query::Select { pattern, .. } => public::take_order(pattern, profile, inspect),
            _ => None,
        };
        // Keep the closed profile and the established single-column tie
        // rules. A new suffix must pass domain analysis on the actual core.
        // If it cannot, the original algebra still gets its ordinary path.
        let mut tail_failure = None;
        if !inspect && public_order.is_none() {
            if let Some((core, tail)) = public::Tail::split(&query) {
                let mut trial = report.clone();
                match Self::lower(
                    source,
                    core,
                    max,
                    Compiler::new(&mut trial, profile, slots, lowering, subject_condition),
                    None,
                    None,
                    Some(tail),
                ) {
                    Ok((mut program, _)) => {
                        program.requires_selection |= sliced;
                        *report = trial;
                        return Ok(program);
                    }
                    // Prefer the native budget diagnostic only when this
                    // split was eligible and ordinary lowering also fails.
                    Err(e) if trial.public_tail => tail_failure = Some((trial, e)),
                    Err(_) => (),
                }
            }
        }
        // Prefer the registered v11 layout where the original grammar
        // used it, including patterns in dead branches. Only a lowering
        // failure can trigger a fold. A semantic mismatch always refuses.
        // A keyed group must agree with independent evaluation of the
        // original algebra even when the registered layout is a fold.
        if let Some(native) = closed.as_ref().filter(|n| n.ordinary || n.keyed) {
            let mut ordinary = report.clone();
            match Self::lower(
                source,
                query.clone(),
                max,
                Compiler {
                    inspected_closed: true,
                    ..Compiler::new(
                        &mut ordinary,
                        profile,
                        slots,
                        Lowering::default(),
                        subject_condition,
                    )
                },
                public_order,
                None,
                None,
            ) {
                Ok(lowered) => {
                    if let Some(checked) = native.check_ordinary(lowered, ordinary, report)? {
                        return Ok(checked);
                    }
                }
                Err(e) if native.sliced || native.keyed => {
                    *report = ordinary;
                    return Err(e);
                }
                Err(e) => {
                    report.ordinary_failure =
                        Some(ordinary.first_failure.unwrap_or_else(|| format!("{e:?}")))
                }
            }
        }
        let original_rows = match &closed {
            Some(native) if public_order.is_some() => native.before_order(&query)?,
            _ => None,
        };
        let mut lowered = Self::lower(
            source,
            query,
            max,
            Compiler::new(report, profile, slots, lowering, subject_condition),
            closed.as_ref().map_or(public_order, |n| n.order),
            original_rows
                .as_ref()
                .or_else(|| closed.as_ref().map(|n| &n.result)),
            None,
        )
        .map_err(|error| match tail_failure {
            Some((trial, e)) => {
                *report = trial;
                e
            }
            None => error,
        })?;
        lowered.0.requires_selection |= sliced;
        match closed {
            Some(native) => native.check_fold(lowered),
            None => {
                if inspect && lowered.0.ordered_result() {
                    let select = lowered.1.and_then(|a| a.select).ok_or(NO)?;
                    public::check_order(&select.rows)?;
                }
                Ok(lowered.0)
            }
        }
    }

    fn lower(
        source: &str,
        query: Query,
        max: u32,
        mut compiler: Compiler<'_>,
        public_order: Option<bool>,
        native: Option<&sparq_engine::QueryResult>,
        tail: Option<public::Tail>,
    ) -> Result<(Self, Option<Release>)> {
        let profile = compiler.profile;
        let wide = profile != sparq_merkle_suite::columns::SCHEMA;
        let (mut pattern, names, template) = match query.clone() {
            Query::Ask {
                dataset: None,
                pattern,
                ..
            } => (pattern, None, None),
            Query::Construct {
                dataset: None,
                pattern,
                template,
                ..
            } => (pattern, None, Some(template)),
            Query::Select {
                dataset: None,
                pattern,
                ..
            } => {
                let mut inner = &pattern;
                while let G::Slice { inner: a, .. }
                | G::Distinct { inner: a }
                | G::Reduced { inner: a } = inner
                {
                    inner = a;
                }
                let G::Project { variables, .. } = inner else {
                    return Err(NO);
                };
                let names = variables.iter().map(|v| v.as_str().to_owned()).collect();
                (pattern, Some(names), None)
            }
            _ => return Err(NO),
        };
        let base = query.base_iri().map(|iri| iri.as_str().to_owned());
        let folded = native
            .map(|result| public::fold(result, &mut compiler))
            .transpose()?;
        let is_folded = folded.is_some();
        compiler.report.public_projection = is_folded;
        let candidate = if !is_folded && wide && names.is_some() && public_order.is_none() {
            public::take_bound_order(&mut pattern, profile)
        } else {
            None
        };
        let public_order = public_order.or_else(|| candidate.as_ref().map(|(desc, ..)| *desc));
        let existence = if wide && names.is_none() && template.is_none() {
            compiler.existence(&pattern)?
        } else {
            None
        };
        let text =
            if profile == sparq_merkle_suite::columns::TEXT_SCHEMA && !is_folded && names.is_some()
            {
                text::lower(&mut pattern, base.is_some())
            } else {
                None
            };
        let resolver = if profile == sparq_merkle_suite::columns::REFERENCE_SCHEMA
            && !is_folded
            && names.is_some()
            && public_order.is_none()
        {
            base.as_deref()
                .and_then(|iri| text::resolve(&mut pattern, iri))
        } else {
            None
        };
        let product = if !is_folded && names.is_some() && public_order.is_none() {
            product::lower(&mut pattern, profile)
        } else {
            None
        };
        let projection = if wide
            && !is_folded
            && names.is_some()
            && text.is_none()
            && product.is_none()
            && resolver.is_none()
        {
            projection::lower(&mut pattern, profile)
        } else {
            None
        };
        let mut root = match folded.or(existence) {
            Some(leaf) => leaf,
            None => {
                // Only the outer graph cut can use template dependencies.
                compiler.lower_node(
                    &pattern,
                    &Context::default(),
                    template.as_deref(),
                    if names.is_none() && template.is_none() {
                        Demand::Cardinality
                    } else {
                        Demand::Rows
                    },
                )?
            }
        };
        let mut output: Vec<_> = names.iter().flatten().map(|v| compiler.vars[v]).collect();
        if let Some((_, original, from)) = candidate {
            // Check the original expression on the actual child. Discarded
            // arms still undergo syntax, selection and scope validation.
            let Op::Project(input) = &root.op else {
                return Err(NO);
            };
            let ctx = Context {
                outer: input.schema.clone(),
                guaranteed: input.guaranteed(),
                ..Context::default()
            };
            compiler.validate_only(|c| match c.expr(&original, &ctx, 1)? {
                Expr::Term(Atom::Var(v)) if c.vars.get(from.as_str()) == Some(&v) => Ok(()),
                _ => Err(NO),
            })?;
        }
        if let Some(triples) = template {
            let mut ids = BTreeMap::new();
            let mut items = vec![];
            for triple in triples {
                let mut part = |t: &T| -> Result<Template> {
                    if let T::BlankNode(b) = t {
                        let i = ids.len();
                        Ok(Template::Fresh(
                            *ids.entry(b.as_str().to_owned()).or_insert(i),
                        ))
                    } else {
                        Ok(Template::Value(compiler.term(t)?))
                    }
                };
                items.push([
                    part(&triple.subject)?,
                    part(&T::from(triple.predicate))?,
                    part(&triple.object)?,
                ]);
            }
            // A graph slice only observes variables used by its template.
            if matches!(root.op, Op::Slice(..)) {
                compiler.charge(root.bound * root.bound * items.len() * 4)?;
                root.projection.clear();
                for part in items.iter().flatten() {
                    if let Template::Value(Atom::Var(v)) = part {
                        if !root.projection.contains(v) {
                            root.projection.push(*v);
                        }
                    }
                }
            }
            let bound = root.bound * items.len();
            if items.len() > 32 {
                return Err(Error::Capacity);
            }
            output = vec![0, 1, 2];
            root = compiler.build(
                &Context::default(),
                Op::Construct(items, Box::new(root)),
                output.iter().copied().collect(),
                bound,
                Multiplicity::Triples,
            )?;
            root = compiler.distinct(&Context::default(), root)?;
        }
        // A subquery order may determine a following slice. Only the
        // outer SELECT's own ordering is part of the released sequence.
        let mut result = &root;
        while let Op::Slice(_, _, _, child) | Op::Distinct(_, child) = &result.op {
            result = child;
        }
        let ordered = names.is_some()
            && matches!(&result.op, Op::Project(child) if matches!(child.op,Op::Order(..)));
        // A truncating slice already authenticated its ranks. Without
        // truncation, do the same comparison once at the release boundary.
        let release_scan = if ordered {
            let source = match &root.op {
                Op::Slice(0, end, None, child) if *end >= child.bound => Some(child.as_ref()),
                Op::Slice(..) => None,
                _ => Some(&root),
            };
            source
                .and_then(|a| a.scan_order(profile, None))
                .filter(|key| key.refine)
        } else {
            None
        };
        if let Some(key) = release_scan {
            compiler.charge_scan_order(root.bound, key)?;
        }
        // Bound the public prefix only. The root retains every physical
        // row, including the live bits summed at the release boundary.
        let limit = if names.is_some() || !output.is_empty() {
            root.live.min(max as usize)
        } else {
            0
        };
        let public = root.reads.is_empty() && !compiler.named_graphs;
        // Specialized terminal images and closed queries have their own
        // reconstruction rules. Their source domains do not describe an
        // arbitrary intermediate SELECT.
        if tail.is_some()
            && (public
                || text.is_some()
                || projection.is_some()
                || product.is_some()
                || resolver.is_some())
        {
            return Err(NO);
        }
        compiler.report.result_rows = limit;
        if names.is_none() && output.is_empty() {
            compiler.report.result_rows = 1;
        }
        let compactions = root.reads.iter().filter(|p| compacted(**p).is_some());
        let compactions = compactions.count();
        let size = table::page_capacity(0, profile);
        for _ in 0..compactions {
            compiler.compaction(size * compiler.slots)?;
        }
        let whole = if root.reads.contains(&0) { size } else { 0 };
        compiler.report.check(
            "merge comparisons",
            (whole * whole + compactions * FEW * FEW) * compiler.slots * (compiler.slots - 1) / 2,
            100_000,
        )?;
        compiler.report.check("result rows", limit, 256)?;
        compiler
            .report
            .check("parameters", compiler.params.len(), MAX_PARAMS)?;
        if compiler.variable_predicate && compiler.ordered_comparison {
            return Err(NO);
        }
        if text.is_some() || resolver.is_some() {
            use sparq_merkle_suite::columns::text::{PAGE, ROWS};
            if root.reads != BTreeSet::from([PAGE])
                || root.bound != ROWS * compiler.slots
                || output.len() != 1
                || ordered
            {
                return Err(NO);
            }
        }
        if let Some(op) = &text {
            // Unary columns authenticate one field per occurrence. Byte
            // views unpack the entire signed UTF-8 range, including padding.
            let width = if op.view().width() == 1 {
                1
            } else {
                sparq_merkle_suite::columns::WIDE_TEXT_BYTES
            };
            compiler.charge(root.bound * width)?;
            compiler.report.comparisons(root.bound, 8 * width)?;
        }
        if let Some(op) = &resolver {
            compiler.charge(root.bound * (op.choices().len() + limit * op.width()))?;
            compiler.report.comparisons(
                root.bound,
                3 * op.choices().len() + limit * (op.width() + 4),
            )?;
        }
        if let Some(op) = product {
            if root.reads != BTreeSet::from([op.page])
                || root.bound != table::page_capacity(op.page, profile) * compiler.slots
                || output.len() != 1
                || ordered
            {
                return Err(NO);
            }
            // Two range comparisons per run, plus scale and tier classification.
            let bits = 250 * limit + if op.square() { 1920 } else { 0 };
            compiler.charge(root.bound * bits)?;
            compiler.report.comparisons(root.bound, bits)?;
        }
        let mut program = Self {
            conditions: vec![],
            resolver,
            product,
            text,
            profile,
            private: !public,
            public_order,
            tail,
            projection,
            label_capacity: 5,
            blanks: vec![true; output.len()],
            requires_selection: compiler.requires_selection,
            ordered,
            release_scan,
            object_tie: None,
            root,
            params: std::mem::take(&mut compiler.params),
            names,
            source: source.into(),
            limit,
            output,
            slots: compiler.slots,
        };
        compiler.charge(program.release_work())?;
        let (blanks, object_tie) = bounds::check(
            &mut program,
            compiler.report,
            is_folded,
            compiler.conditional && !public,
            compiler.subject_condition,
        )?;
        program.conditions.clone_from(&compiler.report.conditions);
        program.object_tie = object_tie;
        if !is_folded && !public {
            let blank_columns = blanks.iter().filter(|b| **b).count();
            let labels = blank_columns * program.limit;
            // More than one possible blank per triple can form
            // arbitrary incident blank graphs during canonicalization.
            if blank_columns > 1 {
                compiler
                    .report
                    .check("interacting blank labels", labels, 5)?;
            }
            program.label_capacity = if program.text.is_some()
                || program.product.is_some()
                || program.resolver.is_some()
            {
                0
            } else {
                program
                    .output
                    .iter()
                    .zip(&blanks)
                    .filter(|(_, blank)| **blank)
                    .map(|(v, _)| program.root.distinct(*v).min(program.limit))
                    .sum()
            };
            compiler.report.blank_labels = program.label_capacity;
            program.blanks = blanks;
        }
        let public_answer = if public {
            Some(
                program
                    .evaluate_public()
                    .map_err(|e| match e {
                        Error::TooManyRows | Error::OutsideConditions(_) | Error::Capacity => {
                            Error::Capacity
                        }
                        _ => NO,
                    })?
                    .1,
            )
        } else {
            None
        };
        compiler.report.answer(&program, public_answer.as_ref())?;
        Ok((program, public_answer))
    }
}

const VERTICES: usize = 16;
const ANCHORED_EDGES: usize = 32;

fn nullable(path: &Path) -> bool {
    match path {
        Path::NamedNode(_) | Path::NegatedPropertySet(_) => false,
        Path::ZeroOrMore(_) | Path::ZeroOrOne(_) => true,
        Path::OneOrMore(p) | Path::Reverse(p) => nullable(p),
        Path::Sequence(l, r) => nullable(l) && nullable(r),
        Path::Alternative(l, r) => nullable(l) || nullable(r),
    }
}

impl Compiler<'_> {
    // Each field equality in Row::same allocates two witness variables.
    fn pair_cost(&mut self, rows: usize, width: usize) -> Result<()> {
        self.report
            .comparisons(rows * rows.saturating_sub(1) / 2, 2 * width)
    }
    fn charge_scan_order(&mut self, n: usize, key: ScanOrder) -> Result<()> {
        self.report
            .comparisons(n * n.saturating_sub(1) / 2, key.width(self.slots) * 250)?;
        self.charge(n * n * (1 + key.width(self.slots)))
    }
    fn distinct(&mut self, c: &Context, a: Node) -> Result<Node> {
        let (schema, bound) = (a.schema.clone(), a.bound);
        self.pair_cost(bound, schema.len())?;
        self.charge(bound * bound * schema.len().max(1) / 2)?;
        // Once an object is projected away, deduplication cannot recover
        // the winning occurrence from a physical scan index. Rank first.
        let rank = a
            .order()
            .and_then(|_| a.scan_order(self.profile, None))
            .filter(|key| key.refine);
        if let Some(key) = rank {
            self.charge_scan_order(bound, key)?;
        }
        self.build(
            c,
            Op::Distinct(rank, Box::new(a)),
            schema,
            bound,
            Multiplicity::Support,
        )
    }
    fn fresh(&mut self) -> Var {
        let witness = self.index(format!("#{}", self.vars.len()));
        self.hidden.insert(witness);
        witness
    }
    fn path(&mut self, c: &Context, s: Atom, p: &Path, o: Atom) -> Result<Node> {
        use Multiplicity::*;
        let schema = [s.variable(), o.variable()].into_iter().flatten().collect();
        match p {
            Path::Reverse(inner) => self.path(c, o, inner, s),
            Path::Alternative(a, b) => {
                let l = self.path(c, s.clone(), a, o.clone())?;
                let r = self.path(c, s, b, o)?;
                self.binary(c, l, r, Binary::Union)
            }
            Path::Sequence(a, b) => {
                let mid = self.fresh();
                let l = self.path(c, s, a, Atom::Var(mid))?;
                let r = self.path(c, Atom::Var(mid), b, o)?;
                let node = self.binary(c, l, r, Binary::Join)?;
                let bound = node.bound;
                self.build(
                    c,
                    Op::Hide(mid, vec![], Box::new(node)),
                    schema,
                    bound,
                    Occurrences,
                )
            }
            Path::NamedNode(_) | Path::NegatedPropertySet(_) => {
                let (page, pred, exclude) = if let Path::NamedNode(i) = p {
                    (
                        PAGES
                            .iter()
                            .position(|(name, _)| *name == i.as_str())
                            .unwrap_or(0),
                        self.param(i.clone().into())?,
                        vec![],
                    )
                } else if let Path::NegatedPropertySet(ex) = p {
                    (
                        0,
                        Atom::Var(self.fresh()),
                        ex.iter()
                            .map(|i| self.param(i.clone().into()))
                            .collect::<Result<_>>()?,
                    )
                } else {
                    unreachable!()
                };
                let page = self.access(page, c, &s, &pred);
                let bound = self.scan_bound(c, page);
                let hide = pred.variable();
                let atoms = [s, pred, o];
                let scan = self.build(
                    c,
                    Op::Scan(page, atoms.clone()),
                    atoms.iter().filter_map(Atom::variable).collect(),
                    bound,
                    Occurrences,
                )?;
                if let Some(v) = hide {
                    self.charge(bound * exclude.len())?;
                    let hidden = self.build(
                        c,
                        Op::Hide(v, exclude, Box::new(scan)),
                        schema,
                        bound,
                        Occurrences,
                    )?;
                    self.distinct(c, hidden)
                } else {
                    Ok(scan)
                }
            }
            Path::OneOrMore(a) | Path::ZeroOrMore(a) | Path::ZeroOrOne(a) => {
                // Nullable edges use the active graph's identity domain.
                // A correlated endpoint would also require agreement on
                // whether a substituted, absent endpoint enters that domain.
                if nullable(p)
                    && [s.variable(), o.variable()]
                        .into_iter()
                        .flatten()
                        .any(|v| c.outer.contains(&v))
                {
                    return Err(NO);
                }
                // Repeating an optional or reflexive edge at least once
                // yields its reflexive transitive closure. Normalize before
                // constructing the graph domain (incl. absent fixed ends).
                if matches!(p, Path::OneOrMore(_)) && nullable(a) {
                    return match &**a {
                        Path::ZeroOrOne(inner) | Path::ZeroOrMore(inner) => {
                            self.path(c, s, &Path::ZeroOrMore(inner.clone()), o)
                        }
                        _ => Err(NO),
                    };
                }
                let (x, y) = (self.fresh(), self.fresh());
                let edge = self.path(
                    &Context {
                        outer: Scope::new(),
                        ..c.clone()
                    },
                    Atom::Var(x),
                    a,
                    Atom::Var(y),
                )?;
                let fixed = s.variable().is_none() || o.variable().is_none();
                let max_edges = if fixed { ANCHORED_EDGES } else { VERTICES / 2 };
                self.report.path_edges = max_edges;
                self.report.check("closure edges", edge.bound, max_edges)?;
                let zero = !matches!(p, Path::OneOrMore(_));
                let star = !matches!(p, Path::ZeroOrOne(_));
                let cap =
                    page_capacity(0, self.profile) * if c.graph.is_some() { 1 } else { self.slots };
                let scan_nodes = zero && s.variable().is_some() && o.variable().is_some();
                let bound = if fixed {
                    self.charge(edge.bound.pow(2) * (if star { edge.bound + 2 } else { 2 }))?;
                    edge.bound + usize::from(zero)
                } else {
                    self.charge(
                        edge.bound * VERTICES * 20
                            + VERTICES.pow(3)
                            + if scan_nodes { 2 * cap * cap } else { 0 },
                    )?;
                    // Only the diagonal can bind a repeated variable.
                    // For a nullable path the graph identity scan below
                    // already accounts for every diagonal entry.
                    let pairs = if s == o {
                        if zero {
                            0
                        } else {
                            VERTICES
                        }
                    } else {
                        VERTICES * VERTICES
                    };
                    pairs + usize::from(zero) + if scan_nodes { 2 * cap } else { 0 }
                };
                self.build(
                    c,
                    Op::Closure(s, o, x, y, zero, star, Box::new(edge)),
                    schema,
                    bound,
                    Reachable,
                )
            }
        }
    }
}
