//! Intersect borrowed index ranges before expanding a projected star.
//! The planner proves that the hub is the only variable shared by leaves.

use super::*;
use std::borrow::Cow;

struct Arm<'a> {
    rows: &'a [[Id; 3]],
    key: usize,
    // Stored column -> projected column. A hidden arm still contributes
    // every matching triple to the Cartesian product for this key.
    fields: SmallVec<[(usize, usize); 2]>,
    end: usize,
}

pub(super) fn project(
    graph: &Graph,
    prepared: &[Prepared],
    hub: &Variable,
    vars: &[Variable],
) -> Option<Result<Bindings, String>> {
    // Tiny inputs already have cheap point probes. Open the smallest
    // range first so compressed stores decline before decoding broad arms.
    if graph.store().has_overlay() || prepared.iter().any(|p| p.est < 64) {
        return None;
    }
    if let Err(err) = budget::check(0) {
        return Some(Err(err));
    }
    let mut order: Vec<_> = prepared.iter().collect();
    order.sort_unstable_by_key(|p| p.est);
    let mut arms = Vec::with_capacity(order.len());
    for p in order {
        let pos = p.var_pos(hub)?;
        let scan = graph.store().scan_sorted(&p.id_pat, pos);
        let Cow::Borrowed(rows) = scan.rows else {
            return None;
        };
        let perm = scan.perm.order();
        let key = p.id_pat.iter().flatten().count();
        if perm[key] != pos {
            return None; // A compact index may supply a different order.
        }
        let mut fields = SmallVec::new();
        for (col, &slot) in perm.iter().enumerate().skip(key + 1) {
            if let Some(out) = vars
                .iter()
                .position(|v| Some(v) == p.pos_vars[slot].as_ref())
            {
                fields.push((col, out));
            }
        }
        arms.push(Arm {
            rows,
            key,
            fields,
            end: 0,
        });
    }
    #[cfg(test)]
    tests::USED.set(true);
    Some(intersect(&mut arms, hub, vars))
}

fn intersect(arms: &mut [Arm<'_>], hub: &Variable, vars: &[Variable]) -> Result<Bindings, String> {
    let hub_col = vars.iter().position(|v| v == hub);
    let mut row = Row::from_elem(NO_ID, vars.len());
    let mut out = Vec::new();
    let mut key = Id::MIN;
    let mut seeks = 0usize;
    // Each miss advances the target to the first possible common key.
    // Find run ends only for keys that survived every arm.
    'seek: loop {
        if seeks & 255 == 0 {
            budget::check(0)?;
        }
        seeks += 1;
        for arm in arms.iter_mut() {
            let skip = gallop(arm.rows, |r| r[arm.key] < key);
            arm.rows = &arm.rows[skip..];
            let Some(first) = arm.rows.first() else {
                break 'seek;
            };
            if first[arm.key] > key {
                key = first[arm.key];
                continue 'seek;
            }
        }
        if let Some(col) = hub_col {
            row[col] = key;
        }
        for arm in arms.iter_mut() {
            arm.end = 1 + gallop(&arm.rows[1..], |r| r[arm.key] == key);
        }
        expand(arms, &mut row, &mut out)?;
        for arm in arms.iter_mut() {
            arm.rows = &arm.rows[arm.end..];
        }
    }
    Ok(Bindings::new(
        vars.to_vec(),
        out,
        hub_col.map(|_| hub.clone()),
    ))
}

/// Only one scratch row is needed. Every projected non-hub column is
/// written by exactly one arm on each path. Unbound variables stay NO_ID.
fn expand(arms: &[Arm<'_>], row: &mut Row, out: &mut Vec<Row>) -> Result<(), String> {
    let Some((arm, rest)) = arms.split_first() else {
        if out.len() & 1023 == 0 {
            budget::check(0)?;
        }
        out.push(row.clone());
        return Ok(());
    };
    for triple in &arm.rows[..arm.end] {
        for &(col, dest) in &arm.fields {
            row[dest] = triple[col];
        }
        expand(rest, row, out)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{query_with_budget, without_dp_planner, QueryBudget};
    use sparq_core::store::{Perm, BUILT};

    thread_local! {
        pub(super) static USED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    fn graph() -> Graph {
        let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
        for i in 0..128 {
            ttl.push_str(&format!(
                "ex:h{i} ex:p {i}, {} . ex:a{i} ex:to ex:h{i} . ex:left ex:h{i} ex:right .\n",
                i + 1,
            ));
            if i % 3 != 1 {
                ttl.push_str(&format!(
                    "ex:b{i} ex:to ex:h{i} . ex:h{i} ex:q ex:x, ex:y .\n"
                ));
            }
        }
        Graph::load_str(&ttl, "turtle").unwrap()
    }

    fn check(g: &Graph, body: &str, budget: &QueryBudget, used: bool, count: usize) {
        let q = format!("PREFIX ex: <http://ex/> SELECT {body}");
        let run = || {
            let result = query_with_budget(g, &q, budget).unwrap();
            let mut bag: Vec<_> = result.rows.iter().map(|r| format!("{r:?}")).collect();
            bag.sort_unstable();
            (result.vars, bag)
        };
        USED.take();
        let expected = without_dp_planner(run);
        assert!(!USED.take());
        let got = run();
        assert_eq!(USED.take(), used, "{body}");
        assert_eq!(got.1.len(), count, "{body}");
        assert_eq!(got, expected, "{body}");
    }

    #[test]
    fn projected_star_preserves_every_combination_and_hidden_column() {
        let g = graph();
        let sorted = BUILT.contains(&Perm::Pso);
        let b = QueryBudget::cancelled_by(Default::default());
        for (body, used, count) in [
            (
                "?h WHERE { ?a ex:to ?h . ?b ex:to ?h . ?c ex:to ?h }",
                true,
                723,
            ),
            (
                "?y ?missing ?x WHERE { ?h ex:p ?x . ?h ex:q ?y }",
                sorted,
                340,
            ),
            (
                "?x ?h ?a WHERE { ?h ex:q ?y . ?a ex:to ?h . ?h ex:p ?x }",
                sorted,
                680,
            ),
            ("?a ?b WHERE { ?a ?h ?b . ?x ex:to ?h }", true, 213),
            (
                "?x WHERE { ?h ex:p ?x . ?h ex:q ?y . ?h ex:p ?z }",
                sorted,
                680,
            ),
            ("?h WHERE { ?a ex:to ?h . ?h ex:to ?b }", sorted, 0),
        ] {
            check(&g, body, &b, used, count);
        }
    }

    #[test]
    fn projected_star_declines_other_constraints_and_unavailable_ranges() {
        let g = graph();
        let b = QueryBudget::unlimited();
        let body = "?h WHERE { ?a ex:to ?h . ?b ex:to ?h . ?c ex:to ?h }";
        check(&g, body, &b, true, 723);
        check(&g, "?h WHERE { ?a ex:to ?h . ?a ex:to ?h }", &b, false, 213);
        check(&g, "?h WHERE { ?a ex:to ?h . ?h ex:p ?h }", &b, false, 0);
        check(
            &g,
            "?h WHERE { ?a ex:to ?h . ?b ex:to ?h FILTER(?a = ?b) }",
            &b,
            false,
            213,
        );
        check(
            &g,
            body,
            &QueryBudget {
                max_rows: Some(4096),
                ..b.clone()
            },
            false,
            723,
        );
        crate::with_dp_planner_budget(6, || check(&g, body, &b, false, 723));
        check(&g.fork().into_compressed(), body, &b, false, 723);

        let mut g = g;
        g.apply_delta_nquads("<http://ex/new> <http://ex/to> <http://ex/h1> .", "")
            .unwrap();
        check(&g, body, &b, false, 730);
    }

    #[test]
    fn hot_key_expands_only_if_all_arms_match() {
        let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
        for i in 0..256 {
            ttl.push_str(&format!(
                "ex:a{i} ex:p ex:hot . ex:b{i} ex:q ex:hot . ex:c{i} ex:r ex:cold{i} .\n"
            ));
        }
        ttl.push_str("ex:a ex:p ex:cold7 . ex:b ex:q ex:cold7 .");
        let body = "?h WHERE { ?a ex:p ?h . ?b ex:q ?h . ?c ex:r ?h }";
        let b = QueryBudget::unlimited();
        check(&Graph::load_str(&ttl, "turtle").unwrap(), body, &b, true, 1);
        ttl.push_str(" ex:c ex:r ex:hot .");
        check(
            &Graph::load_str(&ttl, "turtle").unwrap(),
            body,
            &b,
            true,
            1 + 256 * 256,
        );
    }

    #[test]
    fn cancellation_stops_expansion_within_a_single_key() {
        let b = QueryBudget::cancelled_by(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            true,
        )));
        let arm = Arm {
            rows: &[[1, 2, 3]; 2048],
            key: 0,
            fields: SmallVec::new(),
            end: 2048,
        };
        let mut out = vec![Row::new()];
        budget::with_budget(&b, || expand(&[arm], &mut Row::new(), &mut out)).unwrap_err();
        assert!(out.len() < 2049, "cancel before exhausting the key");
    }
}
