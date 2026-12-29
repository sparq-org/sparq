//! SELECT results for the credential methods. The exact guest keeps its V3 encoding.

use super::{
    CanonicalResult, CanonicalizationPolicy, Counter, check_output, select, validate_term,
};
use crate::{Rejected, RowOrder, evaluate::ordered};
use oxrdf::Term;
use spargebra::algebra::GraphPattern;
use sparq_engine::{QueryResult, canonical::row_order};
use std::{collections::BTreeMap, fmt::Write};

// Row order compares all the other cells before it compares blank labels.
// This makes each group of ties contiguous, even if it contains duplicate rows.
fn blank_tie(a: &[Option<Term>], b: &[Option<Term>]) -> bool {
    a != b
        && a.iter().zip(b).all(|(x, y)| {
            x == y || matches!((x, y), (Some(Term::BlankNode(_)), Some(Term::BlankNode(_))))
        })
}

// Order tied rows by where each of their blank nodes occurs in the table. This
// uses no label. Return false if rows still tie that differ in a node which
// occurs more than once, because only then can their order show.
fn settle_ties(rows: &mut [Vec<Option<Term>>]) -> bool {
    if !rows.windows(2).any(|w| blank_tie(&w[0], &w[1])) {
        return true;
    }
    let same_group = |a: &Vec<_>, b: &Vec<_>| a == b || blank_tie(a, b);
    let mut uses = BTreeMap::<String, Vec<(usize, usize)>>::new();
    for (group, tied) in rows.chunk_by(same_group).enumerate() {
        for row in tied {
            for (column, cell) in row.iter().enumerate() {
                if let Some(Term::BlankNode(node)) = cell {
                    uses.entry(node.as_str().to_owned())
                        .or_default()
                        .push((group, column));
                }
            }
        }
    }
    for places in uses.values_mut() {
        places.sort_unstable();
    }
    // Compare ranks, so that a node with many places costs no more than others.
    let mut nodes: Vec<_> = uses.iter().collect();
    nodes.sort_unstable_by_key(|(_, places)| *places);
    let mut ranks = BTreeMap::new();
    for (rank, equal) in nodes.chunk_by(|a, b| a.1 == b.1).enumerate() {
        for (node, places) in equal {
            ranks.insert(node.as_str(), (rank, places.len() > 1));
        }
    }
    let rank = |cell: &Option<Term>| match cell {
        Some(Term::BlankNode(node)) => ranks.get(node.as_str()).copied(),
        _ => None,
    };
    for tied in rows.chunk_by_mut(same_group) {
        tied.sort_by_cached_key(|row| row.iter().map(rank).collect::<Vec<_>>());
    }
    !rows.windows(2).any(|w| {
        let cells = || w[0].iter().zip(&w[1]);
        blank_tie(&w[0], &w[1])
            && cells().all(|(x, y)| rank(x) == rank(y))
            && cells().any(|(x, y)| x != y && rank(x).is_some_and(|(_, repeated)| repeated))
    })
}

fn parse_cell(text: &str) -> Result<Term, Rejected> {
    // oxrdf trims whitespace and descends into triple terms. Keep the parser
    // on its non-recursive paths even for a noncanonical spelling.
    if text.trim_start().starts_with("<<") {
        return Err(Rejected("triple term in SELECT result"));
    }
    text.parse().map_err(|_| Rejected("invalid SELECT cell"))
}

fn order_bag(
    mut table: QueryResult,
    policy: &CanonicalizationPolicy,
) -> Result<Vec<Vec<Option<Term>>>, Rejected> {
    table.rows.sort_unstable_by(|a, b| row_order(a, b, None));
    if settle_ties(&mut table.rows) {
        return Ok(table.rows);
    }
    // Keep V3's bounded issuer and the exact guest's source intact.
    // Its bag has the right identities but uses string order. Restore
    // terms so that only the final label comparison can change.
    let CanonicalResult::Select { rows, .. } = select(table, RowOrder::Bag, policy)? else {
        unreachable!("select always returns a table")
    };
    let mut terms = rows
        .into_iter()
        .map(|row| {
            row.iter()
                .map(|s| s.as_deref().map(parse_cell).transpose())
                .collect()
        })
        .collect::<Result<Vec<Vec<_>>, _>>()?;
    terms.sort_unstable_by(|a, b| row_order(a, b, None));
    Ok(terms)
}

/// Encode a SELECT table evaluated with [`sparq_engine::QueryBudget::canonical_answers`].
/// Pass the outer SELECT pattern. ORDER BY keeps the engine's sequence, including
/// the order of the credential's own labels on otherwise tied rows. Bags order
/// such rows by where their blank nodes occur in the table. Whole-table RDFC-1.0
/// labels break ties that this leaves between nodes occurring more than once.
/// The public labels follow first occurrence in the final table.
///
/// # Errors
/// Rejects invalid cells, inconsistent widths and exhausted encoding limits.
pub fn canonical_select(
    table: QueryResult,
    pattern: &GraphPattern,
    policy: &CanonicalizationPolicy,
) -> Result<CanonicalResult, Rejected> {
    for row in &table.rows {
        if row.len() != table.vars.len() {
            return Err(Rejected("V3 result row width"));
        }
        for term in row.iter().flatten() {
            validate_term(term)?;
        }
    }
    let variables = table.vars.iter().map(|v| v.as_str().to_owned()).collect();
    let (order, terms) = if ordered(pattern) {
        (RowOrder::Sequence, table.rows)
    } else {
        (RowOrder::Bag, order_bag(table, policy)?)
    };

    let mut labels = BTreeMap::new();
    let mut size = Counter {
        bytes: 0,
        limit: policy.max_output_bytes as usize,
    };
    let mut rows = Vec::with_capacity(terms.len());
    for row in terms {
        let mut cells = Vec::with_capacity(row.len());
        for term in row {
            let text = term.map(|term| match term {
                Term::BlankNode(node) => {
                    let next = labels.len();
                    labels
                        .entry(node.into_string())
                        .or_insert_with(|| format!("_:b{next}"))
                        .clone()
                }
                term => term.to_string(),
            });
            size.write_str(text.as_deref().unwrap_or("null"))
                .map_err(|_| Rejected("V3 result byte capacity"))?;
            cells.push(text);
        }
        rows.push(cells);
    }
    let result = CanonicalResult::Select {
        variables,
        order,
        rows,
    };
    check_output(&result, policy)?;
    Ok(result)
}

/// Check the canonical form of a credential SELECT answer without evaluating it.
/// Row order is checked for bags and for ORDER BY on projected variables. Other
/// ORDER BY conditions require the method's evidence. The order of rows that
/// differ only in blank nodes is immaterial.
///
/// # Errors
/// Rejects a non-SELECT query or incorrect projection, arity, term spelling,
/// blank node numbering or checkable order.
#[cfg(not(target_os = "zkvm"))]
pub fn check_select(
    query: &spargebra::Query,
    variables: &[String],
    rows: &[Vec<Option<String>>],
) -> Result<(), Rejected> {
    check_table(query, variables, rows, false)
}

/// As [`check_select`], for a method that declares its own order for ORDER BY
/// queries. The order of their rows is left to the method's evidence. Bags
/// still follow the canonical row order.
///
/// # Errors
/// As [`check_select`], except for the order of ORDER BY rows.
#[cfg(not(target_os = "zkvm"))]
pub fn check_select_with_method_order(
    query: &spargebra::Query,
    variables: &[String],
    rows: &[Vec<Option<String>>],
) -> Result<(), Rejected> {
    check_table(query, variables, rows, true)
}

#[cfg(not(target_os = "zkvm"))]
fn check_table(
    query: &spargebra::Query,
    variables: &[String],
    rows: &[Vec<Option<String>>],
    method_order: bool,
) -> Result<(), Rejected> {
    use spargebra::algebra::{Expression, GraphPattern as G, OrderExpression};
    use std::collections::HashMap;

    let spargebra::Query::Select { pattern, .. } = query else {
        return Err(Rejected("expected SELECT"));
    };
    let mut pattern = pattern;
    while let G::Slice { inner, .. } | G::Distinct { inner } | G::Reduced { inner } = pattern {
        pattern = inner;
    }
    // The parser expands * in code-point order and records expression aliases.
    let G::Project {
        variables: expected,
        inner,
    } = pattern
    else {
        return Err(Rejected("missing SELECT projection"));
    };
    if !expected
        .iter()
        .map(|v| v.as_str())
        .eq(variables.iter().map(String::as_str))
    {
        return Err(Rejected("wrong SELECT projection"));
    }
    let mut columns = HashMap::with_capacity(variables.len());
    for (i, name) in variables.iter().enumerate() {
        if columns.insert(name.as_str(), i).is_some() {
            return Err(Rejected("duplicate SELECT variable"));
        }
    }
    // Only an OrderBy directly inside the outer projection orders this table.
    // Never look through a second projection into a subquery.
    let keys = match inner.as_ref() {
        G::OrderBy { .. } if method_order => None,
        G::OrderBy { expression, .. } => expression
            .iter()
            .map(|condition| {
                let (OrderExpression::Asc(expr) | OrderExpression::Desc(expr)) = condition;
                let Expression::Variable(v) = expr else {
                    return None;
                };
                Some((
                    *columns.get(v.as_str())?,
                    matches!(condition, OrderExpression::Desc(_)),
                ))
            })
            .collect::<Option<Vec<_>>>(),
        _ => Some(Vec::new()),
    };

    let mut next = 0;
    let mut previous: Option<Vec<Option<Term>>> = None;
    for row in rows {
        if row.len() != variables.len() {
            return Err(Rejected("wrong SELECT row width"));
        }
        let mut current = Vec::with_capacity(row.len());
        for cell in row {
            let Some(text) = cell else {
                current.push(None);
                continue;
            };
            let term = parse_cell(text)?;
            // oxrdf normalizes language tags to lowercase when parsing.
            if term.to_string() != *text {
                return Err(Rejected("noncanonical SELECT cell"));
            }
            if let Term::BlankNode(node) = &term {
                // Exactly b0 through b(next-1) have already occurred.
                let index = node
                    .as_str()
                    .strip_prefix('b')
                    .and_then(|digits| digits.parse::<usize>().ok())
                    .filter(|i| *i <= next && node.as_str() == format!("b{i}"))
                    .ok_or(Rejected("noncanonical SELECT blank node"))?;
                if index == next {
                    next += 1;
                }
            }
            current.push(Some(term));
        }
        if let (Some(prev), Some(keys)) = (&previous, &keys)
            && row_order(prev, &current, Some(keys)).is_gt()
            && !blank_tie(prev, &current)
        {
            return Err(Rejected("noncanonical SELECT order"));
        }
        previous = Some(current);
    }
    Ok(())
}
