//! Existing exact layouts that are outside the structural native preview.
use super::*;

/// Return true for the checked unary grammar. Other constant plans must
/// independently qualify for the circuit-only table grammar. In particular,
/// LIMIT or REDUCED cannot take a MIN/MAX or a scalar call around the check.
pub(super) fn inspect(pattern: &G) -> Result<bool> {
    if admitted_shape(pattern, Profile::Exact).is_ok() {
        return Ok(true);
    }
    tables(pattern, 1)?;
    Ok(false)
}

// These operators already have bounded lowering and canonical choice rules
// in the v11 relation. Never prepare or fold this algebra on an empty graph.
fn tables(g: &G, depth: usize) -> Result<()> {
    if depth > DEPTH {
        return Err(NO);
    }
    let child = |inner| tables(inner, depth + 1);
    match g {
        G::Values { .. } => rows(g, depth, Profile::Exact).map(|_| ()),
        G::Project { inner, variables } if variables.len() <= MAX_COLUMNS => child(inner),
        G::Distinct { inner } | G::Slice { inner, .. } | G::Reduced { inner } => child(inner),
        G::Extend {
            inner,
            expression: E::Variable(_),
            ..
        } => child(inner),
        G::Extend {
            inner,
            expression: E::Literal(l),
            ..
        } if integer(l).is_some() && choice_group(inner) => child(inner),
        G::Filter {
            inner,
            expr: E::SameTerm(a, b),
        } if matches!(
            (&**a, &**b),
            (E::Variable(_), E::Literal(_)) | (E::Literal(_), E::Variable(_))
        ) && choice_group(inner) =>
        {
            child(inner)
        }
        G::Join { left, right }
        | G::Union { left, right }
        | G::Minus { left, right }
        | G::LeftJoin {
            left,
            right,
            expression: None,
        } => {
            child(left)?;
            child(right)
        }
        G::Group {
            inner, aggregates, ..
        } => {
            child(inner)?;
            for (_, agg) in aggregates {
                match agg {
                    A::CountSolutions { .. } => (),
                    A::FunctionCall {
                        name: F::Sample | F::GroupConcat { .. },
                        expr: E::Variable(v),
                        ..
                    } => {
                        // Restrict public choice to a direct inline column.
                        if !column(inner, v)?.all(|t| t.is_some()) {
                            return Err(NO);
                        }
                    }
                    A::FunctionCall { .. } if boolean_extremum(inner, agg) => (),
                    A::FunctionCall { .. } => return Err(NO),
                }
            }
            Ok(())
        }
        G::Project { .. }
        | G::Extend { .. }
        | G::LeftJoin { .. }
        | G::Bgp { .. }
        | G::Path { .. }
        | G::Graph { .. }
        | G::Filter { .. }
        | G::OrderBy { .. }
        | G::Service { .. }
        | G::Lateral { .. } => Err(NO),
    }
}

// Keep this circuit-only route local to the boolean aggregate and
// its immediate HAVING, with no general scalar or native fallback.
fn choice_group(mut g: &G) -> bool {
    if let G::Filter { inner, .. } = g {
        g = inner;
    }
    matches!(g, G::Group { inner, aggregates, .. }
        if aggregates.iter().any(|(_, a)| boolean_extremum(inner, a)))
}

// The checked v11 fold also supported SUM and AVG over integer arithmetic.
// Bound every intermediate and every possible partial sum without computing
// the answer. The engine remains responsible for evaluating the expression.
pub(super) fn integer_reduction(inner: &G, expr: &E) -> Result<()> {
    let G::Values { bindings, .. } = inner else {
        return Err(NO);
    };
    let bound = magnitude(inner, expr)?.saturating_mul(bindings.len() as u64);
    (bound <= i64::MAX as u64).then_some(()).ok_or(NO)
}

fn magnitude(inner: &G, expr: &E) -> Result<u64> {
    let literal = |l: &oxrdf::Literal| integer(l).map(i64::unsigned_abs).ok_or(NO);
    let arg = |e| magnitude(inner, e);
    let n = match expr {
        E::Literal(l) => literal(l)?,
        E::Variable(v) => column(inner, v)?.try_fold(0, |max, term| {
            let Some(GroundTerm::Literal(l)) = term else {
                return Err(NO);
            };
            Ok(max.max(literal(l)?))
        })?,
        E::Add(a, b) | E::Subtract(a, b) => arg(a)?.saturating_add(arg(b)?),
        E::Multiply(a, b) => arg(a)?.saturating_mul(arg(b)?),
        E::UnaryPlus(x) | E::UnaryMinus(x) => arg(x)?,
        _ => return Err(NO),
    };
    (n <= i64::MAX as u64).then_some(n).ok_or(NO)
}
