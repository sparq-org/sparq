use super::*;
use crate::oblivious::ShuffleCost;
use crate::randomness::RandomnessModel;
use crate::shamir::ShamirBackend;

/// Small reproducible generator for test data.
pub(crate) struct Data(u64);

impl Data {
    pub(crate) fn new(seed: u64) -> Self {
        Data(seed)
    }

    pub(crate) fn below(&mut self, bound: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % bound
    }
}

/// A dealer that counts what is asked of it.
pub(crate) struct Counting {
    inner: ShamirDealer,
    pub(crate) inputs: usize,
    pub(crate) masks: usize,
}

impl Counting {
    pub(crate) fn new(parties: usize) -> Self {
        Counting {
            inner: dealer(parties, 7),
            inputs: 0,
            masks: 0,
        }
    }
}

impl DistributedRandomness for Counting {
    fn randomness_model(&self) -> RandomnessModel {
        self.inner.randomness_model()
    }
    fn parties(&self) -> usize {
        self.inner.parties()
    }
    fn threshold(&self) -> usize {
        self.inner.threshold()
    }
    fn shared_mask(&mut self) -> Result<Vec<Share>, MpcError> {
        self.masks += 1;
        self.inner.shared_mask()
    }
    fn shared_nonzero_mask(&mut self) -> Result<Vec<Share>, MpcError> {
        self.masks += 1;
        self.inner.shared_nonzero_mask()
    }
    fn vss_own_input(&mut self, secret: Fp) -> Result<Vec<Share>, MpcError> {
        self.inputs += 1;
        self.inner.vss_own_input(secret)
    }
    fn oblivious_shuffle(
        &mut self,
        col: SecretColumn,
    ) -> Result<(SecretColumn, ShuffleCost), MpcError> {
        self.inner.oblivious_shuffle(col)
    }
}

pub(crate) fn dealer(parties: usize, seed: u64) -> ShamirDealer {
    ShamirBackend::new_seeded(parties, seed).unwrap().dealer()
}

pub(crate) fn fps(values: &[u64]) -> Vec<Fp> {
    values.iter().map(|&v| Fp::new(v)).collect()
}

/// Keys at the edges of the field, where a comparison of bounded values would go wrong.
const EDGE_KEYS: [u64; 9] = [
    0,
    1,
    2,
    (1 << 60) - 1,
    1 << 60,
    (1 << 60) + 1,
    P - 3,
    P - 2,
    P - 1,
];

/// A table whose validity bits are secret, as an earlier operation would leave it. Invalid
/// rows keep their cells.
pub(crate) fn with_validity(
    c: &mut TableCircuit<'_>,
    rows: &[Vec<Fp>],
    cells: usize,
    valid: &[bool],
) -> SharedTable {
    let mut table = c.share_table(rows, cells).unwrap();
    for (lane, &v) in table.lanes.iter_mut().zip(valid) {
        lane[0] = c.share_input(Fp::new(v as u64)).unwrap();
    }
    table
}

fn reveal(lane: &Lane, t: usize) -> Vec<u64> {
    lane.iter()
        .map(|s| shamir::reconstruct_degree(s, t).unwrap().value())
        .collect()
}

#[test]
fn comparisons_agree_with_integers_on_the_whole_key_range() {
    for parties in [2, 3, 4, 5] {
        let mut d = dealer(parties, 1);
        let mut c = TableCircuit::new(&mut d).unwrap();
        let rows: Vec<Vec<Fp>> = EDGE_KEYS.iter().map(|&k| fps(&[k])).collect();
        let table = c.share_table(&rows, 1).unwrap();
        let keyed = c.key_by(&table, 0).unwrap();
        // The decomposition returns the canonical bits.
        for (lane, key) in keyed.lanes.iter().zip(EDGE_KEYS) {
            let bits: Vec<u64> = reveal(&lane[..KEY_BITS].to_vec(), c.t);
            let expected: Vec<u64> = (0..KEY_BITS).map(|k| (key >> k) & 1).collect();
            assert_eq!(bits, expected, "key {key}");
        }
        let mut pairs = Vec::new();
        let mut expected = Vec::new();
        for (i, a) in EDGE_KEYS.iter().enumerate() {
            for (j, b) in EDGE_KEYS.iter().enumerate() {
                pairs.push((&keyed.lanes[i][..KEY_BITS], &keyed.lanes[j][..KEY_BITS]));
                expected.push((u64::from(a > b), u64::from(a == b)));
            }
        }
        let greater = c.greater_than(&pairs).unwrap();
        let equal = c.equal(&pairs).unwrap();
        for ((g, e), (want_g, want_e)) in greater.iter().zip(&equal).zip(expected) {
            assert_eq!(reveal(&vec![g.clone(), e.clone()], c.t), [want_g, want_e]);
        }
    }
}

#[test]
fn narrow_comparisons_cover_every_input() {
    let mut d = dealer(3, 2);
    let mut c = TableCircuit::new(&mut d).unwrap();
    for width in 1..=4usize {
        for a in 0..1u64 << width {
            for b in 0..1u64 << width {
                let mut bits = |v: u64| -> Vec<Sharing> {
                    (0..width)
                        .map(|k| c.share_input(Fp::new((v >> k) & 1)).unwrap())
                        .collect()
                };
                let (x, y) = (bits(a), bits(b));
                let greater = c.greater_than(&[(&x, &y)]).unwrap();
                let equal = c.equal(&[(&x, &y)]).unwrap();
                let got = reveal(&vec![greater[0].clone(), equal[0].clone()], c.t);
                assert_eq!(got, [u64::from(a > b), u64::from(a == b)], "{a} {b}");
            }
        }
    }
}

#[test]
fn sort_matches_a_plaintext_sort_and_keeps_rows_whole() {
    let mut data = Data::new(3);
    for parties in [2, 3, 5] {
        for n in 0..=9usize {
            let mut keys: Vec<u64> = (0..n).map(|_| data.below(4)).collect();
            for k in &mut keys {
                *k = [0, 5, P - 1, 1 << 60][*k as usize];
            }
            let rows: Vec<Vec<Fp>> = keys
                .iter()
                .enumerate()
                .map(|(i, &k)| fps(&[k, i as u64 + 100]))
                .collect();
            let mut d = dealer(parties, n as u64);
            let mut c = TableCircuit::new(&mut d).unwrap();
            let table = c.share_table(&rows, 2).unwrap();
            let keyed = c.key_by(&table, 0).unwrap();
            assert!(!keyed.is_sorted());
            let opened = c.opened.len();
            let sorted = c.sort(&keyed).unwrap();
            assert!(sorted.is_sorted());
            assert_eq!(c.opened.len(), opened, "the sort opened something");
            let out: Vec<Vec<Fp>> = c
                .open_rows_in_order(&sorted.into_table().unwrap())
                .unwrap()
                .into_iter()
                .map(|r| r.expect("all rows are valid"))
                .collect();
            // Cell 0 is the key, cell 1 the column it came from, cell 2 the row's own tag.
            let mut got: Vec<Vec<Fp>> = out.iter().map(|r| r[1..].to_vec()).collect();
            assert!(out.iter().all(|r| r[0] == r[1]));
            assert!(out.windows(2).all(|w| w[0][0].value() <= w[1][0].value()));
            let mut want = rows.clone();
            let order = |r: &Vec<Fp>| (r[0].value(), r[1].value());
            got.sort_by_key(order);
            want.sort_by_key(order);
            assert_eq!(got, want);
        }
    }
}

#[test]
fn merge_network_merges_every_pair_of_sorted_bit_runs() {
    // A comparator network that merges all sorted 0-1 runs merges all sorted runs.
    for left in 0..=9usize {
        for right in 0..=9usize {
            let network = MergeNetwork::new(left, right);
            let mut order = network.order.clone();
            order.sort_unstable();
            assert_eq!(order, (0..left + right).collect::<Vec<_>>());
            for layer in &network.layers {
                let mut used = vec![false; left + right];
                for &(i, j) in layer {
                    assert!(!used[i] && !used[j] && i != j);
                    (used[i], used[j]) = (true, true);
                }
            }
            for zeros_left in 0..=left {
                for zeros_right in 0..=right {
                    let mut run: Vec<bool> = (0..left)
                        .map(|i| i >= zeros_left)
                        .chain((0..right).map(|i| i >= zeros_right))
                        .collect();
                    for &(i, j) in network.layers.iter().flatten() {
                        if run[i] & !run[j] {
                            run.swap(i, j);
                        }
                    }
                    let merged: Vec<bool> = network.order.iter().map(|&i| run[i]).collect();
                    assert!(
                        merged.is_sorted(),
                        "{left} {right} {zeros_left} {zeros_right}"
                    );
                }
            }
        }
    }
}

#[test]
fn prefix_scan_combines_every_earlier_item_in_order() {
    let mut d = dealer(3, 1);
    let mut c = TableCircuit::new(&mut d).unwrap();
    for n in 0..=33usize {
        let mut items: Vec<Vec<usize>> = (0..n).map(|i| vec![i]).collect();
        let mut combinations = 0;
        c.prefix_scan(&mut items, |_, pairs| {
            combinations += pairs.len();
            Ok(pairs
                .iter()
                .map(|(a, b)| [&a[..], &b[..]].concat())
                .collect())
        })
        .unwrap();
        for (i, item) in items.iter().enumerate() {
            assert_eq!(*item, (0..=i).collect::<Vec<_>>());
        }
        assert!(combinations <= 2 * n);
    }
}

/// Compact rows `(j + 1, 2j + 1)` under `valid` and compare with a plaintext filter.
fn check_compaction(parties: usize, valid: &[bool], bound: usize) {
    let rows: Vec<Vec<Fp>> = (0..valid.len() as u64)
        .map(|j| fps(&[j + 1, 2 * j + 1]))
        .collect();
    let mut d = dealer(parties, bound as u64);
    let mut c = TableCircuit::new(&mut d).unwrap();
    let table = with_validity(&mut c, &rows, 2, valid);
    let compacted = c.compact(&table, bound).unwrap();
    assert!(c.opened.is_empty(), "compaction opened something");

    let kept: Vec<&Vec<Fp>> = rows
        .iter()
        .zip(valid)
        .filter(|r| *r.1)
        .map(|r| r.0)
        .collect();
    assert_eq!(compacted.can_overflow(), bound < valid.len());
    if let Some(bit) = &compacted.overflow {
        let bit = shamir::reconstruct_degree(bit, c.t).unwrap();
        assert_eq!(bit.value(), u64::from(kept.len() > bound));
    }
    // Look below the interface: every row after the valid ones must be zero.
    assert_eq!(compacted.table.rows(), bound);
    for (i, lane) in compacted.table.lanes.iter().enumerate() {
        let want = match kept.get(i) {
            Some(row) => vec![1, row[0].value(), row[1].value()],
            None => vec![0, 0, 0],
        };
        assert_eq!(reveal(lane, c.t), want, "{valid:?} bound {bound} row {i}");
    }
    assert_eq!(c.accept(compacted).is_err(), kept.len() > bound);
}

#[test]
fn compaction_is_exact_for_every_validity_pattern() {
    for n in 0..=7usize {
        for pattern in 0..1usize << n {
            let valid: Vec<bool> = (0..n).map(|i| (pattern >> i) & 1 == 1).collect();
            for bound in [0, n / 2, n.saturating_sub(1), n, n + 2] {
                check_compaction(3, &valid, bound);
            }
        }
    }
    let mut data = Data::new(9);
    for n in [15usize, 16, 17, 31, 32, 33] {
        for parties in [2, 4, 5] {
            let valid: Vec<bool> = (0..n).map(|_| data.below(3) > 0).collect();
            check_compaction(parties, &valid, n);
            check_compaction(parties, &valid, n / 2);
        }
        check_compaction(3, &vec![false; n], n);
        check_compaction(3, &vec![true; n], n);
    }
}

#[test]
fn steps_and_openings_depend_on_public_sizes_only() {
    let run = |keys: &[u64], valid: &[bool]| {
        let rows: Vec<Vec<Fp>> = keys.iter().map(|&k| fps(&[k, 9])).collect();
        let mut d = dealer(3, 4);
        let mut c = TableCircuit::new(&mut d).unwrap();
        let table = with_validity(&mut c, &rows, 2, valid);
        let keyed = c.key_by(&table, 0).unwrap();
        let sorted = c.sort(&keyed).unwrap().into_table().unwrap();
        let compacted = c.compact(&sorted, 5).unwrap();
        let _ = c.accept(compacted);
        c.steps().to_vec()
    };
    let base = run(
        &[1, 2, 3, 4, 5, 6],
        &[true, false, true, false, true, false],
    );
    assert_eq!(base, run(&[P - 1, 0, 0, 0, 7, 7], &[false; 6]));
    assert_eq!(
        base,
        run(&[6, 5, 4, 3, 2, 1], &[true; 6]),
        "an overflowing run"
    );
    assert_ne!(base, run(&[1, 2, 3, 4, 5], &[true; 5]));
}

#[test]
fn recorded_steps_match_the_randomness_that_was_drawn() {
    for parties in [3, 5] {
        let mut source = Counting::new(parties);
        let mut c = TableCircuit::through(&mut source).unwrap();
        let rows: Vec<Vec<Fp>> = [4, 1, 3, 1, 9].iter().map(|&k| fps(&[k])).collect();
        let table = c.share_table(&rows, 1).unwrap();
        let keyed = c.key_by(&table, 0).unwrap();
        let sorted = c.sort(&keyed).unwrap().into_table().unwrap();
        c.compact(&sorted, 3).unwrap();
        let comm = c.comm().unwrap();
        let steps = c.steps().to_vec();
        let opened = c.opened.len() as u64;
        // One reduction is `2t + 1` re-sharings; every other sharing is an input or a mask.
        let reshared = comm.multiplications as usize * (2 * source.threshold() + 1);
        let shared: usize = steps
            .iter()
            .map(|s| if let CircuitStep::Share(k) = s { *k } else { 0 })
            .sum();
        assert_eq!(source.inputs + source.masks, shared + reshared);
        assert_eq!(comm.field_elements_shared, (shared * parties) as u64);
        assert_eq!(comm.field_elements_reshared, (reshared * parties) as u64);
        assert_eq!(comm.field_elements_opened, opened);
        let rounds = |f: fn(&CircuitStep) -> bool| steps.iter().filter(|s| f(s)).count() as u64;
        assert_eq!(
            comm.mult_rounds,
            rounds(|s| matches!(s, CircuitStep::Multiply(_)))
        );
        assert_eq!(
            comm.open_rounds,
            rounds(|s| matches!(s, CircuitStep::Open(_)))
        );
    }
}

#[test]
fn opened_rows_never_show_the_cells_of_an_invalid_row() {
    let rows: Vec<Vec<Fp>> = (1..=6).map(|j| fps(&[j * 11])).collect();
    let valid = [false, true, false, false, true, true];
    let mut d = dealer(3, 5);
    let mut c = TableCircuit::new(&mut d).unwrap();
    let table = with_validity(&mut c, &rows, 1, &valid);
    let in_order = c.open_rows_in_order(&table).unwrap();
    let want: Vec<Option<Vec<Fp>>> = rows
        .iter()
        .zip(valid)
        .map(|(r, v)| v.then(|| r.clone()))
        .collect();
    assert_eq!(in_order, want);
    assert_eq!(
        c.opened.iter().map(|v| v.value()).collect::<Vec<_>>(),
        [0, 0, 1, 22, 0, 0, 0, 0, 1, 55, 1, 66]
    );

    // The shuffled opening returns the same rows, and not always in the same places.
    let mut orders = std::collections::BTreeSet::new();
    for _ in 0..8 {
        let mut shuffled = c.open_rows(&table).unwrap();
        orders.insert(shuffled.iter().map(Option::is_some).collect::<Vec<_>>());
        shuffled.sort_by_key(|r| r.as_ref().map(|r| r[0].value()));
        assert_eq!(shuffled[..3], [None, None, None]);
        assert_eq!(shuffled[3..], [1, 4, 5].map(|i| Some(rows[i].clone())));
    }
    assert!(orders.len() > 1);
}

#[test]
fn projection_reorders_and_drops_cells() {
    let mut d = dealer(3, 5);
    let mut c = TableCircuit::new(&mut d).unwrap();
    let table = c.share_table(&[fps(&[1, 2, 3])], 3).unwrap();
    let projected = table.project(&[2, 0]).unwrap();
    assert_eq!(projected.cells(), 2);
    assert_eq!(
        c.open_rows_in_order(&projected).unwrap(),
        [Some(fps(&[3, 1]))]
    );
    assert!(table.project(&[3]).is_err());
}

#[test]
fn bad_shapes_are_refused_before_anything_is_shared() {
    let mut source = Counting::new(3);
    let mut c = TableCircuit::through(&mut source).unwrap();
    let row = KeyedRow {
        key: Fp::one(),
        cells: fps(&[1]),
    };
    assert!(c.share_keyed(std::slice::from_ref(&row), 2).is_err());
    assert!(c
        .share_keyed(&vec![row.clone(); MAX_TABLE_ROWS + 1], 1)
        .is_err());
    assert!(c.share_keyed(&[], MAX_TABLE_CELLS + 1).is_err());
    assert!(c.share_table(&[fps(&[1])], 0).is_err());
    let empty = c.share_table(&[], 1).unwrap();
    assert!(c.compact(&empty, MAX_TABLE_ROWS + 1).is_err());
    assert!(c.key_by(&empty, 1).is_err());
    // Each number is allowed on its own, but not all of them together.
    assert!(c.check_size(MAX_TABLE_ROWS, MAX_TABLE_CELLS).is_ok());
    let mut many = dealer(13, 1);
    let mut c13 = TableCircuit::new(&mut many).unwrap();
    let wide = c13.share_table(&[], MAX_TABLE_CELLS).unwrap();
    match c13.compact(&wide, MAX_TABLE_ROWS) {
        Err(MpcError::Protocol(m)) => assert!(m.contains("memory budget"), "{m}"),
        other => panic!(
            "expected a refusal, got {:?}",
            other.map(|c| c.table.rows())
        ),
    }
    assert!(c.steps().is_empty());
    assert_eq!(source.inputs + source.masks, 0);
    assert!(!format!("{row:?}").contains("Fp"));
}

#[test]
fn a_table_from_other_party_parameters_is_refused() {
    let mut five = dealer(5, 1);
    let table = TableCircuit::new(&mut five)
        .unwrap()
        .share_table(&[fps(&[1])], 1)
        .unwrap();
    let mut three = dealer(3, 1);
    let mut c = TableCircuit::new(&mut three).unwrap();
    assert!(c.compact(&table, 1).is_err());
    assert!(c.open_rows(&table).is_err());
    assert!(c.key_by(&table, 0).is_err());
    // Four and three parties share a threshold of 1; an empty table has no shares to check.
    let mut four = dealer(4, 1);
    let table = TableCircuit::new(&mut four)
        .unwrap()
        .share_table(&[fps(&[1])], 1)
        .unwrap();
    assert!(c.compact(&table, 1).is_err());
}

#[test]
fn the_memory_budget_counts_parties_rows_and_width() {
    let mut d = dealer(4, 1);
    let c = TableCircuit::new(&mut d).unwrap();
    let rows = MAX_TABLE_SHARES / 4 / 8;
    assert!(c.check_shares(rows, 8).is_ok());
    assert!(c.check_shares(rows + 1, 8).is_err());
    assert!(c.check_shares(rows, 9).is_err());
    assert!(c.check_shares(usize::MAX, usize::MAX).is_err());
}

#[test]
fn size_guards_accept_the_limit_and_refuse_the_next_size() {
    assert!(check_rows(MAX_TABLE_ROWS).is_ok());
    assert!(check_rows(MAX_TABLE_ROWS + 1).is_err());
    assert!(check_cells(MAX_TABLE_CELLS).is_ok());
    assert!(check_cells(MAX_TABLE_CELLS + 1).is_err());
    assert!(check_column(2, 3).is_ok());
    assert!(check_column(3, 3).is_err());

    // The caller's own table fits this circuit; one with another threshold does not, even
    // when it is empty and has no shares to count.
    let mut three = dealer(3, 1);
    let mut c = TableCircuit::new(&mut three).unwrap();
    let keyed = c.share_keyed(&[], 0).unwrap();
    assert!(c.check_keyed(&keyed).is_ok());
    assert!(c.check_table(&keyed.lanes, c.t).is_ok());
    assert!(c.check_table(&keyed.lanes, c.t + 1).is_err());
}
