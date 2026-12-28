use super::math::Stream;
use super::*;

mod encoding;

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
        for (keys, group, value) in self.fact.iter().flatten() {
            let mut weight = 1;
            for ((k, parts), join) in keys.iter().zip(&self.registers).zip(&query.joins) {
                let hits = parts.iter().flatten().filter(|(r, _)| r == k);
                weight *= match join.weight {
                    Weight::Once => u64::from(hits.count() > 0),
                    Weight::Pairs { .. } => hits.map(|(_, amount)| amount).sum(),
                };
            }
            if weight > 0 {
                *out[*group].get_or_insert(0) += weight * value;
            }
        }
        out
    }

    fn query(&self, weights: &[Weight], groups: usize, output: Output) -> Query {
        Query {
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

fn check(tables: &Tables, weights: &[Weight], groups: usize, run: u8) -> [Outcome; 3] {
    let query = tables.query(weights, groups, Output::Total);
    let expected = tables.totals(&query);
    let plan = Plan::new(query.clone(), [run; 32]).unwrap();
    let outcomes = run_in_process(&plan, &tables.rows()).unwrap();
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
            for groups in [1, 4, MAX_COLUMN_GROUPS + 3] {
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
fn many_different_keys_are_found() {
    // More rows than one word of bits and more than one chunk of random numbers.
    let mut stream = Stream::for_test(4);
    for weight in [Weight::Once, PAIRS] {
        let tables = random_tables(&mut stream, &[3000, 2500], &[&[1500, 2000]], 6000, 1);
        check(&tables, &[weight], 1, 17);
    }
}

#[test]
fn a_bin_can_have_hundreds_of_register_keys() {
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
    let groups = MAX_COLUMN_GROUPS + 1;
    let tables = random_tables(&mut stream, &[9, 7], &[&[5, 4], &[0, 6]], 8, groups);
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
            scope.spawn(move || share_rows(plan, h, rows, &mut links));
        }
        let parties: Vec<_> = [(n0, p0), (n1, p1), (n2, p2)]
            .into_iter()
            .zip(to_holders)
            .enumerate()
            .map(|(id, ((next, previous), mut links))| {
                scope.spawn(move || {
                    let mut party = Party::connect(id, next, previous, plan.digest())?;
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
        if link == (4, 2) {
            messages.fetch_max(number + 1, std::sync::atomic::Ordering::SeqCst);
        }
    });
    assert!(good.iter().all(Result::is_ok));
    let messages = messages.into_inner();
    assert!(messages > 10);
    for number in 0..messages {
        for party in 0..3 {
            // Party 1 gets no reorderings, so it has fewer messages.
            let changed = std::sync::atomic::AtomicBool::new(false);
            let results = run_with_changes(&plan, &rows, &|link, n, message| {
                if link == (4, party) && n == number && !message.is_empty() {
                    let at = message.len() / 2;
                    message[at] ^= 1;
                    changed.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            });
            if changed.into_inner() {
                assert!(
                    results.iter().any(Result::is_err),
                    "message {number} to party {party}"
                );
            }
        }
    }
}

#[test]
fn a_word_that_is_no_element_or_place_is_refused() {
    let (plan, rows) = plan_with_everything();
    let mut refused = std::collections::HashSet::new();
    for number in 1..12 {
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
        let plan = Plan::new(tables.query(&[PAIRS], 3, output), [9; 32]).unwrap();
        let opened = std::sync::Mutex::new(vec![]);
        let results = run_with_changes(&plan, &tables.rows(), &|link, _, message| {
            // Only the last step has three rows, so it alone sends one word to the next party.
            if link.0 < 3 && (link.0 + 1) % 3 == link.1 && message.len() == 1 {
                opened.lock().unwrap().push(message[0]);
            }
        });
        assert!(results.iter().all(Result::is_ok));
        let opened = opened.into_inner().unwrap();
        assert_eq!(opened.len(), 3);
        assert!(opened.iter().all(|&word| word < 8), "{opened:?}");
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
    // Holder 0 has no part of the second register: a register and the fact table, 12 words each.
    for word in 0..24 {
        let results = run_with_changes(&plan, &rows, &|link, _, message| {
            if link == (3, 0) && message.len() == 24 {
                message[word] ^= 1;
            }
        });
        assert!(results.iter().any(Result::is_err), "word {word}");
    }
}

#[test]
fn what_a_party_receives_looks_random() {
    // All values are 0 and all keys are equal, so a message without a mask would stand out.
    let rows = vec![vec![(vec![1], 0, 0); 400]; 2];
    let tables = Tables {
        fact: rows,
        registers: vec![vec![vec![(1, 1); 300]; 2]],
    };
    for groups in [1, MAX_COLUMN_GROUPS + 1] {
        let plan = Plan::new(tables.query(&[PAIRS], groups, Output::Above(5)), [8; 32]).unwrap();
        let long = std::sync::atomic::AtomicUsize::new(0);
        let results = run_with_changes(&plan, &tables.rows(), &|link, number, message| {
            // The places of a reordering are below 2^32, and two of them share a word.
            if message.len() < 200 || (link.0 >= 3 && groups > 1) {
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

#[test]
fn traffic_does_not_depend_on_the_rows() {
    let mut stream = Stream::for_test(7);
    for groups in [1, 2, MAX_COLUMN_GROUPS + 1] {
        let registers: [&[usize]; 2] = [&[6, 3], &[5, 5]];
        let some = random_tables(&mut stream, &[30, 20], &registers, 9, groups);
        let query = some.query(&[Weight::Once, PAIRS], groups, Output::Above(100));
        let plan = Plan::new(query, [3; 32]).unwrap();
        let none = HolderRows {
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

#[test]
fn rows_outside_the_limits_are_refused() {
    let query = Query {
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
        fact: vec![fact.clone(), fact.clone()],
        registers: vec![vec![register.clone(), register.clone()]],
    };
    let none = HolderRows {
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
        run_in_process(&plan, &rows).unwrap_err().to_string()
    };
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
    let listeners = [0; 3].map(|_| std::net::TcpListener::bind("127.0.0.1:0").unwrap());
    let addresses: Vec<String> = listeners
        .iter()
        .map(|l| l.local_addr().unwrap().to_string())
        .collect();
    let (plan, addresses) = (&plan, &addresses);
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
                    let mut links = connect_party(id, listener, next, 2, SOON).unwrap();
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
            assert_eq!(party.join().unwrap(), expected);
        }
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
fn with_shares<T: Send>(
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
                    let bits = party.is_above(&x, limit)?;
                    party.open_bits(&bits, len)
                });
                let expected: Vec<bool> = rows.iter().map(|s| value(s) > limit).collect();
                for above in above {
                    assert_eq!(above, expected, "{len} rows, limit {limit}");
                }
            }
            let zero = with_shares(&rows, |party, x| {
                let bits = party.is_zero(&x)?;
                party.open_bits(&bits, len)
            });
            let expected: Vec<bool> = rows.iter().map(|s| value(s) == 0).collect();
            assert_eq!(zero, [(); 3].map(|()| expected.clone()), "{len} rows");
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
        for run in 0..8 {
            let plan = Plan::new(query.clone(), [run; 32]).unwrap();
            let [outcome, ..] = run_in_process(&plan, &tables.rows()).unwrap();
            assert_eq!(outcome.answer, Answer::Above(vec![above; groups]));
        }
    }
}

#[test]
fn every_party_notices_a_difference() {
    for odd_one in 0..3 {
        let noticed = with_shares(&[], |party, _| {
            let words = [u64::from(party.id == odd_one)];
            Ok(party.agree(&words, "not the same").is_err())
        });
        assert_eq!(noticed, [true; 3]);
    }
    let noticed = with_shares(&[], |party, _| Ok(party.agree(&[1], "").is_err()));
    assert_eq!(noticed, [false; 3]);
}
