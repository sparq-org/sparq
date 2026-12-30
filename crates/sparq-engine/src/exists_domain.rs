// Captured solution terms inside EXISTS.
use super::{
    is_local, Bindings, Expression, Graph, GraphPattern, Id, LocalVocab, Term, TermPattern, NO_ID,
};
use crate::algebra_walk::{all_pattern, Visitor};
use rustc_hash::FxHashMap;
use spargebra::term::Variable;

/// Selects the domain-sensitive branch without crossing unresolved scopes.
pub(super) fn required(pattern: &GraphPattern, captures: &FxHashMap<Variable, std::sync::Arc<Term>>) -> bool {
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
            // Projection and OPTIONAL are handled by the enclosing substitution rule.
            _ => return false,
        }
        if matches!(p, GraphPattern::Bgp { .. }) {
            p.on_in_scope_variable(|v| {
                if let Some(term) = captures.get(v) {
                    structural_capture = true;
                    non_ground_capture |= !matches!(**term, Term::NamedNode(_) | Term::Literal(_));
                }
            });
        }
    }
    // Keep undefined blank substitution and unsupported algebra on the existing
    // native practical path. The proved profile excludes those combinations.
    minus && structural_capture && !non_ground_capture
}

fn expression_admitted(expr: &Expression, captures: &FxHashMap<Variable, std::sync::Arc<Term>>) -> bool {
    use Expression as E;
    let mut pending = vec![expr];
    while let Some(e) = pending.pop() {
        match e {
            E::Exists(_) => return false,
            E::Bound(v) if captures.contains_key(v) => return false,
            E::Variable(v)
                if captures
                    .get(v)
                    .is_some_and(|term| !matches!(**term, Term::NamedNode(_) | Term::Literal(_))) =>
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

/// Projection can hide a conflict, and OPTIONAL must see compatible candidates
/// before deciding whether to retain an unmatched left row.
pub(super) fn has_projection_or_optional(pattern: &GraphPattern) -> bool {
    // A nested test in e.g. FILTER or BIND shares the enclosing solution.
    // Apply the same rule to operators that produce that solution.
    struct WithoutProjectionOrOptional;
    impl Visitor for WithoutProjectionOrOptional {
        fn pattern(&mut self, p: &GraphPattern) -> bool {
            !matches!(
                p,
                GraphPattern::Project { .. } | GraphPattern::LeftJoin { .. }
            )
        }
    }
    !all_pattern(pattern, &mut WithoutProjectionOrOptional)
}

/// A DISTINCT relation such as a rewritten topology pattern can be matched
/// at its boundary only when all captured inputs are exposed, certain columns.
/// In particular a hidden input or an OPTIONAL needs substitution inside.
pub(super) fn independent_projected_set(
    pattern: &GraphPattern,
    captures: &FxHashMap<Variable, std::sync::Arc<Term>>,
    minus_operand: bool,
) -> bool {
    use GraphPattern as G;
    let G::Distinct { inner } = pattern else {
        return false;
    };
    let G::Project { variables, inner } = inner.as_ref() else {
        return false;
    };
    if !variables.iter().any(|v| captures.contains_key(v)) {
        return false;
    }
    let mut certain = rustc_hash::FxHashSet::default();
    super::certain_vars(inner, &mut certain);
    if variables
        .iter()
        .any(|v| captures.contains_key(v) && !certain.contains(v))
    {
        return false;
    }

    struct Relation<'a> {
        variables: &'a [Variable],
        captures: &'a FxHashMap<Variable, std::sync::Arc<Term>>,
        minus_operand: bool,
    }
    impl Visitor for Relation<'_> {
        fn pattern(&mut self, p: &GraphPattern) -> bool {
            match p {
                // A bound endpoint can match itself even outside the graph's node set.
                G::Path { path, .. } if super::bgp::path_nullable(path) => false,
                G::Bgp { .. } | G::Values { .. } | G::Path { .. } => {
                    let mut exposed = true;
                    p.on_in_scope_variable(|v| {
                        exposed &= !self.captures.contains_key(v) || self.variables.contains(v);
                    });
                    exposed
                }
                G::Join { .. } | G::Union { .. } | G::Filter { .. } => true,
                // A difference of paths tests links on the local endpoint.
                G::Minus { left, right } => {
                    matches!(**left, G::Path { .. }) && matches!(**right, G::Path { .. })
                }
                _ => false,
            }
        }

        fn expression(&mut self, e: &Expression) -> bool {
            // Only a projected relation directly compared by MINUS tests its
            // own domain. Elsewhere BOUND can read a hidden outer binding.
            match e {
                Expression::Exists(body) => !self
                    .captures
                    .keys()
                    .any(|v| super::antijoin::pattern_has_var(body, v)),
                Expression::Bound(_) if self.minus_operand => true,
                Expression::Variable(v) | Expression::Bound(v) => !self.captures.contains_key(v),
                _ => true,
            }
        }
    }
    all_pattern(
        inner,
        &mut Relation {
            variables,
            captures,
            minus_operand,
        },
    )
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

/// Filters exact captured terms, then removes their solution-domain columns.
pub(super) fn restrict(graph: &Graph, local: &LocalVocab, mut bindings: Bindings) -> Bindings {
    let captured: Vec<_> = bindings
        .vars
        .iter()
        .enumerate()
        .filter_map(|(column, variable)| {
            local
                .correlation
                .get(variable)
                .map(|term| (column, &**term, graph.id_of(term)))
        })
        .collect();
    if captured.is_empty() {
        return bindings;
    }
    bindings.retain_rows(|row| {
        captured
            .iter()
            .all(|&(column, term, id)| compatible_cell(local, row[column], term, id))
    });
    let remaining: Vec<_> = bindings
        .vars
        .iter()
        .filter(|v| !local.correlation.contains_key(*v))
        .cloned()
        .collect();
    // Projection preserves multiplicities and repairs sorted-column metadata.
    super::project_bindings(bindings, &remaining)
}

pub(super) fn compatible_cell(local: &LocalVocab, actual: Id, term: &Term, id: Option<Id>) -> bool {
    actual == NO_ID
        || if is_local(actual) {
            local.term(actual) == term
        } else {
            id == Some(actual)
        }
}
