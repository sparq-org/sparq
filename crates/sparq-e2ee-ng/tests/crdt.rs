//! A branch replayed into a SPARQL-CRDT dataset: what the boundary accepts, and
//! convergence of encrypted histories.
#![cfg(feature = "crdt")]

use proptest::prelude::*;
use proptest::sample::Index;
use sparq_crdt::id::MAX_REPLICA_ID_BYTES;
use sparq_crdt::quad::CanonicalQuad;
use sparq_crdt::{
    Admission, CausalSummary, CrdtError, DatasetState, DeltaEnvelope, Dot, DottedAdd, Limits,
    ObservedRemove, Replica, ReplicaId,
};
use sparq_e2ee_ng::crdt::{dataset_id, CrdtDataset, DELTA_LIMITS};
use sparq_e2ee_ng::epoch::HistoryPolicy;
use sparq_e2ee_ng::ids::{BranchId, CommitId, Epoch, RepoId, Secret32, TopicId};
use sparq_e2ee_ng::keyschedule::read_secret_digest;
use sparq_e2ee_ng::object::ObjectLimits;
use sparq_e2ee_ng::repo::*;
use sparq_e2ee_ng::sign::SecretSigningKey;
use std::collections::BTreeSet;

const REPO: RepoId = RepoId([1; 32]);
const BRANCH: BranchId = BranchId([0xfe; 32]);

fn admin() -> SecretSigningKey {
    SecretSigningKey::from_seed([9; 32])
}

fn publisher() -> SecretSigningKey {
    SecretSigningKey::from_seed([1; 32])
}

fn k_read(epoch: Epoch) -> Secret32 {
    Secret32([epoch.0 as u8 + 1; 32])
}

fn trust() -> BranchTrust {
    BranchTrust {
        repo: REPO,
        branch: BRANCH,
        admin: admin().public(),
    }
}

fn new_repo() -> Repo {
    let publishers = [publisher().public().to_bytes()].into();
    let read_secret_digest = read_secret_digest(&k_read(Epoch(0)), &REPO, &BRANCH, Epoch(0));
    let topic = TopicId([0; 32]);
    let first = EpochAuthority {
        epoch: Epoch(0),
        topic,
        publishers,
        read_secret_digest,
    };
    Repo::new(trust(), first, RepoLimits::default()).unwrap()
}

/// What a commit looks like to someone with the read secret.
struct Commit {
    sealed: SealedCommit,
    opened: OpenedCommit,
}

impl Commit {
    fn new(draft: &CommitDraft, author: &SecretSigningKey) -> Self {
        let k = k_read(draft.scope.epoch);
        let sealed = draft.seal(&k, author).unwrap();
        let opened = sealed.open(&k, &draft.scope).unwrap();
        Commit { sealed, opened }
    }

    fn id(&self) -> CommitId {
        self.opened.id()
    }
}

fn admit(repo: &mut Repo, c: &Commit) -> Report {
    repo.admit(c.opened.clone())
}

fn write(repo: &mut Repo, payloads: Vec<Vec<u8>>) -> Commit {
    let c = Commit::new(&repo.draft(payloads).unwrap(), &publisher());
    assert_eq!(admit(repo, &c).status, Status::Accepted);
    c
}

fn rotation(repo: &Repo, policy: HistoryPolicy) -> CommitDraft {
    let publishers = vec![publisher().public().to_bytes()];
    let next = repo.authority().epoch.next();
    let topic = TopicId([next.0 as u8; 32]);
    repo.draft_transition(&admin(), topic, &k_read(next), publishers, policy)
        .unwrap()
}

fn rotate(repo: &mut Repo) -> Commit {
    let c = Commit::new(&rotation(repo, HistoryPolicy::ForwardOnly), &admin());
    assert_eq!(admit(repo, &c).status, Status::Accepted);
    c
}

fn materialize(repo: &Repo) -> Materialized<CrdtDataset> {
    let mut m = Materialized::new(CrdtDataset::new(&REPO, &BRANCH));
    m.update(repo).unwrap();
    m
}

fn state(repo: &Repo) -> DatasetState {
    materialize(repo).state().state().clone()
}

fn quad(n: usize) -> CanonicalQuad {
    CanonicalQuad::parse(&format!("<https://ex/s> <https://ex/p> \"{n}\" ."), 1000).unwrap()
}

fn replica(name: u8) -> ReplicaId {
    ReplicaId::new(vec![name; 16]).unwrap()
}

/// An envelope of `replica(name)` on `state`: replace the dots of `add`, remove
/// `remove`.
fn envelope(
    state: &DatasetState,
    (epoch, name, sequence): (Epoch, u8, u64),
    add: Option<CanonicalQuad>,
    remove: Option<CanonicalQuad>,
) -> DeltaEnvelope {
    let next = state.context().max_counter(&replica(name)) + 1;
    let gone: BTreeSet<CanonicalQuad> = add.iter().chain(&remove).cloned().collect();
    let removes = gone.into_iter().filter_map(|quad| {
        let dots = state.dots(&quad)?.iter().cloned().collect();
        Some(ObservedRemove { quad, dots })
    });
    let adds = add.map(|quad| DottedAdd {
        quad,
        dot: Dot::new(replica(name), next).unwrap(),
    });
    DeltaEnvelope::new(
        dataset_id(&REPO, &BRANCH),
        epoch.0,
        replica(name),
        sequence,
        state.context().clone(),
        adds.into_iter().collect(),
        removes.collect(),
    )
    .unwrap()
}

fn add(repo: &Repo, name: u8, sequence: u64, n: usize) -> DeltaEnvelope {
    let at = (repo.authority().epoch, name, sequence);
    envelope(&state(repo), at, Some(quad(n)), None)
}

fn quads(repo: &Repo) -> Vec<CanonicalQuad> {
    state(repo).quads().cloned().collect()
}

// ----- the boundary -----------------------------------------------------------

#[test]
fn the_commit_kind_is_the_envelope_format() {
    assert_eq!(DELTA_KIND, sparq_crdt::envelope::ENVELOPE_FORMAT_V1);
}

#[test]
fn the_dataset_is_the_branch() {
    assert_eq!(
        dataset_id(&REPO, &BRANCH).as_str(),
        "urn:jeswr:w3id:e2ee-ng:draft:2026-07:dataset:\
         AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE:\
         _v7-_v7-_v7-_v7-_v7-_v7-_v7-_v7-_v7-_v7-_v4"
    );
    let swapped = dataset_id(&RepoId(BRANCH.0), &BranchId(REPO.0));
    assert_ne!(swapped, dataset_id(&REPO, &BRANCH));
}

#[test]
fn envelope_bytes_pass_through_unchanged() {
    let mut repo = new_repo();
    let bytes = add(&repo, 1, 1, 1).encode();
    let c = write(&mut repo, vec![bytes.clone()]);
    assert_eq!(repo.payloads(&c.id()).unwrap(), [bytes]);
    assert_eq!(quads(&repo), [quad(1)]);
}

/// Each of these is skipped, while the commit and what follows it count.
#[test]
fn a_foreign_or_malformed_payload_is_skipped() {
    let make = |repo: &RepoId, epoch| {
        let adds = vec![DottedAdd {
            quad: quad(7),
            dot: Dot::new(replica(2), 1).unwrap(),
        }];
        let dataset = dataset_id(repo, &BRANCH);
        DeltaEnvelope::new(
            dataset,
            epoch,
            replica(2),
            1,
            CausalSummary::new(),
            adds,
            vec![],
        )
        .unwrap()
        .encode()
    };
    let good = make(&REPO, 0);
    let mut spaced = good.clone();
    spaced.insert(1, b' ');
    type Expect = fn(&CrdtError) -> bool;
    let cases: [(Vec<u8>, Expect); 5] = [
        (make(&RepoId([7; 32]), 0), |e| {
            matches!(e, CrdtError::WrongDataset { .. })
        }),
        (make(&REPO, 1), |e| {
            matches!(e, CrdtError::WrongEpoch { .. })
        }),
        (spaced, |e| matches!(e, CrdtError::NonCanonical { .. })),
        (b"{}".to_vec(), |e| matches!(e, CrdtError::Invalid { .. })),
        (vec![], |e| matches!(e, CrdtError::Invalid { .. })),
    ];
    for (payload, expect) in cases {
        let mut repo = new_repo();
        let dataset = CrdtDataset::new(&REPO, &BRANCH);
        assert!(dataset.decode(Epoch(0), &payload).is_err());
        let bad = write(&mut repo, vec![payload]);
        let next = add(&repo, 1, 1, 1).encode();
        write(&mut repo, vec![next]);
        let m = materialize(&repo);
        let [(id, Skipped::Refused(why))] = m.skipped() else {
            panic!("{:?}", m.skipped())
        };
        assert!(*id == bad.id() && expect(why), "{why}");
        assert_eq!(quads(&repo), [quad(1)]);
    }
}

/// A repo hands over at most one payload for each commit, but `apply` can be called
/// without one.
#[test]
fn several_payloads_change_nothing() {
    let repo = new_repo();
    let payloads = [1, 2].map(|n| add(&repo, 1, n as u64, n).encode());
    let mut dataset = CrdtDataset::new(&REPO, &BRANCH);
    let refused = dataset.apply(&ReplayCommit {
        id: CommitId([0; 32]),
        epoch: Epoch(0),
        author: sparq_e2ee_ng::ids::AuthorKeyId([0; 32]),
        clock: 1,
        payloads: &payloads,
    });
    assert!(matches!(
        refused,
        Err(CrdtError::Invalid { what: "commit", .. })
    ));
    assert!(dataset.state().is_empty());
}

#[test]
fn one_envelope_in_two_commits_is_one_envelope() {
    let mut repo = new_repo();
    let first = add(&repo, 1, 1, 1);
    write(&mut repo, vec![first.encode()]);
    let removal = envelope(&state(&repo), (Epoch(0), 2, 1), None, Some(quad(1)));
    write(&mut repo, vec![removal.encode()]);
    write(&mut repo, vec![first.encode()]);
    let m = materialize(&repo);
    assert!(m.skipped().is_empty());
    assert!(
        m.state().state().is_empty(),
        "a repeat does not bring the quad back"
    );

    // The same identity for something else.
    let other = envelope(&DatasetState::new(), (Epoch(0), 1, 1), Some(quad(2)), None);
    write(&mut repo, vec![other.encode()]);
    let m = materialize(&repo);
    let [(_, Skipped::Refused(CrdtError::ConflictingEnvelope { .. }))] = m.skipped() else {
        panic!("{:?}", m.skipped())
    };
    assert!(m.state().state().is_empty());
}

/// A snapshot keeps which envelopes it covers, not their contents, so a second
/// envelope with a covered identity is no conflict there. It must still change
/// nothing, as on a replica that has the first one.
#[test]
fn a_covered_identity_cannot_be_used_again() {
    let mut full = new_repo();
    let first = add(&full, 1, 1, 1);
    write(&mut full, vec![first.encode()]);
    let base = materialize(&full).snapshot(&full).unwrap().unwrap();
    let authority = full.authority().clone();
    let mut pruned = Repo::restore(trust(), authority, base, RepoLimits::default()).unwrap();

    let again = envelope(&state(&full), (Epoch(0), 1, 1), None, Some(quad(1)));
    assert_eq!(again.id(), first.id());
    let c = write(&mut full, vec![again.encode()]);
    admit(&mut pruned, &c);
    assert_eq!(quads(&full), [quad(1)]);
    assert_eq!(quads(&pruned), [quad(1)]);
}

// ----- epochs and snapshots ---------------------------------------------------------

#[test]
fn every_epoch_is_replayed_under_its_own_number() {
    let mut repo = new_repo();
    let mut commits = Vec::new();
    for n in 0..3 {
        let next = add(&repo, 1, n as u64 + 1, n).encode();
        commits.push(write(&mut repo, vec![next]));
        commits.push(rotate(&mut repo));
    }
    assert_eq!(repo.authority().epoch, Epoch(3));
    // A replica that was there all along and one that starts now.
    let mut late = new_repo();
    commits.iter().rev().for_each(|c| {
        admit(&mut late, c);
    });
    let m = materialize(&late);
    assert!(m.skipped().is_empty());
    assert_eq!(m.state().state(), &state(&repo));
    assert_eq!(quads(&late), [quad(0), quad(1), quad(2)]);
}

/// The whole path of a writer, with the durable replica, whose delta misses the
/// transition and is issued again.
#[test]
fn a_superseded_delta_is_reissued_with_the_same_dots() {
    let dir = tempfile::tempdir().unwrap();
    let admission = Admission::new(dataset_id(&REPO, &BRANCH), 0);
    let mut author = Replica::open(dir.path(), replica(1), admission, Limits::default()).unwrap();
    let mut mine = new_repo();
    let edit = |repo: &Repo, author: &mut Replica, n| {
        let delta = materialize(repo).state().state().prepare([quad(n)], []);
        author.commit(delta).unwrap()
    };
    let shared = edit(&mine, &mut author, 1);
    let shared = write(&mut mine, vec![shared.encode()]);

    let mut group = new_repo();
    admit(&mut group, &shared);
    let t = rotate(&mut group);

    let envelope = edit(&mine, &mut author, 2);
    let missed = write(&mut mine, vec![envelope.encode()]);
    assert_eq!(quads(&mine), [quad(1), quad(2)]);
    assert_eq!(admit(&mut mine, &t).superseded, [missed.id()]);
    assert_eq!(quads(&mine), [quad(1)], "the state is replayed without it");

    author.advance_epoch(1).unwrap();
    let again = author.reissue(&envelope.id()).unwrap();
    assert_eq!((again.epoch(), again.adds()), (1, envelope.adds()));
    let again = write(&mut mine, vec![again.encode()]);
    // Someone who still replays the original in epoch 0 sees one addition.
    for repo in [&mut group, &mut mine] {
        admit(repo, &missed);
        admit(repo, &again);
        assert_eq!(quads(repo), [quad(1), quad(2)]);
    }
    assert_eq!(state(&group), state(&mine));
    assert_eq!(&state(&mine), author.state());
}

#[test]
fn snapshots_carry_the_complete_crdt_state() {
    let mut repo = new_repo();
    let first = add(&repo, 1, 1, 1);
    let a = write(&mut repo, vec![first.encode()]);
    // Concurrent to the removal, but by the time it arrives, a is pruned.
    let mut other = new_repo();
    admit(&mut other, &a);
    let again = add(&other, 3, 1, 1);
    let again = write(&mut other, vec![again.encode()]);

    let removal = envelope(&state(&repo), (Epoch(0), 2, 1), None, Some(quad(1)));
    write(&mut repo, vec![removal.encode()]);
    let mut pruned = materialize(&repo);
    let snapshot = pruned.snapshot(&repo).unwrap().unwrap();
    assert!(quads(&repo).is_empty());
    repo.prune(&snapshot).unwrap();
    assert_eq!(
        state(&repo).context().max_counter(&replica(1)),
        1,
        "tombstones are kept"
    );
    write(&mut repo, vec![first.encode()]);
    assert!(
        quads(&repo).is_empty(),
        "nor does an old envelope revive a quad"
    );
    admit(&mut repo, &again);
    pruned.update(&repo).unwrap();
    assert_eq!(quads(&repo), [quad(1)], "the concurrent addition survives");
    assert_eq!(pruned.state().state(), &state(&repo));

    // The bytes are the CRDT's own snapshot, for the epoch of the label.
    let decode = |epoch| {
        let admission = Admission::new(dataset_id(&REPO, &BRANCH), epoch);
        sparq_crdt::Snapshot::decode(snapshot.state(), &admission, &Limits::default())
    };
    assert_eq!(decode(0).unwrap().frontier().max_counter(&replica(2)), 1);
    assert!(decode(1).is_err());
}

#[test]
fn a_newcomer_continues_from_a_transition_snapshot() {
    let mut old = new_repo();
    let bytes = add(&old, 1, 1, 1).encode();
    write(&mut old, vec![bytes.clone()]);
    let mut draft = rotation(&old, HistoryPolicy::HistoryRekeyed);
    draft.snapshot = Some(
        materialize(&old)
            .transition_snapshot(&old)
            .unwrap()
            .unwrap(),
    );
    let t = Commit::new(&draft, &admin());
    admit(&mut old, &t);

    let object = t.sealed.snapshot.as_ref().unwrap();
    let k = k_read(Epoch(1));
    let snapshot = t
        .opened
        .open_snapshot(&k, object, ObjectLimits::default())
        .unwrap();
    let limits = RepoLimits::default();
    let mut new = Repo::join_transition(trust(), &t.opened, snapshot, limits).unwrap();
    assert_eq!(state(&new), state(&old));
    let next = envelope(&state(&new), (Epoch(1), 2, 1), Some(quad(2)), Some(quad(1)));
    let next = write(&mut new, vec![next.encode()]);
    admit(&mut old, &next);
    assert_eq!((quads(&new), state(&new)), (vec![quad(2)], state(&old)));
}

/// Begin the next epoch with a snapshot, which is returned as well.
fn rekey(repo: &mut Repo) -> (Commit, Snapshot) {
    let mut draft = rotation(repo, HistoryPolicy::HistoryRekeyed);
    let snapshot = materialize(repo).transition_snapshot(repo);
    draft.snapshot = Some(snapshot.unwrap().unwrap());
    let c = Commit::new(&draft, &admin());
    assert_eq!(admit(repo, &c).status, Status::Accepted);
    (c, draft.snapshot.unwrap())
}

fn expected(repo: &Repo, transition: &Commit) -> sparq_e2ee_ng::Result<Snapshot> {
    // What the state holds before does not matter.
    let mut dataset = materialize(repo).state().clone();
    let expected = repo.expected_snapshot(&transition.id(), &mut dataset)?;
    Ok(expected.unwrap())
}

/// Two epochs that begin with a snapshot. The device that begins the second one started from
/// the first snapshot, and one commit is skipped.
#[test]
fn every_replica_expects_the_snapshots_of_an_honest_admin() {
    let mut a = new_repo();
    let first = add(&a, 1, 1, 1);
    let mut all = vec![write(&mut a, vec![first.encode()])];
    let mut fork = new_repo();
    admit(&mut fork, &all[0]);
    let removal = envelope(
        &state(&fork),
        (Epoch(0), 2, 1),
        Some(quad(2)),
        Some(quad(1)),
    );
    all.push(write(&mut fork, vec![removal.encode()]));
    all.push(write(&mut a, vec![b"unreadable".to_vec()]));
    admit(&mut a, &all[1]);
    let (one, snapshot) = rekey(&mut a);
    let mut snapshots = vec![snapshot.clone()];

    let limits = RepoLimits::default();
    let mut twin = Repo::join_transition(trust(), &one.opened, snapshot, limits).unwrap();
    let next = add(&twin, 3, 1, 3);
    all.extend([one, write(&mut twin, vec![next.encode()])]);
    let (two, snapshot) = rekey(&mut twin);
    snapshots.push(snapshot);
    all.push(two);
    // It cannot tell for the one that it started from.
    let transitions = [&all[3], &all[5]];
    assert!(expected(&twin, transitions[0]).is_err());
    assert_eq!(expected(&twin, transitions[1]).unwrap(), snapshots[1]);

    let mut order: Vec<usize> = (0..all.len()).collect();
    let mut orders = 0;
    permute(&mut order, 0, &mut |order| {
        let mut repo = new_repo();
        order.iter().for_each(|i| drop(admit(&mut repo, &all[*i])));
        // What comes later is not in them.
        let after = add(&repo, 1, 2, 4);
        write(&mut repo, vec![after.encode()]);
        for (transition, snapshot) in transitions.iter().zip(&snapshots) {
            assert_eq!(&expected(&repo, transition).unwrap(), snapshot, "{order:?}");
        }
        orders += 1;
    });
    assert_eq!(orders, 720);

    // Pruning up to the first epoch leaves enough for the second one.
    let mut pruned = new_repo();
    all[..4].iter().for_each(|c| drop(admit(&mut pruned, c)));
    let base = materialize(&pruned).snapshot(&pruned).unwrap().unwrap();
    pruned.prune(&base).unwrap();
    all[4..].iter().for_each(|c| drop(admit(&mut pruned, c)));
    assert!(expected(&pruned, transitions[0]).is_err());
    assert_eq!(expected(&pruned, transitions[1]).unwrap(), snapshots[1]);
}

fn permute(items: &mut Vec<usize>, at: usize, visit: &mut impl FnMut(&[usize])) {
    if at == items.len() {
        return visit(items);
    }
    for i in at..items.len() {
        items.swap(at, i);
        permute(items, at + 1, visit);
        items.swap(at, i);
    }
}

#[test]
fn only_a_transition_that_counts_has_an_expected_snapshot() {
    let mut repo = new_repo();
    let delta = write(&mut repo, vec![]);
    let mut other = new_repo();
    admit(&mut other, &delta);
    let publishers = vec![publisher().public().to_bytes()];
    let (topic, policy) = (TopicId([77; 32]), HistoryPolicy::ForwardOnly);
    let rival = other.draft_transition(&admin(), topic, &k_read(Epoch(1)), publishers, policy);
    let rivals = [rotate(&mut repo), Commit::new(&rival.unwrap(), &admin())];
    assert!(expected(&repo, &rivals[1]).is_err(), "unknown");
    admit(&mut repo, &rivals[1]);
    assert!(expected(&repo, &delta).is_err());
    let counting = rivals.iter().filter(|t| counts(&repo, &t.id()));
    let expected = rivals.iter().filter(|t| expected(&repo, t).is_ok());
    assert!(expected.map(Commit::id).eq(counting.map(Commit::id)));

    // Epoch 0 can be empty.
    let mut empty = new_repo();
    let (transition, snapshot) = rekey(&mut empty);
    write(&mut empty, vec![]);
    let same = empty.expected_snapshot(&transition.id(), &mut CrdtDataset::new(&REPO, &BRANCH));
    assert_eq!(same.unwrap().unwrap(), snapshot);
}

#[test]
fn a_snapshot_that_is_no_crdt_snapshot_does_not_load() {
    /// Saves garbage.
    struct Broken;
    impl Apply for Broken {
        type Error = ();
        fn restore(&mut self, _: Option<&Snapshot>) -> Result<(), ()> {
            Ok(())
        }
        fn apply(&mut self, _: &ReplayCommit<'_>) -> Result<(), ()> {
            Ok(())
        }
        fn save(&self, _: &FrontierLabel) -> Result<Vec<u8>, ()> {
            Ok(b"{}".to_vec())
        }
    }
    let mut repo = new_repo();
    write(&mut repo, vec![]);
    let mut m = Materialized::new(Broken);
    m.update(&repo).unwrap();
    let snapshot = m.snapshot(&repo).unwrap().unwrap();
    repo.prune(&snapshot).unwrap();
    let mut m = Materialized::new(CrdtDataset::new(&REPO, &BRANCH));
    assert!(m.update(&repo).is_err());
    assert_eq!(m.label(), None);
}

/// A quad can have more live dots than a snapshot of the CRDT crate allows by
/// default. This replica saved it, so it has to load.
#[test]
fn a_saved_snapshot_always_loads() {
    let mut dataset = CrdtDataset::new(&REPO, &BRANCH);
    let n = Limits::default().max_dots_per_quad as u64 + 1;
    for sequence in 1..=n {
        let dot = Dot::new(replica(1), sequence).unwrap();
        let adds = vec![DottedAdd { quad: quad(1), dot }];
        let none = CausalSummary::new();
        let id = dataset.dataset().clone();
        let e = DeltaEnvelope::new(id, 0, replica(1), sequence, none, adds, vec![]).unwrap();
        let payloads = [e.encode()];
        let author = sparq_e2ee_ng::ids::AuthorKeyId([0; 32]);
        let id = CommitId([0; 32]);
        let clock = sequence;
        dataset
            .apply(&ReplayCommit {
                id,
                epoch: Epoch(0),
                author,
                clock,
                payloads: &payloads,
            })
            .unwrap();
    }
    let label = new_repo().label();
    let bytes = dataset.save(&label).unwrap();
    let mut repo = new_repo();
    write(&mut repo, vec![]);
    let mut m = Materialized::new(Bytes(bytes));
    m.update(&repo).unwrap();
    let snapshot = m.snapshot(&repo).unwrap().unwrap();
    let mut back = CrdtDataset::new(&REPO, &BRANCH);
    back.restore(Some(&snapshot)).unwrap();
    assert_eq!(back.state(), dataset.state());
    assert_eq!(back.state().dots(&quad(1)).unwrap().len() as u64, n);
}

/// A state that is only its serialization.
struct Bytes(Vec<u8>);

impl Apply for Bytes {
    type Error = ();
    fn restore(&mut self, _: Option<&Snapshot>) -> Result<(), ()> {
        Ok(())
    }
    fn apply(&mut self, _: &ReplayCommit<'_>) -> Result<(), ()> {
        Ok(())
    }
    fn save(&self, _: &FrontierLabel) -> Result<Vec<u8>, ()> {
        Ok(self.0.clone())
    }
}

/// A client keeps its own view in step by wrapping the state.
#[test]
fn the_state_can_be_wrapped() {
    struct View {
        inner: CrdtDataset,
        quads: BTreeSet<CanonicalQuad>,
    }
    impl View {
        fn refresh(&mut self) {
            self.quads = self.inner.state().quads().cloned().collect();
        }
    }
    impl Apply for View {
        type Error = CrdtError;
        fn restore(&mut self, base: Option<&Snapshot>) -> Result<(), CrdtError> {
            self.inner.restore(base)?;
            self.refresh();
            Ok(())
        }
        fn apply(&mut self, commit: &ReplayCommit<'_>) -> Result<(), CrdtError> {
            self.inner.apply(commit)?;
            self.refresh();
            Ok(())
        }
        fn save(&self, label: &FrontierLabel) -> Result<Vec<u8>, CrdtError> {
            self.inner.save(label)
        }
    }
    let mut repo = new_repo();
    let inner = CrdtDataset::new(&REPO, &BRANCH);
    let mut m = Materialized::new(View {
        inner,
        quads: BTreeSet::new(),
    });
    for n in 1..4 {
        let bytes = add(&repo, 1, n, n as usize).encode();
        write(&mut repo, vec![bytes]);
        m.update(&repo).unwrap();
        assert_eq!(m.state().quads.len() as u64, n);
    }
}

// ----- generated histories ---------------------------------------------------------------

#[derive(Debug, Clone)]
enum Op {
    /// `writer` replaces the dots of one quad and removes another.
    Edit(usize, usize, usize),
    Sync(usize, Index),
    Rotate(usize),
    Prune(usize),
}

fn op() -> impl Strategy<Value = Op> {
    let writer = 0..3usize;
    prop_oneof![
        6 => (writer.clone(), 0..4usize, 0..4usize).prop_map(|(w, a, r)| Op::Edit(w, a, r)),
        6 => (writer.clone(), any::<Index>()).prop_map(|(w, i)| Op::Sync(w, i)),
        1 => writer.clone().prop_map(Op::Rotate),
        1 => writer.prop_map(Op::Prune),
    ]
}

fn fetch(repo: &mut Repo, all: &[Commit]) {
    loop {
        let Some(id) = repo.missing().next() else {
            return;
        };
        let c = all.iter().find(|c| c.id() == id).unwrap();
        admit(repo, c);
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 24, failure_persistence: None, ..ProptestConfig::default()
    })]

    /// Concurrent edits on several replicas, epochs, pruning, and any order of
    /// arrival: the state is the join of the envelopes that count.
    #[test]
    fn encrypted_replicas_converge(
        ops in prop::collection::vec(op(), 1..40),
        order in any::<prop::sample::Selector>(),
    ) {
        let mut all: Vec<Commit> = Vec::new();
        let mut envelopes: Vec<(CommitId, DeltaEnvelope)> = Vec::new();
        let mut repos: Vec<Repo> = (0..3).map(|_| new_repo()).collect();
        // A writer never uses a dot twice, even if its commit stopped counting.
        let mut used = [(0u64, 0u64); 3];
        for op in ops {
            match op {
                Op::Edit(w, a, r) => {
                    let now = state(&repos[w]);
                    let (sequence, counter) = &mut used[w];
                    *sequence += 1;
                    *counter += 1;
                    let gone: BTreeSet<CanonicalQuad> = [quad(a), quad(r)].into();
                    let removes = gone.into_iter().filter_map(|quad| {
                        let dots = now.dots(&quad)?.iter().cloned().collect();
                        Some(ObservedRemove { quad, dots })
                    });
                    let dot = Dot::new(replica(w as u8), *counter).unwrap();
                    let e = DeltaEnvelope::new(
                        dataset_id(&REPO, &BRANCH),
                        repos[w].authority().epoch.0,
                        replica(w as u8),
                        *sequence,
                        now.context().clone(),
                        vec![DottedAdd { quad: quad(a), dot }],
                        removes.collect(),
                    ).unwrap();
                    let c = write(&mut repos[w], vec![e.encode()]);
                    envelopes.push((c.id(), e));
                    all.push(c);
                }
                Op::Sync(w, i) if !all.is_empty() => {
                    admit(&mut repos[w], &all[i.index(all.len())]);
                    fetch(&mut repos[w], &all);
                }
                // One admin, who always continues from the newest epoch.
                Op::Rotate(w) => {
                    let newest = repos.iter().map(|r| r.authority().epoch).max();
                    if Some(repos[w].authority().epoch) == newest && newest < Some(Epoch(4)) {
                        let rivals = all.iter().any(|c| {
                            c.opened.transition().is_some_and(|t| Some(t.old_epoch) == newest)
                        });
                        if !rivals {
                            all.push(rotate(&mut repos[w]));
                        }
                    }
                }
                Op::Prune(w) => {
                    // Only what every replica has can never be taken back.
                    let safe = materialize(&repos[w]).snapshot(&repos[w]);
                    if let Ok(snapshot) = safe {
                        let snapshot = snapshot.unwrap();
                        let known = |r: &Repo| r.heads() == repos[w].heads();
                        if repos.iter().all(known) {
                            repos[w].prune(&snapshot).unwrap();
                        }
                    }
                }
                _ => {}
            }
        }

        let mut fresh = new_repo();
        let mut rest: Vec<usize> = (0..all.len()).collect();
        while !rest.is_empty() {
            let i = *order.select(&rest);
            rest.retain(|r| *r != i);
            admit(&mut fresh, &all[i]);
        }
        fetch(&mut fresh, &all);
        // What counts, joined in the order of writing rather than of replay.
        let mut expected = DatasetState::new();
        for (id, e) in &envelopes {
            let report = fresh.admit(all.iter().find(|c| c.id() == *id).unwrap().opened.clone());
            prop_assert!(matches!(report.status, Status::Duplicate | Status::Superseded));
            if counts(&fresh, id) {
                expected.apply(e).unwrap();
            }
        }
        let m = materialize(&fresh);
        prop_assert!(m.skipped().is_empty());
        prop_assert_eq!(m.state().state(), &expected);

        for repo in &mut repos {
            for c in &all {
                admit(repo, c);
            }
            fetch(repo, &all);
            prop_assert_eq!(repo.rebuild_required(), None);
            prop_assert_eq!(repo.label(), fresh.label());
            prop_assert_eq!(&state(repo), &expected);
        }
    }
}

/// Whether a commit is in the replay of an unpruned repo.
fn counts(repo: &Repo, id: &CommitId) -> bool {
    struct Ids(Vec<CommitId>);
    impl Apply for Ids {
        type Error = ();
        fn restore(&mut self, _: Option<&Snapshot>) -> Result<(), ()> {
            Ok(())
        }
        fn apply(&mut self, c: &ReplayCommit<'_>) -> Result<(), ()> {
            self.0.push(c.id);
            Ok(())
        }
        fn save(&self, _: &FrontierLabel) -> Result<Vec<u8>, ()> {
            Err(())
        }
    }
    let mut m = Materialized::new(Ids(vec![]));
    m.update(repo).unwrap();
    m.state().0.contains(id)
}

/// See `the_spec_has_the_same_fixed_limits` in `repo.rs`.
#[test]
fn the_spec_has_the_same_delta_limits() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../site/specs/e2ee-sparql.typ"
    );
    let spec = std::fs::read_to_string(path).unwrap();
    let spec = spec.split_whitespace().collect::<Vec<_>>().join(" ");
    let l = DELTA_LIMITS;
    assert_eq!(
        (l.max_adds, l.max_envelope_bytes),
        (l.max_removes, MAX_OPERATION_LEN)
    );
    for statement in [
        format!("more than {} entries in `adds` or in `removes`", l.max_adds),
        format!(
            "more than {} dots in one entry of `removes`",
            l.max_dots_per_remove
        ),
        format!("a quad longer than {} octets", l.max_quad_bytes),
        format!("a replica identifier that is empty or longer than {MAX_REPLICA_ID_BYTES} octets"),
        format!("more than {} entries in `clock`", l.max_clock_entries),
        format!("or {} dots in `cloud`", l.max_cloud_dots),
    ] {
        assert!(spec.contains(&statement), "{statement}");
    }
}
