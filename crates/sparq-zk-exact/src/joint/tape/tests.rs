use super::*;

/// The rows `a * b = c` of a small program. Column 0 is the constant, 1 is
/// public and 2 is known after the opening. Slot 0 has the wires 3 and 4,
/// slot 1 has 5, and the program has the rest.
fn small(rows: &[[&[(i64, usize)]; 3]], variables: usize) -> Option<Tape> {
    let matrix = |k: usize| {
        let row = |r: &[&[(i64, usize)]; 3]| r[k].iter().map(|&(c, j)| (Fr::from(c), j)).collect();
        rows.iter().map(row).collect()
    };
    let t = Template {
        matrices: (0..3).map(matrix).collect(),
        inputs: 3,
        variables,
        domain: ark_poly::EvaluationDomain::new(rows.len() + 3).unwrap(),
    };
    let marks = [(0, Part::Slot(0)), (2, Part::Slot(1)), (3, Part::Program)];
    Tape::new(&t, &marks, &[2])
}

#[test]
fn each_wire_has_the_class_of_what_it_reads() {
    use Class::*;
    let x_minus_y: &[(i64, usize)] = &[(1, 3), (-1, 5)];
    let rows: &[[&[(i64, usize)]; 3]] = &[
        // Of slot 0 alone, then of both slots.
        [&[(1, 3)], &[(1, 1)], &[(1, 4)]],
        [&[(1, 3)], &[(1, 5)], &[(1, 6)]],
        // Whether x differs from y.
        [x_minus_y, &[(1, 8)], &[(1, 7)]],
        [x_minus_y, &[(1, 0), (-1, 7)], &[]],
        // y in two bits.
        [&[(1, 9)], &[(1, 0), (-1, 9)], &[]],
        [&[(1, 10)], &[(1, 0), (-1, 10)], &[]],
        [&[(1, 9), (2, 10)], &[(1, 0)], &[(1, 5)]],
        // The result times a public value, a private one and a shared one.
        [&[(1, 2)], &[(1, 1)], &[(1, 11)]],
        [&[(1, 2)], &[(1, 3)], &[(1, 12)]],
        [&[(1, 11)], &[(1, 6)], &[(1, 13)]],
        // From public values only.
        [&[(3, 1), (5, 0), (-1, 14)], &[(1, 0)], &[]],
    ];
    let tape = small(rows, 15).unwrap();
    let found: Vec<_> = tape
        .entries
        .iter()
        .map(|e| (e.rule.span(), e.class, e.late, e.native))
        .collect();
    assert_eq!(
        found,
        [
            ((3, 1), Slot(0), false, true),
            ((4, 1), Slot(0), false, true),
            ((5, 1), Slot(1), false, true),
            ((6, 1), Shared, false, false),
            ((7, 2), Shared, false, false),
            ((9, 2), Slot(1), false, false),
            ((11, 1), Public, true, false),
            // A holder contributes before the result is known.
            ((12, 1), Shared, true, false),
            ((13, 1), Shared, true, false),
            ((14, 1), Public, false, false),
        ]
    );
    let is = |i: usize, f: fn(&Rule) -> bool| assert!(f(&tape.entries[i].rule), "{i}");
    is(0, |r| matches!(r, Rule::Hint { .. }));
    is(2, |r| matches!(r, Rule::Hint { .. }));
    is(4, |r| matches!(r, Rule::Nonzero { .. }));
    is(5, |r| matches!(r, Rule::Bits { bits: 2, .. }));
    is(9, |r| matches!(r, Rule::Linear { .. }));
    let late: Vec<_> = (0..15).filter(|&j| tape.late[j]).collect();
    assert_eq!(late, [2, 11, 12, 13]);

    // Nobody can choose a wire of the program.
    assert!(small(&rows[..10], 15).is_none());
}

/// `w * (u - v) = 0` does not make w a bit.
#[test]
fn a_product_that_must_vanish_is_no_boolean_test() {
    let tape = small(
        &[
            [&[(1, 6)], &[(1, 3), (-1, 5)], &[]],
            [&[(1, 3), (1, 5), (-1, 6)], &[(1, 0)], &[]],
        ],
        7,
    )
    .unwrap();
    let last = tape.entries.last().unwrap();
    assert!(matches!(last.rule, Rule::Linear { out: 6, .. }));
}
