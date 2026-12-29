//! What a corrupted party or holder can still change without computing
//! anything wrong: the proof itself, the final check values, the opened
//! parts, and the copies of an input part. An honest party either
//! stops or returns the right answer.

use std::sync::Mutex;

use super::*;

const LAST: [&str; 3] = ["proof", "check", "opening"];

fn example(output: Output, layout: Layout) -> (Plan, Vec<HolderRows>, Answer) {
    let mut rng = Stream::for_test(92);
    let t = random_tables(&mut rng, &[3; 3], &[&[3; 3]], 4, 3);
    let mut q = t.query(&[PAIRS], 3, output);
    q.layout = layout;
    let answer = match output {
        Output::Total => Answer::Totals(t.totals(&q)),
        Output::Above(limit) => Answer::Above(
            t.totals(&q)
                .iter()
                .map(|x| x.unwrap_or(0) > limit)
                .collect(),
        ),
    };
    (
        Plan::new(q, [37; 32]).unwrap().with_checks().unwrap(),
        t.rows(),
        answer,
    )
}

/// The number of messages and the length of each on every party link.
fn lengths(plan: &Plan, rows: &[HolderRows]) -> Vec<Vec<Vec<usize>>> {
    let seen = Mutex::new(vec![vec![vec![]; 3]; 3]);
    let out = intercept_with(plan, rows, true, &|_| {}, &|(a, b), _, m| {
        if a < 3 && b < 3 {
            seen.lock().unwrap()[a][b].push(m.len());
        }
    });
    assert!(out.iter().all(Result::is_ok));
    seen.into_inner().unwrap()
}

#[test]
fn proof_check_and_opening_words() {
    for (output, layout) in [
        (Output::Total, Layout::Columns),
        (Output::Above(9), Layout::Rows),
    ] {
        let (plan, rows, answer) = example(output, layout);
        let lengths = lengths(&plan, &rows);
        for (who, sizes) in lengths.iter().enumerate() {
            for to in [(who + 1) % 3, (who + 2) % 3] {
                let sizes = &sizes[to];
                for (stage, name) in LAST.iter().enumerate() {
                    let number = sizes.len() - 3 + stage;
                    let n = sizes[number];
                    let step = [n / 4, 5, 2][stage].max(1);
                    for at in (0..n).step_by(step).chain([n - 1]) {
                        let sent = Mutex::new([[0; 3]; 3]);
                        let out = intercept_with(&plan, &rows, true, &|_| {}, &|(a, b), i, m| {
                            if a < 3 && b < 3 {
                                sent.lock().unwrap()[a][b] = i + 1;
                            }
                            if (a, b, i) == (who, to, number) {
                                m[at] ^= 1;
                            }
                        });
                        let label = format!("{name}, word {at} of {n} from {who} to {to}");
                        assert!(out[to].is_err(), "{label}");
                        for (i, o) in out.iter().enumerate() {
                            if let Ok(o) = o {
                                assert_eq!(o.answer, answer, "{label}, party {i}");
                            }
                        }
                        let sent = sent.into_inner().unwrap();
                        let other = 3 - who - to;
                        for j in [who, other] {
                            // The party that found it never opens.
                            assert!(stage == 2 || sent[to][j] < sizes.len(), "{label}");
                        }
                        if stage == 0 {
                            // Its silence stops the other honest party too.
                            assert!(out[other].is_err(), "{label}");
                            for j in [who, to] {
                                assert!(sent[other][j] < sizes.len(), "{label}");
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn wrong_lengths_are_refused() {
    let (plan, rows, _) = example(Output::Total, Layout::Columns);
    let lengths = lengths(&plan, &rows);
    for (who, to) in [(0, 1), (0, 2)] {
        for (number, &length) in lengths[who][to].iter().enumerate().skip(1) {
            for longer in [false, true] {
                if length == 0 {
                    continue;
                }
                let out = intercept_with(&plan, &rows, true, &|_| {}, &|(a, b), i, m| {
                    if (a, b, i) == (who, to, number) {
                        if longer {
                            m.push(0);
                        } else {
                            m.pop();
                        }
                    }
                });
                assert!(
                    out[to].is_err(),
                    "message {number} from {who} to {to}, longer: {longer}"
                );
            }
        }
    }
}

/// Both copies are valid, each with matching commitments.
#[test]
fn a_holder_with_two_versions_stops_before_any_data_moves() {
    let (plan, rows, _) = example(Output::Total, Layout::Columns);
    let mut other = rows.clone();
    other[1].registers[0][0].amount ^= 1;
    let link = Mutex::new(vec![]);
    let out = intercept_with(&plan, &other, true, &|_| {}, &|(a, b), _, m| {
        if (a, b) == (4, 0) {
            link.lock().unwrap().push(m.clone());
        }
    });
    assert!(out.iter().all(Result::is_ok));
    let version = link.into_inner().unwrap();
    for party in 0..3 {
        let sent = Mutex::new([[0; 3]; 3]);
        // The version for party 0 has its parts, so give the
        // commitments alone to the other two.
        let out = intercept_with(&plan, &rows, true, &|_| {}, &|(a, b), i, m| {
            if a < 3 && b < 3 {
                sent.lock().unwrap()[a][b] = i + 1;
            }
            if (a, b) == (4, party) && party == 0 {
                *m = version[i].clone();
            } else if (a, b) == (4, party) && i + 1 == version.len() {
                let at = m.len() - 1;
                m[at] ^= 1;
            }
        });
        assert!(out.iter().all(Result::is_err), "party {party}");
        // Greeting and at most the round that compares the commitments.
        assert!(
            sent.into_inner()
                .unwrap()
                .as_flattened()
                .iter()
                .all(|&n| n <= 2),
            "party {party}"
        );
    }
}
