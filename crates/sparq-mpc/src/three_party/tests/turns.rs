//! The run on one thread against the run with a thread per program.

use super::super::turns::{extend, share, take_turns};
use super::*;

fn compare(plan: &Plan, holders: &[HolderRows]) {
    let threads = run_in_process(plan, holders).unwrap();
    let turns = run_in_turns(plan, holders).unwrap();
    for (p, (a, b)) in turns.outcomes.iter().zip(&threads).enumerate() {
        assert_eq!(
            (a.plan, &a.answer),
            (b.plan, &b.answer),
            "{:?}",
            plan.query()
        );
        let cost = |o: &Outcome| {
            o.phases
                .iter()
                .map(|p| (p.name, p.traffic))
                .collect::<Vec<_>>()
        };
        assert_eq!(cost(a), cost(b), "party {p}");
        let messages = turns.inputs.iter().flat_map(|parties| &parties[p]);
        // Each message starts with its length.
        let bytes: usize = messages.map(|message| 8 + 8 * message.len()).sum();
        let input: u64 = a.phases.iter().map(|p| p.traffic.input_bytes).sum();
        assert_eq!(bytes as u64, input, "party {p}");
    }
}

#[test]
fn turns_give_the_same_answer_for_the_same_cost() {
    let (plan, holders) = plan_with_everything();
    compare(&plan, &holders);
    let mut stream = Stream::for_test(41);
    for (weights, groups) in [(&[Weight::Once][..], 1), (&[PAIRS, Weight::Absent], 3)] {
        let registers = vec![&[4, 0, 6][..]; weights.len()];
        let tables = random_tables(&mut stream, &[9, 5, 0], &registers, 8, groups);
        for output in [Output::Total, Output::Above(700)] {
            let plan = Plan::new(tables.query(weights, groups, output), [42; 32]).unwrap();
            compare(&plan, &tables.rows());
        }
    }
}

#[test]
fn turns_also_run_the_checks() {
    let tables = random_tables(&mut Stream::for_test(43), &[3, 2], &[&[2, 2]], 4, 1);
    let query = tables.query(&[Weight::Once], 1, Output::Total);
    let plan = Plan::new(query, [44; 32]).unwrap().with_checks().unwrap();
    compare(&plan, &tables.rows());
}

#[test]
fn turns_stop_at_an_error() {
    let (plan, mut holders) = plan_with_everything();
    let missing = run_in_turns(&plan, &holders[1..]).unwrap_err();
    assert!(missing.to_string().contains("another number of holders"));
    holders[1].fact[0].value = u64::MAX;
    let threads = run_in_process(&plan, &holders).unwrap_err();
    let turns = run_in_turns(&plan, &holders).unwrap_err();
    assert_eq!(turns.to_string(), threads.to_string());

    // An error of a party is not a reason to wait.
    let (plan, holders) = plan_with_everything();
    let shared = holders
        .iter()
        .enumerate()
        .map(|(h, rows)| share(&plan, h, rows));
    let mut shared = shared.collect::<Result<Vec<_>, _>>().unwrap();
    shared[0][1][0][4] = 9;
    let error = rayon::scope(|_| take_turns(&plan, &shared)).unwrap_err();
    assert!(!error.to_string().contains("waits"), "{error}");
}

#[test]
fn a_turn_has_to_repeat_the_messages_before_it() {
    let turn = |messages: &[&[u64]]| {
        let (out, sent) = std::sync::mpsc::channel();
        messages.iter().for_each(|m| out.send(m.to_vec()).unwrap());
        sent
    };
    let mut kept = vec![];
    assert!(!extend(&mut kept, turn(&[])).unwrap());
    assert!(extend(&mut kept, turn(&[&[1, 2]])).unwrap());
    assert!(!extend(&mut kept, turn(&[&[1, 2]])).unwrap());
    assert!(extend(&mut kept, turn(&[&[1, 2], &[3]])).unwrap());
    for other in [&[&[1, 9][..], &[3]][..], &[&[1, 2]], &[]] {
        assert!(extend(&mut kept, turn(other)).is_err());
    }
    assert_eq!(kept, [vec![1, 2], vec![3]]);
}
