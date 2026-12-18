//! Parse once, expose every BGP binding to trace the contributing facts,
//! then apply FILTER and the requested projection. On the verifier
//! side a hidden FILTER is a lookup in the verified range relation.
use crate::range::{Bounds, Kind};
use crate::{Answer, Error, Fact, Result, View};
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

enum Form {
    Ask,
    Select {
        variables: Vec<Variable>,
        distinct: bool,
    },
}

pub(crate) struct Plan {
    form: Form,
    bgp: PreparedQuery,
    patterns: Vec<[TermPattern; 3]>,
    pub ranges: BTreeMap<Variable, Bounds>,
}

impl Plan {
    pub fn parse(text: &str) -> Result<Self> {
        let (query, versions) = SparqlParser::new()
            .parse_query_with_versions(text)
            .map_err(|_| Error::UnsupportedQuery)?;
        let (form, mut pattern) = match query {
            Query::Ask {
                dataset: None,
                pattern,
                ..
            } => {
                // Strip just the implicit ASK projection, never a subquery.
                let inner = match pattern {
                    Pattern::Project { inner, .. } => *inner,
                    other => other,
                };
                (Form::Ask, inner)
            }
            Query::Select {
                dataset: None,
                pattern,
                ..
            } => {
                let (distinct, pattern) = match pattern {
                    Pattern::Distinct { inner } => (true, *inner),
                    other => (false, other),
                };
                let Pattern::Project { variables, inner } = pattern else {
                    return Err(Error::UnsupportedQuery);
                };
                (
                    Form::Select {
                        variables,
                        distinct,
                    },
                    *inner,
                )
            }
            _ => return Err(Error::UnsupportedQuery),
        };
        let mut ranges = BTreeMap::new();
        while let Pattern::Filter { expr, inner } = pattern {
            filters(&expr, &mut ranges)?;
            pattern = *inner;
        }
        let mut triples = match pattern {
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
        for triple in &triples {
            for part in [
                &triple.subject,
                &triple.predicate.clone().into(),
                &triple.object,
            ] {
                match part {
                    TermPattern::NamedNode(_)
                    | TermPattern::Literal(_)
                    | TermPattern::BlankNode(_) => (),
                    TermPattern::Variable(v) => {
                        if !variables.contains(v) {
                            variables.push(v.clone());
                        }
                    }
                    _ => return Err(Error::UnsupportedQuery),
                }
            }
        }
        if ranges.keys().any(|v| !variables.contains(v))
            || matches!(&form, Form::Select { variables: projected, .. }
                if projected.iter().any(|v| !variables.contains(v)))
        {
            return Err(Error::UnsupportedQuery);
        }
        // Query blank nodes are existential variables, including the intermediate
        // nodes of fixed sequences lowered by the parser. Keep them out of SELECT *.
        let mut anonymous = HashMap::new();
        let mut patterns = Vec::new();
        for triple in &mut triples {
            for part in [&mut triple.subject, &mut triple.object] {
                if let TermPattern::BlankNode(node) = part {
                    let var = anonymous.entry(node.clone()).or_insert_with(|| {
                        let v = (variables.len()..)
                            .map(|i| Variable::new_unchecked(format!("zkrdf_{i}")))
                            .find(|v| !variables.contains(v))
                            .expect("finite variable list");
                        variables.push(v.clone());
                        v
                    });
                    *part = TermPattern::Variable(var.clone());
                }
            }
            patterns.push([
                triple.subject.clone(),
                triple.predicate.clone().into(),
                triple.object.clone(),
            ]);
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
            form,
            bgp,
            patterns,
            ranges,
        })
    }

    pub fn evaluate(&self, facts: Vec<Fact>, claims: &Claims) -> Result<Vec<Row>> {
        let mut graph = Graph::new();
        graph
            .apply_delta(&facts, &[])
            .map_err(|_| Error::Evaluation)?;
        let signed: HashSet<_> = facts.into_iter().collect();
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
                if !self
                    .patterns
                    .iter()
                    .all(|p| signed.contains(&substitute(p, &row)))
                {
                    return Err(Error::Evaluation);
                }
                rows.push(row);
            }
        }
        // One witness suffices for each DISTINCT answer. Discard the others
        // before tracing origins, choosing issuers or generating range proofs.
        if let Form::Select {
            variables,
            distinct: true,
        } = &self.form
        {
            let mut keys = HashSet::new();
            rows.retain(|row| {
                keys.insert(variables.iter().map(|v| row[v].clone()).collect::<Vec<_>>())
            });
        }
        Ok(rows)
    }

    pub fn check_result(&self, result: &Answer, max_size: usize) -> Result<()> {
        match (&self.form, result) {
            (Form::Ask, Answer::Ask(true)) => Ok(()),
            (
                Form::Select { variables, .. },
                Answer::Select {
                    variables: names,
                    rows,
                },
            ) if variables
                .iter()
                .map(Variable::as_str)
                .eq(names.iter().map(String::as_str)) =>
            {
                if rows.len() > max_size {
                    return Err(Error::Capacity);
                }
                Ok(())
            }
            _ => Err(Error::WrongAnswer),
        }
    }

    pub fn answer(&self, rows: &[Row], view: Option<&[View]>) -> Result<Answer> {
        let Form::Select {
            variables,
            distinct,
        } = &self.form
        else {
            return if rows.is_empty() {
                Err(Error::FalseAsk)
            } else {
                Ok(Answer::Ask(true))
            };
        };
        if rows.is_empty() {
            return Err(Error::NoSolutions);
        }
        let mut projected = Vec::with_capacity(rows.len());
        for row in rows {
            let mut cells = Vec::with_capacity(variables.len());
            for var in variables {
                let value = row.get(var).ok_or(Error::WrongAnswer)?;
                if !matches!(value, Term::NamedNode(_) | Term::Literal(_)) {
                    return Err(Error::WrongAnswer);
                }
                cells.push(value.clone());
            }
            projected.push(cells);
        }
        // The two graphs can enumerate solutions in different orders.
        projected.sort_by_cached_key(|r| r.iter().map(ToString::to_string).collect::<Vec<_>>());
        if let Some(view) = view {
            if !distinct && projected.windows(2).any(|p| p[0] == p[1]) {
                self.check_multiplicity(rows, view, variables)?;
            }
        }
        Ok(Answer::Select {
            variables: variables.iter().map(|v| v.as_str().to_owned()).collect(),
            rows: projected,
        })
    }

    // Equal placeholders prove equality. Different labels alone do not prove
    // inequality. Distinct signed positions in ONE deduplicated credential do,
    // as do different public terms. Keep only pattern columns whose matches
    // cannot coalesce when the hidden terms are restored. Their joint key must
    // still distinguish every solution before projecting a bag.
    fn check_multiplicity(
        &self,
        rows: &[Row],
        view: &[View],
        projected: &[Variable],
    ) -> Result<()> {
        let mut sources = HashMap::<&Fact, u8>::new();
        for (index, graph) in view.iter().enumerate() {
            for fact in graph.statements.iter().flatten() {
                *sources.entry(fact).or_default() |= 1 << index;
            }
        }
        let mut certified: Vec<_> = projected.iter().collect();
        for pattern in &self.patterns {
            let facts: HashSet<_> = rows.iter().map(|row| substitute(pattern, row)).collect();
            let facts: Vec<_> = facts.into_iter().collect();
            if facts.iter().enumerate().all(|(i, a)| {
                facts[..i].iter().all(|b| {
                    sources[a] & sources[b] != 0
                        || a.iter().zip(b).any(|(x, y)| {
                            x != y
                                && !matches!(x, Term::BlankNode(_))
                                && !matches!(y, Term::BlankNode(_))
                        })
                })
            }) {
                for part in pattern {
                    if let TermPattern::Variable(v) = part {
                        certified.push(v);
                    }
                }
            }
        }
        let mut seen = HashSet::new();
        if rows
            .iter()
            .all(|row| seen.insert(certified.iter().map(|&v| &row[v]).collect::<Vec<_>>()))
        {
            Ok(())
        } else {
            Err(Error::ResultNotProvable)
        }
    }

    // Resolve origins by substituting each full solution into every pattern.
    // A term needed visibly anywhere stays visible throughout this view.
    pub fn origins(&self, rows: &[Row]) -> (HashSet<Fact>, HashSet<Term>) {
        let mut used = HashSet::new();
        let mut visible = HashSet::new();
        for row in rows {
            if let Form::Select { variables, .. } = &self.form {
                visible.extend(variables.iter().map(|v| row[v].clone()));
            }
            for pattern in &self.patterns {
                let fact = substitute(pattern, row);
                for (part, value) in pattern.iter().zip(&fact) {
                    if !matches!(part, TermPattern::Variable(_)) {
                        visible.insert(value.clone());
                    }
                }
                visible.insert(fact[1].clone());
                used.insert(fact);
            }
        }
        (used, visible)
    }
}

fn substitute(pattern: &[TermPattern; 3], row: &Row) -> Fact {
    pattern.each_ref().map(|part| match part {
        TermPattern::Variable(v) => row[v].clone(),
        _ => Term::try_from(part.clone()).expect("admitted constant"),
    })
}
