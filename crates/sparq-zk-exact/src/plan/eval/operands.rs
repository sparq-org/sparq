//! A private cut needs evidence that its ORDER BY can distinguish rows.
//! Keep complete cells through expression evaluation. Only the final sort
//! key collapses numeric peers. The examples contain no wallet data.
use super::*;
use crate::plan::{Expr, Scope};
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
                self.vars.extend(&n.correlation);
                if let Op::Scan(_, atoms) = &n.op {
                    for a in atoms {
                        if matches!(a, Atom::Param(_)) {
                            self.atom(a);
                        }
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

// Trace each key from consumer to source. A projection can hide an earlier
// binding of the same name. Row masks can still select only tied rows.
struct Key<'a> {
    expr: &'a Expr,
    steps: Vec<&'a Node>,
    source: &'a Node,
    inputs: Inputs,
}

impl<'a> Key<'a> {
    fn new(expr: &'a Expr, mut source: &'a Node) -> Self {
        let mut inputs = Inputs::default();
        inputs.expr(expr);
        let mut steps = vec![];
        loop {
            match &source.op {
                Op::Extend(v, e, inner) => {
                    if inputs.vars.remove(v) {
                        inputs.expr(e);
                        steps.push(source);
                    }
                    source = inner;
                }
                Op::Project(inner) => {
                    inputs.vars.retain(|v| source.schema.contains(v));
                    steps.push(source);
                    source = inner;
                }
                Op::Filter(_, inner)
                | Op::Distinct(_, inner)
                | Op::Order(_, inner)
                | Op::Slice(_, _, _, inner) => source = inner,
                _ => break,
            }
        }
        Self {
            expr,
            steps,
            source,
            inputs,
        }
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
        let mut cells = vec![Cell::empty(); params.len()];
        for &i in self.inputs.params.union(&source.params) {
            cells[i] = cell(params.get(i)?)?;
        }
        Some(Database {
            params: cells,
            ..Default::default()
        })
    }

    fn varies(&self, db: &mut Database) -> Result<bool> {
        let mut first = None;
        for mut row in db.eval(self.source, &Row::unit(), None)? {
            if row.live != Bit::TRUE {
                continue;
            }
            db.unknown = Some(Scope::new());
            for node in self.steps.iter().rev() {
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
                            row.cells.insert(*v, x);
                        }
                        Err(_) => {
                            db.unknown.as_mut().unwrap().insert(*v);
                        }
                    },
                    _ => return Ok(false),
                }
            }
            let Ok(x) = db.expr(self.expr, &row, None) else {
                continue;
            };
            let key = order::key(&x, &row.live)?.value()?;
            if *first.get_or_insert(key) != key {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn prove(&self, db: &mut Database, params: &[Term], profile: u64) -> bool {
        match &self.source.op {
            // Preserve the actual joint rows and UNDEF cells.
            Op::Values(_) => self.varies(db).unwrap_or(false),
            Op::Scan(page, [s, Atom::Param(p), o]) if *page != 0 && *page < PAGES.len() => {
                let predicate = PAGES[*page].0;
                let terms = self
                    .inputs
                    .params
                    .iter()
                    .map(|&i| (&params[i], &db.params[i]));
                // Bound public work even when a key contains a long IN list.
                // An incomplete search cannot authorize a private cut.
                let iris = || {
                    let mut examples = vec![iri("urn:a"), iri("urn:b")];
                    examples.extend(
                        terms
                            .clone()
                            .filter(|(t, _)| matches!(t, Term::NamedNode(i) if i.as_str().len() <= WIDE_IRI_BYTES))
                            .take(4)
                            .map(|(_, x)| x.clone()),
                    );
                    examples
                };
                let subjects = match s {
                    Atom::Param(i) => vec![db.params[*i].clone()],
                    Atom::Var(_) => {
                        let mut subjects = iris();
                        if !ground(predicate) && !ordered_subject(*page, profile) {
                            let blank = BlankNode::new("example").unwrap();
                            subjects.push(cell(&blank.into()).unwrap());
                        }
                        subjects
                    }
                };
                let mut objects = if let Atom::Param(i) = o {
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
                    objects.extend(
                        terms
                            .clone()
                            .filter(
                                |(t, _)| matches!(t, Term::Literal(l) if quantity_key(l).is_some()),
                            )
                            .take(4)
                            .map(|(_, x)| x.clone()),
                    );
                    objects
                };
                if matches!(o, Atom::Var(_))
                    && !account_iri(predicate, profile)
                    && !quantity(predicate, profile)
                {
                    // Keep the quantity examples independent of this budget.
                    // The row check below also enforces the compact text and
                    // IRI widths and the object family of the predicate.
                    objects.extend(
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
                            .take(4)
                            .map(|(_, x)| x.clone()),
                    );
                }
                let pred = db.params[*p].clone();
                let mut first: Option<[Cell; 3]> = None;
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
                        let Some(anchor) = &first else {
                            first = Some(cells);
                            continue;
                        };
                        let rows = [anchor.clone(), cells].map(|cells| Triple {
                            live: Bit::TRUE,
                            unique: Bit::TRUE,
                            cells,
                            slot: 0,
                        });
                        db.pages.insert(*page, rows.into());
                        if self.varies(db).unwrap_or(false) {
                            return true;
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
        for (expr, _) in keys {
            let key = Key::new(expr, input);
            if key
                .database(params)
                .is_some_and(|mut db| key.prove(&mut db, params, profile))
            {
                return Ok(());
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
