//! A clear nested loop and an independent count of every directed message.
use super::*;

/// Odd-numbered holders own facts. Each pair overlaps on identities 0 and 1.
/// The other identities repeat join keys and groups but have different values.
pub(super) fn example(n: usize, weights: &[Weight], distinct: bool, groups: usize) -> (Tables, Query) {
    let mut tables = Tables {
        fact: vec![vec![]; 2 * n + 1],
        registers: vec![vec![vec![]; 2 * n + 1]; weights.len()],
    };
    for h in (1..=2 * n).step_by(2) {
        for id in [0, 1, 2, 3 + h, 7 + h] {
            let mut keys = vec![id as u64 % 4; weights.len()];
            if distinct {
                keys.push(id as u64);
            }
            tables.fact[h].push((keys, id % groups, id as u64));
        }
    }
    for (register, weight) in tables.registers.iter_mut().zip(weights) {
        register[1] = vec![(1, 2), (1, 3)];
        register[2 * n] = vec![(2, 3)];
        if *weight != Weight::Absent {
            register[0] = vec![(0, 1), (0, 4), (3, 1)];
        }
    }
    let mut query = tables.query(weights, groups, Output::Total);
    query.distinct = distinct;
    (tables, query)
}

#[test]
fn absent_keys_with_no_some_or_all_matches() {
    for keys in [vec![], vec![0, 2], vec![0, 1, 2, 3]] {
        let (mut tables, mut query) = example(3, &[Weight::Absent], false, 5);
        // A local match, a remote match and an overlap. Amounts are ignored.
        tables.registers[0][1] = keys.iter().map(|&k| (k, u64::MAX)).collect();
        tables.registers[0][6] = keys.iter().skip(1).map(|&k| (k, 0)).collect();
        query.joins[0].register_rows = vec![0, 4, 0, 0, 0, 0, 4];
        let mut once = query.clone();
        once.joins[0].weight = Weight::Once;
        let [absent, once] = [query.clone(), once].map(|q| Plan::new(q, [45; 32]).unwrap());
        assert_eq!(absent.sizes(), once.sizes());
        assert_eq!(absent.tested(0), once.tested(0));
        assert_eq!(expected_links(&absent), expected_links(&once));
        assert_ne!(absent.digest(), once.digest());
        assert!(absent.to_text().contains("register absent 0 4 0 0 0 0 4\n"));
        assert_eq!(Plan::from_text(&absent.to_text()).unwrap(), absent);
        check_links(&tables, query);
    }
}

#[test]
fn distinct_pairs_use_only_earlier_fact_holders() {
    for n in 2..=5 {
        let (tables, query) = example(n, &[], true, 1);
        let plan = Plan::new(query, [29; 32]).unwrap();
        assert_eq!(plan.sizes().len(), 1);
        assert!(!plan.needs_rows());
        let expected: Vec<_> = (0..n)
            .flat_map(|i| (0..i).map(move |j| (2 * i + 1, 2 * j + 1)))
            .collect();
        assert_eq!(plan.tested(0), expected);
        for h in 0..=2 * n {
            assert_eq!(plan.shares_register(0, h), h % 2 == 1 && h < 2 * n - 1);
        }
        assert!(plan.tested(1).is_empty());
        assert_eq!(Plan::from_text(&plan.to_text()).unwrap(), plan);
        let size = &plan.sizes()[0];
        for &(h, step) in &size.steps {
            let later = expected.iter().filter(|p| p.1 == h).count();
            let bound = |step| store_bound(5, size.bins / size.bucket, size.bucket, step, later);
            assert!(bound(step) <= -f64::from(FAILURE_BITS));
            assert!(step == 1 || bound(step - 1) > -f64::from(FAILURE_BITS) - 1e-6);
        }
        check_layout(&tables, &plan);
    }
}

#[test]
fn distinct_alone_and_after_other_joins() {
    for n in 1..=5 {
        for weights in [
            &[][..],
            &[Weight::Absent],
            &[Weight::Once, PAIRS, Weight::Absent],
        ] {
            if n == 1 && weights.is_empty() {
                continue;
            }
            let (mut tables, mut query) = example(n, weights, true, 5);
            if n > 2 {
                // Still a fact holder. Its empty store must work for later holders.
                tables.fact[3].clear();
            }
            check_links(&tables, query.clone());
            query.groups = 1;
            query.output = Output::Above(10);
            for (_, group, _) in tables.fact.iter_mut().flatten() {
                *group = 0;
            }
            check_links(&tables, query);
        }
    }
}

#[test]
fn distinct_in_three_parts_and_both_column_sum_paths() {
    for weights in [&[][..], &[Weight::Absent, PAIRS]] {
        let (mut tables, mut query) = example(2, weights, true, 3);
        for h in [1, 3] {
            for id in 32..520 {
                let mut keys = vec![id % 4; weights.len()];
                keys.push(id);
                tables.fact[h].push((keys, id as usize % 3, id));
            }
            query.fact_rows[h] = 600;
        }
        query.layout = Layout::Rows;
        let plan = Plan::new(query, [17; 32]).unwrap();
        assert_eq!(plan.parts, 3);
        check_layout(&tables, &plan);
    }
    for (limit, together) in [(6, true), (5000, false)] {
        let (tables, mut query) = example(3, &[], true, 16);
        query.layout = Layout::Columns;
        for h in [1, 3, 5] {
            query.fact_rows[h] = limit;
        }
        let plan = Plan::new(query, [19; 32]).unwrap();
        assert_eq!(plan.sums_with_tests(), together);
        check_layout(&tables, &plan);
    }
}

#[test]
fn distinct_identity_is_checked_locally_before_sending() {
    for n in [1, 2] {
        let (tables, query) = example(n, &[Weight::Absent], true, 1);
        let plan = Plan::new(query, [28; 32]).unwrap();
        assert_eq!(plan.sizes().len(), n);
        // In the one-holder case different identities fall in the same bin.
        check_layout(&tables, &plan);
        let h = 2 * n - 1;
        let mut rows = tables.rows().swap_remove(h);
        let identity = rows.fact[0].keys[1];
        rows.fact[1].keys[1] = identity;
        assert!(refused_without_sending(&plan, h, &rows).contains("identity twice"));
        rows.fact[1].keys.pop();
        assert!(refused_without_sending(&plan, h, &rows).contains("identity"));
    }
}

#[test]
fn identity_register_precedes_fact_commitments_even_when_omitted() {
    let (tables, query) = example(3, &[Weight::Once], true, 2);
    let plan = Plan::new(query, [8; 32]).unwrap();
    for (h, rows) in tables.rows().iter().enumerate() {
        let pairs: [_; 3] = std::array::from_fn(|_| Link::pair());
        let (mut links, _ends): (Vec<_>, Vec<_>) = pairs.into_iter().unzip();
        let (commitments, openings) =
            share_rows_with_openings(&plan, h, rows, links.as_mut_slice().try_into().unwrap())
                .unwrap();
        let mut expected = vec![];
        if [0, 1, 6].contains(&h) {
            expected.push(0);
        }
        if h == 1 || h == 3 {
            expected.push(1);
        }
        if h % 2 == 1 {
            expected.extend(2..2 + plan.parts);
        }
        assert_eq!(
            openings.iter().map(|o| o.table).collect::<Vec<_>>(),
            expected
        );
        assert_eq!(commitments.len(), expected.len());
    }
}

#[test]
fn distinct_step_counts_for_layout_and_both_limits() {
    let (_, query) = example(2, &[Weight::Absent], true, 1);
    let text = Plan::new(query.clone(), [0; 32]).unwrap().to_text();
    assert_eq!(text.matches("distinct facts\n").count(), 1);
    for line in ["distinct facts", "distinct unknown", "register missing 2 3"] {
        assert!(Plan::from_text(&format!("{text}{line}\n")).is_err());
    }
    let mut q = query.clone();
    q.layout = Layout::Columns;
    assert!(Plan::new(q, [0; 32]).is_err());
    let mut q = query;
    q.joins = vec![q.joins[0].clone(); 7];
    assert_eq!(Plan::new(q.clone(), [0; 32]).unwrap().sizes().len(), 8);
    q.joins.push(q.joins[0].clone());
    assert!(Plan::new(q, [0; 32]).is_err());
    let (_, mut q) = example(5, &[], true, 1);
    q.fact_rows.fill(1 << 28);
    assert!(Plan::new(q, [0; 32])
        .unwrap_err()
        .to_string()
        .contains("MAX_TESTS"));
}
