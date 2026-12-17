//! Structural check for a request-constant SELECT. Never lower or execute a query here.
use super::*;
use oxrdf::vocab::xsd;
use spargebra::term::GroundTerm;

mod nesting;
mod reads;
pub(in crate::plan) use reads::{boolean_extremum, extremum_page};
#[cfg(test)]
mod tests;
mod v11;

const DEPTH: usize = 96;
const MAX_ROWS: usize = 256;
const MAX_COLUMNS: usize = 16;

// Check the original slice operand, including masks with reads that
// need no credential page (e.g. GRAPH membership). Only the modifier
// attached to this cut establishes a requested private order.
pub(in crate::plan) fn window_input(mut g: &G) -> bool {
    if let G::Distinct { inner } | G::Reduced { inner } = g {
        g = inner;
    }
    if let G::Project { inner, .. } = g {
        g = inner;
    }
    let G::OrderBy { inner, expression } = g else {
        return public_sample_input(g);
    };
    if public_sample_input(inner) {
        return true;
    }
    // An explicit constant changes neither the chosen occurrence nor
    // the information disclosed by an otherwise unordered private cut.
    let variables = row_variables(inner);
    expression.iter().any(|key| match key {
        OrderExpression::Asc(e) | OrderExpression::Desc(e) => uses_row(e, &variables),
    })
}

fn row_variables(g: &G) -> BTreeSet<&Variable> {
    match g {
        G::Extend {
            inner,
            variable,
            expression,
        } => {
            let mut vars = row_variables(inner);
            if uses_row(expression, &vars) {
                vars.insert(variable);
            }
            vars
        }
        G::Filter { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner }
        | G::OrderBy { inner, .. }
        | G::Slice { inner, .. } => row_variables(inner),
        G::Project { inner, variables } => {
            let mut vars = row_variables(inner);
            vars.retain(|v| variables.contains(v));
            vars
        }
        G::Values {
            variables,
            bindings,
        } => variables
            .iter()
            .enumerate()
            .filter(|(i, _)| {
                bindings
                    .windows(2)
                    .any(|pair| pair[0].get(*i) != pair[1].get(*i))
            })
            .map(|(_, v)| v)
            .collect(),
        _ => {
            let mut vars = BTreeSet::new();
            g.on_in_scope_variable(|v| {
                vars.insert(v);
            });
            vars
        }
    }
}

// Require a row operand, including through aliases. This is a structural
// check, not a claim that every possible pair of rows has a different key.
fn uses_row(e: &E, vars: &BTreeSet<&Variable>) -> bool {
    use E::*;
    let uses = |child: &E| uses_row(child, vars);
    match e {
        Variable(v) | Bound(v) => vars.contains(v),
        NamedNode(_) | Literal(_) | Exists(_) => false,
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
        | Divide(a, b) => uses(a) || uses(b),
        UnaryPlus(x) | UnaryMinus(x) | Not(x) => uses(x),
        In(x, xs) => uses(x) || xs.iter().any(uses),
        If(a, b, c) => uses(a) || uses(b) || uses(c),
        Coalesce(xs) | FunctionCall(_, xs) => xs.iter().any(uses),
    }
}

// SAMPLE discloses a member, not the absence of any earlier private
// member. A ground existence condition enables the whole public table
// or none of it. A correlated condition could mask individual rows.
pub(in crate::plan) fn public_sample_input(mut g: &G) -> bool {
    while let G::Filter {
        expr: E::Exists(pattern),
        inner,
    } = g
    {
        if !matches!(pattern.as_ref(), G::Bgp { .. }) {
            return false;
        }
        let mut ground = true;
        pattern.on_in_scope_variable(|_| ground = false);
        if !ground {
            return false;
        }
        g = inner;
    }
    !reads::access(g).reads
}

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

    /// Classify the original SELECT without authorizing a proof method.
    ///
    /// # Errors
    /// Refuses invalid syntax, unsupported version declarations, Unicode
    /// escapes, oversized inputs and non-SELECT forms.
    pub fn classify(text: &str) -> Result<SelectClassification> {
        let (query, versions) = parse(text)?;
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
        let Query::Select {
            pattern, dataset, ..
        } = &query
        else {
            return Err(NO);
        };
        Ok(classify(
            pattern,
            dataset.is_some() || reads::access(pattern).reads,
            versions,
            rule.unwrap_or(sparq_engine::EbvSemantics::Rec2013),
        ))
    }
}

/// Structural classification of a SELECT. No case authorizes execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectClassification {
    /// A dataset, graph pattern or expression may read data.
    Reads {
        /// Decoded declarations in source order.
        versions: Vec<String>,
    },
    /// Independent of credential data but outside the structural profile.
    ReadFreeUnsupported {
        /// Decoded declarations in source order.
        versions: Vec<String>,
    },
    /// Passes the structural screen only.
    Admitted(ClosedSelectPreview),
}

fn classify(
    pattern: &G,
    reads: bool,
    versions: Vec<String>,
    ebv: sparq_engine::EbvSemantics,
) -> SelectClassification {
    if reads {
        return SelectClassification::Reads { versions };
    }
    match admitted_shape(pattern, Profile::Preview) {
        Ok((row_bound, descending)) => SelectClassification::Admitted(ClosedSelectPreview {
            versions,
            ebv,
            row_bound,
            descending,
        }),
        Err(_) => SelectClassification::ReadFreeUnsupported { versions },
    }
}

fn parse(text: &str) -> Result<(Query, Vec<String>)> {
    // The separate native screen requires literal UTF-8.
    if text.len() > MAX_QUERY_BYTES || text.contains("\\u") || text.contains("\\U") {
        return Err(NO);
    }
    parse_source(text)
}

fn parse_source(text: &str) -> Result<(Query, Vec<String>)> {
    nesting::check(text)?;
    sparq_engine::parse_versioned_query(SparqlParser::new().with_preserved_path_sequences(), text)
        .map_err(|_| NO)
}

// Only this constructor can produce a query for the v11 shortcut, planner
// or setup rebuild. Check the original algebra before removing any order.
pub(crate) struct ExactQuery<'a> {
    pub(in crate::plan) source: &'a str,
    pub(in crate::plan) query: Query,
    pub(in crate::plan) versions: Vec<String>,
    pub(in crate::plan) inspect: bool,
    pub(crate) sliced: bool,
}

impl<'a> ExactQuery<'a> {
    #[cfg(test)]
    pub(crate) fn parse(source: &'a str) -> Result<Self> {
        Self::parse_for(source, sparq_merkle_suite::columns::SCHEMA)
    }

    pub(crate) fn parse_for(source: &'a str, profile: u64) -> Result<Self> {
        // Bound and authenticate the original bytes. Scan and parse the
        // same raw input, including for the age shortcut and reload.
        if source.len() > MAX_QUERY_BYTES {
            return Err(NO);
        }
        let (query, versions) = parse_source(source)?;
        if versions.iter().any(|v| v != "1.1") {
            return Err(NO);
        }
        let (pattern, select) = match &query {
            Query::Select {
                pattern,
                dataset: None,
                ..
            } => (pattern, true),
            Query::Select {
                dataset: Some(_), ..
            }
            | Query::Describe { .. } => return Err(NO),
            Query::Construct { pattern, .. } | Query::Ask { pattern, .. } => (pattern, false),
        };
        let access = reads::access_for(pattern, profile);
        // Semantics and request policy apply before deciding whether the
        // native evaluator can run. In particular EXISTS cannot bypass
        // the identity check or move a graph read onto an empty graph.
        if access.too_deep
            || access.adjust
            || access.ambiguous_extremum
            || access.repeated_assignment
        {
            return Err(NO);
        }
        // Decide on the original tree. Failure of either the budget or
        // result check after this point cannot change the chosen route.
        let inspect = select && !access.reads && v11::inspect(pattern)?;
        Ok(Self {
            source,
            query,
            versions,
            inspect,
            sliced: access.sliced,
        })
    }

    pub(crate) fn query(&self) -> &Query {
        &self.query
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Profile {
    Preview,
    Exact,
}

// Recognize the single permitted ordering position. A subquery cannot
// supply an outer order. Validate the full input before applying any cut.
fn admitted_shape(mut pattern: &G, profile: Profile) -> Result<(usize, Option<bool>)> {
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
        rows(pattern, depth, profile)?;
        return Err(NO);
    };
    if variables.len() > MAX_COLUMNS {
        return Err(NO);
    }
    let (mut bound, direction) = if let G::OrderBy { inner, expression } = inner.as_ref() {
        let bound = rows(inner, depth + 2, profile)?;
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
        (rows(inner, depth + 1, profile)?, None)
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

fn rows(g: &G, depth: usize, profile: Profile) -> Result<usize> {
    if depth > DEPTH {
        return Err(NO);
    }
    let child = |g| rows(g, depth + 1, profile);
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
                            F::Sum | F::Avg
                                if profile == Profile::Exact && !matches!(expr, E::Variable(_)) =>
                            {
                                v11::integer_reduction(inner, expr)?;
                            }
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

pub(super) fn column<'a>(
    g: &'a G,
    v: &Variable,
) -> Result<impl Iterator<Item = Option<&'a GroundTerm>>> {
    let G::Values {
        variables,
        bindings,
    } = g
    else {
        return Err(NO);
    };
    let index = variables.iter().position(|var| var == v).ok_or(NO)?;
    Ok(bindings
        .iter()
        .map(move |r| r.get(index).and_then(Option::as_ref)))
}

fn integer(l: &oxrdf::Literal) -> Option<i64> {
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
        let GroundTerm::Literal(l) = term else {
            return Err(NO);
        };
        let n = integer(l).ok_or(NO)?;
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
    terms
        .flatten()
        .all(|t| matches!(t, GroundTerm::Literal(l) if ordered_key(&mut numeric, l)))
}

fn ordered_key(numeric: &mut Option<bool>, l: &oxrdf::Literal) -> bool {
    let is_integer = integer(l).is_some();
    (is_integer || l.datatype() == xsd::STRING)
        && numeric
            .replace(is_integer)
            .is_none_or(|prev| prev == is_integer)
}

// Only after check_order has proved a homogeneous domain. In particular
// never compare two integer keys after conversion to a floating point type.
pub(super) fn compare_key(a: &Option<Term>, b: &Option<Term>) -> std::cmp::Ordering {
    match (a, b) {
        (Some(Term::Literal(x)), Some(Term::Literal(y))) => match (integer(x), integer(y)) {
            (Some(m), Some(n)) => m.cmp(&n),
            _ => x.value().cmp(y.value()),
        },
        _ => a.is_some().cmp(&b.is_some()),
    }
}

// A BIND or projection can hide the input domain. Validate the actual
// keys, including when the original VALUES table was not the direct child.
pub(in crate::plan) fn check_order(rows: &[Vec<Option<Term>>]) -> Result<()> {
    let mut numeric = None;
    for row in rows {
        match row.as_slice() {
            [None] => (),
            [Some(Term::Literal(l))] if ordered_key(&mut numeric, l) => (),
            _ => return Err(NO),
        }
    }
    Ok(())
}
