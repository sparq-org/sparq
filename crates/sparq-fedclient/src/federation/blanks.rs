//! Which blank nodes a query may compare.
//!
//! A blank node has a name only inside one answer. Two answers of one source can hold the same
//! node under two names, and nobody can tell. So a step that compares such nodes has no known
//! result: a join, DISTINCT, GROUP BY or `=`. Nodes of different sources are always different,
//! and names from the same answer can be compared.

use super::algebra::{children, exists, expressions, operands, reads, scope};
use super::table_id;
use crate::operators::blank_origin;
use oxrdf::{NamedOrBlankNode, Term, Variable};
use spargebra::algebra::{AggregateExpression, Expression as E, GraphPattern as G};
use std::collections::{BTreeSet, HashMap};

/// The answers that the blank nodes of each variable come from, as (answer, source).
pub(super) type Origins = HashMap<Variable, BTreeSet<(usize, usize)>>;

pub(super) struct Conflict;

pub(super) fn note(term: &Term, origins: &mut BTreeSet<(usize, usize)>) {
    match term {
        Term::BlankNode(b) => origins.extend(blank_origin(b.as_str())),
        Term::Triple(t) => {
            if let NamedOrBlankNode::BlankNode(b) = &t.subject {
                origins.extend(blank_origin(b.as_str()));
            }
            note(&t.object, origins);
        }
        _ => {}
    }
}

/// Origins of the tables that stand for parts of the query, and of the patterns in EXISTS.
pub(super) struct Blanks<'a> {
    pub tables: HashMap<usize, &'a Origins>,
    pub patterns: &'a HashMap<G, Origins>,
}

impl Blanks<'_> {
    /// The origins of the variables of `g`, or a conflict if evaluating it would compare the
    /// blank nodes of two answers. In an EXISTS, `outer` are those of the solutions around it.
    pub fn check(&self, g: &G, outer: &Origins) -> Result<Origins, Conflict> {
        if let Some(id) = table_id(g) {
            return Ok(self.tables.get(&id).copied().cloned().unwrap_or_default());
        }
        if let Some(origins) = self.patterns.get(g) {
            if origins.iter().any(|(v, a)| meet(a, outer.get(v))) {
                return Err(Conflict);
            }
            return Ok(origins.clone());
        }
        let mut parts = Vec::new();
        for child in children(g) {
            parts.push(self.check(child, outer)?);
        }
        let mut parts = parts.into_iter();
        let mut out = parts.next().unwrap_or_default();
        if let Some(other) = parts.next() {
            let union = matches!(g, G::Union { .. });
            if !union && out.iter().any(|(v, a)| meet(a, other.get(v))) {
                return Err(Conflict);
            }
            if !matches!(g, G::Minus { .. }) {
                merge(&mut out, other);
            }
        }
        let mut known = outer.clone();
        merge(&mut known, out.clone());
        for e in expressions(g) {
            self.compare(e, &known)?;
            for inner in exists(e) {
                self.check(inner, &known)?;
            }
        }
        let mixed = |v: &Variable| out.get(v).is_some_and(|a| meet(a, Some(a)));
        match g {
            G::Distinct { .. } if out.keys().any(mixed) => return Err(Conflict),
            G::Extend {
                variable,
                expression,
                ..
            } => {
                let origins = of(expression, &out);
                out.insert(variable.clone(), origins);
            }
            G::Group {
                inner,
                variables,
                aggregates,
            } => {
                let distinct = aggregates.iter().flat_map(|(_, a)| match a {
                    AggregateExpression::CountSolutions { distinct: true } => scope(inner),
                    AggregateExpression::FunctionCall {
                        expr,
                        distinct: true,
                        ..
                    } => reads(expr).into_iter().collect(),
                    _ => vec![],
                });
                if variables.iter().any(mixed) || distinct.into_iter().any(|v| mixed(&v)) {
                    return Err(Conflict);
                }
                let mut groups: Origins = HashMap::new();
                for v in variables {
                    groups.insert(v.clone(), out.get(v).cloned().unwrap_or_default());
                }
                for (v, a) in aggregates {
                    if let AggregateExpression::FunctionCall { expr, .. } = a {
                        groups.insert(v.clone(), of(expr, &out));
                    }
                }
                out = groups;
            }
            G::Project { variables, .. } => out.retain(|v, _| variables.contains(v)),
            _ => {}
        }
        Ok(out)
    }

    fn compare(&self, e: &E, known: &Origins) -> Result<(), Conflict> {
        let compared = match e {
            E::Equal(..) | E::SameTerm(..) | E::In(..) => operands(e),
            _ => vec![],
        };
        if let Some((first, rest)) = compared.split_first() {
            let first = of(first, known);
            if rest.iter().any(|e| meet(&first, Some(&of(e, known)))) {
                return Err(Conflict);
            }
        }
        operands(e).into_iter().try_for_each(|e| self.compare(e, known))
    }
}

/// A conflict if these variables have blank nodes of two answers of one source.
pub(super) fn one_graph(known: &Origins, vars: &[Variable]) -> Result<(), Conflict> {
    let all: BTreeSet<_> = vars.iter().filter_map(|v| known.get(v)).flatten().copied().collect();
    if meet(&all, Some(&all)) {
        return Err(Conflict);
    }
    Ok(())
}

/// The origins of all variables that `e` reads.
fn of(e: &E, known: &Origins) -> BTreeSet<(usize, usize)> {
    let vars = reads(e).into_iter();
    vars.filter_map(|v| known.get(&v)).flatten().copied().collect()
}

/// Whether the two sets have different answers of one source.
fn meet(a: &BTreeSet<(usize, usize)>, b: Option<&BTreeSet<(usize, usize)>>) -> bool {
    let differ = |x: &(usize, usize), y: &(usize, usize)| x.1 == y.1 && x.0 != y.0;
    b.is_some_and(|b| a.iter().any(|x| b.iter().any(|y| differ(x, y))))
}

pub(super) fn merge(into: &mut Origins, from: Origins) {
    for (v, origins) in from {
        into.entry(v).or_default().extend(origins);
    }
}

#[cfg(test)]
mod tests {
    use super::super::algebra::tests::query;
    use super::*;

    /// `?x` has blank nodes of two answers of one source, `?y` of one answer.
    #[test]
    fn names_of_two_answers_are_not_compared() {
        let origins = |answers: &[(usize, usize)]| answers.iter().copied().collect();
        let known: Origins = HashMap::from([
            (Variable::new_unchecked("x"), origins(&[(0, 0), (1, 0)])),
            (Variable::new_unchecked("y"), origins(&[(0, 0), (2, 1)])),
        ]);
        let blanks = Blanks {
            tables: HashMap::from([(7, &known)]),
            patterns: &HashMap::new(),
        };
        for (text, fine) in [
            ("SELECT * { TABLE }", true),
            ("SELECT DISTINCT * { TABLE }", false),
            ("SELECT DISTINCT ?x { TABLE }", false),
            ("SELECT DISTINCT ?y { TABLE }", true),
            ("SELECT DISTINCT ?z { TABLE BIND(?x AS ?z) }", false),
            ("SELECT DISTINCT ?z { TABLE BIND(?y AS ?z) }", true),
            ("SELECT (COUNT(*) AS ?n) { TABLE }", true),
            ("SELECT (COUNT(DISTINCT *) AS ?n) { TABLE }", false),
            ("SELECT (COUNT(DISTINCT ?x) AS ?n) { TABLE }", false),
            ("SELECT (COUNT(DISTINCT ?y) AS ?n) { TABLE }", true),
            ("SELECT (COUNT(?x) AS ?n) { TABLE }", true),
            ("SELECT ?x (COUNT(*) AS ?n) { TABLE } GROUP BY ?x", false),
            ("SELECT ?y (COUNT(*) AS ?n) { TABLE } GROUP BY ?y", true),
            ("SELECT * { TABLE FILTER(?x = ?y) }", false),
            ("SELECT * { TABLE FILTER(?y = ?y) }", true),
            ("SELECT * { TABLE FILTER(?x != 1) }", true),
        ] {
            let table = format!("SERVICE <{}7> {{ VALUES (?x ?y) {{}} }}", super::super::TABLE);
            let g = query(&text.replace("TABLE", &table));
            assert_eq!(blanks.check(&g, &Origins::new()).is_ok(), fine, "{text}");
        }
    }
}
