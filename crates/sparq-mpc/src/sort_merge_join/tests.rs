use super::*;
use crate::batched::RowBinding;
use crate::join::{BatchedHiddenInput, HiddenValueJoin};
use crate::partial::HolderId;
use crate::shamir::ShamirBackend;
use crate::shared_table::tests::{dealer, fps, Counting, Data};
use crate::shared_table::{CircuitStep, KeyedRow};

/// One plaintext row: validity, key, cells.
type Row = (bool, u64, Vec<u64>);

const P: u64 = crate::field::P;

fn row(key: u64, cells: &[u64]) -> Row {
    (true, key, cells.to_vec())
}

/// Valid rows only, sorted and shared by a holder.
fn from_holder(c: &mut TableCircuit<'_>, rows: &[Row], cells: usize) -> KeyedTable {
    let rows: Vec<KeyedRow> = rows
        .iter()
        .inspect(|r| assert!(r.0))
        .map(|(_, key, cells)| KeyedRow {
            key: Fp::new(*key),
            cells: fps(cells),
        })
        .collect();
    c.share_keyed(&rows, cells).unwrap()
}

/// An unsorted table with secret validity, as an earlier operation would leave it.
fn from_shares(c: &mut TableCircuit<'_>, rows: &[Row], cells: usize) -> KeyedTable {
    let mut table = c.share_keyed(&[], cells).unwrap();
    for (valid, key, cells) in rows {
        let row = from_holder(c, &[(true, *key, cells.clone())], cells.len());
        table.lanes.extend(row.lanes);
        let bit = c.share_table(&[fps(&[*valid as u64])], 1).unwrap();
        table.lanes.last_mut().unwrap()[KEY_BITS] = bit.lanes[0][1].clone();
    }
    table.sorted = false;
    table.max_valid = rows.len();
    table
}

fn share(c: &mut TableCircuit<'_>, rows: &[Row], cells: usize, holder: bool) -> KeyedTable {
    if holder {
        from_holder(c, rows, cells)
    } else {
        from_shares(c, rows, cells)
    }
}

fn pairs<'r>(left: &'r [Row], right: &'r [Row]) -> Vec<(&'r Row, &'r Row)> {
    let mut out = Vec::new();
    for r in right.iter().filter(|r| r.0) {
        for l in left.iter().filter(|l| l.0 && l.1 == r.1) {
            out.push((l, r));
        }
    }
    out
}

fn plain_join(left: &[Row], right: &[Row]) -> Vec<Vec<u64>> {
    let mut out: Vec<Vec<u64>> = pairs(left, right)
        .into_iter()
        .map(|(l, r)| [&[r.1], &r.2[..], &l.2[..]].concat())
        .collect();
    out.sort();
    out
}

fn plain_filter(left: &[Row], right: &[Row], matched: bool) -> Vec<Vec<u64>> {
    let mut out: Vec<Vec<u64>> = right
        .iter()
        .filter(|r| r.0 && left.iter().any(|l| l.0 && l.1 == r.1) == matched)
        .map(|r| [&[r.1], &r.2[..]].concat())
        .collect();
    out.sort();
    out
}

/// Open a result, checking that it has `bound` rows with the valid ones first.
fn rows_of(c: &mut TableCircuit<'_>, table: &SharedTable, bound: usize) -> Vec<Vec<u64>> {
    assert_eq!(table.rows(), bound);
    let opened = c.open_rows_in_order(table).unwrap();
    let count = opened.iter().filter(|r| r.is_some()).count();
    assert!(opened[..count].iter().all(Option::is_some));
    let mut out: Vec<Vec<u64>> = opened
        .into_iter()
        .flatten()
        .map(|r| r.iter().map(|v| v.value()).collect())
        .collect();
    assert!(out.is_sorted_by_key(|r| r[0]));
    out.sort();
    out
}

fn random_rows(data: &mut Data, n: usize, cells: usize, keys: &[u64], holder: bool) -> Vec<Row> {
    (0..n)
        .map(|_| {
            let key = keys[data.below(keys.len() as u64) as usize];
            let valid = holder || data.below(4) > 0;
            (valid, key, (0..cells).map(|_| data.below(1000)).collect())
        })
        .collect()
}

/// Turn off every valid row whose key an earlier valid row has. For a holder's table, which
/// has no invalid rows, drop them.
fn make_unique(rows: Vec<Row>, holder: bool) -> Vec<Row> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out: Vec<Row> = rows
        .into_iter()
        .map(|(valid, key, cells)| (valid && seen.insert(key), key, cells))
        .collect();
    if holder {
        out.retain(|r| r.0);
    }
    out
}

const KEYS: [u64; 5] = [0, 3, 1 << 60, P - 2, P - 1];

#[test]
fn unique_key_join_matches_a_plaintext_join() {
    let mut data = Data::new(11);
    for case in 0..32u64 {
        let (left_holder, right_holder) = (case % 2 == 0, case % 4 < 2);
        let (lc, rc) = (data.below(3) as usize, data.below(3) as usize);
        let (ln, rn) = (data.below(7) as usize, data.below(7) as usize);
        let left = random_rows(&mut data, ln, lc, &KEYS, left_holder);
        let left = make_unique(left, left_holder);
        let right = random_rows(&mut data, rn, rc, &KEYS, right_holder);
        let want = plain_join(&left, &right);

        let mut d = dealer([2, 3, 4, 5][case as usize % 4], case);
        let mut c = TableCircuit::new(&mut d).unwrap();
        let l = share(&mut c, &left, lc, left_holder);
        let r = share(&mut c, &right, rc, right_holder);
        for bound in [right.len(), right.len() + 3, want.len()] {
            c.opened.clear();
            let out = c.join_on_unique_key(&l, &r, bound).unwrap();
            // The uniqueness check, and the overflow bit if an overflow was possible.
            let checks = 1 + usize::from(bound < right.len());
            assert_eq!(c.opened, vec![Fp::zero(); checks]);
            assert_eq!(out.cells(), 1 + rc + lc);
            assert_eq!(rows_of(&mut c, &out, bound), want, "case {case}");
        }
        // The outer join adds the right rows without a match, with zeros for the left cells.
        let mut outer: Vec<Vec<u64>> = want
            .iter()
            .map(|r| [&r[..1 + rc], &[1], &r[1 + rc..]].concat())
            .collect();
        for r in plain_filter(&left, &right, false) {
            outer.push([&r[..], &vec![0; 1 + lc]].concat());
        }
        outer.sort();
        let out = c.outer_join_on_unique_key(&l, &r, right.len()).unwrap();
        assert_eq!(rows_of(&mut c, &out, right.len()), outer, "case {case}");
        if !outer.is_empty() {
            let short = c.outer_join_on_unique_key(&l, &r, outer.len() - 1);
            assert!(short.is_err());
        }

        if !want.is_empty() {
            c.opened.clear();
            assert!(c.join_on_unique_key(&l, &r, want.len() - 1).is_err());
            assert_eq!(c.opened, fps(&[0, 1]), "the refusal reveals one bit");
        }
    }
}

#[test]
fn the_named_corner_cases() {
    let all: Vec<Row> = (0..4).map(|k| row(k, &[k + 10])).collect();
    let one_key: Vec<Row> = (0..5).map(|i| row(2, &[i])).collect();
    let other: Vec<Row> = (0..4).map(|k| row(k + 50, &[k])).collect();
    // The right rows, and how many of them match.
    for (left, right, count) in [
        (&all, &all, 4),
        (&all, &one_key, 5),
        (&all, &other, 0),
        (&vec![], &all, 0),
        (&all, &vec![], 0),
        (&vec![], &vec![], 0),
    ] {
        let mut d = dealer(3, 1);
        let mut c = TableCircuit::new(&mut d).unwrap();
        let l = from_holder(&mut c, left, 1);
        let r = from_holder(&mut c, right, 1);
        let out = c.join_on_unique_key(&l, &r, 6).unwrap();
        let rows = rows_of(&mut c, &out, 6);
        assert_eq!(rows.len(), count);
        assert_eq!(rows, plain_join(left, right));
    }
}

#[test]
fn a_repeated_left_key_is_refused_and_an_invalid_repeat_is_not() {
    let run = |left: &[Row], right: &[Row], seed: u64| {
        let mut d = dealer(3, seed);
        let mut c = TableCircuit::new(&mut d).unwrap();
        let l = from_shares(&mut c, left, 1);
        let r = from_shares(&mut c, right, 1);
        c.opened.clear();
        let out = c.join_on_unique_key(&l, &r, right.len());
        let opened = c.opened.clone();
        (out.map(|t| rows_of(&mut c, &t, right.len())), opened)
    };
    let right = [row(7, &[1]), row(9, &[2])];
    // The repeat is refused whether or not a right row has that key.
    for key in [7, 8, P - 1] {
        let left = [row(key, &[5]), row(9, &[4]), row(key, &[5])];
        let (first, opened) = run(&left, &right, 1);
        let refusal = first.unwrap_err().to_string();
        assert!(refusal.contains("more than once"), "{refusal}");
        // Only the masked count was opened, and the mask differs from run to run.
        assert_eq!(opened.len(), 1);
        assert_ne!(opened, run(&left, &right, 2).1);
    }
    let left = [(false, 7, vec![5]), row(7, &[6]), (false, 7, vec![4])];
    let (out, opened) = run(&left, &right, 1);
    assert_eq!(out.unwrap(), [vec![7, 1, 6]]);
    assert_eq!(opened, [Fp::zero()]);
}

#[test]
fn semi_and_anti_join_and_aggregates_allow_repeats_on_both_sides() {
    let mut data = Data::new(5);
    for case in 0..24u64 {
        let (left_holder, right_holder) = (case % 2 == 0, case % 4 < 2);
        let (ln, rn) = (data.below(7) as usize, data.below(7) as usize);
        let left = random_rows(&mut data, ln, 2, &KEYS[..3], left_holder);
        let right = random_rows(&mut data, rn, 1, &KEYS[..4], right_holder);
        let mut d = dealer([2, 3, 4, 5][case as usize % 4], case);
        let mut c = TableCircuit::new(&mut d).unwrap();
        let l = share(&mut c, &left, 2, left_holder);
        let r = share(&mut c, &right, 1, right_holder);
        c.opened.clear();

        let found = pairs(&left, &right);
        let mut total = |aggregate| {
            let sum = c.join_aggregate(&l, &r, aggregate).unwrap();
            assert!(c.opened.is_empty());
            shamir::reconstruct_degree(&sum, c.t).unwrap().value()
        };
        assert_eq!(total(Aggregate::Count), found.len() as u64);
        for cell in 0..2 {
            let want: u64 = found.iter().map(|(l, _)| l.2[cell]).sum();
            assert_eq!(total(Aggregate::SumLeft(cell)), want, "case {case}");
        }
        let want: u64 = found.iter().map(|(_, r)| r.2[0]).sum();
        assert_eq!(total(Aggregate::SumRight(0)), want, "case {case}");

        let semi = c.semi_join(&l, &r, rn).unwrap();
        let anti = c.anti_join(&l, &r, rn).unwrap();
        assert!(c.opened.is_empty());
        assert_eq!(
            rows_of(&mut c, &semi, rn),
            plain_filter(&left, &right, true)
        );
        let without = plain_filter(&left, &right, false);
        assert_eq!(rows_of(&mut c, &anti, rn), without, "case {case}");
        if !without.is_empty() {
            assert!(c.anti_join(&l, &r, without.len() - 1).is_err());
        }
    }
}

#[test]
fn the_output_of_a_join_can_be_joined_again() {
    // people(id; city) and orders(person; amount), then the city against cities(city; tax).
    let people = [row(1, &[70]), row(2, &[71]), row(3, &[70])];
    let orders = [
        row(1, &[100]),
        row(3, &[200]),
        row(3, &[300]),
        row(9, &[400]),
    ];
    let cities = [row(70, &[5]), row(72, &[6])];
    let mut d = dealer(3, 8);
    let mut c = TableCircuit::new(&mut d).unwrap();
    let l = from_holder(&mut c, &people, 1);
    let r = from_holder(&mut c, &orders, 1);
    let first = c.join_on_unique_key(&l, &r, 5).unwrap();
    // Cells: person, amount, city.
    let by_city = c.key_by(&first, 2).unwrap();
    let cities = from_holder(&mut c, &cities, 1);
    let second = c.join_on_unique_key(&cities, &by_city, 5).unwrap();
    assert_eq!(
        rows_of(&mut c, &second, 5),
        [
            vec![70, 1, 100, 70, 5],
            vec![70, 3, 200, 70, 5],
            vec![70, 3, 300, 70, 5]
        ]
    );
}

#[test]
fn unsuitable_calls_are_refused_before_any_step() {
    let mut d = dealer(3, 1);
    let mut c = TableCircuit::new(&mut d).unwrap();
    let l = from_holder(&mut c, &[row(1, &[1])], 1);
    let r = from_holder(&mut c, &[row(1, &[1])], 1);
    let steps = c.steps().len();
    let too_many = crate::shared_table::MAX_TABLE_ROWS + 1;
    assert!(c.join_on_unique_key(&l, &r, too_many).is_err());
    assert!(c.semi_join(&l, &r, too_many).is_err());
    assert!(c.join_aggregate(&l, &r, Aggregate::SumLeft(1)).is_err());
    assert!(c.join_aggregate(&l, &r, Aggregate::SumRight(1)).is_err());
    // The output row of a join also holds the right key, and the left cells or none.
    let most = crate::shared_table::MAX_TABLE_CELLS;
    let wide = c.share_keyed(&[], most).unwrap();
    assert!(c.join_on_unique_key(&wide, &r, 1).is_err());
    assert!(c.semi_join(&l, &wide, 1).is_err());
    // Each side is within the limit, but not both together.
    let mut long = l.clone();
    long.lanes = vec![l.lanes[0].clone(); too_many - 1];
    assert!(c.join_aggregate(&long, &r, Aggregate::Count).is_err());
    let mut other = dealer(5, 1);
    let foreign = TableCircuit::new(&mut other)
        .unwrap()
        .share_keyed(&[], 1)
        .unwrap();
    assert!(c.join_on_unique_key(&foreign, &r, 1).is_err());
    assert_eq!(c.steps().len(), steps);
}

/// Each table and the output fit the memory budget, but not all rows at the output's width.
#[test]
fn a_join_that_outgrows_the_budget_on_the_way_is_refused_before_any_step() {
    const N: usize = 15;
    const ROWS: usize = 4096;
    const WIDE: usize = 120;
    let mut d = dealer(N, 1);
    let mut c = TableCircuit::new(&mut d).unwrap();
    let mut table = from_holder(&mut c, &[row(1, &[1; WIDE])], WIDE);
    // Only the number of rows matters here.
    table.lanes.resize(ROWS, Vec::new());
    c.check_size(1, 1 + 2 * WIDE).unwrap();
    c.check_size(2 * ROWS, WIDE).unwrap();
    // Without this check, the calls below would run a very long merge.
    c.check_join_size(&table, &table, 1, 1 + 2 * WIDE)
        .unwrap_err();
    let steps = c.steps().len();
    let refused = [
        c.join_on_unique_key(&table, &table, 1),
        c.outer_join_on_unique_key(&table, &table, 1),
    ];
    for refusal in refused {
        let refusal = refusal.unwrap_err().to_string();
        assert!(refusal.contains("memory budget"), "{refusal}");
    }
    assert_eq!(c.steps().len(), steps);
}

#[test]
fn steps_and_openings_depend_on_public_sizes_only() {
    let keyed = |keys: &[u64]| -> Vec<Row> { keys.iter().map(|&k| row(k, &[k % 97])).collect() };
    let run = |left: &[Row], right: &[Row], holder: bool, bound: usize| {
        let mut d = dealer(3, 6);
        let mut c = TableCircuit::new(&mut d).unwrap();
        let l = share(&mut c, left, 1, holder);
        let r = share(&mut c, right, 1, holder);
        c.join_aggregate(&l, &r, Aggregate::Count).unwrap();
        c.join_aggregate(&l, &r, Aggregate::SumRight(0)).unwrap();
        let mut ok = c.semi_join(&l, &r, bound).is_ok();
        ok &= c.anti_join(&l, &r, bound).is_ok();
        ok &= c.outer_join_on_unique_key(&l, &r, bound).is_ok();
        ok &= c.join_on_unique_key(&l, &r, bound).is_ok();
        (c.steps().to_vec(), ok)
    };
    for holder in [true, false] {
        for bound in [3, 5] {
            let left = keyed(&[1, 2, 3, 4]);
            let (base, _) = run(&left, &keyed(&[1, 2, 2, 60, 61]), holder, bound);
            for right in [[1, 2, 3, 4, 4], [2; 5], [80, 81, 82, 83, P - 1]] {
                // Some of these overflow at bound 3, which must not show in the steps.
                let (steps, ok) = run(&left, &keyed(&right), holder, bound);
                assert_eq!(steps, base, "{right:?}");
                assert_eq!(ok, bound == 5);
            }
        }
        // A repeated left key ends the run at the check, after the same steps.
        let right = keyed(&[1, 2, 2, 60, 61]);
        let join = |left: &[Row]| {
            let mut d = dealer(3, 6);
            let mut c = TableCircuit::new(&mut d).unwrap();
            let l = share(&mut c, left, 1, holder);
            let r = share(&mut c, &right, 1, holder);
            let ok = c.join_on_unique_key(&l, &r, 5).is_ok();
            (c.steps().to_vec(), ok)
        };
        let (accepted, ok) = join(&keyed(&[1, 2, 3, 4]));
        let (refused, refused_ok) = join(&keyed(&[1, 2, 2, 4]));
        assert!(ok && !refused_ok);
        assert!(accepted.starts_with(&refused) && refused.len() < accepted.len());
        assert_eq!(refused.last(), Some(&CircuitStep::Open(1)));
    }
}

fn ceil_log2(v: u64) -> u64 {
    v.next_power_of_two().ilog2() as u64
}

fn bit_length(v: u64) -> u64 {
    (u64::BITS - v.leading_zeros()) as u64
}

/// Multiplications of a compare-exchange on lanes of `lane` elements.
fn compare_exchange_cost(lane: u64) -> u64 {
    let bits = SORT_BITS as u64;
    bits + 2 * (bits - 1) - ceil_log2(bits) + lane
}

/// Multiplications of one all-pairs equality test: a product per bit and a product tree.
const EQUALITY_COST: u64 = 2 * KEY_BITS as u64 - 1;

/// Multiplications of compacting `m` rows (a power of two) of `cells` cells.
fn compaction_cost(m: u64, cells: u64) -> u64 {
    let levels = m.ilog2() as u64;
    // Count the invalid rows before each row. On the way up, level `h` adds numbers of `h`
    // bits; on the way down, a prefix of up to `levels` bits and a number of `h` bits.
    let mut cost = 0;
    for h in 1..=levels {
        cost += (m >> h) * (h + (h - 1));
    }
    let mut width: Vec<u64> = (0..m)
        .map(|i| ((i + 1).trailing_zeros() as u64 + 1).min(levels))
        .collect();
    for h in (1..levels).rev() {
        for i in ((3 << (h - 1)) - 1..m).step_by(1 << h) {
            let (a, b) = (width[(i - (1 << (h - 1))) as usize], width[i as usize]);
            cost += a.min(b) + a.max(b) - 1;
            width[i as usize] = (a.max(b) + 1).min(levels);
        }
    }
    // Clear invalid rows, then move by each power of two.
    cost += (0..m).map(|j| cells + bit_length(j)).sum::<u64>();
    for level in 0..levels {
        cost += (1 << level..m)
            .map(|j| 1 + cells + bit_length(j) - level - 1)
            .sum::<u64>();
    }
    cost
}

/// Multiplications of a unique-key join of two tables of `s` rows (a power of two), given
/// the number of compare-exchanges.
fn join_cost(s: u64, left_cells: u64, right_cells: u64, compare_exchanges: u64) -> u64 {
    let m = 2 * s;
    let lane = CELLS as u64 + left_cells.max(right_cells);
    let scan = 2 * m - 2 - m.ilog2() as u64;
    // A scan step whose earlier block starts at row 0 has no restart bit: one step per level
    // up, and every step down.
    let restart_bits = m - 1 - m.ilog2() as u64;
    compare_exchanges * compare_exchange_cost(lane)
        + m // split the validity bit into left and right
        + (m - 1) * EQUALITY_COST
        + m * left_cells
        + scan * (1 + left_cells)
        + restart_bits
        + 2 // the repeat count and its mask
        + m // match bits
        + compaction_cost(m, 1 + left_cells + right_cells)
}

fn merge_gates(s: u64) -> u64 {
    s * s.ilog2() as u64 + 1
}

/// Batcher's sort of `2^k` items: `(k^2 - k + 4) * 2^(k - 2) - 1`.
fn sort_gates(m: u64) -> u64 {
    let k = m.ilog2() as u64;
    (k * k - k + 4) * m / 4 - 1
}

/// Multiplications and rounds a unique-key join of `s` by `s` rows records.
fn measured_join(s: u64, cells: usize, holder: bool) -> (u64, u64) {
    let rows: Vec<Row> = (0..s).map(|k| row(k, &vec![1; cells])).collect();
    let mut d = dealer(3, s);
    let mut c = TableCircuit::new(&mut d).unwrap();
    let l = share(&mut c, &rows, cells, holder);
    let r = share(&mut c, &rows, cells, holder);
    let before = c.comm().unwrap();
    c.join_on_unique_key(&l, &r, s as usize).unwrap();
    let after = c.comm().unwrap();
    (
        after.multiplications - before.multiplications,
        after.total_rounds().unwrap() - before.total_rounds().unwrap(),
    )
}

/// Degree reductions a padded all-pairs join of `s` by `s` rows really runs, without payload:
/// the equality tests and the output stage up to its shuffle. The few sharings of selector
/// tags and empty payloads are counted too, so this is slightly too high.
fn measured_all_pairs(s: usize) -> u64 {
    let backend = ShamirBackend::new_seeded(3, 1).unwrap();
    let side = |offset: u64| {
        let rows = (0..s as u64)
            .map(|k| (Fp::new(k + offset), vec![]))
            .collect();
        let binding = RowBinding::Keyed(vec!["all".into(); s]);
        BatchedHiddenInput::new(HolderId::new("side"), vec![], rows, binding).unwrap()
    };
    let mut source = Counting::new(3);
    HiddenValueJoin::new(backend)
        .fully_oblivious_batched_join_through(&mut source, &side(0), &side(1), s * s)
        .unwrap();
    // Every pair shares the bits of both keys. What remains are mostly the 2t + 1 re-sharings
    // of each reduction.
    let inputs = 2 * KEY_BITS * s * s;
    ((source.inputs - inputs) / 3) as u64
}

#[test]
fn communication_follows_the_formulas_and_beats_all_pairs_only_above_a_size() {
    for s in [2, 4, 8, 16] {
        for cells in [0usize, 1, 2] {
            let k = cells as u64;
            assert_eq!(
                measured_join(s, cells, true).0,
                join_cost(s, k, k, merge_gates(s)),
                "merge {s} {cells}"
            );
        }
        assert_eq!(
            measured_join(s, 1, false).0,
            join_cost(s, 1, 1, sort_gates(2 * s)),
            "sort {s}"
        );
    }

    // Small tables: all pairs is cheaper, also when its output stage is counted.
    for s in [2u64, 4, 8] {
        let merge = join_cost(s, 0, 0, merge_gates(s));
        assert!(measured_all_pairs(s as usize) < merge, "{s}");
    }
    // Larger tables: the sort-merge join is cheaper, and tables that still need sorting reach
    // that point later. This formula counts the equality tests only, which favours all pairs.
    let all_pairs = |s: u64| s * s * EQUALITY_COST;
    for s in [2, 4] {
        assert!(measured_all_pairs(s) >= all_pairs(s as u64));
    }
    let merge = |s| join_cost(s, 1, 1, merge_gates(s));
    let sort = |s| join_cost(s, 1, 1, sort_gates(2 * s));
    for s in [16, 64, 1024] {
        assert!(merge(s) < all_pairs(s), "{s}");
    }
    assert!(sort(16) > all_pairs(16));
    for s in [64, 1024] {
        assert!(sort(s) < all_pairs(s), "{s}");
    }

    // The all-pairs tests run side by side: one round for the bits and one per tree level.
    let all_pairs_rounds = 1 + ceil_log2(KEY_BITS as u64);
    assert!(measured_join(2, 0, true).1 > all_pairs_rounds);
    // A layer of the merge has a fixed number of rounds, so rounds grow with the depth of
    // the network and not with the number of rows.
    assert!(measured_join(16, 0, true).1 < 2 * measured_join(4, 0, true).1);
}
