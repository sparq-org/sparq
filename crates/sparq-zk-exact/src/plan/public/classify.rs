//! Structural check for a request-constant SELECT. Never lower or execute a query here.
use super::*;
use oxrdf::vocab::xsd;
use spargebra::term::GroundTerm;

mod reads;
#[cfg(test)]
mod tests;
use reads::reads_nothing;

const DEPTH: usize = 96;
const MAX_ROWS: usize = 256;
const MAX_COLUMNS: usize = 16;

/// Structural preview only. Success neither admits a proof request nor checks
/// expression costs, engine output, evidence, or the wallet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedSelectPreview {
    /// Decoded VERSION declarations in source order. Empty means the default.
    pub versions: Vec<String>,
    /// Effective Boolean value rules only.
    pub ebv: sparq_engine::EbvSemantics,
    /// Upper bound on final rows, including duplicates.
    pub row_bound: usize,
    /// None for a bag, Some(false) for ascending, Some(true) for descending.
    pub descending: Option<bool>,
}

impl ClosedSelectPreview {
    /// Cooperative engine backstop for this profile. Apply only after separate
    /// checks on all intermediate widths and work. A capacity error must abort
    /// before selecting credentials.
    pub fn engine_budget(&self) -> sparq_engine::QueryBudget {
        sparq_engine::QueryBudget {
            ebv_semantics: Some(self.ebv),
            max_rows: Some(MAX_ROWS),
            max_bytes: Some(16 * 1024 * 1024),
            strict_numeric_capacity: true,
            ..Default::default()
        }
    }

    /// Inspect the original SELECT without choosing a method. A data access
    /// returns `Ok(None)`. Only `Ok(Some(_))` passes this structural check.
    ///
    /// # Errors
    /// Refuses invalid syntax, unsupported declarations, non-SELECT forms
    /// and read-free queries outside the structural profile.
    pub fn classify(text: &str) -> Result<Option<Self>> {
        if text.len() > MAX_QUERY_BYTES || text.contains("\\u") || text.contains("\\U") {
            return Err(NO);
        }
        let (query, versions) = sparq_engine::parse_versioned_query(
            SparqlParser::new().with_preserved_path_sequences(),
            text,
        )
        .map_err(|_| NO)?;
        let mut rule = None;
        for label in &versions {
            let current = match label.as_str() {
                "1.1" => sparq_engine::EbvSemantics::Rec2013,
                "1.2" | "1.2-basic" => sparq_engine::EbvSemantics::Draft20260912,
                _ => return Err(NO),
            };
            if rule.replace(current).is_some_and(|prior| prior != current) {
                return Err(NO);
            }
        }
        let pattern = match &query {
            Query::Select {
                dataset: None,
                pattern,
                ..
            } => pattern,
            Query::Select {
                dataset: Some(_), ..
            } => return Ok(None),
            Query::Construct { .. } | Query::Describe { .. } | Query::Ask { .. } => return Err(NO),
        };
        if !reads_nothing(pattern) {
            return Ok(None);
        }
        let (row_bound, descending) = admitted_shape(pattern)?;
        Ok(Some(Self {
            versions,
            ebv: rule.unwrap_or(sparq_engine::EbvSemantics::Rec2013),
            row_bound,
            descending,
        }))
    }
}

// Recognize the single permitted ordering position. A subquery cannot
// supply an outer order. Validate the full input before applying any cut.
fn admitted_shape(mut pattern: &G) -> Result<(usize, Option<bool>)> {
    let mut depth = 1;
    let slice = if let G::Slice {
        inner,
        start,
        length,
    } = pattern
    {
        pattern = inner;
        depth += 1;
        Some((*start, *length))
    } else {
        None
    };
    if let G::Distinct { inner } = pattern {
        pattern = inner;
        depth += 1;
    }
    let G::Project { inner, variables } = pattern else {
        rows(pattern, depth)?;
        return Err(NO);
    };
    if variables.len() > MAX_COLUMNS {
        return Err(NO);
    }
    let (mut bound, direction) = if let G::OrderBy { inner, expression } = inner.as_ref() {
        let bound = rows(inner, depth + 2)?;
        let ([projected], [order]) = (variables.as_slice(), expression.as_slice()) else {
            return Err(NO);
        };
        let (expr, desc) = match order {
            OrderExpression::Asc(e) => (e, false),
            OrderExpression::Desc(e) => (e, true),
        };
        if !scalar(expr, depth + 2) || !matches!(expr, E::Variable(v) if v == projected) {
            return Err(NO);
        }
        // A cut discards keys, so require direct VALUES. Check those keys
        // even without a cut. Computed full orders still need an output check.
        let mut source = inner.as_ref();
        while let G::Filter { inner, .. } | G::Distinct { inner } = source {
            source = inner;
        }
        if (slice.is_some() || matches!(source, G::Values { .. }))
            && !ordered_column(source, projected)
        {
            return Err(NO);
        }
        (bound, Some(desc))
    } else {
        (rows(inner, depth + 1)?, None)
    };
    if let Some((start, length)) = slice {
        direction.ok_or(NO)?;
        bound = bound.saturating_sub(start).min(length.unwrap_or(MAX_ROWS));
    }
    Ok((bound, direction))
}

fn scalar(e: &E, depth: usize) -> bool {
    if depth > DEPTH
        || matches!(e, E::Literal(l) if l.direction().is_some())
        || matches!(e, E::FunctionCall(Function::Custom(_), args) if args.len() != 1)
    {
        return false;
    }
    pure_node(e, |child| scalar(child, depth + 1))
}

fn rows(g: &G, depth: usize) -> Result<usize> {
    if depth > DEPTH {
        return Err(NO);
    }
    let child = |g| rows(g, depth + 1);
    match g {
        G::Bgp { patterns } => patterns.is_empty().then_some(1).ok_or(NO),
        G::Values {
            variables,
            bindings,
        } => {
            if bindings.len() > MAX_ROWS
                || variables.len() > MAX_COLUMNS
                || variables.iter().collect::<BTreeSet<_>>().len() != variables.len()
                || bindings.iter().any(|row| row.len() != variables.len())
                || !bindings.iter().flatten().flatten().all(|t| match t {
                    GroundTerm::NamedNode(_) => true,
                    GroundTerm::Literal(l) => l.direction().is_none(),
                    GroundTerm::Triple(_) => false,
                })
            {
                return Err(NO);
            }
            Ok(bindings.len())
        }
        G::Filter { inner, expr }
        | G::Extend {
            inner,
            expression: expr,
            ..
        } => {
            let count = child(inner)?;
            scalar(expr, depth + 1).then_some(count).ok_or(NO)
        }
        G::Project { inner, variables } => {
            let count = child(inner)?;
            (variables.len() <= MAX_COLUMNS).then_some(count).ok_or(NO)
        }
        G::Distinct { inner } => child(inner),
        G::Group {
            inner,
            variables,
            aggregates,
        } => {
            // GROUP BY expressions lower to Extend, HAVING to Filter.
            let count = child(inner)?;
            for (_, a) in aggregates {
                match a {
                    A::CountSolutions { .. } => (),
                    A::FunctionCall { name, expr, .. } => {
                        if !scalar(expr, depth + 1) {
                            return Err(NO);
                        }
                        match name {
                            F::Count | F::Min | F::Max | F::Sum | F::Avg => {
                                aggregate_column(inner, expr, name)?;
                            }
                            F::Sample | F::GroupConcat { .. } | F::Custom(_) => return Err(NO),
                        }
                    }
                }
            }
            Ok(if variables.is_empty() { 1 } else { count })
        }
        G::Reduced { inner } | G::OrderBy { inner, .. } | G::Slice { inner, .. } => {
            child(inner)?;
            Err(NO)
        }
        G::Path { .. }
        | G::Service { .. }
        | G::Graph { .. }
        | G::Lateral { .. }
        | G::Join { .. }
        | G::LeftJoin { .. }
        | G::Minus { .. }
        | G::Union { .. } => Err(NO),
    }
}

fn column<'a>(g: &'a G, v: &Variable) -> Result<impl Iterator<Item = Option<&'a GroundTerm>>> {
    let G::Values {
        variables,
        bindings,
    } = g
    else {
        return Err(NO);
    };
    let index = variables.iter().position(|var| var == v).ok_or(NO)?;
    Ok(bindings.iter().map(move |r| r[index].as_ref()))
}

fn integer(term: &GroundTerm) -> Option<i64> {
    let GroundTerm::Literal(l) = term else {
        return None;
    };
    let n = l.value().parse::<i64>().ok()?;
    (l.datatype() == xsd::INTEGER && n.to_string() == l.value()).then_some(n)
}

fn aggregate_column(g: &G, expr: &E, name: &F) -> Result<()> {
    if *name == F::Count && matches!(expr, E::Literal(_) | E::NamedNode(_)) {
        return Ok(());
    }
    let E::Variable(v) = expr else { return Err(NO) };
    let mut remaining = i64::MAX as u64;
    for term in column(g, v)? {
        let term = term.ok_or(NO)?;
        if *name == F::Count {
            continue;
        }
        let n = integer(term).ok_or(NO)?;
        if matches!(name, F::Sum | F::Avg) {
            remaining = remaining.checked_sub(n.unsigned_abs()).ok_or(NO)?;
        }
    }
    Ok(())
}

fn ordered_column(g: &G, v: &Variable) -> bool {
    let Ok(terms) = column(g, v) else {
        return false;
    };
    let mut numeric = None;
    for term in terms.flatten() {
        let is_integer = integer(term).is_some();
        if !is_integer && !matches!(term, GroundTerm::Literal(l) if l.datatype() == xsd::STRING) {
            return false;
        }
        if numeric
            .replace(is_integer)
            .is_some_and(|prev| prev != is_integer)
        {
            return false;
        }
    }
    true
}
