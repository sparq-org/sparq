//! Change a sender's actual computation. Both ends hash the same
//! altered bytes. All later computations and both proofs use the
//! alteration, so a transcript mismatch cannot pass these tests.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::*;
use crate::three_party::checked::Codec;

#[derive(Clone, Copy)]
struct Wrong {
    name: &'static str,
    // A side sends to the next party as first, to the previous as second.
    direction: Option<usize>,
    bit: usize,
    skip: usize,
    shift: bool,
    // Replace the whole message by random words of its codec.
    random: bool,
}

impl Wrong {
    fn one(name: &'static str) -> Self {
        Self {
            name,
            direction: None,
            bit: 0,
            skip: 0,
            shift: false,
            random: false,
        }
    }
}

struct Probe {
    id: usize,
    fault: Option<Wrong>,
    changed: Arc<AtomicBool>,
    totals: Arc<Mutex<[u64; 3]>>,
    // At each party, whether the proof of the next and of the
    // previous party passed.
    checks: Arc<Mutex<[Option<[bool; 2]>; 3]>>,
}

thread_local! {
    static PROBE:RefCell<Option<Probe>>=const { RefCell::new(None) };
}

pub(in crate::three_party) fn outgoing(
    name: &str,
    from: usize,
    to: usize,
    codec: Codec,
    data: &mut [u64],
) {
    PROBE.with_borrow_mut(|slot| {
        let Some(probe) = slot else {
            return;
        };
        let Some(fault) = &mut probe.fault else {
            return;
        };
        if name != fault.name
            || data.is_empty()
            || fault.direction.is_some_and(|d| (from + d) % 3 != to)
        {
            return;
        }
        if fault.skip > 0 {
            fault.skip -= 1;
            return;
        }
        if fault.random {
            let mut rng = Stream::for_test(1 + 3 * data.len() as u64 + from as u64);
            let old = data.to_vec();
            while data == old {
                data.copy_from_slice(&match codec {
                    Codec::Field => rng.field(old.len()),
                    Codec::Bits(w) => rng
                        .bits(old.len())
                        .into_iter()
                        .map(|x| x >> (64 - w))
                        .collect(),
                });
            }
        } else if fault.shift {
            data[0] = math::add(data[0], SHIFT);
        } else {
            data[0] ^= 1 << fault.bit;
        }
        probe.fault = None;
        assert!(!probe.changed.swap(true, Ordering::Relaxed));
    });
}

pub(in crate::three_party) fn observe_totals(totals: &[u64]) {
    PROBE.with_borrow(|slot| {
        if let Some(probe) = slot {
            probe.totals.lock().unwrap()[probe.id] = totals[0];
        }
    });
}

pub(in crate::three_party) fn observe_checks(accepted: [bool; 2]) {
    PROBE.with_borrow(|slot| {
        if let Some(probe) = slot {
            probe.checks.lock().unwrap()[probe.id] = Some(accepted);
        }
    });
}

#[derive(Debug, PartialEq, Eq)]
struct Stop {
    errors: [String; 2],
    counts: Links,
}

struct Record {
    stop: Stop,
    computed: u64,
    received: Vec<Vec<Vec<u64>>>,
}

fn run_wrong(
    plan: &Plan,
    holders: &[HolderRows],
    who: usize,
    wrong: Wrong,
    record: bool,
) -> Record {
    let changed = Arc::new(AtomicBool::new(false));
    let totals = Arc::new(Mutex::new([0; 3]));
    let checks = Arc::new(Mutex::new([None; 3]));
    let counts = Mutex::new([[0; 3]; 3]);
    let view = Mutex::new(vec![vec![]; holders.len() + 3]);
    let schedule = traffic::predict(plan);
    let outcomes = intercept_with(
        plan,
        holders,
        true,
        &|id| {
            PROBE.replace(Some(Probe {
                id,
                fault: (id == who).then_some(wrong),
                changed: changed.clone(),
                totals: totals.clone(),
                checks: checks.clone(),
            }));
        },
        &|(from, to), _, message| {
            if from < 3 {
                counts.lock().unwrap()[from][to] += 1;
            }
            if record && to == who {
                view.lock().unwrap()[from].push(message.clone());
            }
        },
    );
    let failure = || {
        format!(
            "party {who}, {} {:?}, direction {:?}, skip {}, bit {}, random {}",
            wrong.name, plan.query.layout, wrong.direction, wrong.skip, wrong.bit, wrong.random
        )
    };
    assert!(
        changed.load(Ordering::Relaxed),
        "no message for {}",
        failure()
    );
    let counts = counts.into_inner().unwrap();
    let honest = [(who + 1) % 3, (who + 2) % 3];
    let errors = honest.map(|i| {
        // Greeting, then every nonempty round through the check.
        // This also rules out an early abort caused by an honest computation.
        for j in 0..3 {
            if j == i {
                continue;
            }
            let through_check = 1 + schedule[..schedule.len() - 1]
                .iter()
                .filter(|r| r[i][j] > 0)
                .count();
            assert_eq!(counts[i][j], through_check, "{} from {i} to {j}", failure());
        }
        let Err(MpcError::Protocol(error)) = &outcomes[i] else {
            panic!("accepted {}", failure())
        };
        assert_eq!(error, "checked proof rejected", "{}", failure());
        error.clone()
    });
    // Only the proof of the deviating party fails, at both honest
    // verifiers. An honest statement stays true on altered input, so its
    // check value is the one that the deviating party can compute.
    for (i, seen) in checks.lock().unwrap().iter().enumerate() {
        let expected = [(i + 1) % 3, (i + 2) % 3].map(|prover| prover != who);
        assert_eq!(*seen, Some(expected), "proofs at {i}, {}", failure());
    }
    let computed = totals.lock().unwrap().iter().copied().fold(0, math::add);
    Record {
        stop: Stop { errors, counts },
        computed,
        received: view.into_inner().unwrap(),
    }
}

fn example(
    weights: &[Weight],
    layout: Layout,
    groups: usize,
    output: Output,
) -> (Plan, Vec<HolderRows>) {
    let mut rng = Stream::for_test(374);
    let t = random_tables(
        &mut rng,
        &[2; 3],
        &vec![&[2; 3][..]; weights.len()],
        4,
        groups,
    );
    let mut q = t.query(weights, groups, output);
    q.layout = layout;
    let plan = Plan::new(q, [123; 32]).unwrap().with_checks().unwrap();
    (plan, t.rows())
}

fn each(layout: Layout, wrong: Wrong) {
    let threshold = wrong.name.starts_with("threshold.") || wrong.name.starts_with("greater.");
    let pair = wrong.name.starts_with("amount.") || wrong.name == "match.kappa-v";
    let weights = if pair {
        &[PAIRS][..]
    } else {
        &[Weight::Absent][..]
    };
    let output = if threshold {
        Output::Above(7)
    } else {
        Output::Total
    };
    let (plan, rows) = example(weights, layout, 3, output);
    for who in 0..3 {
        for random in [false, true] {
            run_wrong(&plan, &rows, who, Wrong { random, ..wrong }, false);
        }
    }
}

// The test name is the message in the design, with dots and hyphens
// replaced by underscores. Each side is tested in both roles.
macro_rules! messages {
    ($($test:ident => $name:literal $(, $both:literal)?;)*) => {$(
        #[test]
        fn $test() {
            for layout in [Layout::Columns,Layout::Rows] {
                let wrong=Wrong::one($name);
                let sides=[$($both)?].contains(&true);
                let directions=if sides {&[Some(1),Some(2)][..]} else {&[None]};
                for &direction in directions {
                    each(layout,Wrong{direction,..wrong});
                }
            }
        }
    )*};
}

messages! {
    binary_single => "binary.single";
    binary_product => "binary.product";
    binary_side => "binary.side", true;
    match_s => "match.s";
    match_side => "match.side", true;
    equal_table1 => "equal.table1";
    equal_table2 => "equal.table2";
    equal_table3 => "equal.table3";
    equal_bits1 => "equal.bits1", true;
    equal_bits2 => "equal.bits2", true;
    equal_h => "equal.h", true;
    match_kappa => "match.kappa";
    amount_s => "amount.s";
    amount_side => "amount.side", true;
    amount_carry => "amount.carry";
    amount_digits => "amount.digits";
    amount_rho_product => "amount.rho-product";
    amount_kappa_mu => "amount.kappa-mu";
    amount_y => "amount.yq", true;
    amount_u => "amount.u", true;
    amount_alpha => "amount.alpha", true;
    total => "total";
    empty_u => "empty.u";
    empty_side => "empty.side", true;
    empty_table1 => "empty.table1";
    empty_table2 => "empty.table2";
    empty_table3 => "empty.table3";
    empty_bits1 => "empty.bits1", true;
    empty_bits2 => "empty.bits2", true;
    empty_h => "empty.h", true;
    threshold_e => "threshold.e";
    threshold_f => "threshold.f";
    threshold_side => "threshold.side", true;
    greater_table1 => "greater.table1";
    greater_table2 => "greater.table2";
    greater_table3 => "greater.table3";
    greater_bits1 => "greater.bits1", true;
    greater_bits2 => "greater.bits2", true;
    greater_h => "greater.h", true;
}

#[test]
fn amount_q() {
    // Per store a=4 and y has five bits. Change q only.
    for layout in [Layout::Columns, Layout::Rows] {
        for d in [1, 2] {
            each(
                layout,
                Wrong {
                    bit: 5,
                    direction: Some(d),
                    ..Wrong::one("amount.yq")
                },
            );
        }
    }
}

#[test]
fn direct_column_products() {
    for name in ["match.kappa-v", "amount.mu-v", "amount.kappa-mu-v"] {
        each(Layout::Columns, Wrong::one(name));
    }
}

#[test]
fn reshared_weights() {
    let (plan, rows) = example(&[PAIRS], Layout::Columns, 32, Output::Total);
    let mut q = plan.query().clone();
    q.fact_rows.fill(400);
    let plan = Plan::new(q, [117; 32]).unwrap().with_checks().unwrap();
    assert!(!plan.sums_with_tests());
    for who in 0..3 {
        for random in [false, true] {
            run_wrong(
                &plan,
                &rows,
                who,
                Wrong {
                    random,
                    ..Wrong::one("weights")
                },
                false,
            );
        }
    }
}

#[test]
fn maps_and_every_use_of_their_outputs() {
    let (plan, rows) = example(&[PAIRS], Layout::Rows, 3, Output::Total);
    assert_eq!(plan.parts, 1);
    // Each party sends once per stage, twice for the marker stage
    // (value and presence). Exercise the transition to each consumer.
    for name in ["map.a-c", "map.b-c", "map.b-a", "map.w-b"] {
        for skip in 0..4 {
            for who in 0..3 {
                for random in [false, true] {
                    run_wrong(
                        &plan,
                        &rows,
                        who,
                        Wrong {
                            skip,
                            random,
                            ..Wrong::one(name)
                        },
                        false,
                    );
                }
            }
        }
    }
}

#[test]
fn row_factors_and_products() {
    for (weights, groups, names) in [
        (&[PAIRS][..], 3, &["row.factor", "row.product"][..]),
        (
            &[Weight::Once, Weight::Absent, PAIRS, Weight::Once][..],
            1,
            &["row.factor", "row.product", "row.block-product"][..],
        ),
    ] {
        let (plan, rows) = example(weights, Layout::Rows, groups, Output::Total);
        for &name in names {
            for who in 0..3 {
                for random in [false, true] {
                    run_wrong(
                        &plan,
                        &rows,
                        who,
                        Wrong {
                            random,
                            ..Wrong::one(name)
                        },
                        false,
                    );
                }
            }
        }
    }
}

const SHIFT: u64 = 1 << 42;

#[test]
fn rule_six_out_of_range_sum_reaches_the_proof() {
    let fixture = |value| {
        let t = Tables {
            fact: vec![vec![(vec![1, 1], 0, value)]; 3],
            registers: vec![vec![vec![(1, 1)]; 3]; 2],
        };
        let mut q = t.query(&[Weight::Once, Weight::Once], 1, Output::Total);
        q.layout = Layout::Rows;
        q.max_value = 2;
        (
            Plan::new(q, [91; 32]).unwrap().with_checks().unwrap(),
            t.rows(),
        )
    };
    for who in 0..3 {
        let tests = [1, 2].map(|value| {
            let (plan, rows) = fixture(value);
            let wrong = Wrong {
                shift: true,
                ..Wrong::one("row.factor")
            };
            let rec = run_wrong(&plan, &rows, who, wrong, false);
            // The three actual summands exceed the plan limit of six.
            assert_eq!(rec.computed, (3 + SHIFT) * value);
            rec.stop
        });
        assert_eq!(tests[0], tests[1]);
    }
}

#[test]
fn matching_seeds_same_view_until_opening() {
    // Two different multisets of honest rows, each summing to five
    // per key. Encoding combines amounts before sharing them. Compare
    // actual received words on each link, including commitments, proof
    // extras, folds and final checks. No transcript hash is substituted.
    for layout in [Layout::Columns, Layout::Rows] {
        let (plan, mut rows) = example(&[PAIRS], layout, 3, Output::Total);
        for who in 0..3 {
            let tests = [1, 2].map(|v| {
                for h in &mut rows {
                    h.registers[0] = [v, 5 - v]
                        .map(|amount| RegisterRow {
                            key: key(0, 2),
                            amount,
                        })
                        .to_vec();
                }
                run_wrong(&plan, &rows, who, Wrong::one("amount.alpha"), true)
            });
            assert_eq!(tests[0].stop, tests[1].stop);
            assert!(tests[0]
                .received
                .iter()
                .enumerate()
                .all(|(i, v)| i == who || !v.is_empty()));
            assert!(tests[0].received == tests[1].received);
        }
    }
}
