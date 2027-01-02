//! One spelling for equal queries, applied to the parsed algebra before
//! admission. REDUCED is DISTINCT, and a variable that the query does not name
//! gets a name from its position. The parser draws those names at random.
use super::closed::{visit_leaves, visit_variables};
use spargebra::{
    algebra::{AggregateExpression, Expression, GraphPattern as G, OrderExpression},
    term::Variable,
};
use std::collections::BTreeMap;

/// `query` is the text that `pattern` was parsed from.
pub(super) fn normalize(pattern: &mut G, query: &str) {
    let mut names = Names {
        query,
        new: BTreeMap::new(),
    };
    names.collect(pattern);
    names.rename(pattern);
}

/// A SPARQL variable name cannot contain `#`.
pub(super) fn internal(name: &str) -> bool {
    name.starts_with('#')
}

struct Names<'a> {
    query: &'a str,
    new: BTreeMap<String, Variable>,
}

impl Names<'_> {
    fn add(&mut self, old: &Variable) {
        let next = format!("#internal-{}", self.new.len());
        self.new
            .entry(old.as_str().into())
            .or_insert_with(|| Variable::new_unchecked(next));
    }

    /// Whether the parser named this grouping key.
    fn unnamed(&self, key: &Variable) -> bool {
        let name = key.as_str();
        let random = name.len() <= 32 && name.bytes().all(|b| b.is_ascii_hexdigit());
        internal(name)
            || (random
                && !['?', '$']
                    .map(|c| format!("{c}{name}"))
                    .iter()
                    .any(|n| self.query.contains(n)))
    }

    fn collect(&mut self, pattern: &mut G) {
        if let G::Reduced { inner } = pattern {
            *pattern = G::Distinct {
                inner: std::mem::take(inner),
            };
        }
        if let G::Group {
            variables,
            aggregates,
            ..
        } = pattern
        {
            for (v, _) in &*aggregates {
                self.add(v);
            }
            for v in &*variables {
                if self.unnamed(v) {
                    self.add(v);
                }
            }
        }
        children(pattern, &mut |p| self.collect(p));
    }

    fn variable(&self, v: &mut Variable) {
        if let Some(new) = self.new.get(v.as_str()) {
            *v = new.clone();
        }
    }

    fn rename(&self, pattern: &mut G) {
        match pattern {
            G::Extend { variable, .. } => self.variable(variable),
            G::Project { variables, .. } | G::Group { variables, .. } => {
                variables.iter_mut().for_each(|v| self.variable(v));
            }
            _ => (),
        }
        if let G::Group { aggregates, .. } = pattern {
            aggregates.iter_mut().for_each(|(v, _)| self.variable(v));
        }
        own_expressions(pattern, &mut |e| {
            visit_variables(e, &mut |v| self.variable(v));
        });
        children(pattern, &mut |p| self.rename(p));
    }
}

fn own_expressions(pattern: &mut G, visit: &mut impl FnMut(&mut Expression)) {
    match pattern {
        G::Filter { expr, .. }
        | G::Extend {
            expression: expr, ..
        }
        | G::LeftJoin {
            expression: Some(expr),
            ..
        } => visit(expr),
        G::OrderBy { expression, .. } => expression.iter_mut().for_each(|key| match key {
            OrderExpression::Asc(e) | OrderExpression::Desc(e) => visit(e),
        }),
        G::Group { aggregates, .. } => aggregates.iter_mut().for_each(|(_, a)| {
            if let AggregateExpression::FunctionCall { expr, .. } = a {
                visit(expr);
            }
        }),
        _ => (),
    }
}

/// Every pattern directly below this one, including the bodies of EXISTS.
fn children(pattern: &mut G, visit: &mut dyn FnMut(&mut G)) {
    match pattern {
        G::Bgp { .. } | G::Path { .. } | G::Values { .. } => (),
        G::Join { left, right }
        | G::LeftJoin { left, right, .. }
        | G::Union { left, right }
        | G::Minus { left, right } => {
            visit(left);
            visit(right);
        }
        G::Filter { inner, .. }
        | G::Graph { inner, .. }
        | G::Extend { inner, .. }
        | G::OrderBy { inner, .. }
        | G::Project { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner }
        | G::Slice { inner, .. }
        | G::Group { inner, .. }
        | G::Service { inner, .. } => visit(inner),
        #[allow(unreachable_patterns)]
        _ => (),
    }
    own_expressions(pattern, &mut |e| {
        visit_leaves(e, &mut |leaf| {
            if let Expression::Exists(body) = leaf {
                visit(body);
            }
        });
    });
}
