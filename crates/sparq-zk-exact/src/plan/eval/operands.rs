//! A private cut needs evidence that its ORDER BY can distinguish rows.
//! Keep complete cells through expression evaluation. Only the final sort
//! key collapses numeric peers. The examples contain no wallet data.
use super::*;
use crate::plan::{Comparison, Expr, Scope};
use oxrdf::{BlankNode, Literal, Term};
use sparq_merkle_suite::columns::{WIDE_IRI_BYTES, WIDE_TEXT_BYTES};
use std::collections::BTreeSet;

#[derive(Default)]
struct Inputs {
    vars: Scope,
    params: BTreeSet<usize>,
}

impl Inputs {
    fn atom(&mut self, a: &Atom) {
        match a {
            Atom::Var(v) => {
                self.vars.insert(*v);
            }
            Atom::Param(i) => {
                self.params.insert(*i);
            }
        }
    }

    fn test(&mut self, t: &Test) {
        match t {
            Test::Exists(n) => {
                // Only a scan on the example page can be evaluated here.
                if let Op::Scan(_, atoms) = &n.op {
                    for a in atoms {
                        self.atom(a);
                    }
                }
            }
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
            Test::Bound(v) => {
                self.vars.insert(*v);
            }
            Test::In(a, xs) => {
                self.expr(a);
                for x in xs {
                    self.expr(x);
                }
            }
        }
    }

    fn expr(&mut self, e: &Expr) {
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
}

fn cell(term: &Term) -> Option<Cell> {
    let [id, kind, value] = promotion::encode(term).ok()?.map(Wire::Constant);
    Some(Cell { id, kind, value })
}

// Include at most four additional term identities per family. Deduplicate
// the built-ins and the parameter slots before charging the limit. The
// comparison value would collapse distinct lexical peers.
fn add_examples<'a>(cells: &mut Vec<Cell>, candidates: impl Iterator<Item = &'a Cell>) {
    let limit = cells.len() + 4;
    for candidate in candidates {
        if cells.iter().any(|x| x.id.value() == candidate.id.value()) {
            continue;
        }
        cells.push(candidate.clone());
        if cells.len() == limit {
            break;
        }
    }
}

mod identity;
mod pins;

// No comparison may cross example databases. A same-page EXISTS can
// observe the other member, so retry the whole pair with a known row.
enum Variation {
    Different,
    KeepFirst,
    KeepSecond,
    Neither,
}

// The limit covers all attempted keys together, including VALUES.
const EXAMPLE_ROWS: usize = 512;
const DISTINCT_KEYS: usize = 32;

#[derive(Default)]
struct Trials {
    rows: usize,
}

impl Trials {
    fn charge(&mut self, rows: usize) -> bool {
        self.rows = self.rows.saturating_add(rows);
        self.rows <= EXAMPLE_ROWS
    }
}

// Trace each key from consumer to source. A projection can hide an earlier
// binding of the same name. Row masks can still select only tied rows.
struct Key<'a> {
    expr: &'a Expr,
    steps: Vec<(&'a Node, Option<&'a pins::Pin>)>,
    source: &'a Node,
    inputs: Inputs,
    pins: &'a BTreeMap<Var, pins::Pin>,
}

impl<'a> Key<'a> {
    fn new(expr: &'a Expr, trace: &'a pins::Trace<'a>) -> Option<Self> {
        let mut inputs = Inputs::default();
        inputs.expr(expr);
        let mut steps = vec![];
        let values = matches!(trace.source.op, Op::Values(_));
        for (node, restriction) in &trace.steps {
            match &node.op {
                Op::Extend(v, e, _) => {
                    // We cannot invert a pinned computation to build its input.
                    if !values && restriction.is_some() && inputs.vars.contains(v) {
                        return None;
                    }
                    // A computed filter restricts a whole VALUES row even
                    // when the key reads only another column.
                    let check = restriction.as_ref().filter(|_| values);
                    if inputs.vars.remove(v) || check.is_some() {
                        inputs.expr(e);
                        steps.push((*node, check));
                    }
                }
                Op::Project(_) => {
                    inputs.vars.retain(|v| node.schema.contains(v));
                    steps.push((*node, None));
                }
                Op::Filter(..) => {}
                _ => return None,
            }
        }
        Some(Self {
            expr,
            steps,
            source: trace.source,
            inputs,
            pins: &trace.pins,
        })
    }

    // Only the source and the selected key's expression tree are evaluated.
    // Keep source parameters separate from the examples drawn from the key.
    fn database(&self, params: &[Term]) -> Option<Database> {
        let mut source = Inputs::default();
        match &self.source.op {
            Op::Values(rows) => {
                for (_, atom) in rows.iter().flatten() {
                    source.atom(atom);
                }
            }
            Op::Scan(_, atoms) => {
                for atom in atoms {
                    source.atom(atom);
                }
            }
            _ => return None,
        }
        for pin in self
            .pins
            .values()
            .chain(self.steps.iter().filter_map(|(_, pin)| *pin))
        {
            source.params.extend(pin.indices());
        }
        let mut cells = vec![Cell::empty(); params.len()];
        for &i in self.inputs.params.union(&source.params) {
            cells[i] = cell(params.get(i)?)?;
        }
        Some(Database {
            params: cells,
            ..Default::default()
        })
    }

    fn varies(&self, db: &mut Database) -> Result<Variation> {
        let mut first = None;
        'rows: for (i, mut row) in db
            .eval(self.source, &Row::unit(), None)?
            .into_iter()
            .enumerate()
        {
            if row.live != Bit::TRUE {
                continue;
            }
            // Even an unreferenced column constrains a joint VALUES row
            // or the page seen by a correlated lookup.
            for (&v, pin) in self.pins {
                if !pin.accepts(&row.get(v), db)? {
                    continue 'rows;
                }
            }
            db.unknown = Some(Scope::new());
            for &(node, check) in self.steps.iter().rev() {
                match &node.op {
                    Op::Project(_) => {
                        row.cells.retain(|v, _| node.schema.contains(v));
                        db.unknown
                            .as_mut()
                            .unwrap()
                            .retain(|v| node.schema.contains(v));
                    }
                    Op::Extend(v, e, _) => match db.expr(e, &row, None) {
                        Ok(x) => {
                            if let Some(pin) = check {
                                if !pin.accepts(&x, db)? {
                                    continue 'rows;
                                }
                            }
                            row.cells.insert(*v, x);
                        }
                        Err(_) if check.is_some() => continue 'rows,
                        Err(_) => {
                            db.unknown.as_mut().unwrap().insert(*v);
                        }
                    },
                    _ => return Ok(Variation::KeepFirst),
                }
            }
            let Ok(x) = db.expr(self.expr, &row, None) else {
                continue;
            };
            let key = order::key(&x, &row.live)?.value()?;
            if first.get_or_insert((i, key)).1 != key {
                return Ok(Variation::Different);
            }
        }
        Ok(match first {
            None => Variation::Neither,
            Some((1, _)) => Variation::KeepSecond,
            Some(_) => Variation::KeepFirst,
        })
    }

    fn prove(&self, db: &mut Database, params: &[Term], profile: u64, trials: &mut Trials) -> bool {
        match &self.source.op {
            // Preserve the actual joint rows and UNDEF cells.
            Op::Values(rows) => {
                trials.charge(rows.len()) && matches!(self.varies(db), Ok(Variation::Different))
            }
            Op::Scan(page, [s, Atom::Param(p), o]) if *page != 0 && *page < PAGES.len() => {
                let predicate = PAGES[*page].0;
                let terms = self
                    .inputs
                    .params
                    .iter()
                    .map(|&i| (&params[i], &db.params[i]));
                let fixed = |a: &Atom| match a {
                    Atom::Param(i) => Some(*i),
                    Atom::Var(v) => self.pins.get(v).and_then(pins::Pin::fixed),
                };
                // Bound public work even when a key contains a long IN list.
                // An incomplete search cannot authorize a private cut.
                let iris = || {
                    let mut examples = vec![iri("urn:a"), iri("urn:b")];
                    add_examples(&mut examples,
                        terms
                            .clone()
                            .filter(|(t, _)| matches!(t, Term::NamedNode(i) if i.as_str().len() <= WIDE_IRI_BYTES))
                            .map(|(_, x)| x),
                    );
                    examples
                };
                let subjects = match fixed(s) {
                    Some(i) => vec![db.params[i].clone()],
                    None => {
                        let mut subjects = iris();
                        if !ground(predicate) && !ordered_subject(*page, profile) {
                            let blank = BlankNode::new("example").unwrap();
                            subjects.push(cell(&blank.into()).unwrap());
                        }
                        subjects
                    }
                };
                let mut objects = if let Some(pin) = o.variable().and_then(|v| self.pins.get(&v)) {
                    pin.examples(params, db, &self.inputs)
                } else if let Atom::Param(i) = o {
                    vec![db.params[*i].clone()]
                } else if account_iri(predicate, profile) {
                    iris()
                } else if predicate == NAME {
                    ["", "a"]
                        .map(|s| cell(&Literal::new_simple_literal(s).into()).unwrap())
                        .to_vec()
                } else {
                    let decimal = |s| Literal::new_typed_literal(s, oxrdf::vocab::xsd::DECIMAL);
                    let mut examples = vec![
                        Literal::from(0),
                        Literal::from(1),
                        Literal::from(-1),
                        decimal("1.0"),
                        decimal("1.5"),
                    ];
                    if !quantity(predicate, profile) {
                        examples.push(Literal::new_simple_literal(""));
                    }
                    let mut objects = examples
                        .into_iter()
                        .filter_map(|l| cell(&l.into()))
                        .collect::<Vec<_>>();
                    add_examples(
                        &mut objects,
                        terms
                            .clone()
                            .filter(
                                |(t, _)| matches!(t, Term::Literal(l) if quantity_key(l).is_some()),
                            )
                            .map(|(_, x)| x),
                    );
                    objects
                };
                if fixed(o).is_none()
                    && !account_iri(predicate, profile)
                    && !quantity(predicate, profile)
                {
                    // Keep the quantity examples independent of this budget.
                    // The row check below also enforces the compact text and
                    // IRI widths and the object family of the predicate.
                    add_examples(
                        &mut objects,
                        terms
                            .filter(|(t, _)| match t {
                                Term::NamedNode(i) => {
                                    predicate != NAME && i.as_str().len() <= WIDE_IRI_BYTES
                                }
                                Term::Literal(l) => {
                                    l.datatype() == oxrdf::vocab::xsd::STRING
                                        && l.value().len() <= WIDE_TEXT_BYTES
                                }
                                _ => false,
                            })
                            .map(|(_, x)| x),
                    );
                }
                let pred = db.params[*p].clone();
                let mut anchors: Vec<[Cell; 3]> = Vec::with_capacity(2);
                // Subjects and objects of a scan vary independently. Validate
                // each row and run the real scan, including repeated variables.
                for subject in &subjects {
                    for object in &objects {
                        let words = [
                            subject.id.clone(),
                            subject.kind.clone(),
                            pred.id.clone(),
                            object.id.clone(),
                            object.kind.clone(),
                            object.value.clone(),
                        ];
                        if schema::row(profile, *page, &words, &Bit::TRUE).is_err() {
                            continue;
                        }
                        let cells = [subject.clone(), pred.clone(), object.clone()];
                        // If neither key is known, retry *both* rows with
                        // the next legal candidate. Never reuse an evaluated
                        // key across pages, even when a row is unchanged.
                        let mut keep = None;
                        for anchor in &anchors {
                            if !trials.charge(2) {
                                return false;
                            }
                            let rows = [anchor.clone(), cells.clone()].map(|cells| Triple {
                                live: Bit::TRUE,
                                unique: Bit::TRUE,
                                cells,
                                slot: 0,
                            });
                            db.pages.insert(*page, rows.into());
                            match self.varies(db) {
                                Ok(Variation::Different) => return true,
                                Ok(Variation::KeepFirst) => keep = Some(anchor.clone()),
                                Ok(Variation::KeepSecond) => keep = Some(cells.clone()),
                                _ => {}
                            }
                        }
                        if let Some(row) = keep {
                            anchors.clear();
                            anchors.push(row);
                        } else {
                            if anchors.len() == 2 {
                                anchors.remove(0);
                            }
                            anchors.push(cells);
                        }
                    }
                }
                false
            }
            _ => false,
        }
    }
}

impl Node {
    pub(in crate::plan) fn row_order(
        &self,
        params: &[Term],
        profile: u64,
    ) -> std::result::Result<(), &'static str> {
        self.check_order(params, profile, &mut Trials::default())
    }

    fn check_order(
        &self,
        params: &[Term],
        profile: u64,
        trials: &mut Trials,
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
        let reason = "private slice ORDER BY key variation not established";
        // This order is for public examples only. The execution comparator
        // still evaluates every original key, direction and tie in order.
        let trace = pins::Trace::new(input, params).ok_or(reason)?;
        let mut seen = Vec::new();
        let mut checks = Vec::new();
        for (expr, _) in keys {
            let identity = identity::of(expr, &trace.ids);
            if seen.contains(&identity) {
                continue;
            }
            if seen.len() == DISTINCT_KEYS {
                return Err("private slice ORDER BY distinct key budget exceeded");
            }
            seen.push(identity);
            if let Some(key) = Key::new(expr, &trace) {
                checks.push(key);
            }
        }
        checks.sort_by_key(|key| {
            !matches!(key.expr, Expr::Term(Atom::Var(_)))
                || key
                    .steps
                    .iter()
                    .any(|(n, _)| matches!(n.op, Op::Extend(..)))
        });
        for key in checks {
            if key
                .database(params)
                .is_some_and(|mut db| key.prove(&mut db, params, profile, trials))
            {
                return Ok(());
            }
            if trials.rows > EXAMPLE_ROWS {
                return Err("private slice ORDER BY example budget exceeded");
            }
        }
        Err(reason)
    }
}

#[test]
fn order_checks_only_referenced_parameters() {
    use crate::plan::ResourceReport;
    let schema = sparq_merkle_suite::columns::NUMERIC_SCHEMA;
    let mut plan = Program::compile(
        "SELECT ?x { ?s <urn:payments:p> ?x } ORDER BY (?x + 1) LIMIT 1",
        1,
        64,
        schema,
        &mut ResourceReport::default(),
    )
    .unwrap();
    let Op::Slice(_, _, _, input) = &plan.root.op else {
        panic!("expected a page");
    };
    // Inject an unencodable term after compilation to isolate this helper.
    let iri = NamedNode::new("urn:t").unwrap();
    let invalid = Term::Triple(Box::new(oxrdf::Triple::new(iri.clone(), iri.clone(), iri)));
    assert!(cell(&invalid).is_none());
    assert_eq!(plan.params.len(), 2);
    plan.params.push(invalid.clone());
    assert!(input.row_order(&plan.params, schema).is_ok());
    for i in 0..2 {
        let mut params = plan.params.clone();
        params[i] = invalid.clone();
        assert!(input.row_order(&params, schema).is_err());
    }
}

#[test]
fn repeated_aliases_share_example_work() {
    use crate::plan::ResourceReport;
    let schema = sparq_merkle_suite::columns::NUMERIC_SCHEMA;
    let measure = |n, suffix: &str| {
        let q = format!(
            "PREFIX : <urn:payments:> SELECT ?x {{ ?s :p ?x
            BIND(IF(?s IN (<urn:a>,<urn:b>,<urn:c>,<urn:d>),ROUND(?x)*0,?x-?x) AS ?k)
            }} ORDER BY {}{suffix} LIMIT 1",
            "?k ".repeat(n)
        );
        let p = Program::compile(&q, 4, 64, schema, &mut ResourceReport::default()).unwrap();
        let Op::Slice(_, _, _, a) = &p.root.op else {
            panic!("expected a page")
        };
        let mut trials = Trials::default();
        a.check_order(&p.params, schema, &mut trials).unwrap();
        trials.rows
    };
    // A direct key is cheap, an arithmetic key requires trying the alias.
    // Neither path can charge the repeated alias more than once.
    let cost = measure(1, "(?x + 1)");
    assert!(cost > 2);
    for n in [1, 8, 20] {
        assert_eq!(measure(n, "?x"), 2);
        assert_eq!(measure(n, "(?x + 1)"), cost);
    }
    let mut trials = Trials::default();
    assert!(trials.charge(512));
    assert!(!trials.charge(1));
}
