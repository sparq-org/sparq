//! **(d) OPTIONAL with a condition that needs it.** `FILTER(?y > 1)` removes every solution
//! without `?y`. If only the `OPTIONAL` below it can bind `?y`, the solutions that find no
//! match there never pass, so the `OPTIONAL` is an ordinary join. The planner can then start
//! with its patterns and use the condition to read less of them.
//!
//! The same holds for the condition of an outer `OPTIONAL` and the ones in its group.

use super::join;
use super::constants::truth;
use super::unused::{calls_out, pattern_calls_out, variables, Each};
use crate::algebra_walk::all_expr;
use oxrdf::Variable;
use rustc_hash::FxHashMap;
use spargebra::algebra::{Expression, Function, GraphPattern};
use spargebra::term::NamedNodePattern;

#[cfg(test)]
mod tests;

/// The limits keep the time of a rewrite in line with the length of the query.
/// Conditions with more variables are left alone,
const MAX_VARIABLES: usize = 16;
/// so are patterns with more parts,
const MAX_PARTS: usize = 10_000;
/// and so are the `OPTIONAL`s after this number of them.
const MAX_OPTIONALS: usize = 64;

/// Some of the variables of the condition, by their position.
type Set = u16;

/// The pattern below a condition, with a join in place of each `OPTIONAL` whose match the
/// condition needs. `None` if there is none. `other` is a pattern whose solutions are joined
/// with those of `pattern` before the condition.
pub(super) fn below(
    condition: &Expression,
    other: Option<&GraphPattern>,
    pattern: &GraphPattern,
) -> Option<GraphPattern> {
    if !has_optional(pattern) {
        return None;
    }
    let mut variables = Vec::new();
    all_expr(
        condition,
        &mut Each(|v: &Variable| {
            if !variables.contains(v) && variables.len() <= MAX_VARIABLES {
                variables.push(v.clone());
            }
        }),
    );
    if variables.len() > MAX_VARIABLES {
        return None;
    }
    let mut pass = Pass {
        condition,
        variables,
        bound: FxHashMap::default(),
        optionals: 0,
    };
    let mut parts = 0;
    let elsewhere = match other {
        Some(other) => pass.count(other, &mut parts)?,
        None => 0,
    };
    pass.count(pattern, &mut parts)?;
    let all = ((1u32 << pass.variables.len()) - 1) as Set;
    let new = pass.joined(pattern, all & !elsewhere)?;
    // Fewer solutions mean fewer calls, and a caller can see those.
    let unseen = !calls_out(condition) && !pattern_calls_out(pattern);
    unseen.then_some(new)
}

/// Whether the walk below can come to an `OPTIONAL`.
fn has_optional(p: &GraphPattern) -> bool {
    use GraphPattern as G;
    match p {
        G::LeftJoin { .. } => true,
        G::Join { left, right } | G::Union { left, right } => {
            has_optional(left) || has_optional(right)
        }
        G::Minus { left: inner, .. }
        | G::Filter { inner, .. }
        | G::Extend { inner, .. }
        | G::Graph { inner, .. }
        | G::Project { inner, .. }
        | G::Group { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner }
        | G::OrderBy { inner, .. } => has_optional(inner),
        G::Bgp { .. } | G::Path { .. } | G::Values { .. } => false,
        // The right side of LATERAL reads bindings of the left one, and a LIMIT counts all
        // solutions.
        G::Lateral { .. } | G::Slice { .. } | G::Service { .. } => false,
    }
}

struct Pass<'a> {
    condition: &'a Expression,
    variables: Vec<Variable>,
    /// Which of the variables each part of the pattern can bind.
    bound: FxHashMap<*const GraphPattern, Set>,
    /// `OPTIONAL`s looked at.
    optionals: usize,
}

impl Pass<'_> {
    fn position(&self, v: &Variable) -> Set {
        self.variables
            .iter()
            .position(|w| w == v)
            .map_or(0, |i| 1 << i)
    }

    /// Notes what the parts of the pattern can bind. `None` if there are too many of them.
    fn count(&mut self, p: &GraphPattern, parts: &mut usize) -> Option<Set> {
        use GraphPattern as G;
        let mut set = 0;
        variables(p, &mut |v| {
            *parts += 1;
            set |= self.position(v);
        });
        *parts += match p {
            G::Bgp { patterns } => patterns.len(),
            G::Values { bindings, .. } => bindings.len(),
            _ => 1,
        };
        if *parts > MAX_PARTS {
            return None;
        }
        match p {
            G::Join { left, right }
            | G::Union { left, right }
            | G::Minus { left, right }
            | G::Lateral { left, right }
            | G::LeftJoin { left, right, .. } => {
                set |= self.count(left, parts)? | self.count(right, parts)?;
            }
            G::Filter { inner, .. }
            | G::Extend { inner, .. }
            | G::Graph { inner, .. }
            | G::Project { inner, .. }
            | G::Group { inner, .. }
            | G::Distinct { inner }
            | G::Reduced { inner }
            | G::OrderBy { inner, .. }
            | G::Slice { inner, .. }
            | G::Service { inner, .. } => set |= self.count(inner, parts)?,
            G::Bgp { .. } | G::Path { .. } | G::Values { .. } => {}
        }
        self.bound.insert(std::ptr::from_ref(p), set);
        Some(set)
    }

    /// `unbound` holds variables that nothing outside the pattern can bind.
    fn joined(&mut self, p: &GraphPattern, unbound: Set) -> Option<GraphPattern> {
        use GraphPattern as G;
        if unbound == 0 {
            return None;
        }
        match p {
            G::LeftJoin {
                left,
                right,
                expression,
            } => {
                let in_left = unbound & !self.bound_in(right);
                let in_right = unbound & !self.bound_in(left);
                if !self.refuses(in_right) {
                    return self.boxed(left, in_left).map(|left| G::LeftJoin {
                        left,
                        right: right.clone(),
                        expression: expression.clone(),
                    });
                }
                let left = self.boxed(left, in_left).unwrap_or_else(|| left.clone());
                let right = self.boxed(right, in_right).unwrap_or_else(|| right.clone());
                let inner = join(*left, *right);
                Some(match expression {
                    Some(expr) => G::Filter {
                        expr: expr.clone(),
                        inner: Box::new(inner),
                    },
                    None => inner,
                })
            }
            G::Join { left, right } => {
                let in_left = unbound & !self.bound_in(right);
                let in_right = unbound & !self.bound_in(left);
                self.pair(left, in_left, right, in_right)
                    .map(|(left, right)| join(*left, *right))
            }
            // Each solution comes from one side.
            G::Union { left, right } => self
                .pair(left, unbound, right, unbound)
                .map(|(left, right)| G::Union { left, right }),
            G::Minus { left, right } => self.boxed(left, unbound).map(|left| G::Minus {
                left,
                right: right.clone(),
            }),
            G::Filter { expr, inner } => self.boxed(inner, unbound).map(|inner| G::Filter {
                expr: expr.clone(),
                inner,
            }),
            G::Extend {
                inner,
                variable,
                expression,
            } => {
                let free = unbound & !self.position(variable);
                self.boxed(inner, free).map(|inner| G::Extend {
                    inner,
                    variable: variable.clone(),
                    expression: expression.clone(),
                })
            }
            G::Graph { name, inner } => {
                let free = match name {
                    NamedNodePattern::Variable(v) => unbound & !self.position(v),
                    NamedNodePattern::NamedNode(_) => unbound,
                };
                self.boxed(inner, free).map(|inner| G::Graph {
                    name: name.clone(),
                    inner,
                })
            }
            // Others inside only have the same names.
            G::Project { inner, variables } => {
                let seen = unbound & self.positions(variables);
                self.boxed(inner, seen).map(|inner| G::Project {
                    inner,
                    variables: variables.clone(),
                })
            }
            // All solutions without a key are in groups that the condition refuses.
            G::Group {
                inner,
                variables,
                aggregates,
            } => {
                let keys = unbound & self.positions(variables);
                self.boxed(inner, keys).map(|inner| G::Group {
                    inner,
                    variables: variables.clone(),
                    aggregates: aggregates.clone(),
                })
            }
            G::Distinct { inner } => self
                .boxed(inner, unbound)
                .map(|inner| G::Distinct { inner }),
            G::Reduced { inner } => self.boxed(inner, unbound).map(|inner| G::Reduced { inner }),
            G::OrderBy { inner, expression } => {
                self.boxed(inner, unbound).map(|inner| G::OrderBy {
                    inner,
                    expression: expression.clone(),
                })
            }
            G::Bgp { .. } | G::Path { .. } | G::Values { .. } => None,
            G::Lateral { .. } | G::Slice { .. } | G::Service { .. } => None,
        }
    }

    fn boxed(&mut self, p: &GraphPattern, unbound: Set) -> Option<Box<GraphPattern>> {
        self.joined(p, unbound).map(Box::new)
    }

    fn pair(
        &mut self,
        left: &GraphPattern,
        in_left: Set,
        right: &GraphPattern,
        in_right: Set,
    ) -> Option<(Box<GraphPattern>, Box<GraphPattern>)> {
        let (l, r) = (self.boxed(left, in_left), self.boxed(right, in_right));
        if l.is_none() && r.is_none() {
            return None;
        }
        Some((
            l.unwrap_or_else(|| Box::new(left.clone())),
            r.unwrap_or_else(|| Box::new(right.clone())),
        ))
    }

    fn bound_in(&self, p: &GraphPattern) -> Set {
        self.bound[&std::ptr::from_ref(p)]
    }

    fn positions(&self, variables: &[Variable]) -> Set {
        variables.iter().fold(0, |set, v| set | self.position(v))
    }

    /// Whether the condition refuses each solution without these variables.
    fn refuses(&mut self, unbound: Set) -> bool {
        if unbound == 0 || self.optionals == MAX_OPTIONALS {
            return false;
        }
        self.optionals += 1;
        let unbound: Vec<_> = (self.variables.iter().enumerate())
            .filter(|(i, _)| unbound & 1 << i != 0)
            .map(|(_, v)| v)
            .collect();
        refuses(self.condition, &unbound)
    }
}

/// Whether the condition is false or an error for a solution without these variables.
fn refuses(e: &Expression, unbound: &[&Variable]) -> bool {
    use Expression as E;
    let refuses = |e: &Expression| refuses(e, unbound);
    let fails = |e: &Expression| fails(e, unbound);
    match e {
        E::And(a, b) => refuses(a) || refuses(b),
        E::Or(a, b) => refuses(a) && refuses(b),
        E::Bound(v) => unbound.contains(&v),
        E::Literal(_) => truth(e) == Some(false),
        E::If(a, b, c) => fails(a) || refuses(c) && (refuses(a) || refuses(b)),
        E::Coalesce(list) => list.iter().all(refuses),
        E::In(a, list) => fails(a) || list.iter().all(fails),
        _ => fails(e),
    }
}

/// Whether the expression is an error for a solution without these variables. `below`
/// leaves conditions with functions that are not from SPARQL alone.
fn fails(e: &Expression, unbound: &[&Variable]) -> bool {
    use Expression as E;
    let fails = |e: &Expression| fails(e, unbound);
    match e {
        E::NamedNode(_) | E::Literal(_) | E::Bound(_) | E::Exists(_) => false,
        E::Variable(v) => unbound.contains(&v),
        // One side can decide alone.
        E::And(a, b) | E::Or(a, b) => fails(a) && fails(b),
        E::Equal(a, b)
        | E::SameTerm(a, b)
        | E::Greater(a, b)
        | E::GreaterOrEqual(a, b)
        | E::Less(a, b)
        | E::LessOrEqual(a, b)
        | E::Add(a, b)
        | E::Subtract(a, b)
        | E::Multiply(a, b)
        | E::Divide(a, b) => fails(a) || fails(b),
        E::UnaryPlus(a) | E::UnaryMinus(a) | E::Not(a) => fails(a),
        E::In(a, list) => !list.is_empty() && (fails(a) || list.iter().all(fails)),
        E::If(a, b, c) => fails(a) || fails(b) && fails(c),
        E::Coalesce(list) => list.iter().all(fails),
        E::FunctionCall(f, args) => {
            // The flags come last. Without a value they count as none.
            let needed = match f {
                Function::Regex => 2,
                Function::Replace => 3,
                _ => args.len(),
            };
            args.iter().take(needed).any(fails)
        }
    }
}
