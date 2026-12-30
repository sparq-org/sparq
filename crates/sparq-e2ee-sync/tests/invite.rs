//! Members that are invited with bytes.

mod common;

use common::{broker, sync, NOW};
use sparq_e2ee_ng::broker_protocol::ErrorCode;
use sparq_e2ee_ng::capability::Validity;
use sparq_e2ee_ng::epoch::HistoryPolicy;
use sparq_e2ee_ng::ids::Epoch;
use sparq_e2ee_ng::repo::{EpochAuthority, MAX_PUBLISHERS};
use sparq_e2ee_sync::{BranchKeys, Client, Error, Invitation, MemoryStore, Settings, Store};
use sparq_engine::QueryBudget;

const VALIDITY: Validity = Validity {
    not_before: 0,
    not_after: 2 * NOW,
};

fn keys(writers: &[&str]) -> BranchKeys {
    BranchKeys::generate(writers.iter().copied(), VALIDITY).unwrap()
}

/// As bytes, and back.
fn sent(invitation: Result<Invitation, Error>) -> Invitation {
    let sent = invitation.unwrap().encode();
    let received = Invitation::decode(&sent).unwrap();
    assert_eq!(received.encode(), sent);
    received
}

fn open<S: Store>(store: S, invitation: &Invitation) -> Result<Client<S>, Error> {
    let branch = invitation.branch.clone();
    Client::open(store, branch, &invitation.access, Settings::default())
}

fn member(invitation: &Invitation) -> Client<MemoryStore> {
    open(MemoryStore::default(), invitation).unwrap()
}

fn update<S: Store>(client: &mut Client<S>, iri: &str) -> Result<(), Error> {
    let update = format!("INSERT DATA {{ <urn:{iri}> <urn:p> <urn:o> }}");
    let done = client.update(&update, &QueryBudget::unlimited())?;
    assert!(done.is_some());
    Ok(())
}

fn count<S: Store>(client: &Client<S>) -> usize {
    let all = "SELECT * { ?s ?p ?o }";
    let answer = client.query(all, &QueryBudget::unlimited()).unwrap();
    answer.result.rows.len()
}

#[test]
fn members_come_and_go() {
    let broker = broker();
    let keys = keys(&["alice", "bob"]);
    let mut store = MemoryStore::default();
    let mut admin = open(&mut store, &sent(keys.admin())).unwrap();
    let mut alice = member(&sent(keys.writer("alice")));
    let mut bob = member(&sent(keys.writer("bob")));
    let mut reader = member(&sent(keys.reader(Epoch::ZERO)));
    assert!(matches!(update(&mut reader, "x"), Err(Error::ReadOnly)));
    update(&mut admin, "admin").unwrap();
    sync(&mut admin, &broker);
    for (client, name) in [(&mut alice, "alice"), (&mut bob, "bob")] {
        update(client, name).unwrap();
        assert!(sync(client, &broker).complete);
    }
    assert!(sync(&mut reader, &broker).complete);
    assert_eq!(count(&reader), 3);

    // Bob leaves and Carol joins. The admin loses everything but the store and the keys.
    sync(&mut admin, &broker);
    let next = keys.next_epoch(["alice", "carol"], VALIDITY).unwrap();
    let kept = next.encode();
    next.begin(&mut admin, HistoryPolicy::HistoryRekeyed)
        .unwrap();
    drop(admin);
    let next = BranchKeys::decode(&kept).unwrap();
    assert_eq!(next.encode(), kept);
    assert_eq!(next.epoch(), Epoch(1));
    assert_eq!(next.writers().collect::<Vec<_>>(), ["alice", "carol"]);
    let mut admin = open(&mut store, &sent(next.admin())).unwrap();
    assert!(sync(&mut admin, &broker).complete);

    let invitation = sent(next.writer("alice"));
    assert_eq!(invitation.access.len(), 2);
    for access in &invitation.access {
        alice.import(access).unwrap();
    }
    sync(&mut alice, &broker);
    update(&mut alice, "again").unwrap();
    assert!(sync(&mut alice, &broker).complete);

    // Carol starts from the snapshot, and so does a new reader.
    let invitation = sent(next.writer("carol"));
    assert!(invitation.branch.first.is_none());
    assert_eq!(invitation.access.len(), 1);
    let mut carol = member(&invitation);
    sync(&mut carol, &broker);
    update(&mut carol, "carol").unwrap();
    assert!(sync(&mut carol, &broker).complete);
    let mut reader = member(&sent(next.reader(Epoch(1))));
    sync(&mut admin, &broker);
    sync(&mut reader, &broker);
    for client in [&admin.frontier(), &carol.frontier(), &reader.frontier()] {
        assert_eq!(client.unwrap().epoch, Epoch(1));
    }
    assert_eq!([count(&admin), count(&carol), count(&reader)], [5; 3]);

    // Bob has no part in it.
    let e = next.writer("bob").unwrap_err();
    assert!(matches!(e, Error::Protocol(_)), "{e}");
    sync(&mut bob, &broker);
    assert_eq!(count(&bob), 3);
    assert!(bob.gaps().epoch_closed);
}

#[test]
fn a_writer_has_access_since_it_was_a_writer_all_the_time() {
    let keys = keys(&["alice", "bob"]);
    let next = |keys: &BranchKeys, writers: &[&str]| {
        keys.next_epoch(writers.iter().copied(), VALIDITY).unwrap()
    };
    let keys = next(&next(&keys, &["bob"]), &["alice", "bob"]);
    let keys = next(&keys, &["alice", "bob"]);
    let epochs = |invitation: Invitation| -> Vec<u64> {
        let epochs = invitation.access.iter();
        epochs.map(|a| a.capability.grant.epoch.0).collect()
    };
    assert_eq!(epochs(keys.writer("bob").unwrap()), [0, 1, 2, 3]);
    assert_eq!(epochs(keys.writer("alice").unwrap()), [2, 3]);
    assert_eq!(epochs(keys.reader(Epoch(1)).unwrap()), [1, 2, 3]);
    assert!(keys.reader(Epoch(4)).is_err());
    // Its own keys, and others in each epoch.
    let mut publishers = Vec::new();
    for name in ["alice", "bob"] {
        for access in keys.writer(name).unwrap().access {
            publishers.push(access.capability.grant.publisher_pub.unwrap());
        }
    }
    publishers.sort();
    publishers.dedup();
    assert_eq!(publishers.len(), 6);
}

#[test]
fn an_invitation_names_the_publishers_that_the_grants_name() {
    let keys = keys(&["alice", "bob"]);
    let admin = keys.admin().unwrap();
    let branch = admin.branch;
    let mut grants = vec![admin.access[0].capability.grant.clone()];
    for name in ["alice", "bob"] {
        let access = &keys.writer(name).unwrap().access[0];
        grants.push(access.capability.grant.clone());
    }
    let first = branch.first.unwrap();
    let from_grants = EpochAuthority::from_grants(&branch.trust, Epoch::ZERO, first.topic, &grants);
    assert_eq!(first, from_grants.unwrap());
}

#[test]
fn invitations_of_one_member_are_joined() {
    let keys = keys(&["alice"]);
    let next = keys.next_epoch(["alice"], VALIDITY).unwrap();
    let (old, new) = (keys.writer("alice"), next.reader(Epoch(1)));
    let joined = Invitation::join([new.unwrap(), old.unwrap()]).unwrap();
    assert_eq!(joined.branch.first, keys.admin().unwrap().branch.first);
    assert_eq!(joined.access.len(), 2);

    // To another branch, also when neither says who may write in epoch 0.
    let others = self::keys(&[]).next_epoch(["alice"], VALIDITY).unwrap();
    for since in [Epoch(0), Epoch(1)] {
        let invitations = [&next, &others].map(|keys| keys.reader(since).unwrap());
        assert!(Invitation::join(invitations).is_err());
    }
    let mut contradicting = keys.writer("alice").unwrap();
    let first = contradicting.branch.first.as_mut().unwrap();
    first.publishers.pop_first();
    assert!(Invitation::join([keys.writer("alice").unwrap(), contradicting]).is_err());
    assert!(Invitation::join([]).is_err());
}

#[test]
fn access_ends_unless_it_is_renewed() {
    let broker = broker();
    let past = Validity {
        not_before: 0,
        not_after: NOW - 1,
    };
    let old = BranchKeys::generate(["alice"], past).unwrap();
    let mut alice = member(&old.writer("alice").unwrap());
    update(&mut alice, "x").unwrap();
    let refused = sync(&mut alice, &broker).refused;
    assert_eq!(refused.get(&Epoch::ZERO), Some(&ErrorCode::NotAdmitted));

    // Of all epochs, for those who join later.
    let next = old.next_epoch(["alice"], VALIDITY).unwrap();
    let renewed = next.renew(VALIDITY).unwrap();
    for access in renewed.reader(Epoch::ZERO).unwrap().access {
        assert_eq!(access.capability.grant.validity, VALIDITY);
    }
    for access in old.renew(VALIDITY).unwrap().writer("alice").unwrap().access {
        alice.import(&access).unwrap();
    }
    assert!(sync(&mut alice, &broker).complete);

    let inverted = Validity {
        not_before: 2,
        not_after: 1,
    };
    assert!(BranchKeys::generate(["alice"], inverted).is_err());
    assert!(old.next_epoch(["alice"], inverted).is_err());
    assert!(old.renew(inverted).is_err());
}

#[test]
fn names_and_secrets_stay_with_the_admin() {
    let keys = keys(&["alice", "bob"]);
    let has = |bytes: &[u8], what: &[u8]| bytes.windows(what.len()).any(|w| w == what);
    let kept = keys.encode();
    assert!(has(&kept, b"alice"));
    let own = |i: &Invitation| {
        let key = i.access[0].capability.publisher_key();
        key.map(|key| key.to_seed())
    };
    let (admin, alice, bob) = (
        keys.admin().unwrap(),
        keys.writer("alice").unwrap(),
        keys.writer("bob").unwrap(),
    );
    let admin_key = admin.access[1].capability.admin_key().unwrap().to_seed();
    let k_read = {
        let capability = &alice.access[0].capability;
        let k_read = capability.read_secret_for(&alice.branch.trust.branch, Epoch::ZERO);
        *k_read.unwrap().expose()
    };
    let secrets = [admin_key, own(&admin).unwrap(), own(&bob).unwrap()];
    for secret in secrets {
        assert!(has(&kept, &secret));
        assert!(!has(&alice.encode(), &secret));
    }
    assert!(!has(&alice.encode(), b"alice"));
    assert!(own(&keys.reader(Epoch::ZERO).unwrap()).is_none());
    // As a derived `Debug` would print them.
    let shown = format!("{keys:?} {admin:?} {alice:?}");
    for secret in secrets.iter().chain([&k_read, &own(&alice).unwrap()]) {
        assert!(!shown.contains(&format!("{secret:?}")));
    }
}

#[test]
fn damaged_bytes_are_refused() {
    let keys = keys(&["alice"]).next_epoch(["alice"], VALIDITY).unwrap();
    let (kept, invitation) = (keys.encode(), keys.writer("alice").unwrap().encode());
    for n in 0..kept.len() {
        assert!(BranchKeys::decode(&kept[..n]).is_err(), "{n}");
    }
    for n in 0..invitation.len() {
        assert!(Invitation::decode(&invitation[..n]).is_err(), "{n}");
    }
    let longer = |bytes: &[u8]| [bytes, &[0]].concat();
    assert!(BranchKeys::decode(&longer(&kept)).is_err());
    assert!(Invitation::decode(&longer(&invitation)).is_err());
    // The version is the first value of the map.
    let newer = |bytes: &[u8]| {
        let mut bytes = bytes.to_vec();
        assert_eq!(bytes[1..3], [1, 1]);
        bytes[2] = 2;
        bytes
    };
    assert!(BranchKeys::decode(&newer(&kept)).is_err());
    assert!(Invitation::decode(&newer(&invitation)).is_err());
    assert!(BranchKeys::decode(&invitation).is_err());
    assert!(Invitation::decode(&kept).is_err());

    // Another admin than the one that signed.
    let other = self::keys(&[]).admin().unwrap().branch.trust.admin;
    let mut foreign = keys.writer("alice").unwrap();
    foreign.branch.trust.admin = other;
    assert!(Invitation::decode(&foreign.encode()).is_err());
}

#[test]
fn an_epoch_has_room_for_a_limited_number_of_writers() {
    let names = |n: usize| (0..n).map(|i| format!("{i}{}", "-".repeat(i % 100)));
    let keys = BranchKeys::generate(names(MAX_PUBLISHERS - 1), VALIDITY).unwrap();
    // Neither encoding moves what it wrote, which is asserted there.
    let kept = keys.encode();
    assert_eq!(BranchKeys::decode(&kept).unwrap().encode(), kept);
    let reader = sent(keys.reader(Epoch::ZERO));
    let publishers = reader.branch.first.unwrap().publishers;
    assert_eq!(publishers.len(), MAX_PUBLISHERS);
    assert!(BranchKeys::generate(names(MAX_PUBLISHERS), VALIDITY).is_err());
}
