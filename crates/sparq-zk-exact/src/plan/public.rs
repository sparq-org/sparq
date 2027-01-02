//! Evaluate closed SELECT projections and deterministic public suffixes.
//! Both endpoints derive the VALUES leaf from the query and released cells.
//! Never execute a query that could read a graph, function registry, service,
//! clock or random source, even behind a lazy expression.
use super::*;

mod budget;
pub(super) mod classify;
pub(crate) use classify::ExactQuery;
pub use classify::{ClosedSelectPreview, SelectClassification};
mod order;
mod pattern;
mod released;
pub use released::ReleasedOperation;
mod tail;
use budget::Budget;
pub(super) use classify::{
    boolean_extremum, check_order, extremum_page, public_sample_input, window_input,
};
pub(super) use tail::Tail;

fn pure_node(e: &E, mut child: impl FnMut(&E) -> bool) -> bool {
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
    match f {
        Str | Lang | LangMatches | Datatype | Iri | Abs | Ceil | Floor | Round | Concat
        | SubStr | StrLen | UCase | LCase | EncodeForUri | Contains | StrStarts | StrEnds
        | StrBefore | StrAfter | Year | Month | Day | Hours | Minutes | Seconds | Timezone | Tz
        | StrLang | StrDt | IsIri | IsBlank | IsLiteral | IsNumeric => true,
        Regex | Replace => pattern::accepts(f, args),
        Sha256 | Sha384 | Sha512 => matches!(args, [E::Literal(_)]),
        Custom(n) => matches!(
            n.as_str().strip_prefix("http://www.w3.org/2001/XMLSchema#"),
            Some("integer" | "decimal" | "float" | "double" | "boolean" | "string" | "dateTime")
        ),
        BNode | Rand | Now | Uuid | StrUuid | Md5 | Sha1 | Triple | Subject | Predicate
        | Object | IsTriple | LangDir | HasLang | HasLangDir | StrLangDir | Adjust => false,
    }
}

pub(super) struct Closed {
    pub ordinary: bool,
    pub keyed: bool,
    pub sliced: bool,
    pub order: Option<bool>,
    pub result: sparq_engine::QueryResult,
    selection: bool,
}

impl Closed {
    // A keyed fold still needs the independent lowering. Keep its costs
    // when confirmation fails, or when this is the returned layout.
    pub fn check_ordinary(
        &self,
        lowered: (Program, Option<Release>),
        ordinary: ResourceReport,
        report: &mut ResourceReport,
    ) -> Result<Option<Program>> {
        let checked = self.confirm(lowered);
        if self.ordinary || checked.is_err() {
            *report = ordinary;
            return checked.map(Some);
        }
        Ok(None)
    }

    // Only an independently lowered relation can check query semantics.
    fn confirm(&self, (mut plan, answer): (Program, Option<Release>)) -> Result<Program> {
        if matches!(plan.root.op, Op::Values(_)) {
            return Err(NO);
        }
        self.compare(answer)?;
        plan.requires_selection |= self.selection;
        Ok(plan)
    }

    // For a folded layout the engine supplies the values. Check only
    // that the encoding round-trips, including order and multiplicities.
    pub fn check_fold(&self, (mut plan, answer): (Program, Option<Release>)) -> Result<Program> {
        if !matches!(plan.root.op, Op::Values(_)) {
            return Err(NO);
        }
        self.compare(answer)?;
        plan.requires_selection |= self.selection;
        Ok(plan)
    }

    fn compare(&self, answer: Option<Release>) -> Result<()> {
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
        Ok(())
    }

    // The v11 matrix for a terminal order is wired before the sort.
    // For a single column only the positions of the holes affect wiring.
    // A strict projection cannot bind an absent input. If every other
    // input produced a value, the original mask is therefore determined.
    pub fn before_order(&self, query: &Query) -> Result<Option<sparq_engine::QueryResult>> {
        let mut bound = self.result.rows.iter().filter(|row| row[0].is_some());
        let count = bound.clone().count();
        if count == 0 || count == self.result.rows.len() {
            return Ok(None);
        }
        let Query::Select {
            pattern: G::Project { inner, variables },
            ..
        } = query
        else {
            return Err(NO);
        };
        let [key] = variables.as_slice() else {
            return Err(NO);
        };
        let (table, source) = match inner.as_ref() {
            G::Extend {
                inner,
                variable,
                expression,
            } if variable == key => {
                let source = match expression {
                    E::Variable(v) => v,
                    E::FunctionCall(Function::Replace, args) => {
                        let Some(E::Variable(v)) = args.first() else {
                            return Err(NO);
                        };
                        v
                    }
                    _ => return Err(NO),
                };
                (inner.as_ref(), source)
            }
            table => (table, key),
        };
        let mut rows = Vec::new();
        for cell in classify::column(table, source)? {
            rows.push(if cell.is_some() {
                bound.next().ok_or(NO)?.clone()
            } else {
                vec![None]
            });
        }
        if rows.len() != self.result.rows.len() || bound.next().is_some() {
            return Err(NO);
        }
        Ok(Some(sparq_engine::QueryResult {
            vars: self.result.vars.clone(),
            rows,
        }))
    }
}

pub(super) fn inspect(
    query: &Query,
    versions: &[String],
    report: &mut ResourceReport,
) -> Result<Closed> {
    let Query::Select {
        pattern,
        dataset: None,
        base_iri,
    } = query
    else {
        return Err(NO);
    };
    // The structural check already validated the order and the domain
    // before a cut. Charge all input rows. A cut keeps its ordinary layout.
    let sliced = matches!(pattern, G::Slice { .. });
    let mut core = if let G::Slice { inner, .. } = pattern {
        inner.as_ref().clone()
    } else {
        pattern.clone()
    };
    let order = match &mut core {
        G::Distinct { inner } => take_order(inner, sparq_merkle_suite::columns::WIDE_SCHEMA, true),
        other => take_order(other, sparq_merkle_suite::columns::WIDE_SCHEMA, true),
    };
    let budget = Budget::measure(&core, base_iri.as_ref().map_or(0, |b| b.as_str().len()));
    budget.check(report)?;
    if order.is_none() && budget.skipped_pattern {
        return Err(NO);
    }
    let mut query = Query::Select {
        dataset: None,
        base_iri: base_iri.clone(),
        pattern: core,
    };
    materialize_extrema(&mut query, versions)?;
    let mut result = evaluate(query, versions)?;
    if let Some(desc) = order {
        check_order(&result.rows)?;
        order::sort(&mut result.rows, &[(0, desc)])?;
    }
    if let G::Slice { start, length, .. } = pattern {
        result.rows = result
            .rows
            .into_iter()
            .skip(*start)
            .take(length.unwrap_or(usize::MAX))
            .collect();
    }
    Ok(Closed {
        sliced,
        ordinary: budget.ordinary || order.is_some(),
        keyed: budget.keyed,
        selection: sliced || budget.selection,
        order,
        result,
    })
}

// A native MIN or MAX is admitted only on a direct VALUES column of
// canonical integers. Its only ties are identical terms. The other
// aggregates on that table read columns, constants or integer arithmetic.
// Evaluate just this group with ordinary ordering, then put the public
// bindings back under HAVING and the projection. Boolean spelling ties
// and every other choice of representative stay in the relation.
fn materialize_extrema(query: &mut Query, versions: &[String]) -> Result<()> {
    let Query::Select {
        pattern, base_iri, ..
    } = query
    else {
        return Err(NO);
    };
    let mut node = pattern;
    loop {
        match node {
            G::Group {
                inner,
                variables,
                aggregates,
            } if aggregates.iter().any(|(_, a)| {
                matches!(
                    a,
                    A::FunctionCall {
                        name: F::Min | F::Max,
                        ..
                    }
                )
            }) =>
            {
                if !matches!(inner.as_ref(), G::Values { .. }) {
                    return Err(NO);
                }
                let variables = variables
                    .iter()
                    .chain(aggregates.iter().map(|(v, _)| v))
                    .cloned()
                    .collect();
                let group = Query::Select {
                    dataset: None,
                    base_iri: base_iri.clone(),
                    pattern: G::Project {
                        inner: Box::new(std::mem::take(node)),
                        variables,
                    },
                };
                let result = execute(group, versions, &Default::default())?;
                let mut bindings = Vec::with_capacity(result.rows.len());
                for row in result.rows {
                    bindings.push(
                        row.into_iter()
                            .map(|t| t.map(TryInto::try_into).transpose().map_err(|_| NO))
                            .collect::<Result<_>>()?,
                    );
                }
                *node = G::Values {
                    variables: result.vars,
                    bindings,
                };
                return Ok(());
            }
            G::Group { inner, .. }
            | G::Filter { inner, .. }
            | G::Project { inner, .. }
            | G::Extend { inner, .. }
            | G::Distinct { inner } => node = inner,
            _ => return Ok(()),
        }
    }
}

fn evaluate(query: Query, versions: &[String]) -> Result<sparq_engine::QueryResult> {
    execute(
        query,
        versions,
        &sparq_engine::QueryBudget {
            canonical_answers: true,
            ..Default::default()
        },
    )
}

fn execute(
    query: Query,
    versions: &[String],
    budget: &sparq_engine::QueryBudget,
) -> Result<sparq_engine::QueryResult> {
    let prepared = sparq_engine::PreparedQuery::from_query_with_versions(query, versions.to_vec())
        .map_err(|_| NO)?;
    sparq_engine::query_prepared_with_budget(&sparq_core::Graph::new(), &prepared, budget)
        .map_err(|_| NO)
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

// Try the ordinary public-sort rules on the first arm only when the
// original order is a guaranteed copy of the complete output. The caller
// checks the full expression in its original scope after lowering.
pub(super) fn take_bound_order(pattern: &mut G, profile: u64) -> Option<(bool, E, Variable)> {
    let G::Project { inner, variables } = pattern else {
        return None;
    };
    let G::OrderBy {
        inner: input,
        expression,
    } = inner.as_ref()
    else {
        return None;
    };
    let [OrderExpression::Asc(key) | OrderExpression::Desc(key)] = expression.as_slice() else {
        return None;
    };
    if !matches!(key, E::Coalesce(_)) {
        return None;
    }
    let from = bound_copy(key, input)?.clone();
    let original = key.clone();
    let mut trial = G::Project {
        inner: Box::new(G::OrderBy {
            inner: input.clone(),
            expression: vec![OrderExpression::Asc(E::Variable(from.clone()))],
        }),
        variables: variables.clone(),
    };
    // Eligibility does not depend on direction. Preserve the requested one.
    let desc = matches!(expression[0], OrderExpression::Desc(_));
    take_order(&mut trial, profile, false)?;
    *pattern = trial;
    Some((desc, original, from))
}

// A final, unsliced ORDER BY on the sole released variable needs no
// private ordering witness. Check the complete public bag in canonical
// tie order on both sides. Never move an order across a slice or a group.
pub(super) fn take_order(pattern: &mut G, profile: u64, checked_domain: bool) -> Option<bool> {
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
    let wide = profile != sparq_merkle_suite::columns::SCHEMA;
    if v != projected && (checked_domain || !wide) {
        return None;
    }
    // A bag cannot recover VALUES encounter order, including when an
    // EXISTS condition masks its rows. The checked unary profile permits
    // ties only between identical terms. Otherwise require a direct scan
    // or a supported final projection of that scan. Follow only copies
    // within this scope. A subquery can hide and rebind the same name.
    if !checked_domain {
        let mut source = child.as_ref();
        let (mut output, mut operand) = (projected, v);
        let mut computed = false;
        loop {
            match source {
                G::Filter { inner, .. } => source = inner,
                G::Project { inner, variables }
                    if variables.contains(output) && variables.contains(operand) =>
                {
                    source = inner;
                }
                G::Extend {
                    inner, variable, ..
                } if variable != output && variable != operand => {
                    source = inner;
                }
                G::Extend {
                    inner,
                    variable,
                    expression,
                } if matches!(expression, E::Variable(_) | E::Coalesce(_)) => {
                    let from = match expression {
                        E::Variable(v) => v,
                        _ => bound_copy(expression, inner)?,
                    };
                    if variable == output {
                        output = from;
                    }
                    if variable == operand {
                        operand = from;
                    }
                    source = inner;
                }
                G::Extend {
                    inner,
                    variable,
                    expression: E::FunctionCall(f, _),
                } if variable == output && output == operand && !computed => {
                    // A temporal cast, for instance, can retain different
                    // lexical forms of equal instants.
                    if !matches!(
                        f,
                        Function::Str
                            | Function::Iri
                            | Function::EncodeForUri
                            | Function::Concat
                            | Function::StrLang
                            | Function::StrLen
                            | Function::UCase
                            | Function::LCase
                            | Function::IsIri
                            | Function::IsLiteral
                            | Function::IsNumeric
                    ) && !matches!(f, Function::Custom(dt) if matches!(dt.as_ref(),
                            oxrdf::vocab::xsd::INTEGER | oxrdf::vocab::xsd::BOOLEAN | oxrdf::vocab::xsd::DECIMAL))
                    {
                        return None;
                    }
                    computed = true;
                    source = inner;
                }
                _ => break,
            }
        }
        let G::Bgp { patterns } = source else {
            return None;
        };
        let [triple] = patterns.as_slice() else {
            return None;
        };
        // This only selects a possible native comparator. The common
        // order check validates the actual lowered domain before setup.
        if output != operand || !matches!(triple.predicate, N::NamedNode(_)) {
            return None;
        }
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
    if result.rows.iter().any(|r| r.len() != 1) {
        return Err(Error::Encoding);
    }
    order::sort(&mut result.rows, &[(0, desc)])?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_agreement_checks_the_sequence_or_joint_bag() {
        for (q, ordered) in [
            (
                "SELECT ?x ?y { VALUES (?x ?y) { (1 'a') (1 'a') (2 'b') } }",
                false,
            ),
            ("SELECT ?x { VALUES ?x { 1 2 1 } } ORDER BY ?x", true),
        ] {
            let parsed = ExactQuery::parse(q).unwrap();
            let native = inspect(
                &parsed.query,
                &parsed.versions,
                &mut ResourceReport::default(),
            )
            .unwrap();
            let mut report = ResourceReport::default();
            let schema = sparq_merkle_suite::columns::WIDE_SCHEMA;
            let (p, _) = Program::lower(
                q,
                parsed.query,
                4,
                Compiler::new(&mut report, schema, 1, Lowering::default(), true),
                None,
                None,
                None,
            )
            .unwrap();
            let release = p.evaluate_public().unwrap().1;
            let confirm = |a| native.confirm((p.clone(), Some(a))).is_ok();
            assert!(confirm(release.clone()));
            assert!(native
                .check_fold((p.clone(), Some(release.clone())))
                .is_err());
            let mut swapped = release.clone();
            swapped.select.as_mut().unwrap().rows.reverse();
            assert_eq!(confirm(swapped), !ordered);
            let mut lost = release.clone();
            lost.select.as_mut().unwrap().rows.pop();
            assert!(!confirm(lost.clone()));
            let mut failed = ResourceReport::default();
            assert!(matches!(
                native.check_ordinary((p.clone(), Some(lost)), report.clone(), &mut failed),
                Err(Error::UnsupportedQuery)
            ));
            assert!(!report.steps.is_empty());
            assert_eq!(failed.steps.len(), report.steps.len());
            assert_eq!(
                failed.steps.last().unwrap().operator,
                report.steps.last().unwrap().operator
            );
            assert_eq!(failed.work, report.work);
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
}
