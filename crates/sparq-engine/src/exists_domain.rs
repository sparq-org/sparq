// Captured solution terms inside EXISTS.
use super::{is_local, Bindings, Expression, Graph, GraphPattern, Id, LocalVocab, Term, NO_ID};
use crate::algebra_walk::{all_expr, all_pattern, Visitor};
use rustc_hash::FxHashMap;
use spargebra::term::{NamedNodePattern, Variable};

/// Does the result depend on where the captured terms are put in? It does with MINUS, which
/// compares the variables of its two sides. A nested EXISTS decides for its own group.
pub(super) fn required(pattern: &GraphPattern, captures: &FxHashMap<Variable, std::sync::Arc<Term>>) -> bool {
    use GraphPattern as G;
    let mut pending = vec![pattern];
    let mut minus = false;
    let mut captured = false;
    let mut defined = true;
    while let Some(p) = pending.pop() {
        match p {
            G::Bgp { .. } | G::Path { .. } | G::Service { .. } => p.on_in_scope_variable(|v| {
                if let Some(term) = captures.get(v) {
                    captured = true;
                    defined &= is_constant(term);
                }
            }),
            G::Graph { name, inner } => {
                if let NamedNodePattern::Variable(v) = name {
                    captured |= captures.contains_key(v);
                }
                pending.push(inner);
            }
            G::Minus { left, right } => {
                minus = true;
                pending.extend([left.as_ref(), right.as_ref()]);
            }
            G::Join { left, right } | G::Union { left, right } | G::Lateral { left, right } => {
                pending.extend([left.as_ref(), right.as_ref()]);
            }
            G::Filter { expr, inner } => {
                defined &= defined_in(expr, captures);
                pending.push(inner);
            }
            // A term can't stand in the place of a variable that gets its value here.
            G::Extend { inner, variable, expression } => {
                defined &= !captures.contains_key(variable) && defined_in(expression, captures);
                pending.push(inner);
            }
            G::Values { variables, .. } => {
                defined &= !variables.iter().any(|v| captures.contains_key(v));
            }
            // Projection and OPTIONAL are handled by the enclosing substitution rule.
            _ => return false,
        }
    }
    minus && captured && defined
}

/// A blank node in a pattern is a variable, so it can't stand in the place of one.
pub(super) fn is_constant(term: &Term) -> bool {
    match term {
        Term::NamedNode(_) | Term::Literal(_) => true,
        Term::BlankNode(_) => false,
        Term::Triple(t) => !t.subject.is_blank_node() && is_constant(&t.object),
    }
}

/// Does the expression have a meaning with the captured terms in it? `BOUND(1)` has none.
fn defined_in(expr: &Expression, captures: &FxHashMap<Variable, std::sync::Arc<Term>>) -> bool {
    struct Defined<'a>(&'a FxHashMap<Variable, std::sync::Arc<Term>>);
    impl Visitor for Defined<'_> {
        fn descend(&mut self, _: &GraphPattern) -> bool {
            false
        }
        fn expression(&mut self, e: &Expression) -> bool {
            match e {
                Expression::Bound(v) => !self.0.contains_key(v),
                _ => true,
            }
        }
    }
    all_expr(expr, &mut Defined(captures))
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
