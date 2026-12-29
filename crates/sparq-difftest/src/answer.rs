//! Pairwise comparison of neutral answers. The caller supplies the query's order and window.

use std::collections::BTreeSet;

use crate::{
    canonical_key, graph_isomorphic, multiset_equal, order_by_equal, solutions_have_blank_nodes,
    solutions_isomorphic, term_has_blank_node, Solution, Term,
};

/// The header includes projected variables even when every returned row leaves them unbound.
#[derive(Debug, Clone)]
pub struct Table {
    pub vars: Vec<String>,
    pub rows: Vec<Solution>,
}

/// A query answer, independent of its source or wire encoding.
#[derive(Debug, Clone)]
pub enum Answer {
    Solutions(Table),
    Boolean(bool),
    Graph(Vec<[Term; 3]>),
}

/// The check that succeeded, or the reason isomorphism could not be decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Compared {
    Multiset,
    Ordered,
    Isomorphic,
    AskBoolean,
    GraphIsomorphic,
    SkippedRowChoice,
    TriageIso(String),
}

impl Answer {
    /// Compare a pair directly. An unmodelled order is passed as an empty list.
    /// A window without a total order constrains cardinality and projection only.
    pub fn compare(
        &self,
        other: &Self,
        order: &[String],
        window: bool,
    ) -> Result<Compared, String> {
        match (self, other) {
            (Self::Solutions(a), Self::Solutions(b)) => a.compare(b, order, window),
            (Self::Boolean(a), Self::Boolean(b)) if a == b => Ok(Compared::AskBoolean),
            (Self::Boolean(a), Self::Boolean(b)) => Err(format!("ASK boolean differs ({a} / {b})")),
            (Self::Graph(a), Self::Graph(b)) => match graph_isomorphic(a, b) {
                Ok(true) => Ok(Compared::GraphIsomorphic),
                Ok(false) => Err(format!(
                    "graphs are not isomorphic ({} / {} triples)",
                    a.len(),
                    b.len()
                )),
                Err(e) => Ok(Compared::TriageIso(e.to_string())),
            },
            _ => Err("different result forms".into()),
        }
    }
}

impl Table {
    /// SELECT * permits different variable orders. Compare the full headers before slicing
    /// policy, since an unbound variable can distinguish two candidates for a tied window.
    pub fn compare(
        &self,
        other: &Self,
        order: &[String],
        window: bool,
    ) -> Result<Compared, String> {
        let projected = result_vars(self, other)?;
        let (a, b) = (&self.rows, &other.rows);
        if a.len() != b.len() {
            return Err(format!("row count differs ({} / {})", a.len(), b.len()));
        }
        let order = if order.iter().all(|v| projected.contains(v)) {
            order
        } else {
            &[]
        };
        if window && !is_total_order(order, &projected) {
            return Ok(Compared::SkippedRowChoice);
        }
        let keys: Vec<_> = order.iter().map(String::as_str).collect();
        if solutions_have_blank_nodes(a) || solutions_have_blank_nodes(b) {
            match solutions_isomorphic(a, b) {
                Err(e) => return Ok(Compared::TriageIso(e.to_string())),
                Ok(false) => return Err("solution tables are not isomorphic".into()),
                Ok(true) => {}
            }
            // Isomorphism checks shared identity across the entire table, but loses row order.
            if !keys.is_empty() {
                let (a, b) = (mask_blank_nodes(a, &keys), mask_blank_nodes(b, &keys));
                if !order_by_equal(&a, &b, &keys) {
                    return Err(order_detail(&a, &b, &keys));
                }
            }
            Ok(Compared::Isomorphic)
        } else if !keys.is_empty() {
            if order_by_equal(a, b, &keys) {
                Ok(Compared::Ordered)
            } else {
                Err(order_detail(a, b, &keys))
            }
        } else if multiset_equal(a, b) {
            Ok(Compared::Multiset)
        } else {
            Err(multiset_detail(a, b))
        }
    }
}

fn result_vars(a: &Table, b: &Table) -> Result<BTreeSet<String>, String> {
    let header = |t: &Table| t.vars.iter().cloned().collect::<BTreeSet<_>>();
    let mut vars = header(a);
    if vars != header(b) {
        return Err(format!(
            "result HEADER differs ({:?} / {:?})",
            a.vars, b.vars
        ));
    }
    // A stray binding cannot make a window look more deterministic.
    vars.extend(
        a.rows
            .iter()
            .chain(&b.rows)
            .flat_map(|row| row.keys().cloned()),
    );
    Ok(vars)
}

fn is_total_order(order: &[String], projected: &BTreeSet<String>) -> bool {
    !projected.is_empty() && projected.iter().all(|v| order.contains(v))
}

// Distinct blank nodes have no defined relative order. Stop checking later keys after the
// first blank in each row, retaining any variable which also occurs as an earlier key.
fn mask_blank_nodes(rows: &[Solution], keys: &[&str]) -> Vec<Solution> {
    fn mask(term: &Term) -> Term {
        match term {
            Term::Blank(_) => Term::Blank("b".into()),
            Term::Triple(t) => Term::Triple(Box::new([mask(&t[0]), mask(&t[1]), mask(&t[2])])),
            other => other.clone(),
        }
    }
    rows.iter()
        .map(|row| {
            let mut out: Solution = row.iter().map(|(k, v)| (k.clone(), mask(v))).collect();
            if let Some(i) = keys
                .iter()
                .position(|v| row.get(*v).is_some_and(term_has_blank_node))
            {
                for v in keys[i + 1..].iter().filter(|v| !keys[..=i].contains(v)) {
                    out.insert((*v).to_string(), Term::Blank("b".into()));
                }
            }
            out
        })
        .collect()
}

fn multiset_detail(a: &[Solution], b: &[Solution]) -> String {
    fn extra(a: &[Solution], b: &[Solution]) -> String {
        let key = |row: &Solution| {
            row.iter()
                .map(|(v, t)| (v.clone(), canonical_key(t)))
                .collect::<Vec<_>>()
        };
        let mut rest: Vec<_> = b.iter().map(key).collect();
        for row in a.iter().map(key) {
            let Some(i) = rest.iter().position(|r| *r == row) else {
                return format!("{row:?}");
            };
            rest.swap_remove(i);
        }
        "-".into()
    }
    format!(
        "solution MULTISET differs (only on left: {}, only on right: {})",
        extra(a, b),
        extra(b, a)
    )
}

fn order_detail(a: &[Solution], b: &[Solution], keys: &[&str]) -> String {
    let key = |row: &Solution| {
        keys.iter()
            .map(|v| row.get(*v).map(canonical_key))
            .collect::<Vec<_>>()
    };
    if let Some(i) = a.iter().zip(b).position(|(x, y)| key(x) != key(y)) {
        format!(
            "ORDER BY {keys:?}: first differing sort key at row {i}: {:?} / {:?}",
            key(&a[i]),
            key(&b[i])
        )
    } else {
        format!("ORDER BY {keys:?}: {}", multiset_detail(a, b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(values: &[&str]) -> Table {
        Table {
            vars: vec!["x".into()],
            rows: values
                .iter()
                .map(|x| Solution::from([("x".into(), Term::Iri((*x).into()))]))
                .collect(),
        }
    }

    #[test]
    fn comparison_depends_on_form_and_order() {
        let a = Answer::Solutions(table(&["urn:a", "urn:b"]));
        let b = Answer::Solutions(table(&["urn:b", "urn:a"]));
        assert_eq!(a.compare(&b, &[], false), Ok(Compared::Multiset));
        assert!(a.compare(&b, &["x".into()], false).is_err());
        assert_eq!(a.compare(&b, &[], true), Ok(Compared::SkippedRowChoice));
        assert!(a
            .compare(&Answer::Solutions(table(&[])), &[], true)
            .is_err());
        assert!(a.compare(&Answer::Boolean(true), &[], false).is_err());
        let yes = Answer::Boolean(true);
        assert_eq!(yes.compare(&yes, &[], false), Ok(Compared::AskBoolean));
        assert!(yes.compare(&Answer::Boolean(false), &[], false).is_err());
        let g = Answer::Graph(vec![]);
        assert_eq!(g.compare(&g, &[], false), Ok(Compared::GraphIsomorphic));
    }

    #[test]
    fn projection_includes_unbound_variables() {
        let mut a = table(&["urn:a"]);
        let mut b = table(&["urn:b"]);
        a.vars.push("y".into());
        assert!(a.compare(&b, &[], true).is_err());
        b.vars.push("y".into());
        assert_eq!(
            result_vars(&a, &b).unwrap(),
            BTreeSet::from(["x".into(), "y".into()])
        );
        assert_eq!(
            a.compare(&b, &["x".into()], true),
            Ok(Compared::SkippedRowChoice)
        );
        assert!(a.compare(&b, &["x".into(), "y".into()], true).is_err());
    }
    /// `is_total_order` decides whether a `LIMIT` window is differential-testable at VALUE
    /// level: only a sort key covering every PROJECTED variable makes tied rows IDENTICAL
    /// rows, so that which of them the window keeps cannot change the answer.
    #[test]
    fn is_total_order_requires_covering_every_projected_variable() {
        let projected: BTreeSet<String> = ["a", "o"].iter().map(|s| s.to_string()).collect();
        assert!(is_total_order(&["a".into(), "o".into()], &projected));
        assert!(
            is_total_order(&["o".into(), "a".into(), "s".into()], &projected),
            "a SUPERSET of the projection is still total over it"
        );
        assert!(
            !is_total_order(&["a".into()], &projected),
            "a strict SUBSET leaves tie runs whose row choice is arbitrary"
        );
        assert!(
            !is_total_order(&[], &projected),
            "no ORDER BY is not a total order"
        );
        // A projection nothing ever binds cannot be ordered totally by an empty key either.
        assert!(!is_total_order(&[], &BTreeSet::new()));
    }
}
