//! Fold only closed, deterministic SELECT projections. The verifier and
//! holder independently derive the same VALUES leaf from the stored query.
//! Never execute a query that could read a graph, function registry, service,
//! clock or random source, even behind a lazy expression.
use super::*;

mod budget;
mod pattern;
pub(super) use budget::Budget;

fn pure(e: &E) -> bool {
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
        | Divide(a, b) => pure(a) && pure(b),
        UnaryPlus(x) | UnaryMinus(x) | Not(x) => pure(x),
        In(x, xs) => pure(x) && xs.iter().all(pure),
        If(a, b, c) => pure(a) && pure(b) && pure(c),
        Coalesce(xs) => xs.iter().all(pure),
        Exists(_) => false,
        FunctionCall(f, args) => {
            use Function::*;
            let allowed = match f {
                Str | Lang | LangMatches | Datatype | Iri | Abs | Ceil | Floor | Round | Concat
                | SubStr | StrLen | UCase | LCase | EncodeForUri | Contains | StrStarts
                | StrEnds | StrBefore | StrAfter | Year | Month | Day | Hours | Minutes
                | Seconds | Timezone | Tz | StrLang | StrDt | IsIri | IsBlank | IsLiteral
                | IsNumeric => true,
                Regex | Replace => pattern::accepts(f, args),
                Sha256 | Sha384 | Sha512 => matches!(args.as_slice(), [Literal(_)]),
                Custom(n) => matches!(
                    n.as_str().strip_prefix("http://www.w3.org/2001/XMLSchema#"),
                    Some(
                        "integer"
                            | "decimal"
                            | "float"
                            | "double"
                            | "boolean"
                            | "string"
                            | "dateTime"
                    )
                ),
                _ => false,
            };
            allowed && args.iter().all(pure)
        }
    }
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

pub(super) fn inspect(query: &Query) -> Option<Budget> {
    let Query::Select {
        pattern,
        dataset: None,
        base_iri,
    } = query
    else {
        return None;
    };
    closed(pattern, 0)
        .then(|| Budget::measure(pattern, base_iri.as_ref().map_or(0, |b| b.as_str().len())))
}

pub(super) fn fold(query: Query, budget: Budget, compiler: &mut Compiler) -> Result<Node> {
    budget.check(compiler)?;
    // Use the exact inspected AST. Re-parsing a different serialization
    // here would require a second proof of the no-reads invariant.
    let prepared =
        sparq_engine::PreparedQuery::from_query_with_versions(query, vec![]).map_err(|_| NO)?;
    let result =
        sparq_engine::query_prepared(&sparq_core::Graph::new(), &prepared).map_err(|_| NO)?;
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
    for row in result.rows {
        let mut cells = Vec::new();
        for (&v, t) in vars.iter().zip(row) {
            if let Some(t) = t {
                if !matches!(&t, Term::NamedNode(_) | Term::Literal(_)) {
                    return Err(NO);
                }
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
