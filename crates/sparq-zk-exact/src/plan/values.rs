//! Explicit request construction from two fully public inline tables.
use super::{Query, Result, SparqlParser, G, MAX_PARAMS, MAX_QUERY_BYTES, MAX_ROWS, NO};
use crate::Plan;
use std::collections::HashSet;

fn table(text: &str) -> Result<G> {
    let Query::Ask {
        pattern,
        dataset: None,
        ..
    } = SparqlParser::new()
        .parse_query(&format!("ASK {{ {text} }}"))
        .map_err(|_| NO)?
    else {
        return Err(NO);
    };
    match pattern {
        G::Project { inner, .. } if matches!(*inner, G::Values { .. }) => Ok(*inner),
        G::Values { .. } => Ok(pattern),
        _ => Err(NO),
    }
}

impl Plan {
    /// Build one VALUES clause for the natural join of two standalone public
    /// VALUES clauses (absolute IRIs). Use in a positive, uncorrelated pattern.
    /// Review and pin the resulting query before setup. Only that query is
    /// proved. This unaudited helper does not attest to the original tables.
    pub fn join_public_values(left: &str, right: &str) -> Result<String> {
        if left.len().checked_add(right.len()).ok_or(NO)? > MAX_QUERY_BYTES {
            return Err(NO);
        }
        let G::Values {
            mut variables,
            bindings: a,
        } = table(left)?
        else {
            return Err(NO);
        };
        let G::Values {
            variables: rhs,
            bindings: b,
        } = table(right)?
        else {
            return Err(NO);
        };
        for (vars, rows) in [(&variables, &a), (&rhs, &b)] {
            if vars.is_empty()
                || vars.len() > 16
                || vars.iter().collect::<HashSet<_>>().len() != vars.len()
                || rows.iter().any(|r| r.len() != vars.len())
            {
                return Err(NO);
            }
        }
        if a.len().checked_mul(b.len()).ok_or(NO)? > MAX_PARAMS * MAX_PARAMS {
            return Err(NO);
        }
        let mut shared = Vec::new();
        let mut extra = Vec::new();
        for (j, v) in rhs.into_iter().enumerate() {
            if let Some(i) = variables.iter().position(|x| *x == v) {
                shared.push((i, j));
            } else {
                variables.push(v);
                extra.push(j);
            }
        }
        if variables.len() > 16 {
            return Err(NO);
        }
        let mut bindings = Vec::new();
        let mut remaining = MAX_PARAMS;
        // One occurrence per compatible pair, including repeated rows.
        // UNDEF contributes no binding, so only two bound terms can disagree.
        for x in a {
            for y in &b {
                if shared
                    .iter()
                    .any(|&(i, j)| matches!((&x[i], &y[j]), (Some(l), Some(r)) if l != r))
                {
                    continue;
                }
                if bindings.len() >= MAX_ROWS {
                    return Err(NO);
                }
                let mut row = x.clone();
                for &(i, j) in &shared {
                    if row[i].is_none() {
                        row[i].clone_from(&y[j]);
                    }
                }
                row.extend(extra.iter().map(|&j| y[j].clone()));
                remaining = remaining
                    .checked_sub(row.iter().flatten().count())
                    .ok_or(NO)?;
                bindings.push(row);
            }
        }
        let joined = G::Values {
            variables,
            bindings,
        };
        let text = joined.to_string();
        if text.len() > MAX_QUERY_BYTES || table(&text)? != joined {
            return Err(NO);
        }
        Ok(text)
    }
}
