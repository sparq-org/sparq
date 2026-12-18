//! A private cut needs evidence that its ORDER BY can distinguish rows.
//! Only public data participates. Use the same lowered expressions and
//! final comparison keys as execution, after the domain checks have run.
//! A cell keeps binding, term identity, type and value together. In
//! particular a numeric zero loses its type only at a numeric consumer.
use super::*;
use crate::plan::Expr;
use oxrdf::{Literal, Term};

// Restrict evaluation during admission to row expressions. A correlated
// lookup can read the same bounded scan. Never run a nested plan here.
fn local(expr: &Expr, page: Option<usize>) -> bool {
    fn test(t: &Test, page: Option<usize>) -> bool {
        match t {
            Test::Exists(n) => matches!(&n.op, Op::Scan(p, _) if Some(*p) == page),
            Test::Not(a) => test(a, page),
            Test::And(a, b) | Test::Or(a, b) => test(a, page) && test(b, page),
            Test::Compare(_, a, b) => local(a, page) && local(b, page),
            Test::Ebv(a) => local(a, page),
            Test::Bound(_) => true,
            Test::In(a, xs) => local(a, page) && xs.iter().all(|x| local(x, page)),
        }
    }
    match expr {
        Expr::Term(_) => true,
        Expr::Plus(e) => local(e, page),
        Expr::Math(_, a, b, _) => local(a, page) && local(b, page),
        Expr::Truth(t) => test(t, page),
        Expr::If(t, a, b) => test(t, page) && local(a, page) && local(b, page),
        Expr::Coalesce(xs) | Expr::Call(_, xs) => xs.iter().all(|x| local(x, page)),
    }
}

fn cell(term: &Term) -> Option<Cell> {
    let [id, kind, value] = promotion::encode(term).ok()?.map(Wire::Constant);
    Some(Cell { id, kind, value })
}

impl Node {
    pub(in crate::plan) fn row_order(&self, params: &[Term], profile: u64) -> bool {
        let mut a = self;
        if let Op::Distinct(_, inner) = &a.op {
            a = inner;
        }
        if let Op::Project(inner) = &a.op {
            a = inner;
        }
        let Op::Order(keys, input) = &a.op else {
            return false;
        };
        // A filter masks occurrences. The property concerns the operand
        // before selection, not whether two different keys must survive.
        let mut chain = vec![];
        let mut source = input.as_ref();
        loop {
            match &source.op {
                Op::Extend(_, _, inner) | Op::Project(inner) => {
                    chain.push(source);
                    source = inner;
                }
                Op::Filter(_, inner)
                | Op::Distinct(_, inner)
                | Op::Order(_, inner)
                | Op::Slice(_, _, _, inner) => source = inner,
                _ => break,
            }
        }
        let Some(params) = params.iter().map(cell).collect::<Option<_>>() else {
            return false;
        };
        let mut db = Database {
            params,
            ..Default::default()
        };
        let varies = |db: &Database, page: Option<usize>| -> Result<bool> {
            let mut rows = db.eval(source, &Row::unit(), None)?;
            rows.retain(|r| r.live == Bit::TRUE);
            for node in chain.iter().rev() {
                match &node.op {
                    Op::Project(_) => {
                        for row in &mut rows {
                            row.cells.retain(|v, _| node.schema.contains(v));
                        }
                    }
                    Op::Extend(v, expr, _) if local(expr, page) => {
                        for row in &mut rows {
                            let x = db.expr(expr, row, None)?;
                            row.cells.insert(*v, x);
                        }
                    }
                    _ => return Ok(false),
                }
            }
            for (e, _) in keys {
                if !local(e, page) {
                    continue;
                }
                let mut first = None;
                for row in &rows {
                    let x = db.expr(e, row, None)?;
                    let key = order::key(&x, &row.live)?.value()?;
                    if *first.get_or_insert(key) != key {
                        return Ok(true);
                    }
                }
            }
            Ok(false)
        };
        // Keep actual joint VALUES rows, including UNDEF. Taking the
        // Cartesian product of their columns would invent dependencies.
        match &source.op {
            Op::Values(_) => varies(&db, None).unwrap_or(false),
            Op::Scan(page, [s, Atom::Param(p), o]) if *page != 0 && *page < PAGES.len() => {
                // A constructive certificate suffices. Two legal scan rows
                // with different computed ranks prove nonconstancy. Failure
                // to find such a pair never authorizes a cut. No wallet,
                // witness hint, or value-dependent circuit layout is used.
                let predicate = PAGES[*page].0;
                let objects = if let Atom::Param(i) = o {
                    vec![db.params[*i].clone(); 2]
                } else if account_iri(predicate, profile) {
                    vec![iri("urn:a"), iri("urn:b")]
                } else if predicate == NAME {
                    ["", "a"]
                        .map(|s| cell(&Literal::new_simple_literal(s).into()).unwrap())
                        .to_vec()
                } else {
                    let mut terms = vec![
                        Literal::from(0),
                        Literal::from(1),
                        Literal::from(-1),
                        Literal::new_typed_literal("1.0", oxrdf::vocab::xsd::DECIMAL),
                    ];
                    if !quantity(predicate, profile) {
                        terms.push(Literal::new_simple_literal(""));
                    }
                    terms.into_iter().filter_map(|t| cell(&t.into())).collect()
                };
                let make = |i: usize| {
                    let subject = match s {
                        Atom::Param(index) => db.params[*index].clone(),
                        Atom::Var(_) => iri(if i == 0 { "urn:a" } else { "urn:b" }),
                    };
                    let object = objects[i].clone();
                    let pred = db.params[*p].clone();
                    let words = [
                        subject.id.clone(),
                        subject.kind.clone(),
                        pred.id.clone(),
                        object.id.clone(),
                        object.kind.clone(),
                        object.value.clone(),
                    ];
                    schema::row(profile, *page, &words, &Bit::TRUE).ok()?;
                    Some([subject, pred, object])
                };
                let alternatives = (0..objects.len()).filter_map(make).collect::<Vec<_>>();
                for other in 1..alternatives.len() {
                    db.pages.insert(
                        *page,
                        [0, other]
                            .map(|i| Triple {
                                live: Bit::TRUE,
                                unique: Bit::TRUE,
                                cells: alternatives[i].clone(),
                                slot: 0,
                            })
                            .into(),
                    );
                    if varies(&db, Some(*page)).unwrap_or(false) {
                        return true;
                    }
                }
                false
            }
            _ => false,
        }
    }
}
