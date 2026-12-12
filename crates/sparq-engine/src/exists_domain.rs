// Bounded published-SPARQL-1.1 substitution for MINUS inside EXISTS.
use super::{Bindings, Expression, Graph, GraphPattern, LocalVocab, Term, TermPattern};
use rustc_hash::FxHashMap;
use spargebra::term::Variable;

/// Selects the domain-sensitive branch without crossing unresolved scopes.
pub(super) fn required(pattern: &GraphPattern, captures: &FxHashMap<Variable, Term>) -> bool {
    let mut pending = vec![pattern];
    let mut minus = false;
    let mut structural_capture = false;
    let mut non_ground_capture = false;
    while let Some(p) = pending.pop() {
        match p {
            GraphPattern::Bgp { patterns } => {
                if patterns.iter().any(|p| {
                    matches!(p.subject, TermPattern::Triple(_))
                        || matches!(p.object, TermPattern::Triple(_))
                }) {
                    return false;
                }
            }
            GraphPattern::Distinct { inner } => {
                // A projected set can act as a relation. Restrict its exposed
                // endpoints after evaluating its independent subquery scope.
                let GraphPattern::Project { variables, inner } = inner.as_ref() else {
                    return false;
                };
                if variables.iter().any(|v| captures.contains_key(v)) {
                    let mut certain = rustc_hash::FxHashSet::default();
                    super::certain_vars(inner, &mut certain);
                    if variables
                        .iter()
                        .any(|v| captures.contains_key(v) && !certain.contains(v))
                    {
                        return false;
                    }
                }
            }
            GraphPattern::Minus { left, right } => {
                minus = true;
                pending.extend([left.as_ref(), right.as_ref()]);
            }
            GraphPattern::Join { left, right } | GraphPattern::Union { left, right } => {
                pending.extend([left.as_ref(), right.as_ref()]);
            }
            GraphPattern::Filter { expr, inner } => {
                // EXISTS over the unit relation is itself a zero-column test.
                // Its nested evaluation handles any inherited captures separately.
                if matches!(expr, Expression::Exists(_))
                    && matches!(inner.as_ref(), GraphPattern::Bgp { patterns } if patterns.is_empty())
                {
                    continue;
                }
                if !expression_admitted(expr, captures) {
                    return false;
                }
                pending.push(inner);
            }
            // Other projection, graph, path and variable-only scopes retain
            // their existing evaluation.
            _ => return false,
        }
        if matches!(p, GraphPattern::Bgp { .. } | GraphPattern::Distinct { .. }) {
            p.on_in_scope_variable(|v| {
                if let Some(term) = captures.get(v) {
                    structural_capture = true;
                    non_ground_capture |= !matches!(term, Term::NamedNode(_) | Term::Literal(_));
                }
            });
        }
    }
    // Keep undefined blank substitution and unsupported algebra on the existing
    // native practical path. The proved profile excludes those combinations.
    minus && structural_capture && !non_ground_capture
}

fn expression_admitted(expr: &Expression, captures: &FxHashMap<Variable, Term>) -> bool {
    use Expression as E;
    let mut pending = vec![expr];
    while let Some(e) = pending.pop() {
        match e {
            E::Exists(_) => return false,
            E::Bound(v) if captures.contains_key(v) => return false,
            E::Variable(v)
                if captures
                    .get(v)
                    .is_some_and(|term| !matches!(term, Term::NamedNode(_) | Term::Literal(_))) =>
            {
                return false;
            }
            E::NamedNode(_) | E::Literal(_) | E::Variable(_) | E::Bound(_) => {}
            E::Or(a, b)
            | E::And(a, b)
            | E::Equal(a, b)
            | E::SameTerm(a, b)
            | E::Greater(a, b)
            | E::GreaterOrEqual(a, b)
            | E::Less(a, b)
            | E::LessOrEqual(a, b)
            | E::Add(a, b)
            | E::Subtract(a, b)
            | E::Multiply(a, b)
            | E::Divide(a, b) => pending.extend([a.as_ref(), b.as_ref()]),
            E::UnaryPlus(e) | E::UnaryMinus(e) | E::Not(e) => pending.push(e),
            E::If(a, b, c) => pending.extend([a.as_ref(), b.as_ref(), c.as_ref()]),
            E::In(e, args) => {
                pending.push(e);
                pending.extend(args.iter());
            }
            E::Coalesce(args) | E::FunctionCall(_, args) => pending.extend(args.iter()),
        }
    }
    true
}

/// Evaluate a projected set inside its own scope before restricting its outputs.
pub(super) fn eval_projected_set(
    graph: &Graph,
    local: &mut LocalVocab,
    pattern: &GraphPattern,
) -> Result<Bindings, String> {
    let captures = std::mem::take(&mut local.correlation);
    local.substitute_exists_domains = false;
    let result = super::eval_modified(graph, local, pattern);
    local.substitute_exists_domains = true;
    local.correlation = captures;
    result
}

/// Shortcuts that bypass the BGP evaluator must also check hidden captures.
/// A subquery can project away a variable before its caller sees any rows.
pub(super) fn uses_capture(local: &LocalVocab, pattern: &GraphPattern) -> bool {
    local.correlation.keys().any(|v| super::pattern_has_var(pattern, v))
}

/// Match captured RDF terms before a parent can consume the bindings.
/// Only the domain-sensitive MINUS path also removes the captured columns.
pub(super) fn restrict(graph: &Graph, local: &LocalVocab, mut bindings: Bindings) -> Bindings {
    let captured: Vec<_> = bindings
        .vars
        .iter()
        .enumerate()
        .filter_map(|(column, variable)| {
            local.correlation.get(variable).map(|term| {
                (
                    column,
                    graph.id_of(term).or_else(|| local.ids.get(term).copied()),
                )
            })
        })
        .collect();
    if captured.is_empty() {
        return bindings;
    }
    // Captured columns are always bound in eligible leaves. UNION can introduce
    // UNBOUND only after each branch has been restricted.
    bindings.rows.retain(|row| {
        captured
            .iter()
            .all(|&(column, expected)| expected == Some(row[column]))
    });
    if !local.substitute_exists_domains {
        return bindings;
    }
    let remaining: Vec<_> = bindings
        .vars
        .iter()
        .filter(|v| !local.correlation.contains_key(*v))
        .cloned()
        .collect();
    // Projection preserves multiplicities and repairs sorted-column metadata.
    super::project_bindings(bindings, &remaining)
}
