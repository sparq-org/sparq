use super::*;

#[test]
fn the_network_sorts_every_zero_one_prefix() {
    for n in 0..=13 {
        for limit in 0..=n {
            let pairs = network(n, limit);
            for input in 0..1u32 << n {
                let mut bits = input;
                for &(i, j) in &pairs {
                    if bits >> i & 1 > bits >> j & 1 {
                        bits ^= 1 << i | 1 << j;
                    }
                }
                let zeros = n as u32 - input.count_ones();
                let mask = (1 << limit) - 1;
                assert_eq!(bits & mask, (u32::MAX << zeros) & mask);
                assert_eq!(bits.count_ones(), input.count_ones());
            }
        }
    }
}

// The admitted work bounds the switches. This bounds the matrix by the work.
// Admission allows at most 8192 rows.
#[test]
fn a_switch_adds_a_bounded_number_of_matrix_entries() {
    for n in [2usize, 3, 128, 1000, 1024, 4096, 8192] {
        for limit in (1..=48).chain([256]) {
            let mut terms = vec![1usize; n];
            for (i, j) in network(n, limit) {
                terms[i] += 1;
                terms[j] += 1;
            }
            let longest = terms.into_iter().max().unwrap();
            assert!(longest <= 96, "{n} rows, {limit} released: {longest}");
        }
    }
}

#[test]
fn a_short_release_has_a_matrix_linear_in_the_rows() {
    let entries = |n: usize| {
        use ark_relations::gr1cs::{ConstraintSystem, SynthesisMode};
        let cs = ConstraintSystem::new_ref();
        cs.set_mode(SynthesisMode::Setup);
        let row = |words: usize| -> Vec<Wire> {
            (0..words)
                .map(|_| alloc(&cs, 0u64.into()).unwrap())
                .collect()
        };
        let rows = (0..n).map(|_| row(3)).collect();
        let targets = (0..7)
            .map(|_| Target {
                words: row(3),
                strict: Bit::FALSE,
            })
            .collect::<Vec<_>>();
        align(&cs, rows, &targets, false).unwrap();
        cs.finalize();
        let matrices = cs.to_matrices().unwrap();
        let entries = matrices.values().flatten().flatten();
        entries.map(Vec::len).sum::<usize>()
    };
    let [small, large] = [256, 1024].map(entries);
    assert!(large < 5 * small, "{small} {large}");
    // Every switch moves three words.
    assert!(large < network(1024, 7).len() * 3 * 96);
}

// Rows are (identity, rank), targets (identity, step). Zero is padding.
// All inputs, including ranks and step decompositions, are allocated.
fn accepts(rows: &[(u64, u64)], targets: &[(u64, u64)], ordered: bool, route: bool) -> bool {
    let cs = ark_relations::gr1cs::ConstraintSystem::new_ref();
    let wire = |word: u64| alloc(&cs, word.into()).unwrap();
    let rows = rows
        .iter()
        .map(|&(id, rank)| {
            let mut row = vec![wire(u64::from(id != 0)), constant(0), wire(id)];
            if ordered {
                row.push(wire(rank));
            }
            row
        })
        .collect::<Vec<_>>();
    let targets = targets
        .iter()
        .map(|&(id, head)| {
            let (live, strict, _) = unfold(&cs, &wire(head), false, ordered, 1).unwrap();
            Target {
                words: vec![live, constant(0), wire(id)],
                strict,
            }
        })
        .collect::<Vec<_>>();
    let checked = if route {
        align(&cs, rows, &targets, ordered)
    } else {
        check_prefix(&rows, &targets, ordered)
    };
    checked.is_ok() && cs.is_satisfied().unwrap()
}

#[test]
fn a_dead_row_stays_out_whatever_its_cells_hold() {
    let aligned = |rows: &[(bool, u64, u64)], list: &[(u64, u64, u64)]| {
        let cs = ark_relations::gr1cs::ConstraintSystem::new_ref();
        let word = |v: u64| alloc(&cs, v.into()).unwrap();
        let rows = rows.iter().map(|&(live, kinds, id)| {
            let live = Bit::new_witness(cs.clone(), || Ok(live)).unwrap();
            vec![live.into(), word(kinds), word(id)]
        });
        let targets = list.iter().map(|&(live, kinds, id)| Target {
            words: vec![word(live), word(kinds), word(id)],
            strict: Bit::FALSE,
        });
        let targets = targets.collect::<Vec<_>>();
        align(&cs, rows.collect(), &targets, false).is_ok() && cs.is_satisfied().unwrap()
    };
    let rows = [(true, 2, 7), (false, 1, 8), (true, 0, 9), (true, 2, 7)];
    let list = [(1, 2, 7), (1, 2, 7), (1, 0, 9), (0, 0, 0)];
    assert!(aligned(&rows, &list));
    assert!(aligned(&rows, &[list[2], list[0], list[1]]));
    for i in 0..list.len() {
        for part in 0..3 {
            for delta in [1, 2] {
                let mut wrong = list;
                let words = [&mut wrong[i].0, &mut wrong[i].1, &mut wrong[i].2];
                *words.into_iter().nth(part).unwrap() += delta;
                assert!(!aligned(&rows, &wrong), "{i} {part}");
            }
        }
    }
    // A missing row, a copy too many and the dead row.
    assert!(!aligned(&rows, &list[..2]));
    assert!(!aligned(&rows, &[list[0], list[1], list[2], list[2]]));
    assert!(!aligned(&rows, &[list[0], list[1], (1, 1, 8)]));
    assert!(!aligned(&rows, &[list[0], list[1], list[2], (0, 1, 8)]));
}

#[test]
fn no_routing_can_hide_repeat_or_displace_a_live_row() {
    // Every setting of the switches has one of these six outputs. Exercise
    // them independently of the holder's choice of matching and switches.
    let rows = [(7, 1), (8, 2), (0, 0)];
    for ordered in [false, true] {
        assert!(accepts(&rows, &[(7, 1), (8, 1)], ordered, true));
        for permutation in [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ] {
            let routed = permutation.map(|i| rows[i]);
            for targets in [
                &[(7, 1)][..],
                &[(7, 1), (0, 0)],
                &[(7, 1), (7, 1)],
                &[(7, 1), (0, 0), (8, 1)],
            ] {
                assert!(!accepts(&routed, targets, ordered, false));
            }
        }
    }
}

#[test]
fn the_permutation_carries_ranks_and_checks_both_steps() {
    // The two occurrences of 7 arrive in reverse rank order and must
    // straddle the 8. A rank on an inactive row is irrelevant.
    let rows = [(7, 4), (0, 100), (8, 3), (7, 3)];
    let correct = [(7, 1), (8, 1), (7, 2), (0, 0)];
    assert!(accepts(&rows, &correct, true, true));
    let mut swapped = correct;
    swapped.swap(1, 2);
    assert!(!accepts(&rows, &swapped, true, true));
    let mut strict_tie = correct;
    strict_tie[1].1 = 2;
    assert!(!accepts(&rows, &strict_tie, true, true));
    let mut wrong_rank = rows;
    wrong_rank[2].1 = 2;
    assert!(!accepts(&wrong_rank, &correct, true, true));
    for (gap, valid) in [((1 << 14) - 1, true), (1 << 14, false)] {
        assert_eq!(
            accepts(&[(7, 1), (8, gap + 1)], &correct[..2], true, true),
            valid
        );
    }
}

#[test]
fn admission_charges_the_switch_words_and_public_cells() {
    use sparq_merkle_suite::columns;
    let schema = columns::NUMERIC_SCHEMA;
    let scan = "SELECT ?s ?x { ?s <urn:payments:p> ?x }";
    for (source, ordered) in [
        (scan.to_owned(), false),
        (format!("{scan} ORDER BY ?s ?x"), true),
    ] {
        let work = |max| {
            let mut report = crate::ResourceReport::default();
            let p = Program::compile(&source, 4, max, schema, &mut report).unwrap();
            assert_eq!(p.ordered, ordered);
            assert_eq!(p.limit, max as usize);
            // Two halves for each of two terms, liveness and optional rank.
            let words = 5 + usize::from(ordered);
            let cost = network(p.root.bound, p.limit).len() * words + p.limit * 7;
            assert_eq!(p.release_work(), cost);
            report.work - cost
        };
        // Changing the prefix can only change the release charge.
        assert_eq!(work(1), work(8));
    }
}
