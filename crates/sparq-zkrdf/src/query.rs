//! Parse once, expose every BGP binding to trace the contributing facts,
//! then apply FILTER, projection and DISTINCT in that order. On the verifier
//! side a hidden FILTER is a lookup in the verified range relation.
use crate::range::{Bounds, Kind};
use crate::{Answer, Error, Fact, Result};
use oxrdf::{vocab::xsd, BlankNode, Literal, Term, Variable};
use oxsdatatypes::Date;
use spargebra::algebra::{Expression as Expr, GraphPattern as Pattern};
use spargebra::term::TermPattern;
use spargebra::{Query, SparqlParser};
use sparq_core::Graph;
use sparq_engine::{query_prepared_with_budget, PreparedQuery, QueryBudget};
use std::collections::{BTreeMap, HashMap, HashSet};

pub(crate) type Row = HashMap<Variable, Term>;
pub(crate) type Claims = HashSet<(BlankNode, Variable)>;

pub(crate) fn number(lit: &Literal) -> Option<(Kind, i64)> {
    let value = lit.value();
    match lit.datatype() {
        t if t == xsd::INTEGER => {
            let x: i64 = value.parse().ok()?;
            (x.to_string() == value).then_some((Kind::Integer, x))
        }
        t if t == xsd::DATE && value.len() == 10 => {
            let date: Date = value.parse().ok()?;
            if date.year() <= 0 || date.timezone().is_some() || date.to_string() != value {
                return None;
            }
            Some((
                Kind::Date,
                date.checked_sub("1970-01-01".parse::<Date>().ok()?)?.days(),
            ))
        }
        _ => None,
    }
}

// SPARQL parses the leading sign in comparisons as a unary operator.
// Parse the signed lexical form as a whole, including i64::MIN.
fn constant(expr: &Expr) -> Option<(Kind, i64)> {
    match expr {
        Expr::Literal(lit) => number(lit),
        Expr::UnaryMinus(inner) | Expr::UnaryPlus(inner) => {
            let Expr::Literal(lit) = &**inner else {
                return None;
            };
            if lit.datatype() != xsd::INTEGER || !lit.value().bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let sign = if matches!(expr, Expr::UnaryMinus(_)) {
                "-"
            } else {
                ""
            };
            Some((
                Kind::Integer,
                format!("{sign}{}", lit.value()).parse().ok()?,
            ))
        }
        _ => None,
    }
}

fn filters(expr: &Expr, ranges: &mut BTreeMap<Variable, Bounds>) -> Result<()> {
    let (left, right, lower, strict) = match expr {
        Expr::And(a, b) => {
            filters(a, ranges)?;
            return filters(b, ranges);
        }
        Expr::Greater(a, b) => (a, b, true, true),
        Expr::GreaterOrEqual(a, b) | Expr::Equal(a, b) => (a, b, true, false),
        Expr::Less(a, b) => (a, b, false, true),
        Expr::LessOrEqual(a, b) => (a, b, false, false),
        Expr::Not(_) | Expr::Exists(_) => return Err(Error::AbsenceDependent),
        _ => return Err(Error::UnsupportedComparison),
    };
    let (var, literal, lower) = match (&**left, &**right) {
        (Expr::Variable(v), l) => (v, l, lower),
        (l, Expr::Variable(v)) => (v, l, !lower),
        _ => return Err(Error::UnsupportedComparison),
    };
    let (kind, x) = constant(literal).ok_or(Error::UnsupportedComparison)?;
    let range = ranges.entry(var.clone()).or_insert(Bounds {
        kind,
        lo: i64::MIN,
        hi: i64::MAX,
    });
    if range.kind != kind {
        return Err(Error::UnsupportedComparison);
    }
    if lower || matches!(expr, Expr::Equal(..)) {
        range.lo = range.lo.max(
            x.checked_add(i64::from(strict))
                .ok_or(Error::UnsupportedComparison)?,
        );
    }
    if !lower || matches!(expr, Expr::Equal(..)) {
        range.hi = range.hi.min(
            x.checked_sub(i64::from(strict))
                .ok_or(Error::UnsupportedComparison)?,
        );
    }
    if range.lo > range.hi {
        return Err(Error::UnsupportedComparison);
    }
    Ok(())
}

pub(crate) struct Plan {
    bgp: PreparedQuery,
    patterns: Vec<[TermPattern; 3]>,
    project: Option<Vec<Variable>>,
    distinct: bool,
    pub ranges: BTreeMap<Variable, Bounds>,
}

impl Plan {
    pub fn parse(text: &str) -> Result<Self> {
        let (query, versions) = SparqlParser::new()
            .parse_query_with_versions(text)
            .map_err(|_| Error::UnsupportedQuery)?;
        let (mut pattern, ask) = match query {
            Query::Select {
                dataset: None,
                pattern,
                ..
            } => (pattern, false),
            Query::Ask {
                dataset: None,
                pattern,
                ..
            } => (pattern, true),
            _ => return Err(Error::UnsupportedQuery),
        };
        let distinct = matches!(pattern, Pattern::Distinct { .. });
        if let Pattern::Distinct { inner } = pattern {
            pattern = *inner;
        }
        let project = if let Pattern::Project { inner, variables } = pattern {
            pattern = *inner;
            (!ask).then_some(variables)
        } else if ask {
            None
        } else {
            return Err(Error::UnsupportedQuery);
        };
        let mut ranges = BTreeMap::new();
        while let Pattern::Filter { expr, inner } = pattern {
            filters(&expr, &mut ranges)?;
            pattern = *inner;
        }
        let triples = match pattern {
            Pattern::Bgp { patterns } if !patterns.is_empty() => patterns,
            Pattern::Minus { .. } => return Err(Error::AbsenceDependent),
            Pattern::Group { .. } => return Err(Error::Aggregate),
            Pattern::Extend { mut inner, .. } => {
                while let Pattern::Extend { inner: next, .. } = *inner {
                    inner = next;
                }
                return Err(if matches!(*inner, Pattern::Group { .. }) {
                    Error::Aggregate
                } else {
                    Error::UnsupportedQuery
                });
            }
            _ => return Err(Error::UnsupportedQuery),
        };
        let mut variables = Vec::new();
        let mut patterns = vec![];
        for triple in &triples {
            let parts = [
                triple.subject.clone(),
                triple.predicate.clone().into(),
                triple.object.clone(),
            ];
            for part in &parts {
                match part {
                    TermPattern::NamedNode(_) | TermPattern::Literal(_) => (),
                    TermPattern::Variable(v) => {
                        if !variables.contains(v) {
                            variables.push(v.clone());
                        }
                    }
                    _ => return Err(Error::UnsupportedQuery),
                }
            }
            patterns.push(parts);
        }
        if project
            .iter()
            .flatten()
            .chain(ranges.keys())
            .any(|v| !variables.contains(v))
        {
            return Err(Error::UnsupportedQuery);
        }
        let bgp = PreparedQuery::from_query_with_versions(
            Query::Select {
                dataset: None,
                base_iri: None,
                pattern: Pattern::Project {
                    inner: Box::new(Pattern::Bgp { patterns: triples }),
                    variables,
                },
            },
            versions,
        )
        .map_err(|_| Error::UnsupportedQuery)?;
        Ok(Self {
            bgp,
            patterns,
            project,
            distinct,
            ranges,
        })
    }

    pub fn evaluate(&self, facts: Vec<Fact>, claims: &Claims) -> Result<Vec<Row>> {
        let mut graph = Graph::new();
        graph
            .apply_delta(&facts, &[])
            .map_err(|_| Error::Evaluation)?;
        let budget = QueryBudget {
            max_rows: Some(100_000),
            ..QueryBudget::unlimited()
        };
        let result = query_prepared_with_budget(&graph, &self.bgp, &budget)
            .map_err(|_| Error::Evaluation)?;
        let mut rows = vec![];
        for terms in result.rows {
            let row: Row = result
                .vars
                .iter()
                .cloned()
                .zip(terms)
                .map(|(var, term)| Ok((var, term.ok_or(Error::Evaluation)?)))
                .collect::<Result<_>>()?;
            let mut matches = true;
            for (var, bounds) in &self.ranges {
                matches &= match row.get(var) {
                    Some(Term::BlankNode(node)) => claims.contains(&(node.clone(), var.clone())),
                    Some(Term::Literal(lit)) => {
                        let (kind, value) = number(lit).ok_or(Error::UnsupportedComparison)?;
                        if bounds.kind != kind {
                            return Err(Error::UnsupportedComparison);
                        }
                        (bounds.lo..=bounds.hi).contains(&value)
                    }
                    _ => return Err(Error::UnsupportedComparison),
                };
            }
            if matches {
                rows.push(row);
            }
        }
        Ok(rows)
    }

    pub fn answer(&self, rows: &[Row]) -> Result<Answer> {
        let Some(vars) = &self.project else {
            return if rows.is_empty() {
                Err(Error::FalseAsk)
            } else {
                Ok(Answer::Ask(true))
            };
        };
        if rows.is_empty() {
            return Err(Error::NoSolutions);
        }
        let mut bindings: Vec<Vec<_>> = rows
            .iter()
            .map(|row| vars.iter().map(|v| row[v].clone()).collect())
            .collect();
        if bindings
            .iter()
            .flatten()
            .any(|t| matches!(t, Term::BlankNode(_)))
        {
            return Err(Error::InvalidProof);
        }
        bindings.sort_by_cached_key(|row| row.iter().map(ToString::to_string).collect::<Vec<_>>());
        if self.distinct {
            bindings.dedup();
        }
        Ok(Answer::Select {
            variables: vars.iter().map(|v| v.as_str().to_owned()).collect(),
            rows: bindings,
        })
    }

    // Resolve origins by substituting each full solution into every pattern.
    // A term needed visibly anywhere stays visible throughout this view.
    pub fn origins(&self, rows: &[Row]) -> (HashSet<Fact>, HashSet<Term>) {
        let mut used = HashSet::new();
        let mut visible = HashSet::new();
        for row in rows {
            for v in self.project.iter().flatten() {
                visible.insert(row[v].clone());
            }
            for pattern in &self.patterns {
                let fact = pattern.each_ref().map(|part| match part {
                    TermPattern::Variable(v) => row[v].clone(),
                    _ => {
                        let term = Term::try_from(part.clone()).expect("admitted constant");
                        visible.insert(term.clone());
                        term
                    }
                });
                visible.insert(fact[1].clone());
                used.insert(fact);
            }
        }
        (used, visible)
    }
}
