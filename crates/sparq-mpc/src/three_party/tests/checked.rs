use super::*;

#[test]
fn checked_plan_is_explicit_and_limits_amount_width() {
    let prefix = "fact 1\nregister pairs:1 1\nmax-value 1\noutput total\n";
    let run = format!("run {}\n", "cc".repeat(32));
    let ordinary = Plan::from_text(&format!("{prefix}{run}")).unwrap();
    let text = format!("{prefix}security checked\n{run}");
    let checked = Plan::from_text(&text).unwrap();
    assert!(!ordinary.is_checked());
    assert!(checked.is_checked());
    assert_ne!(ordinary.digest(), checked.digest());
    assert_eq!(ordinary.clone().with_checks().unwrap(), checked);
    assert_eq!(Plan::from_text(&checked.to_text()).unwrap(), checked);
    assert_eq!(
        ordinary.to_text().replace("run ", "security checked\nrun "),
        checked.to_text()
    );
    for invalid in [
        "security checked",
        "security other",
        "security",
        "security checked other",
    ] {
        assert!(Plan::from_text(&format!("{text}{invalid}\n")).is_err());
    }
    for (max, accepted) in [((1u64 << 53) - 1, true), (1 << 53, false)] {
        let text = text.replace("pairs:1", &format!("pairs:{max}"));
        let plan = Plan::from_text(&text);
        if accepted {
            assert!(plan.is_ok());
        } else {
            assert!(plan.unwrap_err().to_string().contains("53"));
        }
        assert!(Plan::from_text(&text.replace("security checked\n", "")).is_ok());
    }
}

fn compare(tables: &Tables, query: Query) {
    let expected = tables.totals(&query);
    let plan = Plan::new(query.clone(), [79; 32]).unwrap();
    let rows = tables.rows();
    let current = run_in_process(&plan, &rows).unwrap();
    let checked = plan.with_checks().unwrap();
    let actual = traffic::check(&checked, &rows);
    let answer = match query.output {
        Output::Total => Answer::Totals(expected),
        Output::Above(limit) => {
            Answer::Above(expected.iter().map(|x| x.unwrap_or(0) > limit).collect())
        }
    };
    for outcome in actual {
        assert_eq!(outcome.plan, checked.digest());
        assert_eq!(outcome.answer, answer, "{query:?}");
        assert_eq!(outcome.answer, current[0].answer);
    }
}

#[test]
fn checked_smoke() {
    let mut rng = Stream::for_test(7);
    let t = random_tables(&mut rng, &[4, 4], &[&[4, 4]], 4, 1);
    compare(&t, t.query(&[Weight::Once], 1, Output::Total));
}

fn check_case(weights: &[Weight], groups: usize, layout: Layout, output: Output, holders: usize) {
    let mut rng = Stream::for_test(811);
    let size = vec![3; holders];
    let t = random_tables(
        &mut rng,
        &size,
        &vec![size.as_slice(); weights.len()],
        4,
        groups,
    );
    let mut q = t.query(weights, groups, output);
    q.layout = layout;
    compare(&t, q);
}

#[test]
fn checked_columns_direct_pair_counts() {
    check_case(&[PAIRS], 2, Layout::Columns, Output::Total, 3);
}

#[test]
fn checked_columns_threshold() {
    check_case(&[Weight::Absent], 2, Layout::Columns, Output::Above(17), 3);
}

#[test]
fn checked_columns_binary_tree() {
    check_case(&[Weight::Once], 1, Layout::Columns, Output::Total, 6);
}

#[test]
fn checked_rows_with_groups() {
    check_case(
        &[Weight::Once, PAIRS, Weight::Absent],
        3,
        Layout::Rows,
        Output::Total,
        3,
    );
}

#[test]
fn checked_rows_with_intermediate_products() {
    check_case(
        &[Weight::Once, PAIRS, Weight::Absent, Weight::Once, PAIRS],
        1,
        Layout::Rows,
        Output::Total,
        4,
    );
}
mod traffic;

#[test]
fn checked_distinct_untested_rows_and_local_matches() {
    for (weights, layout) in [
        (&[][..], Layout::Columns),
        (&[][..], Layout::Rows),
        (&[Weight::Once, PAIRS, Weight::Absent][..], Layout::Rows),
    ] {
        let (mut t, mut q) = absent::example(3, weights, true, 5);
        t.fact[3].clear();
        q.layout = layout;
        compare(&t, q);
    }
}

#[test]
fn checked_distinct_three_parts_and_reshared_weights() {
    let (t, mut q) = absent::example(2, &[PAIRS], true, 3);
    q.layout = Layout::Rows;
    q.fact_rows[1] = 600;
    q.fact_rows[3] = 600;
    assert_eq!(Plan::new(q.clone(), [0; 32]).unwrap().parts, 3);
    compare(&t, q);
    let (t, mut q) = absent::example(3, &[], true, 16);
    q.layout = Layout::Columns;
    for f in [1, 3, 5] {
        q.fact_rows[f] = 5000;
    }
    assert!(!Plan::new(q.clone(), [0; 32]).unwrap().sums_with_tests());
    compare(&t, q);
}

#[test]
fn checked_boundary_amounts_zero_totals_and_empty_groups() {
    let max = (1 << 53) - 1;
    let mut t = Tables {
        fact: vec![vec![(vec![3], 0, 0), (vec![4], 2, 1)]],
        registers: vec![vec![vec![(4, max)]]],
    };
    let mut q = t.query(&[Weight::Pairs { max_amount: max }], 3, Output::Total);
    q.max_value = 1;
    compare(&t, q.clone());
    for limit in [0, max - 1, max, math::P - 1] {
        q.output = Output::Above(limit);
        compare(&t, q.clone());
    }
    t.registers[0][0] = vec![(3, 1)];
    q.output = Output::Total;
    assert_eq!(t.totals(&q), vec![Some(0), None, None]);
    compare(&t, q);
}

#[test]
fn checked_tcp_rows_and_columns() {
    for layout in [Layout::Columns, Layout::Rows] {
        let (t, mut q) = absent::example(2, &[PAIRS], false, 4);
        q.layout = layout;
        let expected = Answer::Totals(t.totals(&q));
        let plan = Plan::new(q, [82; 32]).unwrap().with_checks().unwrap();
        check_tcp(&plan, &t, &expected);
    }
}

#[test]
fn map_roles_keep_each_use_two_sided() {
    // The s1 and s3 permutations live on the A-B and A-C links.
    // Test which party holds the *next* coefficient and thus can
    // combine it with s3, without learning B's missing input.
    let peers = |x: usize, y: usize| (1 << x) | (1 << y);
    let part = |i: usize| peers(i, (i + 2) % 3);
    let (t, q) = absent::example(3, &[Weight::Once, PAIRS, Weight::Absent], true, 4);
    let plan = Plan::new(q.clone(), [77; 32])
        .unwrap()
        .with_checks()
        .unwrap();
    let mut visited = [[false; 3]; 3];
    for f in 0..plan.facts() {
        let d = plan.block(f);
        let sides = peers((d + 1) % 3, (d + 2) % 3);
        for j in 0..plan.sizes.len() {
            let dealer = plan.dealer(f, j);
            let [first, last] = plan.maps(f, j);
            let [s1, s2, s3] = plan::stage_parts(first).map(part);
            assert_eq!(s1, peers((dealer + 1) % 3, (dealer + 2) % 3));
            assert_eq!(s2, peers(first[1], first[2]));
            assert_eq!(s3, peers(first[0], first[2]));
            let [u, v, w] = plan::stage_parts(last).map(part);
            assert_eq!(s3, u, "spread output feeds the last map");
            assert_eq!(v, peers(last[1], last[2]));
            assert_eq!(w, sides, "last map output feeds the product");
            visited[d][dealer] = true;
        }
        let marker = plan.markers(f);
        let [x, y, z] = plan::stage_parts(marker).map(part);
        assert_eq!(
            x, sides,
            "marker coefficients are known on the product link"
        );
        assert_eq!(y, peers(marker[1], marker[2]));
        assert_eq!(z, peers(marker[0], marker[2]));
        assert_eq!(marker, [(d + 1) % 3, (d + 2) % 3, d]);
    }
    assert_eq!(visited, [[true; 3]; 3]);
    compare(&t, q);
}

mod closing;
mod deviation;
pub(in crate::three_party) use deviation::{observe_checks, observe_totals, outgoing};

#[test]
fn parallel_checked_columns_preserve_answers_and_traffic() {
    let (tables, mut query) = absent::example(3, &[], true, 16);
    query.layout = Layout::Columns;
    for f in [1, 3, 5] {
        query.fact_rows[f] = 5000;
    }
    let expected = Answer::Totals(tables.totals(&query));
    let plan = Plan::new(query, [29; 32]).unwrap().with_checks().unwrap();
    assert!(!plan.sums_with_tests());
    let rows = tables.rows();
    let baseline = run_in_process(&plan, &rows).unwrap();
    let parallel = run_in_process_with_parallel_columns(&plan, &rows).unwrap();
    for (a, b) in baseline.iter().zip(parallel) {
        assert_eq!(a.answer, expected);
        assert_eq!(b.answer, expected);
        assert_eq!(a.plan, b.plan);
        let traffic = |o: &Outcome| {
            o.phases
                .iter()
                .map(|p| (p.traffic.rounds, p.traffic.sent_bytes))
                .collect::<Vec<_>>()
        };
        assert_eq!(traffic(a), traffic(&b));
    }
}
