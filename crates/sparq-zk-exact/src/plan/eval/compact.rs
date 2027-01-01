//! Keep the few rows of page 0 that have one predicate.
//!
//! A shifting network moves every matching row up by the number of rows before
//! it that don't match, the holes. Three layers move a row by 1, 2 and 4. Then
//! the row is at a position with the right remainder modulo eight, so the rows
//! at positions with equal remainders are added.
//!
//! The holder chooses the moves, so each row carries a weight, which starts at
//! two to the power of its holes. A move by `s` divides the weight by `2^s`, and
//! so does the last sum for the distance that it bridges. The network is linear
//! once the moves are fixed. A matching row with `r` matching rows before it
//! thus ends in one of the eight outputs `k` with the weight `2^(k - r)`, and an
//! output holds the sum of what ends there. The relation only demands that the
//! weight of each output is zero or one:
//!
//! * The outputs divide the n matching rows. If the set U has the weight one,
//!   the sum of `2^-r` over all `r < n` is the sum of `2^-k` over U. No U has
//!   that in the field if n is above eight, see the test of these sums.
//! * The powers `2^(7 + k - r)` of the rows in output k are then different
//!   integers of at most 15 bits. Their sum is zero or `2^7`, so the output is
//!   empty or holds row k alone. All n rows end somewhere, so none is missing.
//!
//! As a lookup directory does, this opens only the rows that the query names.
//! The signed count is part of the page root. The rows of other predicates
//! can't change the answer, so nothing checks their form. A registry credential
//! signs no count. Its rows say themselves whether they are used, and only used
//! rows match.
use super::*;
use ark_ff::Field;

/// Row operations per row of the page: one selection and three moves.
pub(in crate::plan) const MOVES: usize = 4;
// The words of a row beside the predicate, which every output shares.
const WORDS: [usize; 5] = [0, 1, 3, 4, 5];

/// The six words of a row of page 0. A registry row also has a bit that tells
/// whether it is used.
pub(super) struct Row {
    words: Vec<Wire>,
    used: Option<Bit>,
}
impl Row {
    pub fn signed(words: Vec<Wire>) -> Self {
        Self { words, used: None }
    }
    pub fn registry(used: &Bit, [s, p, o]: &[Cell; 3]) -> Self {
        let words = [&s.id, &s.kind, &p.id, &o.id, &o.kind, &o.value];
        Self {
            words: words.map(Wire::clone).to_vec(),
            used: Some(used.clone()),
        }
    }
    fn matches(&self, predicate: &Wire) -> Result<Bit> {
        let hit = self.words[2].is_eq(predicate)?;
        Ok(match &self.used {
            Some(used) => hit & used,
            None => hit,
        })
    }
}

/// The rows of page 0 of one credential.
pub(super) struct Source {
    cs: Cs,
    pub slot: usize,
    live: Bit,
    rows: Vec<Row>,
}
impl Source {
    pub fn new(cs: &Cs, slot: usize, live: &Bit, rows: Vec<Row>) -> Self {
        Self {
            cs: cs.clone(),
            slot,
            live: live.clone(),
            rows,
        }
    }
}

/// The choices of the holder. Every move is zero or one.
struct Route {
    moves: [Vec<Fr>; 3],
    used: [bool; FEW],
}
impl Route {
    fn of(hits: &[bool]) -> Self {
        let mut holes = 0;
        // The remaining distance of the matching row at each position.
        let mut place = vec![None; hits.len()];
        for (place, hit) in place.iter_mut().zip(hits) {
            if *hit {
                *place = Some(holes);
            } else {
                holes += 1;
            }
        }
        // Two matching rows have at least as many positions as holes between
        // them, so taking the low bits first never moves one onto another.
        let moves = std::array::from_fn(|layer| {
            let step = 1 << layer;
            let goes = |d: &Option<usize>| d.is_some_and(|d| d & step != 0);
            let moves = place.iter().map(goes).collect::<Vec<_>>();
            for p in (step..place.len()).filter(|p| moves[*p]) {
                place[p - step] = place[p].take();
            }
            moves.into_iter().map(Fr::from).collect()
        });
        let count = hits.len() - holes;
        Self {
            moves,
            used: std::array::from_fn(|k| k < count),
        }
    }
}

fn bit(cs: &Cs, v: bool) -> Result<Bit> {
    if cs.is_none() {
        Ok(Bit::constant(v))
    } else {
        Bit::new_witness(cs.clone(), || Ok(v))
    }
}

/// The rows of `rows` with this predicate, in their order, and which outputs
/// are used. The other outputs are zero. This fails for more than eight.
pub(super) fn compact(source: &Source, predicate: &Wire) -> Result<Vec<([Wire; 6], Bit)>> {
    routed(source, predicate, Route::of)
}

fn routed(
    Source { cs, live, rows, .. }: &Source,
    predicate: &Wire,
    route: impl FnOnce(&[bool]) -> Route,
) -> Result<Vec<([Wire; 6], Bit)>> {
    // Dividing by a power of two, also to the power of a distance.
    let half = Fr::from(2).inverse().expect("odd field");
    let mut weight = constant(1);
    let mut count = constant(0);
    let mut hits = vec![];
    let mut items = vec![];
    for row in rows {
        let hit = row.matches(predicate)?;
        let double = weight.double()?;
        let next = hit.select(&weight, &double)?;
        let on = Wire::from(hit.clone());
        // The weight of a matching row, and zero for any other.
        let mut item = vec![double - &next];
        item.extend(WORDS.map(|j| &on * &row.words[j]));
        items.push(item);
        hits.push(hit.value().unwrap_or(false));
        count += on;
        weight = next;
    }
    // A slot without a credential has no signed rows, only free words.
    count.require_zero_when(&!live)?;
    let route = route(&hits);
    for (layer, moves) in route.moves.iter().enumerate() {
        let step = 1 << layer;
        let scale = half.pow([step as u64]);
        for p in step..items.len() {
            let go = alloc(cs, moves[p])?;
            go.mul_equals(&(&go - constant(1)), &constant(0))?;
            for j in 0..items[p].len() {
                let moved = &go * &items[p][j];
                items[p][j] -= &moved;
                items[p - step][j] += if j == 0 { moved * scale } else { moved };
            }
        }
    }
    let mut lanes = vec![vec![constant(0); 1 + WORDS.len()]; FEW];
    for (p, item) in items.iter().enumerate() {
        let k = p % FEW;
        lanes[k][0] += &item[0] * half.pow([(p - k) as u64]);
        for (sum, word) in lanes[k][1..].iter_mut().zip(&item[1..]) {
            *sum += word;
        }
    }
    let mut out = vec![];
    for (lane, used) in lanes.iter().zip(route.used) {
        let on = bit(cs, used)?;
        (&lane[0] - Wire::from(on.clone())).require_zero()?;
        // A fresh word instead of a sum over the whole page.
        let mut words = lane[1..].iter().map(|sum| {
            if cs.is_none() {
                return Ok(sum.clone());
            }
            let word = Wire::new_witness(cs.clone(), || sum.value())?;
            (&word - sum).require_zero()?;
            Ok(word)
        });
        let mut word = || words.next().expect("five words");
        let (id, kind) = (word()?, word()?);
        let predicate = Wire::from(on.clone()) * predicate;
        out.push(([id, kind, predicate, word()?, word()?, word()?], on));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_relations::gr1cs::{ConstraintSystem, R1CS_PREDICATE_LABEL};
    use rand::{rngs::StdRng, seq::index, Rng, SeedableRng};

    const PREDICATE: u64 = 7;
    type Table = Vec<[u64; 6]>;

    fn table(rng: &mut StdRng, rows: usize, hits: &[usize]) -> Table {
        let mut table: Table = (0..rows)
            .map(|_| std::array::from_fn(|_| rng.gen_range(100..1 << 40)))
            .collect();
        for &i in hits {
            table[i][2] = PREDICATE;
        }
        table
    }
    fn source(cs: &Cs, table: &Table, live: bool) -> Source {
        let words = |row: &[u64; 6]| {
            let words = row.map(|x| alloc(cs, x.into()).unwrap());
            Row::signed(words.to_vec())
        };
        let live = bit(cs, live).unwrap();
        Source::new(cs, 0, &live, table.iter().map(words).collect())
    }
    type Kept = Vec<([Fr; 6], bool)>;
    fn values(out: &[([Wire; 6], Bit)]) -> Kept {
        let row = |(w, on): &([Wire; 6], Bit)| {
            let words = std::array::from_fn(|j| w[j].value().unwrap());
            (words, on.value().unwrap())
        };
        out.iter().map(row).collect()
    }
    fn expected(table: &Table) -> Kept {
        let mut kept: Kept = table
            .iter()
            .filter(|row| row[2] == PREDICATE)
            .map(|row| (row.map(Fr::from), true))
            .collect();
        kept.resize(FEW, ([Fr::from(0); 6], false));
        kept
    }
    // Whether the network accepts this route, over an allocated table.
    fn accepts(table: &Table, live: bool, route: impl FnOnce(&[bool]) -> Route) -> bool {
        let cs = ConstraintSystem::new_ref();
        routed(&source(&cs, table, live), &constant(PREDICATE), route).unwrap();
        cs.is_satisfied().unwrap()
    }

    #[test]
    fn matching_rows_keep_their_order_and_words() {
        let mut rng = StdRng::seed_from_u64(1);
        for rows in [64, 256] {
            for n in 0..=FEW {
                let mut sets = vec![
                    (0..n).collect::<Vec<_>>(),
                    (rows - n..rows).collect(),
                    (0..n).map(|i| i * rows / FEW).collect(),
                ];
                sets.extend((0..5).map(|_| {
                    let mut set = index::sample(&mut rng, rows, n).into_vec();
                    set.sort();
                    set
                }));
                for hits in sets {
                    let table = table(&mut rng, rows, &hits);
                    let cs = ConstraintSystem::new_ref();
                    let predicate = alloc(&cs, PREDICATE.into()).unwrap();
                    let out = compact(&source(&cs, &table, true), &predicate).unwrap();
                    assert!(cs.is_satisfied().unwrap(), "{hits:?}");
                    assert_eq!(values(&out), expected(&table), "{hits:?}");
                    let native = source(&Cs::None, &table, true);
                    let out = compact(&native, &constant(PREDICATE)).unwrap();
                    assert_eq!(values(&out), expected(&table), "{hits:?}");
                }
            }
        }
    }

    // A registry credential can sign words in a row that it calls unused.
    #[test]
    fn unused_rows_do_not_match() {
        let mut rng = StdRng::seed_from_u64(9);
        let all: Vec<_> = (0..16).collect();
        let table = table(&mut rng, 16, &all);
        for used in [vec![], vec![0], vec![2, 3, 9], all[8..].to_vec(), all] {
            let cs = ConstraintSystem::new_ref();
            let mut source = source(&cs, &table, true);
            let mut expected = vec![];
            for (i, row) in source.rows.iter_mut().enumerate() {
                let on = used.contains(&i);
                row.used = Some(bit(&cs, on).unwrap());
                if on {
                    expected.push((table[i].map(Fr::from), true));
                }
            }
            let out = compact(&source, &constant(PREDICATE)).unwrap();
            assert_eq!(cs.is_satisfied().unwrap(), used.len() <= FEW);
            if used.len() <= FEW {
                expected.resize(FEW, ([Fr::from(0); 6], false));
                assert_eq!(values(&out), expected, "{used:?}");
            }
        }
    }

    #[test]
    fn more_than_eight_rows_are_refused() {
        let mut rng = StdRng::seed_from_u64(2);
        for n in [FEW + 1, 2 * FEW, 63, 64] {
            let table = table(&mut rng, 64, &(0..n).collect::<Vec<_>>());
            let native = source(&Cs::None, &table, true);
            assert!(compact(&native, &constant(PREDICATE)).is_err());
            assert!(!accepts(&table, true, Route::of));
            assert!(!accepts(&table, true, |hits| Route {
                used: [true; FEW],
                ..Route::of(hits)
            }));
        }
    }

    // The outputs of weight one are the first n, and n is at most eight. This
    // covers the sums that wrap around the field.
    #[test]
    fn weights_of_the_outputs_determine_the_count() {
        let half = Fr::from(2).inverse().unwrap();
        let power = |r: usize| half.pow([r as u64]);
        let mut total = Fr::from(0);
        for n in 0..=256 {
            for set in 0..1usize << FEW {
                let ones = (0..FEW).filter(|k| set >> k & 1 == 1);
                let equal = ones.map(power).sum::<Fr>() == total;
                assert_eq!(equal, n <= FEW && set == (1 << n) - 1, "{n} {set}");
            }
            total += power(n);
        }
    }

    // Rows 1, 3, 4 and 9 match, so they have 1, 2, 2 and 6 holes.
    const HITS: [usize; 4] = [1, 3, 4, 9];

    #[test]
    fn other_routes_are_refused() {
        let table = table(&mut StdRng::seed_from_u64(3), 16, &HITS);
        let altered = |change: fn(&mut Route)| {
            accepts(&table, true, |hits| {
                let mut route = Route::of(hits);
                change(&mut route);
                route
            })
        };
        assert!(altered(|_| ()));
        for (name, change) in [
            // Row 9 stays at the end, although its output is still used.
            ("left out", (|r| r.moves[1][9] = 0.into()) as fn(&mut Route)),
            // Row 3 goes to output zero and row 1 to output one.
            ("swapped", |r| {
                r.moves[0][1] = 0.into();
                r.moves[0][3] = 1.into();
            }),
            ("not used", |r| r.used[3] = false),
            ("used without a row", |r| r.used[4] = true),
            ("used in place of another", |r| r.used.swap(3, 4)),
        ] {
            assert!(!altered(change), "{name}");
        }
    }

    // Take every witness from a table with other matching rows, but leave the
    // signed table as it was.
    #[test]
    fn other_words_are_refused() {
        let honest = table(&mut StdRng::seed_from_u64(4), 16, &HITS);
        let accepted = |other: &Table| {
            let build = |table: &Table| {
                let cs = ConstraintSystem::new_ref();
                compact(&source(&cs, table, true), &constant(PREDICATE)).unwrap();
                assert!(cs.is_satisfied().unwrap());
                cs
            };
            let cs = build(other);
            let signed = build(&honest);
            let signed = signed.borrow().unwrap();
            // The liveness bit and the table come first.
            let own = 1 + 6 * honest.len();
            let words = &signed.assignments.witness_assignment[..own];
            cs.borrow_mut().unwrap().assignments.witness_assignment[..own].copy_from_slice(words);
            cs.is_satisfied().unwrap()
        };
        assert!(accepted(&honest));
        let mut repeated = honest.clone();
        repeated[3] = honest[1];
        assert!(!accepted(&repeated));
        let mut swapped = honest.clone();
        swapped.swap(3, 9);
        assert!(!accepted(&swapped));
        for j in WORDS {
            let mut changed = honest.clone();
            changed[4][j] += 1;
            assert!(!accepted(&changed), "word {j}");
        }
    }

    #[test]
    fn a_slot_without_a_credential_has_no_rows() {
        let mut rng = StdRng::seed_from_u64(5);
        assert!(accepts(&table(&mut rng, 16, &[]), false, Route::of));
        assert!(!accepts(&table(&mut rng, 16, &[2]), false, Route::of));
    }

    // Only the inverse of a comparison of equal words is free, and it has no
    // effect. There is one for each matching row.
    #[test]
    fn no_other_word_of_the_network_is_free() {
        let table = table(&mut StdRng::seed_from_u64(6), 16, &HITS);
        let cs = ConstraintSystem::new_ref();
        let source = source(&cs, &table, true);
        let from = cs.num_witness_variables();
        compact(&source, &constant(PREDICATE)).unwrap();
        let outputs = cs.num_witness_variables() - FEW * (1 + WORDS.len());
        let free = crate::r1cs::free_witnesses(&cs, from);
        assert_eq!(free.len(), HITS.len());
        assert!(free.iter().all(|i| *i < outputs));
    }

    // How many rows of the matrices an assignment breaks.
    fn broken(cs: &Cs, change: impl FnOnce(&mut [Fr])) -> usize {
        cs.finalize();
        let m = &cs.to_matrices().unwrap()[R1CS_PREDICATE_LABEL];
        let mut z = cs.borrow().unwrap().assignments.instance_assignment.clone();
        let public = z.len();
        z.extend(&cs.borrow().unwrap().assignments.witness_assignment);
        change(&mut z[public..]);
        let dot = |row: &[(Fr, usize)]| row.iter().map(|(c, i)| *c * z[*i]).sum::<Fr>();
        let holds = |r: &usize| dot(&m[0][*r]) * dot(&m[1][*r]) == dot(&m[2][*r]);
        (0..m[0].len()).filter(|r| !holds(r)).count()
    }

    // One matching row with one hole that stays has the weight two. Then only
    // the demand that a used bit is a bit refuses the output.
    #[test]
    fn a_used_bit_is_a_bit() {
        let table = table(&mut StdRng::seed_from_u64(7), 16, &[1]);
        let stays = |hits: &[bool]| Route {
            moves: std::array::from_fn(|_| vec![0.into(); hits.len()]),
            used: [false; FEW],
        };
        let cs = ConstraintSystem::new_ref();
        routed(&source(&cs, &table, true), &constant(PREDICATE), stays).unwrap();
        let second = cs.num_witness_variables() - (FEW - 1) * (1 + WORDS.len());
        assert_eq!(broken(&cs, |_| ()), 1);
        assert_eq!(broken(&cs, |z| z[second] = 1.into()), 1);
        assert_eq!(broken(&cs, |z| z[second] = 2.into()), 1);
    }

    // Moves by other numbers can mix two rows and keep all weights. Here the
    // first output is minus the first row plus four times the second, and the
    // second output is twice the first row minus three times the second. Only
    // the demand that a move is a bit refuses these two moves.
    #[test]
    fn a_move_is_a_bit() {
        let table = table(&mut StdRng::seed_from_u64(8), 16, &[1, 2]);
        let mixes = |hits: &[bool]| {
            let mut route = Route::of(hits);
            route.moves[0][1] = -Fr::from(1);
            route.moves[0][2] = -Fr::from(3);
            route.moves[1][2] = 1.into();
            route
        };
        let cs = ConstraintSystem::new_ref();
        let out = routed(&source(&cs, &table, true), &constant(PREDICATE), mixes).unwrap();
        let mixed = Fr::from(4) * Fr::from(table[2][0]) - Fr::from(table[1][0]);
        assert_eq!(values(&out)[0].0[0], mixed);
        assert_eq!(broken(&cs, |_| ()), 2);
    }
}
