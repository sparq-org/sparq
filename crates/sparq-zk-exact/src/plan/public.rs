//! Fold only closed, deterministic SELECT projections. The verifier and
//! holder independently derive the same VALUES leaf from the stored query.
//! Never execute a query that could read a graph, function registry, service,
//! clock or random source, even behind a lazy expression.
use super::*;

mod budget;
mod classify;
pub use classify::ClosedSelectPreview;
mod pattern;
use budget::Budget;

#[cfg(test)]
thread_local! {
    pub(crate) static PREPARATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn pure(e: &E) -> bool {
    pure_node(e, pure)
}

fn pure_node(e: &E, child: impl Fn(&E) -> bool) -> bool {
    use E::*;
    match e {
        NamedNode(_) | Literal(_) | Variable(_) | Bound(_) => true,
        Or(a, b)
        | And(a, b)
        | Equal(a, b)
        | SameTerm(a, b)
        | Greater(a, b)
        | GreaterOrEqual(a, b)
        | Less(a, b)
        | LessOrEqual(a, b)
        | Add(a, b)
        | Subtract(a, b)
        | Multiply(a, b)
        | Divide(a, b) => child(a) && child(b),
        UnaryPlus(x) | UnaryMinus(x) | Not(x) => child(x),
        In(x, xs) => child(x) && xs.iter().all(child),
        If(a, b, c) => child(a) && child(b) && child(c),
        Coalesce(xs) => xs.iter().all(child),
        Exists(_) => false,
        FunctionCall(f, args) => allowed_call(f, args) && args.iter().all(child),
    }
}

fn allowed_call(f: &Function, args: &[E]) -> bool {
    use Function::*;
    macro_rules! simple {
        () => {
            Str | Lang
                | LangMatches
                | Datatype
                | Iri
                | Abs
                | Ceil
                | Floor
                | Round
                | Concat
                | SubStr
                | StrLen
                | UCase
                | LCase
                | EncodeForUri
                | Contains
                | StrStarts
                | StrEnds
                | StrBefore
                | StrAfter
                | Year
                | Month
                | Day
                | Hours
                | Minutes
                | Seconds
                | Timezone
                | Tz
                | StrLang
                | StrDt
                | IsIri
                | IsBlank
                | IsLiteral
                | IsNumeric
        };
    }
    let allowed = if let Custom(n) = f {
        matches!(
            n.as_str().strip_prefix("http://www.w3.org/2001/XMLSchema#"),
            Some("integer" | "decimal" | "float" | "double" | "boolean" | "string" | "dateTime")
        )
    } else if matches!(f, Regex | Replace) {
        pattern::accepts(f, args)
    } else if matches!(f, Sha256 | Sha384 | Sha512) {
        matches!(args, [E::Literal(_)])
    } else {
        matches!(f, simple!())
    };
    // Function::Adjust exists only when another crate enables SEP 0002.
    // Compile the exhaustive match with all variants in the test build.
    // New functions must be classified here and default to refusal above.
    #[cfg(test)]
    match f {
        simple!() => assert!(allowed),
        Regex | Replace | Sha256 | Sha384 | Sha512 | Custom(_) => (),
        BNode | Rand | Now | Uuid | StrUuid | Md5 | Sha1 | Triple | Subject | Predicate
        | Object | IsTriple | LangDir | HasLang | HasLangDir | StrLangDir | Adjust => {
            assert!(!allowed)
        }
    }
    allowed
}

fn closed(g: &G, depth: usize) -> bool {
    if depth > 96 {
        return false;
    }
    let child = |a| closed(a, depth + 1);
    match g {
        G::Bgp { patterns } => patterns.is_empty(),
        G::Values {
            variables,
            bindings,
        } => variables.len() <= 16 && bindings.len() <= 256,
        G::Project { inner, variables } => variables.len() <= 16 && child(inner),
        G::Extend {
            inner, expression, ..
        }
        | G::Filter {
            inner,
            expr: expression,
        } => pure(expression) && child(inner),
        G::Distinct { inner } => child(inner),
        G::Group {
            inner, aggregates, ..
        } => {
            child(inner)
                && aggregates.iter().all(|(_, a)| match a {
                    A::CountSolutions { .. } => true,
                    A::FunctionCall {
                        name: F::Count | F::Sum | F::Avg | F::Min | F::Max,
                        expr,
                        ..
                    } => pure(expr),
                    _ => false,
                })
        }
        _ => false,
    }
}

pub(super) struct Closed {
    pub ordinary: bool,
    pub order: Option<bool>,
    pub result: sparq_engine::QueryResult,
    selection: bool,
}

impl Closed {
    // The setup layout is not a choice of semantics. Require the ordinary
    // or folded relation to duplicate the native result without repairing it.
    pub fn confirm(&self, (mut plan, answer): (Program, Option<Release>)) -> Result<Program> {
        let actual = answer.and_then(|a| a.select).ok_or(NO)?;
        let names = self.result.vars.iter().map(|v| v.as_str());
        if !names.eq(actual.variables.iter().map(String::as_str))
            || self.result.rows.len() != actual.rows.len()
        {
            return Err(NO);
        }
        if self.order.is_some() {
            if self.result.rows != actual.rows {
                return Err(NO);
            }
        } else {
            let mut counts = std::collections::HashMap::new();
            for row in &self.result.rows {
                *counts.entry(row).or_insert(0usize) += 1;
            }
            for row in &actual.rows {
                let n = counts.get_mut(row).ok_or(NO)?;
                *n = n.checked_sub(1).ok_or(NO)?;
            }
        }
        plan.requires_selection = self.selection;
        Ok(plan)
    }
}

pub(super) fn inspect(query: &Query, report: &mut ResourceReport) -> Result<Option<Closed>> {
    let Query::Select {
        pattern,
        dataset: None,
        base_iri,
    } = query
    else {
        return Ok(None);
    };
    // Recognize only a terminal order on the sole projected column. Remove
    // it from a copy for the no-read walk, never from the engine query.
    let mut core = pattern.clone();
    let order = match &mut core {
        G::Distinct { inner } => take_order(inner, true),
        other => take_order(other, true),
    };
    if !closed(&core, 0) {
        return Ok(None);
    }
    let budget = Budget::measure(&core, base_iri.as_ref().map_or(0, |b| b.as_str().len()));
    budget.check(report)?;
    #[cfg(test)]
    PREPARATIONS.with(|n| n.set(n.get() + 1));
    let prepared = sparq_engine::PreparedQuery::from_query_with_versions(query.clone(), vec![])
        .map_err(|_| NO)?;
    let result =
        sparq_engine::query_prepared(&sparq_core::Graph::new(), &prepared).map_err(|_| NO)?;
    Ok(Some(Closed {
        ordinary: budget.ordinary || order.is_some(),
        selection: budget.selection,
        order,
        result,
    }))
}

pub(super) fn fold(result: &sparq_engine::QueryResult, compiler: &mut Compiler) -> Result<Node> {
    let vars = result
        .vars
        .iter()
        .map(|v| compiler.var(v))
        .collect::<Vec<_>>();
    // Keep one parameter per bound cell whenever the original layout fits.
    // Otherwise reuse only identical RDF terms, in first occurrence order.
    // Every occurrence still has its own row and its own variable bindings.
    let compact = result.rows.iter().flatten().flatten().count() > MAX_PARAMS;
    let mut terms = std::collections::HashMap::<Term, Atom>::new();
    let mut rows = Vec::new();
    for row in &result.rows {
        let mut cells = Vec::new();
        for (&v, t) in vars.iter().zip(row) {
            if let Some(t) = t {
                if !matches!(&t, Term::NamedNode(_) | Term::Literal(_)) {
                    return Err(NO);
                }
                let t = t.clone();
                let atom = if compact {
                    use std::collections::hash_map::Entry;
                    match terms.entry(t) {
                        Entry::Occupied(e) => e.get().clone(),
                        Entry::Vacant(e) => {
                            let atom = compiler.param(e.key().clone())?;
                            e.insert(atom.clone());
                            atom
                        }
                    }
                } else {
                    compiler.param(t)?
                };
                cells.push((v, atom));
            }
        }
        rows.push(cells);
    }
    let count = rows.len();
    compiler
        .report
        .check("parameters", compiler.params.len(), MAX_PARAMS)?;
    compiler.build(
        &Context::default(),
        Op::Values(rows),
        vars.into_iter().collect(),
        count,
        Multiplicity::Occurrences,
    )
}

// A final, unsliced ORDER BY on the sole released variable needs no
// private ordering witness. Check the complete public bag in canonical
// tie order on both sides. Never move an order across a slice or a group.
pub(super) fn take_order(pattern: &mut G, wide: bool) -> Option<bool> {
    let G::Project { inner, variables } = pattern else {
        return None;
    };
    let [projected] = variables.as_slice() else {
        return None;
    };
    let G::OrderBy {
        inner: child,
        expression,
    } = inner.as_ref()
    else {
        return None;
    };
    let [key] = expression.as_slice() else {
        return None;
    };
    let (OrderExpression::Asc(E::Variable(v)) | OrderExpression::Desc(E::Variable(v))) = key else {
        return None;
    };
    if v != projected {
        return None;
    }
    // A compact birth-date scan otherwise ranks every row in the
    // complete table even though all matching dates are disclosed.
    if !wide {
        let G::Bgp { patterns } = child.as_ref() else {
            return None;
        };
        let [triple] = patterns.as_slice() else {
            return None;
        };
        if !matches!(&triple.predicate, N::NamedNode(p) if p.as_str() == sparq_merkle_suite::columns::DATE)
            || !matches!(&triple.object, T::Variable(object) if object == projected)
        {
            return None;
        }
    }
    let desc = matches!(key, OrderExpression::Desc(_));
    *inner = child.clone();
    Some(desc)
}
pub(super) fn sort(mut result: Select, order: Option<bool>) -> Result<Select> {
    let Some(desc) = order else { return Ok(result) };
    if result.rows.len() < 2 {
        return Ok(result);
    }
    use spargebra::term::GroundTerm;
    let [value, kind, ordinal] = ["v", "kind", "n"].map(Variable::new_unchecked);
    let mut bindings = Vec::with_capacity(result.rows.len());
    for (i, row) in result.rows.iter().enumerate() {
        let (class, term) = match row.as_slice() {
            [None] => (0, None),
            [Some(Term::BlankNode(_))] => (1, None),
            [Some(Term::NamedNode(n))] => (2, Some(GroundTerm::NamedNode(n.clone()))),
            [Some(Term::Literal(l))] => (3, Some(GroundTerm::Literal(l.clone()))),
            _ => return Err(Error::Encoding),
        };
        let int = |x: i64| Some(GroundTerm::Literal(oxrdf::Literal::from(x)));
        bindings.push(vec![term, int(class), int(i as i64)]);
    }
    let key = |v: Variable| {
        if desc {
            OrderExpression::Desc(E::Variable(v))
        } else {
            OrderExpression::Asc(E::Variable(v))
        }
    };
    let inner = G::OrderBy {
        inner: Box::new(G::Values {
            variables: vec![value.clone(), kind.clone(), ordinal.clone()],
            bindings,
        }),
        expression: vec![
            key(kind),
            key(value),
            OrderExpression::Asc(E::Variable(ordinal.clone())),
        ],
    };
    let query = Query::Select {
        dataset: None,
        base_iri: None,
        pattern: G::Project {
            inner: Box::new(inner),
            variables: vec![ordinal],
        },
    };
    let prepared =
        sparq_engine::PreparedQuery::from_query_with_versions(query, vec![]).map_err(|_| NO)?;
    let sorted =
        sparq_engine::query_prepared(&sparq_core::Graph::new(), &prepared).map_err(|_| NO)?;
    if sorted.rows.len() != result.rows.len() {
        return Err(Error::Encoding);
    }
    let mut rows = std::mem::take(&mut result.rows)
        .into_iter()
        .map(Some)
        .collect::<Vec<_>>();
    for row in sorted.rows {
        let [Some(Term::Literal(pos))] = row.as_slice() else {
            return Err(Error::Encoding);
        };
        let i = pos.value().parse::<usize>().map_err(|_| Error::Encoding)?;
        result.rows.push(
            rows.get_mut(i)
                .and_then(Option::take)
                .ok_or(Error::Encoding)?,
        );
    }
    Ok(result)
}

#[test]
fn native_agreement_checks_the_sequence_or_joint_bag() {
    for (q, ordered) in [
        (
            "SELECT ?x ?y { VALUES (?x ?y) { (1 'a') (1 'a') (2 'b') } }",
            false,
        ),
        ("SELECT ?x { VALUES ?x { 1 2 1 } } ORDER BY ?x", true),
    ] {
        let query = SparqlParser::new().parse_query(q).unwrap();
        let native = inspect(&query, &mut ResourceReport::default())
            .unwrap()
            .unwrap();
        let p = Program::compile(
            q,
            1,
            4,
            sparq_merkle_suite::columns::WIDE_SCHEMA,
            &mut ResourceReport::default(),
        )
        .unwrap();
        let release = p.evaluate(&[]).unwrap().1;
        let confirm = |a| native.confirm((p.clone(), Some(a))).is_ok();
        assert!(confirm(release.clone()));
        let mut swapped = release.clone();
        swapped.select.as_mut().unwrap().rows.reverse();
        assert_eq!(confirm(swapped), !ordered);
        let mut lost = release.clone();
        lost.select.as_mut().unwrap().rows.pop();
        assert!(!confirm(lost));
        let mut header = release.clone();
        header.select.as_mut().unwrap().variables[0] = "z".into();
        assert!(!confirm(header));
        let mut changed = release.clone();
        let rows = &mut changed.select.as_mut().unwrap().rows;
        let last = rows.iter().position(|r| r[0] != rows[0][0]).unwrap();
        // Same total and support vocabulary, different multiplicities.
        rows[0] = rows[last].clone();
        assert!(!confirm(changed));
        if !ordered {
            // Keep both column multisets intact while changing the pairs.
            let mut paired = release;
            let rows = &mut paired.select.as_mut().unwrap().rows;
            let (left, right) = rows.split_at_mut(last);
            std::mem::swap(&mut left[0][0], &mut right[0][0]);
            assert!(!confirm(paired));
        }
    }
}
