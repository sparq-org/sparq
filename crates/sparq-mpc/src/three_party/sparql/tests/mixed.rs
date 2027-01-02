//! Checked parties can choose their column schedule independently.
use super::*;
use crate::three_party::{tests::scheduled, Outcome};

#[test]
fn mixed_schedules_match_private_composite_joins() {
    // The key is (?p, ?g). Two holders agree on (p, g0). The other
    // facts share only one component with a register entry.
    let data = [
        format!(
            "<urn:x:p> <urn:x:pay> \"7\"^^<{INTEGER}> <urn:f> .\n\
             <urn:x:p> <urn:x:group> <urn:x:g0> <urn:f> .\n\
             <urn:x:q> <urn:x:pay> \"2\"^^<{INTEGER}> <urn:f> .\n\
             <urn:x:q> <urn:x:group> <urn:x:g1> <urn:f> .\n\
             <urn:x:r> <urn:x:pay> \"3\"^^<{INTEGER}> <urn:f> .\n\
             <urn:x:r> <urn:x:group> <urn:x:g0> <urn:f> .\n"
        ),
        "<urn:x:p> <urn:x:member> <urn:x:g0> <urn:a> .\n\
         <urn:x:q> <urn:x:member> <urn:x:g0> <urn:a> .\n"
            .into(),
        "<urn:x:p> <urn:x:member> <urn:x:g0> <urn:b> .\n\
         <urn:x:r> <urn:x:member> <urn:x:g1> <urn:b> .\n"
            .into(),
    ];
    let dataset = load(&with_merge(&data.concat()));
    let limits = Limits {
        layout: Layout::Columns,
        fact_rows: vec![2400, 0, 0],
        register_rows: vec![vec![0, 2, 2]],
        max_value: 7,
        groups: (0..32)
            .map(|i| oxrdf::NamedNode::new(format!("urn:x:g{i}")).unwrap().into())
            .collect(),
    };
    let register = "GRAPH ?b { ?p :member ?g }";
    for (i, (join, weight, totals)) in [
        (
            register.to_owned(),
            Weight::Pairs { max_amount: 1 },
            [Some(14), None],
        ),
        (
            format!("FILTER(EXISTS {{ {register} }} = true)"),
            Weight::Once,
            [Some(7), None],
        ),
        (
            format!("FILTER(EXISTS {{ {register} }} = false)"),
            Weight::Absent,
            [Some(3), Some(2)],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let text = format!(
            "{PREFIX}SELECT DISTINCT ?g (SUM(?v) AS ?s) WHERE {{
            GRAPH ?a {{ ?p :pay ?v ; :group ?g }} {join} }} GROUP BY ?g"
        );
        let query = SumQuery::parse_extended(&text).unwrap();
        let plan = query
            .plan(&limits, [80 + i as u8; 32])
            .unwrap()
            .with_checks()
            .unwrap();
        assert_eq!(plan.query().joins[0].weight, weight);
        assert!(!plan.needs_rows() && !plan.sums_with_tests());
        let rows = data
            .each_ref()
            .map(|s| query.rows(&load(s), &limits).unwrap());
        let expected = sparq_engine::query(&dataset, &text).unwrap();
        let mut values = vec![None; limits.groups.len()];
        values[..2].copy_from_slice(&totals);
        let answer = Answer::Totals(values);
        let run = |schedule| {
            scheduled(&plan, &rows, true, &|_| {}, &|_, _, _| {}, schedule)
                .into_iter()
                .map(Result::unwrap)
                .collect::<Vec<_>>()
        };
        let baseline = run([false; 3]);
        let phases = |o: &Outcome| {
            o.phases
                .iter()
                .map(|p| (p.name, p.traffic))
                .collect::<Vec<_>>()
        };
        // Each bit opts one party into column scheduling. Exclude the two uniform cases.
        for mask in 1..7 {
            let schedule = std::array::from_fn(|id| mask & (1 << id) != 0);
            for (ordinary, mixed) in baseline.iter().zip(run(schedule)) {
                assert_eq!(ordinary.answer, answer);
                assert_eq!(mixed.answer, answer, "{weight:?} {schedule:?}");
                assert_eq!(mixed.plan, plan.digest());
                assert_eq!(mixed.commitments, ordinary.commitments);
                assert_eq!(phases(&mixed), phases(ordinary));
                let result = query.solutions(&plan, &mixed.answer, &limits).unwrap();
                assert_eq!(result.vars, expected.vars);
                assert_eq!(sorted(&result), sorted(&expected));
            }
        }
    }
}
