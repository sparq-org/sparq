use super::math::Stream;
use super::party::Round;
use super::*;

mod absent;
pub(super) mod checked;
mod compatibility;
mod encoding;
mod turns;

thread_local! {
    // Only the threads of a fixed-seed transcript opt in.
    static SEED: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

pub(super) fn fixed_seed() -> Option<[u64; 4]> {
    let n = SEED.get()?;
    SEED.set(Some(n + 1));
    Some([n; 4])
}

/// The rows of all holders in the clear, with small numbers as keys.
#[derive(Debug, Clone, Default)]
struct Tables {
    /// For each holder: keys, group, value.
    fact: Vec<Vec<(Vec<u64>, usize, u64)>>,
    /// For each join and holder: key, amount.
    registers: Vec<Vec<Vec<(u64, u64)>>>,
}

fn key(join: usize, k: u64) -> JoinKey {
    JoinKey::of_term(&format!("<https://example.org/{join}/{k}>"))
}

impl Tables {
    fn rows(&self) -> Vec<HolderRows> {
        let fact = self.fact.iter().map(|rows| {
            rows.iter()
                .map(|(keys, group, value)| FactRow {
                    keys: keys.iter().enumerate().map(|(j, &k)| key(j, k)).collect(),
                    group: *group,
                    value: *value,
                })
                .collect()
        });
        fact.enumerate()
            .map(|(h, fact)| HolderRows {
                source: None,
                fact,
                registers: self
                    .registers
                    .iter()
                    .enumerate()
                    .map(|(j, parts)| {
                        parts[h]
                            .iter()
                            .map(|&(k, amount)| RegisterRow {
                                key: key(j, k),
                                amount,
                            })
                            .collect()
                    })
                    .collect(),
            })
            .collect()
    }

    /// The totals, computed row by row.
    fn totals(&self, query: &Query) -> Vec<Option<u64>> {
        let mut out = vec![(query.groups == 1).then_some(0); query.groups];
        for (holder, rows) in self.fact.iter().enumerate() {
            for (keys, group, value) in rows {
                if query.distinct
                    && self.fact[..holder]
                        .iter()
                        .flatten()
                        .any(|(earlier, _, _)| earlier.last() == keys.last())
                {
                    continue;
                }
                let mut weight = 1;
                for ((k, parts), join) in keys.iter().zip(&self.registers).zip(&query.joins) {
                    let hits = parts.iter().flatten().filter(|(r, _)| r == k);
                    weight *= match join.weight {
                        Weight::Once => u64::from(hits.count() > 0),
                        Weight::Absent => u64::from(hits.count() == 0),
                        Weight::Pairs { .. } => hits.map(|(_, amount)| amount).sum(),
                    };
                }
                if weight > 0 {
                    *out[*group].get_or_insert(0) += weight * value;
                }
            }
        }
        out
    }

    fn query(&self, weights: &[Weight], groups: usize, output: Output) -> Query {
        Query {
            layout: Layout::Cheapest,
            distinct: false,
            fact_rows: self.fact.iter().map(Vec::len).collect(),
            joins: self
                .registers
                .iter()
                .zip(weights)
                .map(|(parts, &weight)| Join {
                    register_rows: parts.iter().map(Vec::len).collect(),
                    weight,
                })
                .collect(),
            groups,
            max_value: 1000,
            output,
        }
    }
}

const PAIRS: Weight = Weight::Pairs { max_amount: 5 };

/// Random rows with keys below `keys`, so that many repeat inside and across holders.
fn random_tables(
    stream: &mut Stream,
    fact: &[usize],
    registers: &[&[usize]],
    keys: u64,
    groups: usize,
) -> Tables {
    let mut draw = |below: u64| stream.bits(1)[0] % below;
    Tables {
        fact: fact
            .iter()
            .map(|&n| {
                (0..n)
                    .map(|_| {
                        let row = registers.iter().map(|_| draw(keys)).collect();
                        (row, draw(groups as u64) as usize, draw(1001))
                    })
                    .collect()
            })
            .collect(),
        registers: registers
            .iter()
            .map(|parts| {
                parts
                    .iter()
                    .map(|&n| (0..n).map(|_| (draw(keys), draw(6))).collect())
                    .collect()
            })
            .collect(),
    }
}

// Exercise both forced layouts wherever they apply.
pub(super) fn layouts(joins: usize, groups: usize) -> impl Iterator<Item = Layout> {
    let choices: &[Layout] = if joins == 1 && groups > 1 {
        &[Layout::Columns, Layout::Rows]
    } else {
        &[Layout::Cheapest]
    };
    choices.iter().copied()
}

fn check(tables: &Tables, weights: &[Weight], groups: usize, run: u8) -> [Outcome; 3] {
    let mut query = tables.query(weights, groups, Output::Total);
    let mut results = None;
    for layout in layouts(weights.len(), groups) {
        query.layout = layout;
        results = Some(check_query(tables, &query, run));
    }
    results.unwrap()
}

fn check_query(tables: &Tables, query: &Query, run: u8) -> [Outcome; 3] {
    let expected = tables.totals(query);
    let plan = Plan::new(query.clone(), [run; 32]).unwrap();
    let outcomes = run_in_process(&plan, &tables.rows()).unwrap();
    assert!(outcomes.iter().all(|o| o.plan == plan.digest()));
    assert_eq!(
        outcomes[0].answer,
        Answer::Totals(expected.clone()),
        "{query:?}"
    );

    // One threshold that a total meets exactly, and one just below it.
    let first = expected[0].unwrap_or(0);
    for limit in [first, first.saturating_sub(1)] {
        let query = Query {
            output: Output::Above(limit),
            ..query.clone()
        };
        let plan = Plan::new(query, [run + 1; 32]).unwrap();
        let answer = run_in_process(&plan, &tables.rows()).unwrap()[0]
            .answer
            .clone();
        let above = expected.iter().map(|t| t.unwrap_or(0) > limit).collect();
        assert_eq!(
            answer,
            Answer::Above(above),
            "limit {limit} for {expected:?}"
        );
    }
    outcomes
}

#[test]
fn sums_over_one_join_agree_with_the_clear_sum() {
    let mut stream = Stream::for_test(1);
    for (fact, register) in [
        (&[20, 30, 25][..], &[10, 5, 12][..]),
        (&[40, 0], &[0, 9]),
        (&[1], &[1]),
        (&[3, 2, 0, 4, 1], &[2, 2, 2, 2, 2]),
    ] {
        for weight in [Weight::Once, PAIRS] {
            for groups in [1, 4, 35] {
                let tables = random_tables(&mut stream, fact, &[register], 15, groups);
                check(&tables, &[weight], groups, 7);
            }
        }
    }
}

#[test]
fn sums_over_several_joins_agree_with_the_clear_sum() {
    let mut stream = Stream::for_test(2);
    for groups in [1, 3] {
        for weights in [
            [Weight::Once, PAIRS, Weight::Once],
            [PAIRS, PAIRS, Weight::Once],
        ] {
            let registers: [&[usize]; 3] = [&[4, 5, 6], &[8, 0, 3], &[0, 0, 9]];
            let tables = random_tables(&mut stream, &[25, 0, 40], &registers[..2], 8, groups);
            check(&tables, &weights[..2], groups, 11);
            let tables = random_tables(&mut stream, &[25, 0, 40], &registers, 8, groups);
            check(&tables, &weights, groups, 13);
        }
    }
}

#[test]
fn five_joins_use_two_row_product_rounds() {
    let weights = [Weight::Once, PAIRS, Weight::Once, PAIRS, PAIRS];
    for groups in [1, 3] {
        let tables = Tables {
            fact: vec![
                vec![(vec![1; 5], 0, 7), (vec![1, 1, 1, 1, 9], 0, 13)],
                vec![(vec![2; 5], groups - 1, 11)],
                vec![],
            ],
            registers: vec![vec![vec![(1, 2), (2, 3)], vec![(1, 1)], vec![(2, 1)]]; 5],
        };
        for outcome in check(&tables, &weights, groups, 18) {
            // Two maps and two product rounds, then markers for groups.
            assert_eq!(outcome.phases[2].traffic.rounds, 4 + u64::from(groups > 1));
        }
    }
}

#[test]
fn many_different_keys_are_found() {
    // More rows than one word of bits and more than one chunk of random numbers.
    let mut stream = Stream::for_test(4);
    for weight in [Weight::Once, PAIRS] {
        let tables = random_tables(&mut stream, &[3000, 2500], &[&[1500, 2000]], 6000, 1);
        check(&tables, &[weight], 1, 17);
    }
}

#[test]
fn the_register_can_be_much_larger_than_the_fact_table() {
    let mut stream = Stream::for_test(10);
    for weight in [Weight::Once, PAIRS] {
        let tables = random_tables(&mut stream, &[4, 3], &[&[700, 500]], 1200, 1);
        let [outcome, ..] = check(&tables, &[weight], 1, 19);
        assert_ne!(outcome.answer, Answer::Totals(vec![Some(0)]));
    }
}

/// A plan with every kind of message, and rows for it.
fn plan_with_everything() -> (Plan, Vec<HolderRows>) {
    let mut stream = Stream::for_test(6);
    let groups = 33;
    let tables = random_tables(&mut stream, &[9, 7], &[&[5, 4], &[3, 6]], 8, groups);
    let query = tables.query(&[Weight::Once, PAIRS], groups, Output::Total);
    (Plan::new(query, [9; 32]).unwrap(), tables.rows())
}

/// Runs the plan with a thread on every link, which passes each message to `change` first. Links
/// have the names `(from, to)`, with parties 0 to 2 and holder `h` as `3 + h`.
fn run_with_changes(
    plan: &Plan,
    holders: &[HolderRows],
    change: &(impl Fn((usize, usize), usize, &mut Vec<u64>) + Sync),
) -> Vec<Result<Outcome, MpcError>> {
    intercept(plan, holders, false, change)
}

fn intercept(
    plan: &Plan,
    holders: &[HolderRows],
    fixed: bool,
    change: &(impl Fn((usize, usize), usize, &mut Vec<u64>) + Sync),
) -> Vec<Result<Outcome, MpcError>> {
    intercept_with(plan, holders, fixed, &|_| {}, change)
}

fn intercept_with(
    plan: &Plan,
    holders: &[HolderRows],
    fixed: bool,
    setup: &(impl Fn(usize) + Sync),
    change: &(impl Fn((usize, usize), usize, &mut Vec<u64>) + Sync),
) -> Vec<Result<Outcome, MpcError>> {
    scheduled(plan, holders, fixed, setup, change, [false; 3])
}

pub(super) fn scheduled(
    plan: &Plan,
    holders: &[HolderRows],
    fixed: bool,
    setup: &(impl Fn(usize) + Sync),
    change: &(impl Fn((usize, usize), usize, &mut Vec<u64>) + Sync),
    parallel: [bool; 3],
) -> Vec<Result<Outcome, MpcError>> {
    std::thread::scope(|scope| {
        let link = |a: usize, b: usize| {
            let (end_a, mut at_a) = Link::pair();
            let (end_b, mut at_b) = Link::pair();
            // Each direction needs its own thread, so split both links.
            let (to_a, to_b) = (at_a.take_sender(), at_b.take_sender());
            for (name, mut from, to) in [((a, b), at_a, to_b), ((b, a), at_b, to_a)] {
                scope.spawn(move || {
                    let mut number = 0;
                    while let Some(mut message) = from.receive_any() {
                        change(name, number, &mut message);
                        number += 1;
                        if to.send(message).is_err() {
                            break;
                        }
                    }
                });
            }
            (end_a, end_b)
        };
        let [(n0, p1), (n1, p2), (n2, p0)] = [0, 1, 2].map(|i| link(i, (i + 1) % 3));
        let mut to_holders = [vec![], vec![], vec![]];
        for (h, rows) in holders.iter().enumerate() {
            let mut links = [0, 1, 2].map(|party| {
                let (holder, end) = link(3 + h, party);
                to_holders[party].push(end);
                holder
            });
            scope.spawn(move || {
                SEED.set(fixed.then_some(4 + 3 * h as u64));
                share_rows(plan, h, rows, &mut links)
            });
        }
        let parties: Vec<_> = [(n0, p0), (n1, p1), (n2, p2)]
            .into_iter()
            .zip(to_holders)
            .enumerate()
            .map(|(id, ((next, previous), mut links))| {
                scope.spawn(move || {
                    SEED.set(fixed.then_some(1 + id as u64));
                    setup(id);
                    let mut party = Party::connect(id, next, previous, plan.digest())?;
                    if parallel[id] {
                        party = party.with_parallel_columns();
                    }
                    run(&mut party, plan, &mut links)
                })
            })
            .collect();
        parties
            .into_iter()
            .map(|p| p.join().expect("no party panics"))
            .collect()
    })
}

#[test]
fn a_change_in_what_a_holder_sends_stops_the_run() {
    let (plan, rows) = plan_with_everything();
    let messages = std::sync::atomic::AtomicUsize::new(0);
    let good = run_with_changes(&plan, &rows, &|link, number, _| {
        if link.0 == 4 {
            messages.fetch_max(number + 1, std::sync::atomic::Ordering::SeqCst);
        }
    });
    assert!(good.iter().all(Result::is_ok));
    let messages = messages.into_inner();
    assert!(messages > 10);
    let mut local_changed = [false; 3];
    for number in 0..messages {
        for (party, changed_local) in local_changed.iter_mut().enumerate() {
            // The number of maps depends on the roles of the receiving party.
            let changed = std::sync::atomic::AtomicBool::new(false);
            let results = run_with_changes(&plan, &rows, &|link, n, message| {
                if link == (4, party) && n == number && !message.is_empty() {
                    let at = message.len() / 2;
                    message[at] ^= 1;
                    changed.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            });
            if changed.into_inner() {
                // After the header, five XOR columns and the values.
                if number == 7 {
                    *changed_local = true;
                }
                assert!(
                    results.iter().any(Result::is_err),
                    "message {number} to party {party}"
                );
            }
        }
    }
    assert_eq!(local_changed, [true; 3]);
}

#[test]
fn a_word_that_is_no_element_or_place_is_refused() {
    let (plan, rows) = plan_with_everything();
    let mut refused = std::collections::HashSet::new();
    // The first five columns are XOR words. Every bit pattern is valid.
    for number in 6..9 {
        let results = run_with_changes(&plan, &rows, &|link, n, message| {
            if link == (4, 2) && n == number {
                // Some columns are empty.
                if let Some(word) = message.first_mut() {
                    *word = u64::MAX;
                }
            }
        });
        if let Err(error) = &results[2] {
            let error = error.to_string();
            let reasons = ["outside the field", "outside its table"];
            refused.extend(reasons.into_iter().find(|reason| error.contains(reason)));
            assert!(!error.contains("commitments"), "message {number}: {error}");
        }
    }
    assert_eq!(refused.len(), 2);
}

#[test]
fn only_the_bits_of_the_answer_are_opened() {
    let mut stream = Stream::for_test(11);
    let tables = random_tables(&mut stream, &[9, 7], &[&[5, 4]], 8, 3);
    for output in [Output::Total, Output::Above(100)] {
        for layout in layouts(1, 3) {
            let plan = Plan::new(
                Query {
                    layout,
                    ..tables.query(&[PAIRS], 3, output)
                },
                [9; 32],
            )
            .unwrap();
            let last = std::sync::Mutex::new(std::collections::HashMap::new());
            let results = run_with_changes(&plan, &tables.rows(), &|link, _, message| {
                if link.0 < 3 {
                    last.lock().unwrap().insert(link, message.clone());
                }
            });
            let last = last.into_inner().unwrap();
            assert_eq!(last.len(), 6);
            for p in 0..3 {
                let sent = &last[&(p, (p + 1) % 3)];
                assert_eq!(sent, &last[&(p, (p + 2) % 3)]);
                // One row per range. No dealer share.
                assert_eq!(sent.len(), 2);
                assert!(sent.iter().all(|&w| w <= 1));
            }
            let totals = tables.totals(plan.query());
            for (o, total) in totals.into_iter().enumerate() {
                let bit = last[&((o + 1) % 3, o)][0] ^ last[&((o + 2) % 3, o)][1];
                let expected = match output {
                    Output::Total => total.is_none(),
                    Output::Above(limit) => total.unwrap_or(0) > limit,
                };
                assert_eq!(bit, u64::from(expected));
            }
            assert!(results.iter().all(Result::is_ok));
        }
    }
}

#[test]
fn openings_give_the_commitments_and_the_tables() {
    let (plan, rows) = plan_with_everything();
    for (holder, rows) in rows.iter().enumerate() {
        let [(a, _at_0), (b, _at_1), (c, _at_2)] = [(); 3].map(|()| Link::pair());
        let (commitments, openings) =
            share_rows_with_openings(&plan, holder, rows, &mut [a, b, c]).unwrap();
        assert_eq!(commitments.len(), openings.len());
        let fact = openings.last().unwrap();
        assert_eq!(fact.table, 2);
        // Local pair counts follow the rows of both joins and both value columns.
        let offset = 2 * (plan.sizes[0].bins + plan.sizes[1].bins + plan.wide_rows());
        let mut amounts = vec![0; plan.sizes[1].bins];
        for &(key, bin) in &fact.placement[1] {
            amounts[bin] = rows.registers[1]
                .iter()
                .filter(|r| r.key == key)
                .map(|r| r.amount)
                .sum();
        }
        for (i, &amount) in amounts.iter().enumerate() {
            assert_eq!(
                fact.parts
                    .iter()
                    .fold(0, |v, p| math::add(v, p[offset + i])),
                amount
            );
        }
        for (part, words) in fact.parts.iter().enumerate() {
            let mut changed = words.clone();
            changed[offset] ^= 1;
            let mut commit =
                holder::Commit::new(&plan.digest(), holder, 2, part, &fact.salts[part]);
            commit.words(&changed);
            assert_ne!(commit.finish(), commitments.last().unwrap()[part]);
        }
        for (commitment, opening) in commitments.iter().zip(&openings) {
            for (part, salt) in opening.salts.iter().enumerate() {
                let mut commit =
                    holder::Commit::new(&plan.digest(), holder, opening.table, part, salt);
                commit.words(&opening.parts[part]);
                assert_eq!(commit.finish(), commitment[part]);
            }
        }
    }
}

#[test]
fn a_commitment_that_one_party_cannot_check_is_compared() {
    let (plan, rows) = plan_with_everything();
    // Holder 0 sends commitments to two registers and the fact table.
    for word in 0..36 {
        let results = run_with_changes(&plan, &rows, &|link, _, message| {
            if link == (3, 0) && message.len() == 36 {
                message[word] ^= 1;
            }
        });
        assert!(results.iter().any(Result::is_err), "word {word}");
    }
}

#[test]
fn what_a_party_receives_looks_random() {
    // Check separate message sections too. Zero summands and values
    // make a missing mask stand out even in a small packed section.
    let check = |words: &[u64], bits: u32| {
        let mask = u64::MAX >> (64 - bits);
        let ones: u32 = words.iter().map(|w| (w & mask).count_ones()).sum();
        let n = words.len() as f64 * f64::from(bits);
        assert!(
            (f64::from(ones) - 0.5 * n).abs() < 4.0 * n.sqrt(),
            "{ones} of {n}"
        );
    };
    let n: usize = 6400;
    with_shares(&[], |party, _| {
        let mut round = Round::default();
        let mut tests = party.start_zero_tests(
            vec![0; 3 * n],
            tables::Kind::Xor,
            party::thirds(3 * n),
            &mut round,
        );
        let mut amounts =
            party.start_amounts(&tests, vec![0; 3 * n], 13, 2, |_, _| (0, 0), &mut round);
        let m = &round.to_next;
        assert_eq!(m.len(), 19 * n + n / 4);
        check(&m[..7 * n], 64);
        check(&m[7 * n..8 * n], 61);
        check(&m[8 * n..9 * n], 63);
        check(&m[9 * n..11 * n], 64);
        for field in 0..8 {
            let words: Vec<_> = m[11 * n + field..19 * n]
                .iter()
                .step_by(8)
                .copied()
                .collect();
            check(&words, 61);
        }
        check(&m[19 * n..], 52);
        check(&round.to_previous[..n], 63);
        check(&round.to_previous[n..], 52);
        let (mut heard, mut round) = (party.exchange(round)?, Round::default());
        tests.count(&mut heard, &mut round);
        amounts.count(&mut heard, &mut round);
        for m in [&round.to_next, &round.to_previous] {
            assert_eq!(m.len(), n / 10 + n / 64);
            check(&m[..n / 10], 60);
            check(&m[n / 10..], 64);
        }
        let (mut heard, mut round) = (party.exchange(round)?, Round::default());
        tests.look_up(&mut heard, &mut round);
        amounts.look_up(&mut heard, &mut round);
        for m in [&round.to_next, &round.to_previous] {
            assert_eq!(m.len(), n / 64 + n);
            check(&m[..n / 64], 64);
            check(&m[n / 64..], 61);
        }
        Ok(())
    });

    // Three overlapping holders leave two factors in each binary product.
    let rows = vec![vec![(vec![1], 0, 0); 400]; 3];
    let tables = Tables {
        fact: rows,
        registers: vec![vec![vec![(1, 1); 300]; 3]],
    };
    for (groups, weight) in [(1, PAIRS), (33, PAIRS), (1, Weight::Once)] {
        for layout in layouts(1, groups) {
            let plan = Plan::new(
                Query {
                    layout,
                    ..tables.query(&[weight], groups, Output::Above(5))
                },
                [8; 32],
            )
            .unwrap();
            let long = std::sync::atomic::AtomicUsize::new(0);
            let results = run_with_changes(&plan, &tables.rows(), &|link, number, message| {
                // The places of a reordering are below 2^32, and two of them share a word.
                if message.len() < 200 || (link.0 >= 3 && plan.needs_rows()) {
                    return;
                }
                long.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let ones: u32 = message.iter().map(|w| (w & math::P).count_ones()).sum();
                let share = f64::from(ones) / (61.0 * message.len() as f64);
                assert!(
                    (0.47..0.53).contains(&share),
                    "{link:?} {number}: {share} of the bits are 1"
                );
            });
            assert!(results.iter().all(Result::is_ok));
            assert!(long.into_inner() > 20);
        }
    }
}

#[test]
fn traffic_does_not_depend_on_the_rows() {
    let mut stream = Stream::for_test(7);
    for groups in [1, 2, 33] {
        let registers: [&[usize]; 2] = [&[6, 3], &[5, 5]];
        let some = random_tables(&mut stream, &[30, 20], &registers, 9, groups);
        let query = some.query(&[Weight::Once, PAIRS], groups, Output::Above(100));
        let plan = Plan::new(query, [3; 32]).unwrap();
        let none = HolderRows {
            source: None,
            fact: vec![],
            registers: vec![vec![], vec![]],
        };
        let traffic = |rows: &[HolderRows]| {
            run_in_process(&plan, rows)
                .unwrap()
                .map(|o| o.phases.iter().map(|p| p.traffic).collect::<Vec<_>>())
        };
        assert_eq!(traffic(&some.rows()), traffic(&[none.clone(), none]));
    }
}

/// Close the sending ends so an empty queue can be distinguished from a pending message.
pub(super) fn refused_without_sending(plan: &Plan, holder: usize, rows: &HolderRows) -> String {
    let [(a, x), (b, y), (c, z)] = std::array::from_fn(|_| Link::pair());
    let error = share_rows(plan, holder, rows, &mut [a, b, c]).unwrap_err();
    for mut party in [x, y, z] {
        assert!(party.receive_any().is_none());
    }
    error.to_string()
}

#[test]
fn failed_encoding_sends_nothing() {
    let tables = Tables {
        fact: vec![(0..9).map(|k| (vec![k], 0, 1)).collect()],
        registers: vec![vec![(0..65).map(|k| (k, 1)).collect()]],
    };
    let mut plan = Plan::new(tables.query(&[PAIRS], 1, Output::Total), [0; 32]).unwrap();
    // Force both rare failures without changing the public row limits.
    // Eight bins cannot take nine fact keys. At step one all 130 register
    // equations have only 128 columns.
    plan.sizes[0].bins = 8;
    plan.sizes[0].bucket = 4;
    plan.sizes[0].steps[0].1 = 1;
    let mut rows = tables.rows().pop().unwrap();
    assert!(refused_without_sending(&plan, 0, &rows).contains("dependent rows"));
    rows.registers[0].truncate(1);
    assert!(refused_without_sending(&plan, 0, &rows).contains("do not fit in the bins"));
}

#[test]
fn rows_outside_the_limits_are_refused() {
    for layout in layouts(1, 3) {
        check_row_limits(layout);
    }
}

fn check_row_limits(layout: Layout) {
    let query = Query {
        layout,
        distinct: false,
        fact_rows: vec![2, 0],
        joins: vec![Join {
            register_rows: vec![2, 0],
            weight: PAIRS,
        }],
        groups: 3,
        max_value: 10,
        output: Output::Total,
    };
    let plan = Plan::new(query, [0; 32]).unwrap();
    let fact = FactRow {
        keys: vec![key(0, 1)],
        group: 2,
        value: 10,
    };
    let register = RegisterRow {
        key: key(0, 1),
        amount: 5,
    };
    let good = HolderRows {
        source: None,
        fact: vec![fact.clone(), fact.clone()],
        registers: vec![vec![register.clone(), register.clone()]],
    };
    let none = HolderRows {
        source: None,
        fact: vec![],
        registers: vec![vec![]],
    };
    let answer = run_in_process(&plan, &[good.clone(), none.clone()]).unwrap()[0]
        .answer
        .clone();
    assert_eq!(answer, Answer::Totals(vec![None, None, Some(200)]));

    let refused = |holder: usize, change: &dyn Fn(&mut HolderRows)| {
        let mut rows = [good.clone(), none.clone()];
        change(&mut rows[holder]);
        refused_without_sending(&plan, holder, &rows[holder])
    };
    assert!(refused_without_sending(&plan, 2, &good).contains("does not have this holder"));
    assert!(refused(0, &|r| r.fact.push(fact.clone())).contains("too many rows"));
    assert!(refused(0, &|r| r.registers[0].push(register.clone())).contains("too many rows"));
    assert!(refused(1, &|r| r.fact.push(fact.clone())).contains("too many rows"));
    assert!(refused(1, &|r| r.registers[0].push(register.clone())).contains("too many rows"));
    assert!(refused(0, &|r| r.fact[1].value = 11).contains("above the limit"));
    assert!(refused(0, &|r| r.fact[1].group = 3).contains("not in the plan"));
    assert!(refused(0, &|r| r.registers[0][1].amount = 6).contains("above the limit"));
    assert!(refused(0, &|r| r.fact[1].keys.push(key(0, 2))).contains("one key for each join"));
    assert!(refused(1, &|r| r.registers.clear()).contains("one register table for each join"));
    assert!(run_in_process(&plan, std::slice::from_ref(&good)).is_err());

    // With faults in two registers a holder always reports the first.
    let mut query = plan.query().clone();
    query.joins.push(query.joins[0].clone());
    query.layout = Layout::Rows;
    let two = Plan::new(query, [0; 32]).unwrap();
    let mut rows = none.clone();
    let mut wrong = register.clone();
    wrong.amount = 6;
    rows.registers = vec![vec![register.clone(); 9], vec![wrong]];
    for _ in 0..50 {
        assert!(refused_without_sending(&two, 1, &rows).contains("register table 0"));
    }

    // Amounts do not matter when a row counts once.
    let mut query = plan.query().clone();
    query.joins[0].weight = Weight::Once;
    let plan = Plan::new(query, [0; 32]).unwrap();
    let mut rows = good;
    rows.registers[0]
        .iter_mut()
        .for_each(|r| r.amount = u64::MAX);
    let answer = run_in_process(&plan, &[rows, none]).unwrap()[0]
        .answer
        .clone();
    assert_eq!(answer, Answer::Totals(vec![None, None, Some(20)]));
}

#[test]
fn programs_with_different_plans_or_numbers_do_not_start() {
    let (plan, rows) = plan_with_everything();
    let other = Plan::new(plan.query().clone(), [10; 32]).unwrap();
    let connect = |ids: [usize; 3], digests: [[u64; 4]; 3]| {
        let [(n0, p1), (n1, p2), (n2, p0)] = std::array::from_fn(|_| Link::pair());
        std::thread::scope(|scope| {
            let parties: Vec<_> = [(n0, p0), (n1, p1), (n2, p2)]
                .into_iter()
                .zip(ids.into_iter().zip(digests))
                .map(|((n, p), (id, digest))| scope.spawn(move || Party::connect(id, n, p, digest)))
                .collect();
            parties
                .into_iter()
                .map(|p| p.join().unwrap().is_ok())
                .collect::<Vec<_>>()
        })
    };
    let (d, e) = (plan.digest(), other.digest());
    assert_eq!(connect([0, 1, 2], [d; 3]), [true; 3]);
    assert!(connect([0, 1, 2], [d, d, e]).contains(&false));
    assert!(connect([0, 2, 1], [d; 3]).contains(&false));
    assert!(connect([0, 1, 3], [d; 3]).contains(&false));

    // A holder with another plan or another number.
    for word in [0, 4] {
        let results = run_with_changes(&plan, &rows, &|link, number, message| {
            if link.0 == 3 && number == 0 {
                message[word] ^= 1;
            }
        });
        assert!(results.iter().all(|r| r
            .as_ref()
            .is_err_and(|e| e.to_string().contains("another plan"))));
    }
}

const SOON: std::time::Duration = std::time::Duration::from_secs(60);

#[test]
fn programs_find_each_other_over_tcp() {
    let mut stream = Stream::for_test(8);
    let tables = random_tables(&mut stream, &[12, 9], &[&[7, 6]], 9, 1);
    let query = tables.query(&[Weight::Once], 1, Output::Total);
    let expected = Answer::Totals(tables.totals(&query));
    let plan = Plan::new(query, [2; 32]).unwrap();
    check_tcp(&plan, &tables, &expected);
}

fn check_tcp(plan: &Plan, tables: &Tables, expected: &Answer) {
    let listeners = [0; 3].map(|_| std::net::TcpListener::bind("127.0.0.1:0").unwrap());
    let addresses: Vec<String> = listeners
        .iter()
        .map(|l| l.local_addr().unwrap().to_string())
        .collect();
    let addresses = &addresses;
    std::thread::scope(|scope| {
        for (holder, rows) in tables.rows().into_iter().enumerate() {
            scope.spawn(move || {
                let to = [0, 1, 2].map(|i| addresses[i].as_str());
                let mut links = connect_holder(holder, to, SOON).unwrap();
                share_rows(plan, holder, &rows, &mut links).unwrap();
            });
        }
        let parties: Vec<_> = listeners
            .iter()
            .enumerate()
            .map(|(id, listener)| {
                scope.spawn(move || {
                    let next = &addresses[(id + 1) % 3];
                    let mut links = connect_party(id, listener, next, plan.holders(), SOON).unwrap();
                    let mut party =
                        Party::connect(id, links.next, links.previous, plan.digest()).unwrap();
                    let outcome = run(&mut party, plan, &mut links.holders).unwrap();
                    let sent = outcome.phases.iter().map(|p| p.traffic.sent_bytes);
                    assert_eq!(party.traffic().sent_bytes, sent.sum::<u64>());
                    party.finish().unwrap();
                    outcome.answer
                })
            })
            .collect();
        for party in parties {
            assert_eq!(&party.join().unwrap(), expected);
        }
    });
}

/// The two ends of a link over TCP. The second is the plain stream.
fn tcp_pair() -> (Link, std::net::TcpStream) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let far = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    (Link::tcp(listener.accept().unwrap().0).unwrap(), far)
}

/// More words than the buffers of a TCP connection take while nobody reads it.
const MANY: usize = 1 << 21;

#[test]
fn tasks_at_the_same_time_keep_their_order_and_the_first_error() {
    use net::at_the_same_time;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let started = AtomicUsize::new(0);
    let ended = AtomicUsize::new(0);
    let run = |failing: &[usize]| {
        let all = started.load(SeqCst) + 4;
        at_the_same_time(0..4, |i| {
            // Every task waits for all others, so they have to run together.
            started.fetch_add(1, SeqCst);
            let begin = std::time::Instant::now();
            while started.load(SeqCst) < all {
                assert!(begin.elapsed().as_secs() < 60, "the tasks run in turn");
                std::thread::yield_now();
            }
            ended.fetch_add(1, SeqCst);
            match failing.contains(&i) {
                true => Err(MpcError::Protocol(format!("task {i}"))),
                false => Ok(10 * i),
            }
        })
    };
    assert_eq!(run(&[]).unwrap(), [0, 10, 20, 30]);
    assert!(run(&[3, 1]).unwrap_err().to_string().contains("task 1"));
    assert!(run(&[0, 2]).unwrap_err().to_string().contains("task 0"));
    assert_eq!(ended.into_inner(), 12);
    assert!(at_the_same_time(0..0, |_| Ok(())).unwrap().is_empty());
}

#[test]
fn a_worker_thread_does_the_tasks_itself() {
    let pool = rayon::ThreadPoolBuilder::new().num_threads(1).build();
    let threads = pool.unwrap().install(|| {
        let here = std::thread::current().id();
        let tasks = net::at_the_same_time(0..3, |_| Ok(std::thread::current().id()));
        tasks.unwrap().into_iter().map(|id| id == here).collect()
    });
    let threads: Vec<bool> = threads;
    assert_eq!(threads, [true; 3]);
}

/// One neighbour sends nothing until the other has written a long message.
#[test]
fn a_silent_neighbour_does_not_hold_up_the_other() {
    use std::io::{Read, Write};
    for silent in [0, 1] {
        let ((next, a), (previous, b)) = (tcp_pair(), tcp_pair());
        let mut far = [a, b];
        for (stream, id) in far.iter_mut().zip([1u64, 2]) {
            let hello = [9, 5, 5, 5, 5, id, 1, 2, 3, 4];
            stream
                .write_all(&hello.map(u64::to_le_bytes).concat())
                .unwrap();
        }
        let mut party = Party::connect(0, next, previous, [5; 4]).unwrap();
        for stream in &mut far {
            stream.read_exact(&mut [0; 80]).unwrap();
            stream.set_write_timeout(Some(SOON)).unwrap();
        }
        let round = Round {
            from_next: [1, MANY][silent],
            from_previous: [MANY, 1][silent],
            ..Round::default()
        };
        std::thread::scope(|scope| {
            let heard = scope.spawn(|| party.exchange(round));
            let long = [&[MANY as u64][..], &vec![6; MANY]].concat();
            let long: Vec<u8> = long.iter().flat_map(|w| w.to_le_bytes()).collect();
            let written = far[1 - silent].write_all(&long);
            if written.is_err() {
                // Ends the exchange, so that the test fails and does not hang.
                far[1 - silent].shutdown(std::net::Shutdown::Both).unwrap();
            }
            far[silent]
                .write_all(&[1u64, 7].map(u64::to_le_bytes).concat())
                .unwrap();
            written.expect("the party reads the long message meanwhile");
            let mut heard = heard.join().unwrap().unwrap();
            let words = [heard.next(MANY), heard.previous(MANY)];
            assert_eq!(words[silent], [7]);
            assert_eq!(words[1 - silent], vec![6; MANY]);
        });
    }
}

/// The first holder sends nothing until the second has written all its shares.
#[test]
fn a_silent_holder_does_not_hold_up_the_others() {
    let tables = Tables {
        fact: vec![vec![(vec![1], 0, 5)], vec![]],
        registers: vec![vec![vec![], vec![(1, 0)]]],
    };
    let mut query = tables.query(&[Weight::Once], 1, Output::Total);
    query.joins[0].register_rows[1] = MANY / 2;
    let plan = Plan::new(query, [3; 32]).unwrap();
    let rows = tables.rows();
    let (plan, rows) = (&plan, &rows);
    // The part that a holder sends word by word goes to parties 1 and 2.
    let (first, first_far) = tcp_pair();
    let (second, second_far) = tcp_pair();
    let [(next, mut at_next), (previous, mut at_previous)] = [(); 2].map(|()| Link::pair());
    let hello = |id| [&plan.digest()[..], &[id, 1, 2, 3, 4]].concat();
    at_next.send(hello(2)).unwrap();
    at_previous.send(hello(0)).unwrap();
    let mut party = Party::connect(1, next, previous, plan.digest()).unwrap();
    std::thread::scope(|scope| {
        let received = scope.spawn(move || {
            query::receive_inputs(&mut party, plan, &mut [first, second])
                .map(|(registers, facts, _)| (registers[0].len(), facts.len()))
        });
        let share = |holder: usize, stream| {
            let [(a, _x), (b, _y)] = [(); 2].map(|()| Link::pair());
            let mut links = [a, Link::tcp(stream).unwrap(), b];
            share_rows(plan, holder, &rows[holder], &mut links).unwrap();
            let [_, link, _] = links;
            assert!(link.sent_bytes() > 0);
            link.finish().unwrap();
        };
        let (done, second_done) = std::sync::mpsc::channel();
        scope.spawn(move || {
            share(1, second_far);
            done.send(()).unwrap();
        });
        let in_time = second_done.recv_timeout(SOON);
        share(0, first_far);
        assert_eq!(received.join().unwrap().unwrap(), (1, 1));
        in_time.expect("the party reads the second holder meanwhile");
    });
}

#[test]
fn a_party_does_not_wait_for_ever_or_for_the_wrong_programs() {
    use std::io::Write;
    use std::net::{TcpListener, TcpStream};
    let next_party = TcpListener::bind("127.0.0.1:0").unwrap();
    let next = next_party.local_addr().unwrap().to_string();
    let next = next.as_str();
    // Party 0 of a run with two holders. Each caller sends its number, or nothing.
    let refused = |callers: &[Option<u64>], patience: u64| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let _open: Vec<TcpStream> = callers
            .iter()
            .map(|number| {
                let mut stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
                if let Some(number) = number {
                    stream.write_all(&1u64.to_le_bytes()).unwrap();
                    stream.write_all(&number.to_le_bytes()).unwrap();
                }
                stream
            })
            .collect();
        let patience = std::time::Duration::from_millis(patience);
        let result = connect_party(0, &listener, next, 2, patience);
        result.map(|_| ()).unwrap_err().to_string()
    };
    assert!(refused(&[Some(2), Some(3)], 300).contains("in time"));
    assert!(refused(&[Some(2), None, Some(3)], 300).contains("link"));
    let soon = 60_000;
    for wrong in [
        &[Some(1)][..],
        &[Some(5)],
        &[Some(3), Some(3)],
        &[Some(2), Some(2)],
    ] {
        assert!(
            refused(wrong, soon).contains("unexpected program"),
            "{wrong:?}"
        );
    }
    // The limit is only for the calls: a holder may take its time after that.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut callers: Vec<TcpStream> = [2u64, 3, 4]
        .iter()
        .map(|number| {
            let mut stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            stream.write_all(&1u64.to_le_bytes()).unwrap();
            stream.write_all(&number.to_le_bytes()).unwrap();
            stream
        })
        .collect();
    let patience = std::time::Duration::from_millis(1000);
    let mut links = connect_party(0, &listener, next, 2, patience).unwrap();
    std::thread::scope(|scope| {
        let first = scope.spawn(|| links.holders[0].receive(1));
        std::thread::sleep(2 * patience);
        callers[1].write_all(&1u64.to_le_bytes()).unwrap();
        callers[1].write_all(&7u64.to_le_bytes()).unwrap();
        assert_eq!(first.join().unwrap().unwrap(), [7]);
    });
    // No limit at all.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    stream.write_all(&1u64.to_le_bytes()).unwrap();
    stream.write_all(&2u64.to_le_bytes()).unwrap();
    assert!(connect_party(0, &listener, next, 0, std::time::Duration::MAX).is_ok());
    // Nobody listens there any more.
    drop(next_party);
    let to = [next; 3];
    assert!(connect_holder(0, to, std::time::Duration::from_millis(50)).is_err());
}

/// Runs `step` at three connected parties with the shares of `x0 + x1 + x2` for each row.
pub(super) fn with_shares<T: Send>(
    rows: &[[u64; 3]],
    step: impl Fn(&mut Party, party::Field) -> Result<T, MpcError> + Sync,
) -> [T; 3] {
    let [(n0, p1), (n1, p2), (n2, p0)] = std::array::from_fn(|_| Link::pair());
    let step = &step;
    std::thread::scope(|scope| {
        [(n0, p0), (n1, p1), (n2, p2)]
            .into_iter()
            .enumerate()
            .map(|(id, (next, previous))| {
                scope.spawn(move || {
                    let mut party = Party::connect(id, next, previous, [5; 4]).unwrap();
                    let part = |k: usize| rows.iter().map(|r| r[(id + k) % 3]).collect();
                    let shares = party::Field {
                        a: part(0),
                        b: part(1),
                    };
                    step(&mut party, shares).unwrap()
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|p| p.join().unwrap())
            .collect::<Vec<_>>()
            .try_into()
            .unwrap_or_else(|_| unreachable!("three parties"))
    })
}

#[test]
fn comparisons_are_right_for_every_split_of_a_number() {
    const P: u64 = math::P;
    // Sums of two and of three parts that pass 0, p and 2p. Random parts almost never do.
    let edge = [0, 1, 2, P / 2, P / 2 + 1, P - 2, P - 1];
    let mut splits = vec![];
    for a in edge {
        for b in edge {
            for c in edge {
                splits.push([a, b, c]);
            }
        }
    }
    let value = |s: &[u64; 3]| s.iter().fold(0, |sum, &part| math::add(sum, part));
    // The party that knows two parts of a row changes with the row and with the number of rows.
    for len in [1, 22, 43, 63, 64, 65, 129, 200, splits.len()] {
        for start in [0, 101, 200] {
            let rows: Vec<[u64; 3]> = splits
                .iter()
                .cycle()
                .skip(start)
                .take(len)
                .copied()
                .collect();
            for limit in [0, 1, 2, P / 2, P - 3, P - 2, P - 1] {
                let above = with_shares(&rows, |party, x| {
                    let mut round = Round::default();
                    let mut tests = party.start_thresholds(x.a, limit, &mut round);
                    let (mut heard, mut round) = (party.exchange(round)?, Round::default());
                    tests.count(&mut heard, &mut round);
                    let (mut heard, mut round) = (party.exchange(round)?, Round::default());
                    let above = tests.start_open(party, &mut heard, &mut round);
                    Ok(above.finish(&mut party.exchange(round)?))
                });
                let expected: Vec<bool> = rows.iter().map(|s| value(s) > limit).collect();
                for above in above {
                    assert_eq!(above, expected, "{len} rows, limit {limit}");
                }
            }
            let expected: Vec<bool> = rows.iter().map(|s| value(s) == 0).collect();
            for opened in [true, false] {
                let zero = with_shares(&rows, |party, x| {
                    let mut round = Round::default();
                    let mut tests = party.start_zero_tests(
                        x.a,
                        tables::Kind::Field,
                        party::thirds(len),
                        &mut round,
                    );
                    let (mut heard, mut round) = (party.exchange(round)?, Round::default());
                    tests.count(&mut heard, &mut round);
                    let (mut heard, mut round) = (party.exchange(round)?, Round::default());
                    if opened {
                        let zero = tests.start_open(party, &mut heard, &mut round);
                        return Ok(zero.finish(&mut party.exchange(round)?));
                    }
                    tests.look_up(&mut heard, &mut round);
                    tests.finish(&mut party.exchange(round)?, false);
                    let mut round = Round::default();
                    let results = party.start_open(tests.results(), &mut round);
                    let results = party::finish_open(results, &mut party.exchange(round)?);
                    assert!(results.iter().all(|&r| r < 2));
                    Ok(results.into_iter().map(|r| r == 1).collect())
                });
                assert_eq!(zero, [(); 3].map(|()| expected.clone()), "{len} rows");
            }
        }
    }
}

#[test]
fn thresholds_are_right_for_totals_close_to_the_largest_one() {
    let max_value = math::P / (2 * 30) - 1;
    let groups = 30;
    let tables = Tables {
        fact: vec![
            (0..groups).map(|g| (vec![1], g, max_value)).collect(),
            (0..groups).map(|g| (vec![1], g, max_value)).collect(),
        ],
        registers: vec![vec![vec![(1, 1)], vec![]]],
    };
    for (limit, above) in [(2 * max_value - 1, true), (2 * max_value, false)] {
        let query = Query {
            max_value,
            ..tables.query(&[Weight::Once], groups, Output::Above(limit))
        };
        for layout in layouts(1, groups) {
            let query = Query {
                layout,
                ..query.clone()
            };
            for run in 0..8 {
                let plan = Plan::new(query.clone(), [run; 32]).unwrap();
                let [outcome, ..] = run_in_process(&plan, &tables.rows()).unwrap();
                assert_eq!(outcome.answer, Answer::Above(vec![above; groups]));
            }
        }
    }
}

#[test]
fn every_party_notices_a_difference() {
    let compare = |odd_one: usize| {
        with_shares(&[], |party, _| {
            party.compare_next(&[u64::from(party.id == odd_one)], "not the same");
            Ok(party.exchange(Round::default()).is_err())
        })
    };
    for odd_one in 0..3 {
        assert_eq!(compare(odd_one), [true; 3]);
    }
    assert_eq!(compare(3), [false; 3]);
}

#[test]
fn products_of_two_to_nine_factors() {
    check_products(&[2, 3, 4, 5, 6, 7, 8, 9], 2);
}

#[test]
fn products_with_three_and_four_levels() {
    for (count, rounds) in [(17, 3), (64, 3), (65, 4)] {
        check_products(&[count], rounds);
    }
}

fn check_products(counts: &[usize], rounds: u64) {
    let mut stream = Stream::for_test(42);
    let n = 199;
    let inputs: Vec<Vec<u64>> = (0..*counts.iter().max().unwrap())
        .map(|j| {
            let mut x = stream.bits(n);
            x.iter_mut().for_each(|w| *w &= math::MASK);
            x[j] = 0;
            x
        })
        .collect();
    let outputs = with_shares(&[], |party, _| {
        let groups = counts
            .iter()
            .map(|&k| {
                inputs[..k]
                    .iter()
                    .map(|x| if party.id == 0 { x.clone() } else { vec![0; n] })
                    .collect()
            })
            .collect();
        let results = party.multiply_summands(groups)?;
        assert_eq!(party.traffic().rounds, rounds);
        Ok(results)
    });
    for (group, &k) in counts.iter().enumerate() {
        for i in 0..n {
            let expected = inputs[..k].iter().fold(1, |p, x| math::binary_mul(p, x[i]));
            let got = outputs.iter().fold(0, |p, x| p ^ x[group][i]);
            assert_eq!(got, expected, "{k} factors, row {i}");
        }
    }
}

#[test]
fn both_sum_paths_use_the_planned_rounds() {
    // A reduced pair batch may split a holder between two thirds.
    let mut stream = Stream::for_test(15);
    for register in [[5, 0, 0], [4, 5, 13]] {
        let tables = random_tables(&mut stream, &[12, 11, 9], &[&register], 6, 9);
        for weight in [Weight::Once, PAIRS] {
            for (limit, together) in [(12, true), (3200, false)] {
                let mut q = tables.query(&[weight], 9, Output::Total);
                q.fact_rows.fill(limit);
                check_links(&tables, q.clone());
                q.layout = Layout::Columns;
                let expected = Answer::Totals(tables.totals(&q));
                let plan = Plan::new(q, [65; 32]).unwrap();
                assert_eq!(plan.sums_with_tests(), together);
                let outcomes = run_in_process(&plan, &tables.rows()).unwrap();
                let products = u64::from(weight == Weight::Once && register[1] > 0);
                check_wire_cost(&plan, &outcomes, products);
                let traffic = outcomes.map(|o| {
                    assert_eq!(o.answer, expected);
                    let rounds: Vec<_> = o.phases.iter().map(|p| p.traffic.rounds).collect();
                    assert_eq!(rounds, [0, 3 + products + u64::from(!together), 0, 3]);
                    o.phases.iter().map(|p| p.traffic.sent_bytes).sum::<u64>()
                });
                let (rounds, _) = expected_links(&plan);
                for (p, bytes) in traffic.into_iter().enumerate() {
                    let words: usize = rounds
                        .iter()
                        .flat_map(|r| r[p])
                        .filter(|&w| w != 0)
                        .map(|w| w + 1)
                        .sum();
                    assert_eq!(bytes, 8 * words as u64);
                }
            }
        }
    }
}

#[test]
fn skipping_four_pairs_changes_when_the_parties_sum() {
    let mut rng = Stream::for_test(35);
    let tables = random_tables(&mut rng, &[3; 4], &[&[3; 4]], 5, 1);
    let mut query = tables.query(&[PAIRS], 1, Output::Total);
    query.fact_rows.fill(4096);
    let plan = Plan::new(query.clone(), [11; 32]).unwrap();
    let bins = plan.sizes[0].bins;
    let reshare = 12 * bins + plan::ROUND;
    // Three words per tested pair and bin for one value column.
    assert!(3 * 16 * bins > reshare && 3 * 12 * bins <= reshare);
    assert!(plan.sums_with_tests());
    check_links(&tables, query);
}

#[test]
fn the_planner_counts_every_level_of_a_product() {
    let mut stream = Stream::for_test(16);
    let mut fact = [0; 18];
    fact[..3].fill(12);
    let tables = random_tables(&mut stream, &fact, &[&[4; 18]], 6, 9);
    let q = tables.query(&[Weight::Once], 9, Output::Total);
    check_links(&tables, q.clone());
    let plan = Plan::new(q, [66; 32]).unwrap();
    let outcomes = run_in_process(&plan, &tables.rows()).unwrap();
    assert_eq!(
        outcomes[0].answer,
        Answer::Totals(tables.totals(plan.query()))
    );
    assert_eq!(outcomes[0].phases[1].traffic.rounds, 6);
    check_wire_cost(&plan, &outcomes, 3);
}

// One join, three fact holders and nine groups with totals and presence.
fn check_wire_cost(plan: &Plan, outcomes: &[Outcome; 3], products: u64) {
    let together = plan.sums_with_tests();
    let weight = plan.query.joins[0].weight;
    // Compare the variable cost with the wire. Each holder sends
    // a header, one message per column and the commitment list
    // to each party. The parties send six headers per test or
    // product round, three for resharing and six hashes once.
    let (cost, _) = plan::cost(
        &plan.sizes()[0],
        &plan.query.joins[0],
        &plan.tests[0],
        18,
        0,
    );
    let registers = plan.sizes()[0].steps.len();
    let headers = 3
        * (plan.holders() * (14 + 1)
            + 3 * (2 + 12 + usize::from(weight != Weight::Once && registers > 1))
            + registers * (13 + usize::from(weight != Weight::Once)));
    let fixed = headers + 6 * (3 + products as usize + 4) + 3 * usize::from(!together);
    let sent = outcomes
        .iter()
        .map(|o| o.phases[0].traffic.input_bytes + o.phases[1].traffic.sent_bytes)
        .sum::<u64>();
    assert_eq!(
        sent as usize / 8,
        cost as usize + fixed - plan::ROUND * usize::from(!together)
    );
}

#[test]
fn rounds_for_rows_products_and_openings() {
    for (joins, groups, holders, output, rounds) in [
        (1, 1, 1, Output::Total, 4),
        (1, 1, 4, Output::Above(1), 7),
        (1, 1, 5, Output::Total, 5),
        (1, 33, 1, Output::Total, 10),
        (2, 1, 1, Output::Total, 7),
        (3, 2, 1, Output::Above(5), 10),
    ] {
        let mut stream = Stream::for_test(100);
        let rows = vec![5; holders];
        let tables = random_tables(&mut stream, &rows, &vec![rows.as_slice(); joins], 7, groups);
        let mut query = tables.query(&vec![Weight::Once; joins], groups, output);
        for layout in layouts(joins, groups) {
            query.layout = layout;
            let rounds = if layout == Layout::Columns { 6 } else { rounds };
            let plan = Plan::new(query.clone(), [73; 32]).unwrap();
            for result in run_in_process(&plan, &tables.rows()).unwrap() {
                assert_eq!(
                    result.phases.iter().map(|p| p.traffic.rounds).sum::<u64>(),
                    rounds
                );
            }
        }
    }
}

#[test]
fn amounts_at_the_limits() {
    // 2^61 - 1 is p itself, so the largest legal amount is one less.
    for bits in 1..=61 {
        let max_amount = ((1u64 << bits) - 1).min(math::P - 1);
        for amount in [0, 1, max_amount] {
            let tables = Tables {
                fact: vec![vec![(vec![1], 1, 1)]],
                registers: vec![vec![vec![(1, amount)]]],
            };
            for groups in [2, 33] {
                let mut q = tables.query(&[Weight::Pairs { max_amount }], groups, Output::Total);
                q.max_value = 1;
                for layout in layouts(1, groups) {
                    q.layout = layout;
                    let expected = Answer::Totals(tables.totals(&q));
                    let plan = Plan::new(q.clone(), [bits; 32]).unwrap();
                    assert_eq!(plan.query.joins[0].bits(0), Some(bits as usize));
                    let [result, ..] = run_in_process(&plan, &tables.rows()).unwrap();
                    assert_eq!(result.answer, expected, "bits {bits}, amount {amount}");
                }
            }
        }
    }
}

#[test]
fn empty_tables_and_a_large_fact_table() {
    let mut stream = Stream::for_test(37);
    let tables = random_tables(&mut stream, &[4096], &[&[1]], 1024, 3);
    for weight in [Weight::Once, PAIRS] {
        let query = tables.query(&[weight], 3, Output::Total);
        for (fact, register) in [(true, true), (true, false), (false, true), (false, false)] {
            let mut input = tables.clone();
            if !fact {
                input.fact[0].clear();
            }
            if !register {
                input.registers[0][0].clear();
            }
            for layout in layouts(1, 3) {
                let plan = Plan::new(
                    Query {
                        layout,
                        ..query.clone()
                    },
                    [48; 32],
                )
                .unwrap();
                let [result, ..] = run_in_process(&plan, &input.rows()).unwrap();
                assert_eq!(result.answer, Answer::Totals(input.totals(&query)));
            }
        }
    }
}

#[test]
fn binary_tests_count_up_to_63_differences() {
    // Every possible difference count in every range.
    let rows: Vec<_> = (0..192).map(|i| [(1u64 << (i % 64)) - 1, 0, 0]).collect();
    let result = with_shares(&rows, |party, x| {
        let mut round = Round::default();
        let mut tests = party.start_zero_tests(
            x.a,
            tables::Kind::Xor,
            party::thirds(rows.len()),
            &mut round,
        );
        let (mut heard, mut round) = (party.exchange(round)?, Round::default());
        tests.count(&mut heard, &mut round);
        let (mut heard, mut round) = (party.exchange(round)?, Round::default());
        tests.look_up(&mut heard, &mut round);
        tests.finish(&mut party.exchange(round)?, false);
        Ok(tests.results())
    });
    for i in 0..rows.len() {
        let bit = result.iter().fold(0, |v, r| math::add(v, r[i]));
        assert_eq!(bit, u64::from(i % 64 == 0));
    }
}

#[test]
fn invalid_map_places_are_refused_before_use() {
    let (plan, rows) = plan_with_everything();
    // Holder 1 sends the first spread map to party 2 after seven columns.
    for (duplicate, reason) in [(true, "same place twice"), (false, "outside its table")] {
        let results = run_with_changes(&plan, &rows, &|link, i, message| {
            if link == (4, 2) && i == 8 {
                let first = message[0] as u32;
                let second = if duplicate {
                    first
                } else {
                    plan.spread(0) as u32
                };
                message[0] = u64::from(first) | (u64::from(second) << 32);
            }
        });
        let err = results[2].as_ref().unwrap_err().to_string();
        assert!(err.contains(reason), "{err}");
    }
}

#[test]
fn row_products_with_one_to_nine_weights() {
    use math::{add, mul, sub};
    for count in 1..=9 {
        for (outputs, sum) in [(1, false), (2, false), (1, true)] {
            let n = 7;
            let value = |f: usize, k: usize, i: usize| ((1 + f + 3 * k + 2 * i) % 17) as u64;
            let parts = with_shares(&[], |party, _| {
                let mut rng = Stream::for_test(415);
                let rows = (0..7)
                    .map(|f| {
                        let dealer = 3 * f / 7;
                        let mut weights: Vec<_> = (0..count + outputs)
                            .map(|k| {
                                let mut x = rng.field(n);
                                for (i, v) in x.iter_mut().enumerate() {
                                    *v = match (party.id + 3 - dealer) % 3 {
                                        1 => *v,
                                        2 => sub(value(f, k, i), *v),
                                        _ => 0,
                                    };
                                }
                                x
                            })
                            .collect();
                        let values = weights.split_off(count);
                        tables::RowFactors {
                            dealer,
                            weights,
                            values,
                        }
                    })
                    .collect();
                let result = party.multiply_rows(rows, sum)?;
                assert_eq!(party.traffic().rounds, if count <= 3 { 1 } else { 2 });
                Ok(result)
            });
            let mut expected = [0; 3];
            let mut actual = [0; 3];
            for f in 0..7 {
                let t = 3 * f / 7;
                for col in 0..outputs {
                    let clear = |i| {
                        (0..count).fold(value(f, count + col, i), |v, k| mul(v, value(f, k, i)))
                    };
                    let result = |i| parts.iter().fold(0, |s, p| add(s, p[f][col][i]));
                    assert!(parts[t][f][col].iter().all(|&v| v == 0));
                    if sum {
                        expected[t] = (0..n).map(clear).fold(expected[t], add);
                        actual[t] = add(actual[t], result(0));
                    } else {
                        for i in 0..n {
                            assert_eq!(result(i), clear(i));
                        }
                    }
                }
            }
            assert_eq!(actual, expected);
        }
    }
}

/// Payload words on each directed link in a round. Every nonempty entry
/// also costs one length word.
type Links = [[usize; 3]; 3];

fn map_words(out: &mut Links, [a, b, c]: [usize; 3], len: usize) {
    out[a][c] += len;
    out[b][c] += len;
    out[b][a] += len;
}

fn third(n: usize, i: usize) -> usize {
    (i + 1) * n / 3 - i * n / 3
}

fn column_words(out: &mut [usize; 3], n: usize) {
    for (i, len) in out.iter_mut().enumerate() {
        *len += 1 + n - third(n, i);
    }
}

fn product_words(rounds: &mut Vec<Links>, mut count: usize, bins: usize) {
    let mut level = 0;
    while count > 1 {
        if rounds.len() == level {
            rounds.push([[0; 3]; 3]);
        }
        let groups = count.div_ceil(4);
        for i in 0..groups {
            let k = (i + 1) * count / groups - i * count / groups;
            for c in 0..3 {
                let (p, q, n) = ((c + 1) % 3, (c + 2) % 3, third(bins, c));
                rounds[level][c][p] += n * ((1 << k) - 1);
                rounds[level][p][q] += n * k;
                rounds[level][q][p] += n * k;
            }
        }
        count = groups;
        level += 1;
    }
}

fn test_words(rounds: &mut [Links; 3], c: usize, n: usize, bits: Option<usize>, columns: usize) {
    let (p, q) = ((c + 1) % 3, (c + 2) % 3);
    let mut side = [n, n.div_ceil(10), n.div_ceil(64)];
    let dealer = if let Some(l) = bits {
        side[0] += n.div_ceil(64 / l);
        side[1] += n.div_ceil(64);
        side[2] += n;
        2 + (l * (l + 3)).div_ceil(128) + 3 * columns
    } else {
        columns
    };
    rounds[0][c][p] += n * (8 + dealer);
    for (r, w) in rounds.iter_mut().zip(side) {
        r[p][q] += w;
        r[q][p] += w;
    }
}

const LINKS: [(usize, usize); 6] = [(0, 1), (1, 2), (2, 0), (0, 2), (1, 0), (2, 1)];

fn open_words(rounds: &mut Vec<Links>, groups: usize, output: Output) {
    let total = output == Output::Total;
    let mut open = [[[0; 3]; 3]; 3];
    if total {
        for (p, q) in LINKS {
            open[0][p][q] = groups;
        }
        if groups == 1 {
            rounds.push(open[0]);
            return;
        }
    }
    for c in 0..3 {
        let (p, q, n) = ((c + 1) % 3, (c + 2) % 3, third(groups, c));
        open[0][c][p] += if total { 8 * n } else { 94 * n };
        for (i, j) in [(p, q), (q, p)] {
            open[0][i][j] += n;
            open[1][i][j] += if total { n.div_ceil(10) } else { 14 * n };
            open[2][i][j] += n.div_ceil(64);
            open[2][i][c] += n.div_ceil(64);
        }
    }
    rounds.extend(open);
}

/// Derive the six directed messages from the public limits and selected
/// sizes, independently of the planner's classes and range functions.
fn expected_links(plan: &Plan) -> (Vec<Links>, Vec<[usize; 3]>) {
    let (joins, groups) = (plan.sizes.len(), plan.query.groups);
    let rows = plan.needs_rows();
    let sums = 1 + usize::from(groups > 1 && plan.query.output == Output::Total);
    let wide = plan.rows + if groups > 1 { groups } else { 0 };
    let columns = if plan.sums_with_tests() {
        sums * groups
    } else {
        0
    };
    let fact_holders: Vec<_> = (0..plan.holders())
        .filter(|&h| plan.query.fact_rows[h] > 0)
        .collect();
    // The holder of each fact table: part 0 of every holder, then part 1, then part 2.
    assert!(plan.parts == 1 || rows && plan.parts == 3);
    let facts = fact_holders.repeat(plan.parts);
    let largest = *plan.query.fact_rows.iter().max().unwrap();
    assert_eq!(plan.rows, largest.div_ceil(plan.parts));
    let mut products = vec![];
    let mut tests = [[[0; 3]; 3]; 3];
    let mut inputs = vec![[15; 3]; plan.holders()]; // header and two lengths
    let mut spread_round = [[0; 3]; 3];
    let mut last_round = [[0; 3]; 3];
    let payload = |products: &[Links], tests: &[Links]| {
        products
            .iter()
            .chain(tests)
            .flatten()
            .flatten()
            .sum::<usize>()
    };
    for (j, size) in plan.sizes.iter().enumerate() {
        let before = payload(&products, &tests);
        let distinct = j == plan.query.joins.len();
        let identity = Join {
            register_rows: plan.query.fact_rows.clone(),
            weight: Weight::Absent,
        };
        let spec = if distinct {
            &identity
        } else {
            &plan.query.joins[j]
        };
        let b = size.bins;
        let spread = (b + plan.rows).max(wide);
        let registers: Vec<_> = (0..plan.holders())
            .filter(|&h| spec.register_rows[h] > 0)
            .collect();
        let local = |h| !distinct && registers.len() > 1 && registers.contains(&h);
        let mut tested = vec![];
        for &f in &fact_holders {
            for &h in &registers {
                let test = if distinct {
                    h < f
                } else {
                    f != h || registers.len() == 1
                };
                if test {
                    tested.push((f, h));
                }
            }
        }
        assert_eq!(plan.tested(j), tested);
        let factors = |h| tested.iter().filter(|(f, _)| *f == h).count();
        let active = facts.iter().filter(|&&h| factors(h) > 0).count();
        let mut variable = 4 * active * b
            + if rows {
                active * (2 * spread.div_ceil(2) + 6 * spread)
            } else {
                facts.len() * 2 * b * sums * groups
            };
        let once = !matches!(spec.weight, Weight::Pairs { .. });
        let mut batch = |skip: Option<usize>, bits| {
            let mut counts = [0; 3];
            for (f, &h) in facts.iter().enumerate() {
                if Some(h) != skip && factors(h) > 0 {
                    counts[(3 * f / facts.len() + j) % 3] += b;
                }
            }
            let total = counts.iter().sum();
            for (c, n) in counts.into_iter().enumerate() {
                test_words(
                    &mut tests,
                    c,
                    if rows { n } else { third(total, c) },
                    bits,
                    columns,
                );
            }
        };
        if once {
            for d in 1..=registers.len() {
                let count = facts.iter().filter(|&&h| factors(h) == d).count();
                if count > 0 {
                    product_words(&mut products, d, b * count);
                }
            }
            batch(None, None);
        }
        for &h in &registers {
            let skip = local(h).then_some(h);
            let step = size.steps.iter().find(|e| e.0 == h);
            let shared = tested.iter().any(|&(_, r)| h == r);
            assert_eq!(plan.shares_register(j, h), shared);
            if !shared {
                assert!(step.is_none());
                continue;
            }
            let len = 4 * ((b / size.bucket - 1) * step.unwrap().1 / 64) + 128;
            for w in &mut inputs[h] {
                *w += 12;
            }
            variable += 2 * len;
            column_words(&mut inputs[h], len);
            if let Weight::Pairs { max_amount } = spec.weight {
                let l = (max_amount * spec.register_rows[h] as u64).max(1).ilog2() as usize + 1;
                variable += 2 * len.div_ceil(64 / l);
                column_words(&mut inputs[h], len.div_ceil(64 / l));
                batch(skip, Some(l));
            }
        }
        for (f, &h) in facts.iter().enumerate() {
            if factors(h) == 0 {
                continue;
            }
            let input = &mut inputs[h];
            column_words(input, 2 * b);
            if local(h) && !once {
                variable += 2 * if rows { b } else { groups * sums };
                column_words(input, if rows { b } else { groups * sums });
            }
            if rows {
                let t = 3 * f / facts.len();
                let (p, q) = ((t + 1) % 3, (t + 2) % 3);
                let (first, last) = match j % 3 {
                    0 => ([p, q, t], [p, t, q]),
                    1 => ([t, q, p], [p, t, q]),
                    _ => ([t, p, q], [q, t, p]),
                };
                map_words(&mut spread_round, first, spread);
                map_words(&mut last_round, last, spread);
                for (roles, count) in [(first, spread), (last, wide)] {
                    for end in [roles[0], roles[2]] {
                        input[end] += 1 + count.div_ceil(2);
                    }
                }
            }
        }
        variable += payload(&products, &tests) - before;
        if !rows && columns == 0 {
            variable += 3 * active * b + plan::ROUND;
        }
        assert_eq!(
            plan::cost(
                size,
                spec,
                &plan.tests[j],
                if rows { 0 } else { groups * sums },
                spread
            ),
            (variable as u128, columns != 0)
        );
    }
    let mut rounds = products;
    rounds.extend(tests);
    for (p, q) in LINKS {
        rounds[0][p][q] += 4;
    } // comparison
    let mut markers = [[0; 3]; 3];
    let mut first_products = [[0; 3]; 3];
    let mut final_products = [[0; 3]; 3];
    let mut blocks = [false; 3];
    for (f, &h) in facts.iter().enumerate() {
        let input = &mut inputs[h];
        for w in &mut *input {
            *w += 12;
        }
        if !rows {
            column_words(input, groups * sums * plan.sizes[0].bins);
            continue;
        }
        column_words(input, sums * wide);
        let t = 3 * f / facts.len();
        let (p, q) = ((t + 1) % 3, (t + 2) % 3);
        blocks[t] = true;
        let weights = if joins > 3 {
            let groups = joins.div_ceil(4);
            for i in 0..groups {
                let k = (i + 1) * joins / groups - i * joins / groups;
                first_products[p][q] += k * wide;
                first_products[q][p] += k * wide;
                first_products[t][q] += ((1 << k) - 1 - k) * wide;
            }
            groups
        } else {
            joins
        };
        let shared = (1 << weights) - 1 - weights;
        let per_value = (1 << weights) - 1;
        final_products[p][q] += (weights + sums) * wide;
        final_products[q][p] += (weights + sums) * wide;
        final_products[t][q] += (shared + sums * per_value - usize::from(groups == 1)) * wide;
        if groups > 1 {
            map_words(&mut markers, [p, q, t], sums * wide);
            input[p] += 1 + groups.div_ceil(2);
            input[t] += 1 + groups.div_ceil(2);
        }
    }
    if rows {
        if groups == 1 {
            for (t, used) in blocks.into_iter().enumerate() {
                final_products[t][(t + 2) % 3] += usize::from(used);
            }
        }
        rounds.extend([spread_round, last_round]);
        if joins > 3 {
            rounds.push(first_products);
        }
        rounds.push(final_products);
        if groups > 1 {
            rounds.push(markers);
        }
    } else if columns == 0 {
        let mut reshare = [[0; 3]; 3];
        for (p, link) in reshare.iter_mut().enumerate() {
            link[(p + 2) % 3] =
                plan.sizes[0].bins * (facts.len() - usize::from(plan.query.joins.is_empty()));
        }
        rounds.push(reshare);
    }
    open_words(&mut rounds, groups, plan.query.output);
    (rounds, inputs)
}

#[test]
fn row_plans_match_every_link() {
    let mut rng = Stream::for_test(73);
    for facts in [1, 2, 3, 4, 7] {
        for joins in [2, 3] {
            for groups in [1, 3] {
                let mut register = vec![0; facts];
                register[0] = 8;
                let tables = random_tables(
                    &mut rng,
                    &vec![11; facts],
                    &vec![register.as_slice(); joins],
                    5,
                    groups,
                );
                let query = tables.query(
                    &[Weight::Once, PAIRS, Weight::Once][..joins],
                    groups,
                    Output::Total,
                );
                check_links(&tables, query);
            }
        }
    }
}

#[test]
fn three_tables_per_holder_give_every_party_the_same_load() {
    let mut rng = Stream::for_test(91);
    for facts in [1, 2, 4] {
        for (joins, groups) in [(1, 3), (2, 1), (3, 3)] {
            let register = vec![6; facts];
            let tables = random_tables(
                &mut rng,
                &vec![9; facts],
                &vec![register.as_slice(); joins],
                5,
                groups,
            );
            let mut query = tables.query(
                &[PAIRS, Weight::Once, PAIRS][..joins],
                groups,
                Output::Above(20),
            );
            query.layout = Layout::Rows;
            // Large enough for the planner to choose three tables.
            query.fact_rows.fill(600);
            let plan = Plan::new(query, [82; 32]).unwrap();
            assert_eq!((plan.parts, plan.rows), (3, 200));
            check_layout(&tables, &plan);
            let (rounds, _) = expected_links(&plan);
            // The threshold takes the last three rounds.
            for round in &rounds[..rounds.len() - 3] {
                let sent = round.map(|links| links.iter().sum::<usize>());
                let received = [0, 1, 2].map(|p| round.iter().map(|links| links[p]).sum::<usize>());
                assert!(sent[0] > 0);
                assert_eq!((sent, received), ([sent[0]; 3], [sent[0]; 3]));
            }
        }
    }
}

fn check_links(tables: &Tables, query: Query) {
    let auto = Plan::new(query.clone(), [82; 32]).unwrap();
    if auto.sizes.len() == 1 && query.groups > 1 {
        let [columns, rows] = [Layout::Columns, Layout::Rows].map(|layout| {
            let plan = Plan::new(
                Query {
                    layout,
                    ..query.clone()
                },
                [82; 32],
            )
            .unwrap();
            assert_eq!(plan.needs_rows(), layout == Layout::Rows);
            let words = check_layout(tables, &plan);
            (plan, words)
        });
        let expected = if columns.1 <= rows.1 {
            columns.0
        } else {
            rows.0
        };
        assert_eq!(auto.needs_rows(), expected.needs_rows());
        assert_eq!(auto.sizes(), expected.sizes());
    } else {
        check_layout(tables, &auto);
    }
}

fn check_layout(tables: &Tables, plan: &Plan) -> usize {
    let query = plan.query();
    let totals = tables.totals(query);
    let answer = match query.output {
        Output::Total => Answer::Totals(totals),
        Output::Above(limit) => {
            Answer::Above(totals.into_iter().map(|v| v.unwrap_or(0) > limit).collect())
        }
    };
    let (facts, joins, groups) = (plan.holders(), plan.sizes.len(), plan.query.groups);
    use std::sync::Mutex;
    let (rounds, inputs) = expected_links(plan);
    let actual = Mutex::new(vec![[vec![], vec![], vec![]]; facts + 3]);
    let results = run_with_changes(plan, &tables.rows(), &|(from, to), index, m| {
        if from >= 3 || index > 0 {
            actual.lock().unwrap()[from][to].push(1 + m.len());
        }
    });
    let actual = actual.into_inner().unwrap();
    for (p, result) in results.into_iter().enumerate() {
        let outcome = result.unwrap();
        assert_eq!(outcome.answer, answer);
        assert_eq!(
            outcome.phases.iter().map(|p| p.traffic.rounds).sum::<u64>(),
            rounds.len() as u64
        );
        for q in 0..3 {
            let expected: Vec<_> = rounds
                .iter()
                .map(|r| r[p][q])
                .filter(|&n| n != 0)
                .map(|n| n + 1)
                .collect();
            assert_eq!(
                actual[p][q], expected,
                "{facts} holders, {joins} joins, {groups} groups, {p} to {q}"
            );
        }
        for (f, input) in inputs.iter().enumerate() {
            assert_eq!(actual[3 + f][p].iter().sum::<usize>(), input[p]);
        }
    }
    let rows = plan.needs_rows();
    if !rows && groups == 1 {
        return 0;
    }

    // Actual payload across all links. Exclude frame lengths, holder
    // headers, commitments, their comparison and opening the answer.
    let sent = actual
        .iter()
        .flatten()
        .flatten()
        .map(|n| n - 1)
        .sum::<usize>();
    let f = plan.fact_holders.len() * plan.parts;
    let stores: usize = plan.sizes.iter().map(|size| size.steps.len()).sum();
    let headers = 3 * (13 * facts + 12 * (f + stores));
    let mut opening = vec![];
    open_words(&mut opening, groups, query.output);
    let opened: usize = opening.iter().flatten().flatten().sum();
    let words = sent - headers - 24 - opened;
    if rows {
        let variable: u128 = (0..joins)
            .map(|j| {
                let (size, tests) = (&plan.sizes[j], &plan.tests[j]);
                plan::cost(size, &plan.steps[j], tests, 0, plan.spread(j)).0
            })
            .sum();
        // Without groups each dealer sends one number for its full products.
        let sums = if groups == 1 { f.min(3) } else { 0 };
        // row_extra omits the preliminary level, independent of bin count.
        let earlier = if joins > 3 {
            plan::factors(joins)
                .map(|k| (1 << k) - 1 + k)
                .sum::<usize>()
                * f
                * plan.wide_rows()
        } else {
            0
        };
        let fixed = plan::row_extra(query, &plan.tests, plan.rows) + sums + earlier;
        assert_eq!(words as u128, variable + fixed as u128);
        // The party that deals for the most tables sets the time.
        return words * 3 * f.div_ceil(3) / f + 4 * plan::ROUND;
    }
    let columns = groups * plan.sums();
    let (variable, together) = plan::cost(
        &plan.sizes[0],
        &plan.steps[0],
        &plan.tests[0],
        columns,
        plan.spread(0),
    );
    let price = words + usize::from(!together) * plan::ROUND;
    assert_eq!(price as u128, variable);
    price
}

#[test]
fn layout_choice_matches_both_wire_costs() {
    let mut rng = Stream::for_test(239);
    for (n, groups, rows) in [(2048, 2, false), (128, 1024, true)] {
        let tables = random_tables(&mut rng, &[n, n], &[&[3, 5]], 16, groups);
        for (weight, output) in [(PAIRS, Output::Total), (Weight::Once, Output::Above(7))] {
            let query = tables.query(&[weight], groups, output);
            let plan = Plan::new(query.clone(), [82; 32]).unwrap();
            assert_eq!(plan.needs_rows(), rows);
            check_links(&tables, query);
        }
    }
}

#[test]
fn overlap_plans_match_clear_answers_and_every_link() {
    let mut rng = Stream::for_test(57);
    for n in 1..=7 {
        let all: Vec<_> = (0..n).map(|_| 3 + (rng.bits(1)[0] % 6) as usize).collect();
        let mut one = vec![0; n];
        one[n / 2] = 7;
        let mut rest = all.clone();
        rest[n / 2] = 0;
        let mut shapes = vec![(&all, &all), (&all, &one)];
        if n > 1 {
            shapes.extend([(&one, &rest), (&all, &rest), (&one, &all), (&rest, &all)]);
        }
        for (facts, register) in shapes {
            for joins in 1..=3 {
                for groups in [1, 3] {
                    let parts = vec![register.as_slice(); joins];
                    let tables = random_tables(&mut rng, facts, &parts, 5, groups);
                    for weight in [Weight::Once, PAIRS] {
                        for output in [Output::Total, Output::Above(200)] {
                            let query = tables.query(&vec![weight; joins], groups, output);
                            check_links(&tables, query);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn local_foreign_both_and_neither() {
    // The first key is local, the second is foreign, the third is in
    // both registers, and the last one has no match.
    let rows = vec![
        (vec![1], 0, 2),
        (vec![2], 1, 3),
        (vec![3], 2, 5),
        (vec![4], 3, 7),
    ];
    let tables = Tables {
        fact: vec![rows, vec![]],
        registers: vec![vec![vec![(1, 2), (1, 3), (3, 4)], vec![(2, 3), (3, 2)]]],
    };
    for (weight, sums) in [(Weight::Once, [2, 3, 5]), (PAIRS, [10, 9, 30])] {
        for groups in [4, 33] {
            let query = tables.query(&[weight], groups, Output::Total);
            let plan = Plan::new(query.clone(), [61; 32]).unwrap();
            assert_eq!(
                plan.sizes[0].steps.iter().map(|s| s.0).collect::<Vec<_>>(),
                [1]
            );
            let rows = tables.rows();
            let outcomes = run_in_process(&plan, &rows).unwrap();
            let mut expected = vec![None; groups];
            expected[..3].copy_from_slice(&sums.map(Some));
            assert_eq!(outcomes[0].answer, Answer::Totals(expected));
            assert_eq!(outcomes[0].commitments[0].len(), 1);
            check_links(&tables, query.clone());

            // The same answer when both stores are needed. The second
            // fact table has room for a row but is empty in this run.
            let mut both = query;
            both.fact_rows[1] = 1;
            check_links(&tables, both);
        }
    }
}

#[test]
fn a_local_only_register_still_checks_its_limits() {
    let tables = Tables {
        fact: vec![vec![], vec![(vec![2], 0, 5)]],
        registers: vec![vec![vec![(1, 1)], vec![(2, 5)]]],
    };
    let plan = Plan::new(tables.query(&[PAIRS], 1, Output::Total), [13; 32]).unwrap();
    assert_eq!(plan.sizes[0].steps.len(), 1);
    assert_eq!(plan.sizes[0].steps[0].0, 0);
    let mut holder = tables.rows().pop().unwrap();
    holder.registers[0][0].amount = 6;
    assert!(refused_without_sending(&plan, 1, &holder).contains("amount above"));
    holder.registers[0][0].amount = 5;
    holder.registers[0].push(RegisterRow {
        key: key(0, 3),
        amount: 1,
    });
    for weight in [PAIRS, Weight::Once] {
        let plan = Plan::new(tables.query(&[weight], 1, Output::Total), [13; 32]).unwrap();
        assert!(!plan.shares_register(0, 1));
        assert!(refused_without_sending(&plan, 1, &holder).contains("too many rows"));
    }
}

#[test]
fn classes_and_batches_keep_fact_positions() {
    // Fact holders 0,2,4,5,6. Register holders 0 through 4.
    // The two classes take a different number of product rounds.
    let mut rng = Stream::for_test(5);
    let tables = random_tables(
        &mut rng,
        &[4, 0, 4, 0, 4, 4, 4],
        &[&[3, 3, 3, 3, 3, 0, 0], &[0, 4, 1, 0, 3, 2, 4]],
        4,
        3,
    );
    let query = tables.query(&[Weight::Once, PAIRS], 3, Output::Total);
    let plan = Plan::new(query.clone(), [82; 32]).unwrap();
    let classes = &plan.tests[0].classes;
    assert_eq!(classes.len(), 2);
    assert_eq!(
        (classes[0].factors, classes[0].facts.as_slice()),
        (4, &[0, 1, 2][..])
    );
    assert_eq!(
        (classes[1].factors, classes[1].facts.as_slice()),
        (5, &[3, 4][..])
    );
    let batch = plan.tests[1].batch(2);
    assert_eq!(
        (0..batch.len()).map(|i| batch.fact(i)).collect::<Vec<_>>(),
        [0, 2, 3, 4]
    );
    assert_eq!(batch.ranges(5, true, 1), [15..20, 0..5, 5..15]);
    check_links(&tables, query);
}

#[test]
fn a_single_register_keeps_the_self_test() {
    let tables = Tables {
        fact: vec![vec![(vec![1], 0, 7)]],
        registers: vec![vec![vec![(1, 5)]]],
    };
    for weight in [Weight::Once, PAIRS] {
        let query = tables.query(&[weight], 1, Output::Total);
        let plan = Plan::new(query.clone(), [4; 32]).unwrap();
        assert_eq!(plan.tests[0].batch(0).len(), 1);
        assert!(!plan.tests[0].local(0));
        assert_eq!(plan.sizes[0].steps.len(), 1);
        check_links(&tables, query);
    }
}
