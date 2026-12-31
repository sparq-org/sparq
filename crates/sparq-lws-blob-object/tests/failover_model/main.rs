//! The protocol of automatic failover, explored in every order of events for small cases.
//!
//! This is §7 of `research/shared-durable-index.md` as a program: the lease, a stream of log
//! objects for each epoch, the seals that join them, the snapshot pointer, a takeover, reads,
//! retention, followers and the key lists of operator snapshots. One [`Event`](steps::Event) is one access to
//! the store. A process may stop for ever, or go on much later, after each of them. What a
//! process has sent may arrive late, twice or never.
//!
//! [`check`](explore::check) states what must hold in every state. Each rule of the protocol can be switched off
//! in [`Rules`], and the last test shows that the exploration notices every one of them.
//!
//! Not in the model: clocks, because no rule depends on one; a store that breaks its contract,
//! which the startup probe looks for; and what an entry or an image contains.

mod explore;
mod state;
mod steps;

use explore::{explore, Broken};
use state::State;

/// The rules that keep the protocol safe. All of them hold in the design.
#[derive(Clone, Copy, Debug)]
struct Rules {
    /// The object that ends a stream is never deleted.
    keep_seals: bool,
    /// A candidate reads the pointer again before it starts after its own seal.
    read_pointer_at_the_end: bool,
    /// A candidate reads the pointer again before it follows a seal.
    read_pointer_at_seals: bool,
    /// A candidate stops at a seal that names a higher epoch.
    stop_at_higher_epoch: bool,
    /// The pointer is replaced only from the version that the writer knows.
    pointer_by_version: bool,
    /// Entries are deleted only after the pointer has moved.
    delete_after_move: bool,
    /// A write is confirmed only when its entry was seen in the log.
    confirm_stored: bool,
    /// A position is answered only after a look at the lease.
    check_lease: bool,
    /// That look begins after the call has arrived.
    check_after_call: bool,
    /// An entry reaches the own journal only after it was seen in the log.
    log_before_journal: bool,
    /// A candidate that goes on from its own index first looks whether that ends inside a group.
    finish_groups: bool,
    /// So does a follower.
    follower_finishes_groups: bool,
    /// A follower reads the pointer before it follows a seal.
    follower_reads_pointer: bool,
    /// Key lists are read after the lease was raised.
    lists_after_lease: bool,
    /// A snapshot is confirmed only after a look at the lease.
    snapshot_checks_lease: bool,
    /// A body is deleted only after the entry that removes it was confirmed.
    delete_after_removal: bool,
}

const DESIGN: Rules = Rules {
    keep_seals: true,
    read_pointer_at_the_end: true,
    read_pointer_at_seals: true,
    stop_at_higher_epoch: true,
    pointer_by_version: true,
    delete_after_move: true,
    confirm_stored: true,
    check_lease: true,
    check_after_call: true,
    log_before_journal: true,
    finish_groups: true,
    follower_finishes_groups: true,
    follower_reads_pointer: true,
    lists_after_lease: true,
    snapshot_checks_lease: true,
    delete_after_removal: true,
};

/// The writer of epoch 1 and one more process. The first may pause while the second takes over,
/// and go on afterwards.
fn two(writes: u8, takeovers: u8, moves: u8) -> State {
    State::new(2, writes, takeovers, moves)
}

fn three(writes: u8, takeovers: u8, moves: u8) -> State {
    State::new(3, writes, takeovers, moves)
}

fn holds(name: &str, start: State) {
    match explore(start, DESIGN) {
        // Fewer would mean that a kind of event no longer happens.
        Ok(states) => assert!(states > 500, "{name}: only {states} states"),
        Err(Broken { what, events }) => {
            let events: Vec<_> = events
                .iter()
                .map(|(what, process)| match process {
                    Some(process) => format!("process {process}: {what}"),
                    None => (*what).to_owned(),
                })
                .collect();
            panic!("{name}: {what}, after\n  {}", events.join("\n  "));
        }
    }
}

#[test]
fn two_candidates_at_once() {
    holds("two candidates", three(1, 2, 1));
}

#[test]
fn processes_that_start_again_with_their_own_index() {
    holds("restarts", two(1, 2, 1).crashes(1));
}

#[test]
fn an_index_that_ends_inside_a_group() {
    holds("the writer itself", two(2, 1, 1).crashes(1));
    holds("a follower that stops", two(2, 0, 1).follower().crashes(1));
}

#[test]
fn a_paused_writer_with_images_calls_and_snapshots() {
    holds("images", two(2, 1, 2));
    holds("calls", two(1, 1, 0).calls(1));
    holds("snapshots", two(1, 1, 0).snapshots(1));
}

#[test]
fn a_follower_that_falls_behind() {
    holds("a follower", two(2, 1, 1).follower());
}

/// `cargo test --release -p sparq-lws-blob-object --test failover_model -- --ignored`
#[test]
#[ignore = "takes minutes and gigabytes; run it with --release after a change of the protocol"]
fn larger_cases() {
    holds("three takeovers", three(1, 3, 1));
    holds("two candidates and a call", three(1, 2, 1).calls(1));
    holds("two candidates and two writes", three(2, 2, 1));
    holds("two candidates and a follower", three(1, 2, 1).follower());
    holds("restarts and images", two(2, 2, 2).crashes(1));
    holds("two writes and a snapshot", two(2, 1, 0).snapshots(1));
}

#[test]
fn without_any_one_of_its_rules_the_protocol_breaks() {
    macro_rules! without {
        ($($rule:ident, $start:expr, $what:literal;)*) => {$(
            let mut rules = DESIGN;
            rules.$rule = false;
            match explore($start, rules) {
                Ok(_) => panic!("{}: nothing breaks", stringify!($rule)),
                Err(broken) => assert_eq!(broken.what, $what, "{}", stringify!($rule)),
            }
        )*};
    }
    without! {
        keep_seals, two(1, 1, 1), "a confirmed write is not in the history";
        read_pointer_at_the_end, two(1, 1, 1), "the writer lacks a confirmed write";
        read_pointer_at_seals, two(1, 2, 1).crashes(1), "the writer lacks a confirmed write";
        stop_at_higher_epoch, three(1, 2, 0), "the writer lacks a confirmed write";
        pointer_by_version, two(2, 1, 2), "a takeover never ends";
        delete_after_move, two(1, 1, 1), "a takeover never ends";
        confirm_stored, two(1, 1, 1), "a confirmed write is not in the history";
        check_lease, two(1, 1, 0).calls(1), "an answered position lacks a confirmed write";
        check_after_call, two(1, 1, 0).calls(1), "an answered position lacks a confirmed write";
        log_before_journal, two(1, 1, 1), "a takeover never ends";
        finish_groups, two(2, 1, 0).crashes(1), "the writer lacks a confirmed write";
        follower_finishes_groups, two(2, 0, 0).follower().crashes(1), "a follower stands still";
        follower_reads_pointer, two(1, 1, 1).follower(), "a follower stands still";
        lists_after_lease, two(1, 1, 0).snapshots(1), "a snapshot lost a body";
        snapshot_checks_lease, two(1, 1, 0).snapshots(1), "a snapshot lost a body";
        delete_after_removal, two(1, 1, 0).snapshots(1), "the writer lacks a body";
    }
}
