//! What one connection may do, and what it gets.

mod common;

use common::*;
use proptest::prelude::*;
use sparq_e2ee_ng::broker_protocol::*;
use sparq_e2ee_ng::capability::Validity;
use sparq_e2ee_ng::envelope::open_block;
use sparq_e2ee_ng::ids::*;
use sparq_e2ee_ng::sign::SecretSigningKey;
use sparq_e2ee_ng_broker::{Broker, BrokerConfig, GcReport};
use std::sync::{Arc, Mutex};

fn world() -> World {
    World::new(BrokerConfig::default())
}

/// Small limits, still consistent.
fn small() -> BrokerConfig {
    let limits = WireLimits {
        max_message_bytes: 8192,
        max_block_bytes: 1024,
        max_ids_per_request: 8,
        max_open_topics: 2,
        ..WireLimits::default()
    };
    BrokerConfig {
        limits,
        ..BrokerConfig::default()
    }
}

fn decode(frame: &[u8]) -> (u64, Response) {
    Response::decode(frame, WireLimits::default().parser_limits()).unwrap()
}

// ---- negotiation and frames ------------------------------------------------

#[test]
fn nothing_works_before_negotiation() {
    let mut b = Broker::new(BrokerConfig::default()).unwrap();
    let c = b.connect(START).unwrap();
    let r = Repo::new();
    let turn = b.receive(c, START, &r.status().encode(5));
    assert_eq!(
        decode(&turn.reply),
        (5, Response::Error(ErrorCode::NotNegotiated))
    );
    // Nor is a longer list than a Hello can have read.
    let ids: Vec<BlockId> = (0..17).map(|n| BlockId([n; 32])).collect();
    let turn = b.receive(c, START, &r.get(&ids).encode(6));
    let refused = Response::Error(ErrorCode::LimitExceeded);
    assert_eq!((decode(&turn.reply), turn.close), ((6, refused), false));

    let offer = |versions: &[u64], suite: &str, mode: &str| Request::Hello {
        versions: versions.to_vec(),
        suites: vec![suite.into()],
        header_modes: vec![mode.into()],
    };
    let suite = sparq_e2ee_ng::SUITE_V0;
    for bad in [
        offer(&[1], suite, HEADER_MODE_OPAQUE),
        offer(&[0], "none", HEADER_MODE_OPAQUE),
        offer(&[0], suite, "clear-header"),
    ] {
        let turn = b.receive(c, START, &bad.encode(1));
        assert_eq!(
            decode(&turn.reply),
            (1, Response::Error(ErrorCode::Unsupported))
        );
    }
    let good = offer(&[7, 0], suite, HEADER_MODE_OPAQUE).encode(2);
    let first = b.receive(c, START, &good);
    assert!(matches!(decode(&first.reply), (2, Response::HelloAck(_))));
    assert_eq!(
        b.receive(c, START, &good),
        first,
        "a repeated Hello changes nothing"
    );
}

#[test]
fn frame_sizes_follow_what_the_connection_may_do() {
    let w = World::new(small());
    let r = Repo::new();
    let big = vec![0; 5000];
    let refused = Response::Error(ErrorCode::LimitExceeded).encode(0);

    let mut b = w.broker.lock().unwrap();
    let c = b.connect(START).unwrap();
    assert_eq!(b.frame_limit(c), MAX_HANDSHAKE_BYTES);
    let turn = b.receive(c, START, &big);
    assert!(turn.close && turn.reply == refused);
    b.disconnect(c);
    drop(b);

    // A reader has no reason to send blocks; a publisher does.
    let limit = |p: u64| {
        WireLimits {
            max_ids_per_request: p,
            ..small().limits
        }
        .max_blockless_bytes()
    };
    let _publisher = w.publisher(&r);
    let _reader = w.reader(&r);
    let b = w.broker.lock().unwrap();
    let limits: Vec<u64> = connections(&b);
    assert_eq!(limits, [8192, limit(8)]);
}

/// The frame limits of the connections 2 and 3 (1 is the refused one).
fn connections(b: &Broker) -> Vec<u64> {
    let mut probe = Broker::new(BrokerConfig::default()).unwrap();
    let ids: Vec<_> = (0..3).map(|_| probe.connect(0).unwrap()).collect();
    ids[1..].iter().map(|id| b.frame_limit(*id)).collect()
}

#[test]
fn unreadable_frames_get_an_error_that_names_the_request_if_possible() {
    let w = world();
    let mut b = w.broker.lock().unwrap();
    let c = b.connect(START).unwrap();
    b.receive(c, START, &Request::hello().encode(1));
    let mut unknown_kind = Repo::new().status().encode(7);
    unknown_kind[6] = 0x17;
    let zero_id = Repo::new().status().encode(0);
    for (frame, id) in [
        (&b"junk"[..], 0),
        (&unknown_kind, 7),
        (&zero_id, 0),
        (&[], 0),
    ] {
        let turn = b.receive(c, START, frame);
        assert_eq!(
            decode(&turn.reply),
            (id, Response::Error(ErrorCode::Protocol))
        );
        assert!(!turn.close, "the next frame is still readable");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    /// Hostile bytes after a valid opening: always an answer, never a panic.
    #[test]
    fn any_frame_gets_an_answer(
        frames in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..200), 1..20),
        flips in proptest::collection::vec((0usize..9, any::<prop::sample::Index>(), 1u8..), 0..20),
        now in any::<u64>(),
    ) {
        let r = Repo::new();
        let mut b = Broker::new(BrokerConfig::default()).unwrap();
        let c = b.connect(now).unwrap();
        let hello = b.receive(c, now, &Request::hello().encode(1));
        let (_, Response::HelloAck(ack)) = decode(&hello.reply) else { panic!() };
        let auth = OpenAuth::sign(r.grant(), &r.publisher, &ack.challenge).unwrap();
        let open = Request::OpenRepo { topic: r.topic, epoch: r.epoch, auth: Some(auth) };
        prop_assert_eq!(decode(&b.receive(c, now, &open.encode(2)).reply).1, Response::Ok);
        let root = r.block(b"x");
        let valid = [
            r.put(std::slice::from_ref(&root)).encode(3),
            Request::PublishEvent(r.announce(&root)).encode(4),
            r.subscribe(None).encode(5),
            r.sync(None).encode(6),
            r.get(&[root.id()]).encode(7),
            r.pin(true).encode(8),
            Request::EpochAdvance(r.next_epoch(true).1).encode(9),
            open.encode(10),
            Request::hello().encode(11),
        ];
        for f in frames {
            decode(&b.receive(c, now, &f).reply);
        }
        for (which, at, flip) in flips {
            let mut f = valid[which].clone();
            decode(&b.receive(c, now, &f).reply);
            let i = at.index(f.len());
            f[i] ^= flip;
            decode(&b.receive(c, now, &f).reply);
            while let Some(p) = b.poll(c, now) {
                decode(&p);
            }
        }
        b.collect_garbage(now).unwrap();
        b.collect_garbage(u64::MAX).unwrap();
    }
}

// ---- admission -------------------------------------------------------------

#[test]
fn a_reader_needs_the_topic_and_its_epoch() {
    let w = world();
    let r = Repo::new();
    assert_eq!(w.peer().call(r.open()), Err(ErrorCode::NotFound));
    let _publisher = w.publisher(&r);
    let mut p = w.peer();
    let wrong = Request::OpenRepo {
        topic: r.topic,
        epoch: Epoch(4),
        auth: None,
    };
    assert_eq!(p.call(wrong), Err(ErrorCode::EpochMismatch));
    assert_eq!(p.call(r.status()), Err(ErrorCode::NotOpen));
    p.ok(r.open());
    let empty = Response::PinStatus {
        pinned: false,
        blocks: 0,
        bytes: 0,
    };
    assert_eq!(p.call(r.status()), Ok(empty));
    p.ok(Request::TopicUnsub { topic: r.topic });
    assert_eq!(p.call(r.status()), Err(ErrorCode::NotOpen));
}

#[test]
fn a_reader_changes_nothing() {
    let w = world();
    let r = Repo::new();
    let root = r.block(b"x");
    w.publisher(&r).publish(&r, &root);
    let mut p = w.reader(&r);
    assert_eq!(p.call(r.put(&[r.block(b"y")])), Err(ErrorCode::NotAdmitted));
    assert_eq!(p.call(r.pin(true)), Err(ErrorCode::NotAdmitted));
    let other = r.block(b"z");
    let event = r.announce(&other);
    assert_eq!(
        p.call(Request::PublishEvent(event)),
        Err(ErrorCode::NotAdmitted)
    );
}

#[test]
fn only_the_first_admin_of_a_topic_can_admit() {
    let w = world();
    let r = Repo::new();
    let _publisher = w.publisher(&r);
    let mallory = Repo {
        topic: r.topic,
        epoch: r.epoch,
        ..Repo::new()
    };
    let mut p = w.peer();
    let refused = p.open(mallory.grant(), &mallory.publisher);
    assert_eq!(refused, Err(ErrorCode::NotAdmitted));
}

#[test]
fn a_captured_opening_does_not_work_on_another_connection() {
    let w = world();
    let r = Repo::new();
    let mut p = w.publisher(&r);
    let seen = p.client.session().unwrap().challenge;
    let auth = Some(OpenAuth::sign(r.grant(), &r.publisher, &seen).unwrap());
    let open = Request::OpenRepo {
        topic: r.topic,
        epoch: r.epoch,
        auth,
    };
    p.ok(open.clone());
    assert_eq!(w.peer().call(open), Err(ErrorCode::BadSignature));
}

/// Also if the same admin signed it.
#[test]
fn a_grant_is_for_one_topic_and_one_epoch() {
    let w = world();
    let r = Repo::new();
    let other_topic = Repo {
        admin: SecretSigningKey::from_seed(r.admin.to_seed()),
        publisher: SecretSigningKey::from_seed(r.publisher.to_seed()),
        ..Repo::new()
    };
    assert_eq!(other_topic.epoch, r.epoch);
    w.publisher(&other_topic);
    let mut p = w.peer();
    let challenge = p.client.session().unwrap().challenge;
    let mut open = |topic, epoch, grant| {
        let auth = Some(OpenAuth::sign(grant, &r.publisher, &challenge).unwrap());
        p.call(Request::OpenRepo { topic, epoch, auth })
    };
    let refused = Err(ErrorCode::NotAdmitted);
    assert_eq!(open(other_topic.topic, r.epoch, r.grant()), refused);
    assert_eq!(open(r.topic, r.epoch, other_topic.grant()), refused);
    assert_eq!(open(r.topic, r.epoch.next(), r.grant()), refused);
    assert_eq!(open(r.topic, r.epoch, r.grant()), Ok(Response::Ok));
}

#[test]
fn a_grant_stops_working_when_it_expires_also_on_an_open_connection() {
    let w = world();
    let r = Repo::new();
    let validity = Validity {
        not_before: START,
        not_after: START + 10,
    };
    let grant = r.grant_for(&r.publisher, validity);
    let mut p = w.peer();
    p.open(grant.clone(), &r.publisher).unwrap();
    let root = r.block(b"x");
    p.call(r.put(std::slice::from_ref(&root))).unwrap();

    w.wait(11);
    let event = Request::PublishEvent(r.announce(&root));
    assert_eq!(p.call(event.clone()), Err(ErrorCode::NotAdmitted));
    assert_eq!(p.call(r.put(&[r.block(b"y")])), Err(ErrorCode::NotAdmitted));
    assert_eq!(p.call(r.pin(true)), Err(ErrorCode::NotAdmitted));
    assert_eq!(p.open(grant, &r.publisher), Err(ErrorCode::NotAdmitted));
    assert_eq!(p.fetch(&r, &[root.id()]).len(), 1, "reading goes on");

    // A renewed grant works on the same connection.
    p.open(r.grant(), &r.publisher).unwrap();
    p.call(event).unwrap();
}

#[test]
fn an_allow_list_of_admins_closes_registration() {
    let r = Repo::new();
    let admins = Some([r.admin.public().to_bytes()].into());
    let w = World::new(BrokerConfig {
        admins,
        ..BrokerConfig::default()
    });
    let stranger = Repo::new();
    let refused = w.peer().open(stranger.grant(), &stranger.publisher);
    assert_eq!(refused, Err(ErrorCode::NotAdmitted));
    w.publisher(&r);
}

#[test]
fn removing_an_admin_from_the_allow_list_closes_its_topics_for_writing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("j");
    let r = Repo::new();
    let root = r.block(b"x");
    let open = |admins| {
        let cfg = BrokerConfig {
            admins,
            ..BrokerConfig::default()
        };
        World::with(Broker::open(cfg, &path).unwrap())
    };
    open(None).publisher(&r).publish(&r, &root);
    let w = open(Some([Repo::new().admin.public().to_bytes()].into()));
    let refused = Err(ErrorCode::NotAdmitted);
    assert_eq!(w.peer().open(r.grant(), &r.publisher), refused);
    let advance = Request::EpochAdvance(r.next_epoch(false).1);
    assert_eq!(w.peer().call(advance), refused);
    assert_eq!(w.reader(&r).fetch(&r, &[root.id()]), [root]);
}

// ---- blocks ----------------------------------------------------------------

#[test]
fn blocks_come_back_byte_for_byte_and_open_with_the_read_secret() {
    let w = world();
    let r = Repo::new();
    let blocks = [r.block(b"first"), r.block(b"second")];
    let mut p = w.publisher(&r);
    let stored = |stored, duplicate| Ok(Response::Stored { stored, duplicate });
    assert_eq!(p.call(r.put(&blocks[..1])), stored(1, 0));
    assert_eq!(p.call(r.put(&blocks)), stored(1, 1));
    assert_eq!(p.call(r.put(&blocks)), stored(0, 2));
    let third = r.block(b"third");
    assert_eq!(p.call(r.put(&[third.clone(), third.clone()])), stored(1, 1));

    let mut q = w.reader(&r);
    let absent = BlockId::random();
    let ids = [blocks[0].id(), absent, blocks[1].id()];
    let exist = Request::BlocksExist {
        topic: r.topic,
        ids: ids.to_vec(),
    };
    let present = vec![true, false, true];
    assert_eq!(q.call(exist), Ok(Response::Exist { present }));
    let Ok(Response::Blocks {
        mut found,
        missing,
        deferred,
    }) = q.call(r.get(&ids))
    else {
        panic!()
    };
    assert_eq!((missing, deferred), (vec![absent], vec![]));
    found.sort_by_key(|b| b.id() != blocks[0].id());
    assert_eq!(found, blocks);
    let plain = open_block(&r.read, &r.context(), &found[1].envelope().unwrap());
    assert_eq!(plain.unwrap(), b"second");
}

/// The first upload under an id stays: otherwise anyone admitted could replace a
/// block that others already refer to.
#[test]
fn a_block_id_cannot_be_reused_for_other_bytes() {
    let w = world();
    let r = Repo::new();
    let good = r.block(b"good");
    let mut bad = r.block(b"evil").envelope().unwrap();
    bad.block_id = good.id();
    let bad = OpaqueBlock::from_envelope(&bad).unwrap();
    let mut p = w.publisher(&r);
    p.call(r.put(std::slice::from_ref(&good))).unwrap();
    let extra = r.block(b"extra");
    assert_eq!(
        p.call(r.put(&[extra.clone(), bad.clone()])),
        Err(ErrorCode::Conflict)
    );
    assert_eq!(
        p.fetch(&r, &[good.id(), extra.id()]),
        [good],
        "all or nothing"
    );
    let twice = r.block(b"new");
    let mut other = r.block(b"other").envelope().unwrap();
    other.block_id = twice.id();
    let other = OpaqueBlock::from_envelope(&other).unwrap();
    assert_eq!(p.call(r.put(&[twice, other])), Err(ErrorCode::Conflict));

    // In another topic the id is free, and nothing leaks across.
    let s = Repo::new();
    let mut q = w.publisher(&s);
    let exist = Request::BlocksExist {
        topic: s.topic,
        ids: vec![bad.id()],
    };
    assert_eq!(
        q.call(exist),
        Ok(Response::Exist {
            present: vec![false]
        })
    );
    q.call(s.put(std::slice::from_ref(&bad))).unwrap();
    assert_eq!(q.fetch(&s, &[bad.id()]), [bad]);
}

#[test]
fn answers_stay_within_the_message_limit_and_say_what_they_left_out() {
    let w = World::new(small());
    let r = Repo::new();
    let mut p = w.publisher(&r);
    let blocks: Vec<OpaqueBlock> = (0..8).map(|_| r.block(&[1; 600])).collect::<Vec<_>>();
    assert!(
        blocks.iter().all(|b| b.bytes().len() > 1024),
        "one does not fit"
    );
    assert!(p.client.request(&r.put(&blocks[..1])).is_err());

    let mut cfg = small();
    cfg.limits.max_ids_per_request = 32;
    cfg.limits.max_message_bytes = cfg.limits.max_blockless_bytes() + 1024;
    let w = World::new(cfg.clone());
    let mut p = w.publisher(&r);
    let blocks: Vec<OpaqueBlock> = (0..32).map(|i| r.block(&[i])).collect();
    for half in blocks.chunks(16) {
        p.call(r.put(half)).unwrap();
        for b in half {
            p.call(Request::PublishEvent(r.announce(b))).unwrap();
        }
    }
    let mut want: Vec<BlockId> = blocks.iter().map(OpaqueBlock::id).collect();
    let mut got = Vec::new();
    let mut rounds = 0;
    while !want.is_empty() {
        let (_, frame) = p.client.request(&r.get(&want)).unwrap();
        p.link.send(&frame).unwrap();
        let frame = p.link.recv().unwrap().unwrap();
        assert!(frame.len() as u64 <= cfg.limits.max_message_bytes);
        let Incoming::Reply {
            response:
                Response::Blocks {
                    found,
                    missing,
                    deferred,
                },
            ..
        } = p.client.receive(&frame).unwrap()
        else {
            panic!()
        };
        assert!(missing.is_empty());
        got.extend(found);
        want = deferred;
        rounds += 1;
    }
    assert!(rounds > 1, "the limit was reached");
    got.sort_by_key(OpaqueBlock::id);
    let mut all = blocks.clone();
    all.sort_by_key(OpaqueBlock::id);
    assert_eq!(got, all);

    let commits: Vec<CommitId> = blocks.iter().map(OpaqueBlock::commit_id).collect();
    let get = Request::CommitGet {
        topic: r.topic,
        commits,
    };
    let Ok(Response::Commits {
        found, deferred, ..
    }) = p.call(get)
    else {
        panic!()
    };
    assert!(!found.is_empty() && !deferred.is_empty());
    // A full page of announcements fits too: the largest message without blocks.
    let first = p.page(&r, None);
    assert_eq!(first.events.len() + first.block_ids.len(), 32);
    assert!(first.more);
    let second = p.page(&r, Some(first.cursor));
    assert_eq!(second.events.len() + second.block_ids.len(), 32);
    assert!(!second.more);
}

/// Two blocks that just fit into one answer beside the names of others, and two that just
/// do not.
#[test]
fn an_answer_is_as_full_as_it_can_be() {
    let r = Repo::new();
    let blocks = [1, 2].map(|n| r.block(&[n; 60_000]));
    let size: u64 = blocks.iter().map(|b| b.bytes().len() as u64).sum();
    let found_in = |max_message_bytes, unknown: u8| {
        let mut cfg = BrokerConfig::default();
        cfg.limits.max_ids_per_request = 100;
        cfg.limits.max_block_bytes = size / 2;
        cfg.limits.max_message_bytes = max_message_bytes;
        let mut p = World::new(cfg.clone()).publisher(&r);
        for block in &blocks {
            p.call(r.put(std::slice::from_ref(block))).unwrap();
        }
        let mut ids: Vec<BlockId> = blocks.iter().map(OpaqueBlock::id).collect();
        ids.extend((0..unknown).map(|n| BlockId([n; 32])));
        let (_, frame) = p.client.request(&r.get(&ids)).unwrap();
        p.link.send(&frame).unwrap();
        let answer = p.link.recv().unwrap().unwrap();
        assert!(answer.len() as u64 <= max_message_bytes);
        let limits = cfg.limits.parser_limits();
        match Response::decode(&answer, limits).unwrap().1 {
            Response::Blocks { found, .. } => found.len(),
            other => panic!("{other:?}"),
        }
    };
    for unknown in [0, 98] {
        // 34 octets for each name, and at most 74 for what is around them.
        let beside = (2 + u64::from(unknown)) * 34 + 74;
        assert_eq!(found_in(size + beside, unknown), 2);
        for less in (0..beside).step_by(7) {
            found_in(size + less, unknown);
        }
    }
}

// ---- quotas and rates ------------------------------------------------------

#[test]
fn storage_quotas_count_new_blocks_only() {
    let r = Repo::new();
    let (a, b) = (r.block(b"a"), r.block(b"b"));
    let one = a.bytes().len() as u64;
    let cfg = BrokerConfig {
        max_topic_bytes: one,
        ..BrokerConfig::default()
    };
    let w = World::new(cfg);
    let mut p = w.publisher(&r);
    p.call(r.put(std::slice::from_ref(&a))).unwrap();
    let again = p.call(r.put(std::slice::from_ref(&a)));
    assert_eq!(
        again,
        Ok(Response::Stored {
            stored: 0,
            duplicate: 1
        })
    );
    assert_eq!(
        p.call(r.put(&[a.clone(), b.clone()])),
        Err(ErrorCode::QuotaExceeded)
    );
    let status = Response::PinStatus {
        pinned: false,
        blocks: 1,
        bytes: one,
    };
    assert_eq!(p.call(r.status()), Ok(status));

    // Across topics.
    let cfg = BrokerConfig {
        max_total_bytes: one,
        max_topics: 2,
        ..BrokerConfig::default()
    };
    let w = World::new(cfg);
    let s = Repo::new();
    w.publisher(&r).call(r.put(&[a])).unwrap();
    let refused = w.publisher(&s).call(s.put(&[s.block(b"c")]));
    assert_eq!(refused, Err(ErrorCode::QuotaExceeded));
    let t = Repo::new();
    assert_eq!(
        w.peer().open(t.grant(), &t.publisher),
        Err(ErrorCode::QuotaExceeded)
    );
}

#[test]
fn connections_and_open_topics_are_bounded() {
    let w = World::new(BrokerConfig {
        max_connections: 2,
        ..small()
    });
    let repos = [Repo::new(), Repo::new(), Repo::new()];
    let mut p = w.publisher(&repos[0]);
    let q = w.peer();
    assert!(w.link().is_err());
    drop(q);
    assert!(w.link().is_ok(), "a closed connection frees its place");

    p.open(repos[1].grant(), &repos[1].publisher).unwrap();
    let third = p.open(repos[2].grant(), &repos[2].publisher);
    assert_eq!(third, Err(ErrorCode::LimitExceeded));
    p.ok(repos[1].open());
    p.ok(Request::TopicUnsub {
        topic: repos[1].topic,
    });
    p.open(repos[2].grant(), &repos[2].publisher).unwrap();
}

#[test]
fn a_connection_is_held_to_its_rate_and_cut_off_if_it_ignores_that() {
    let mut cfg = small();
    cfg.limits.max_requests_per_window = 5;
    let w = World::new(cfg);
    let r = Repo::new();
    let mut p = w.publisher(&r); // two requests
    for _ in 0..3 {
        p.call(r.status()).unwrap();
    }
    assert_eq!(p.call(r.status()), Err(ErrorCode::RateLimited));
    w.wait(59);
    assert_eq!(p.call(r.status()), Err(ErrorCode::RateLimited));
    w.wait(1);
    p.call(r.status()).unwrap();
    for _ in 0..4 {
        p.call(r.status()).unwrap();
    }
    for _ in 0..6 {
        assert_eq!(p.call(r.status()), Err(ErrorCode::RateLimited));
    }
    let (_, frame) = p.client.request(&r.status()).unwrap();
    assert!(p.link.send(&frame).is_err(), "closed");
}

#[test]
fn bytes_in_both_directions_count_and_pushes_wait_for_the_next_window() {
    let mut cfg = small();
    cfg.limits.max_bytes_per_window = 3000;
    let w = World::new(cfg);
    let r = Repo::new();
    let mut publisher = w.publisher(&r);
    let mut reader = w.reader(&r);
    reader.ok(r.subscribe(None));
    let root = r.block(b"x");
    publisher.publish(&r, &root);
    // Reading the block over and over uses the allowance up.
    let mut n = 0;
    while reader.call(r.get(&[root.id()])).is_ok() {
        n += 1;
        assert!(n < 10);
    }
    assert!(n > 1);
    assert_eq!(reader.pushes(), []);
    w.wait(60);
    assert_eq!(
        announced(&reader.pushes()),
        [root.commit_id()],
        "late, not lost"
    );
}

// ---- publication -----------------------------------------------------------

#[test]
fn an_announcement_must_be_signed_by_the_admitted_key_over_an_uploaded_root() {
    let w = world();
    let r = Repo::new();
    let mut p = w.publisher(&r);
    let root = r.block(b"x");
    let event = r.announce(&root);
    let send = |p: &mut Peer, e| p.call(Request::PublishEvent(e));
    assert_eq!(send(&mut p, event.clone()), Err(ErrorCode::NotFound));
    p.call(r.put(&[root.clone(), r.block(b"y")])).unwrap();

    let other = Repo {
        publisher: SecretSigningKey::generate(),
        ..Repo::new()
    };
    let foreign = PublishEvent::sign(
        &other.publisher,
        r.topic,
        r.epoch,
        root.commit_id(),
        root.id(),
    );
    assert_eq!(send(&mut p, foreign), Err(ErrorCode::NotAdmitted));
    let mut forged = event.clone();
    forged.commit = CommitId::random();
    assert_eq!(send(&mut p, forged), Err(ErrorCode::BadSignature));
    let sign = |epoch, commit| PublishEvent::sign(&r.publisher, r.topic, epoch, commit, root.id());
    let wrong_epoch = sign(Epoch(4), root.commit_id());
    assert_eq!(send(&mut p, wrong_epoch), Err(ErrorCode::EpochMismatch));
    let wrong_hash = sign(r.epoch, CommitId::random());
    assert_eq!(send(&mut p, wrong_hash), Err(ErrorCode::Conflict));

    let first = send(&mut p, event.clone()).unwrap();
    assert_eq!(
        send(&mut p, event).unwrap(),
        first,
        "a repeat is answered alike"
    );
    let mut q = w.reader(&r);
    assert_eq!(q.page(&r, None).events.len(), 1, "and announced once");
    // Any stored block is found by its digest: a commit names its objects by those.
    let (other, absent) = (r.block(b"object"), CommitId::random());
    p.call(r.put(std::slice::from_ref(&other))).unwrap();
    let commits = vec![root.commit_id(), other.commit_id(), absent];
    let got = q
        .call(Request::CommitGet {
            topic: r.topic,
            commits,
        })
        .unwrap();
    let Response::Commits {
        mut found,
        missing,
        deferred,
    } = got
    else {
        panic!("{got:?}")
    };
    found.sort_by_key(|block| block.id() != root.id());
    let want = (vec![root, other], vec![absent], vec![]);
    assert_eq!((found, missing, deferred), want);
}

#[test]
fn subscribers_get_every_announcement_after_their_cursor_once() {
    let w = world();
    let r = Repo::new();
    let mut p = w.publisher(&r);
    let before = r.block(b"0");
    let cursor = p.publish(&r, &before);
    let mut live = w.reader(&r);
    live.ok(r.subscribe(None));
    let mut resumed = w.reader(&r);
    resumed.ok(r.subscribe(Some(cursor)));
    let mut all = w.reader(&r);
    all.ok(r.subscribe(Some(Cursor {
        log: LogId([0; 32]),
        seq: 99,
    })));
    let mut idle = w.reader(&r);

    let later: Vec<OpaqueBlock> = (0..5).map(|i| r.block(&[i])).collect();
    for b in &later {
        p.publish(&r, b);
    }
    let want: Vec<CommitId> = later.iter().map(OpaqueBlock::commit_id).collect();
    assert_eq!(announced(&live.pushes()), want);
    assert_eq!(announced(&resumed.pushes()), want);
    let everything = [vec![before.commit_id()], want].concat();
    assert_eq!(
        announced(&all.pushes()),
        everything,
        "a cursor of another log starts over"
    );
    assert_eq!(idle.pushes(), []);
    assert_eq!(live.pushes(), []);
    live.ok(Request::TopicUnsub { topic: r.topic });
    p.publish(&r, &r.block(b"more"));
    assert_eq!(live.pushes(), []);
}

#[test]
fn a_busy_topic_does_not_starve_another() {
    let w = world();
    let (a, b) = (Repo::new(), Repo::new());
    let (mut pa, mut pb) = (w.publisher(&a), w.publisher(&b));
    let mut s = w.reader(&a);
    s.ok(b.open());
    s.ok(a.subscribe(None));
    s.ok(b.subscribe(None));
    for i in 0..10 {
        pa.publish(&a, &a.block(&[i]));
        pb.publish(&b, &b.block(&[i]));
    }
    let topics: Vec<TopicId> = s
        .pushes()
        .iter()
        .map(|i| match i {
            Incoming::Event { announcement, .. } => announcement.topic,
            _ => panic!(),
        })
        .collect();
    assert_eq!(topics.len(), 20);
    assert!(topics.windows(2).all(|t| t[0] != t[1]), "taken in turns");
}

// ---- epochs ----------------------------------------------------------------

#[test]
fn an_epoch_advance_makes_the_old_topic_read_only() {
    let w = world();
    let r = Repo::new();
    let mut p = w.publisher(&r);
    let root = r.block(b"x");
    p.publish(&r, &root);
    let mut old = w.reader(&r);
    old.ok(r.subscribe(None));
    let last = r.block(b"last");
    p.publish(&r, &last);

    let (next, advance) = r.next_epoch(false);
    let forged = EpochAdvance::sign(
        &r.publisher,
        (r.topic, r.epoch),
        (next.topic, next.epoch),
        advance.transition_commit,
        false,
    );
    let forged = Request::EpochAdvance(forged.unwrap());
    assert_eq!(p.call(forged), Err(ErrorCode::BadSignature));
    let commit = advance.transition_commit;
    p.ok(Request::EpochAdvance(advance.clone()));
    p.ok(Request::EpochAdvance(advance));
    let (_, second) = r.next_epoch(false);
    assert_eq!(
        p.call(Request::EpochAdvance(second)),
        Err(ErrorCode::Retired)
    );

    // Subscribers hear of it after the last commit, but not where to go: that
    // is in the new capability, which removed members do not get.
    let pushes = old.pushes();
    assert_eq!(announced(&pushes), [last.commit_id()]);
    let retired = Incoming::TopicRetired {
        topic: r.topic,
        transition_commit: commit,
    };
    assert_eq!(pushes.last(), Some(&retired));
    assert_eq!(old.pushes(), []);
    let mut late = w.reader(&r);
    let page = late.page(&r, None);
    assert_eq!((page.events.len(), page.retired_by), (2, Some(commit)));
    assert_eq!(late.fetch(&r, &[root.id()])[0], root);

    assert_eq!(p.call(r.put(&[r.block(b"y")])), Err(ErrorCode::Retired));
    let mut p = w.publisher(&r);
    let other = r.block(b"z");
    let event = Request::PublishEvent(r.announce(&other));
    assert_eq!(p.call(event), Err(ErrorCode::Retired));
    assert_eq!(p.call(r.pin(false)), Err(ErrorCode::Retired));
    let again = p.call(Request::PublishEvent(r.announce(&root)));
    assert!(again.is_ok(), "a repeat is still answered");
    assert_eq!(w.peer().call(next.open()), Ok(Response::Ok));
    w.publisher(&next).publish(&next, &next.block(b"new epoch"));
}

#[test]
fn an_epoch_can_end_after_the_one_that_follows_it() {
    // One device of the admin was offline while another one ended the next epoch.
    let ends = [(true, true), (true, false), (false, true)];
    for (release_first, release_second) in ends {
        let w = World::new(BrokerConfig {
            unpinned_ttl_secs: 10,
            ..BrokerConfig::default()
        });
        let first = Repo::new();
        let mut p = w.publisher(&first);
        let root = first.block(b"x");
        p.publish(&first, &root);
        p.ok(first.pin(true));
        let (second, late) = first.next_epoch(release_first);
        let (third, advance) = second.next_epoch(release_second);
        w.publisher(&second);
        p.ok(Request::EpochAdvance(advance.clone()));
        p.ok(Request::EpochAdvance(late.clone()));
        p.ok(Request::EpochAdvance(late.clone()));

        let page = w.reader(&first).page(&first, None);
        assert_eq!(page.retired_by, Some(late.transition_commit));
        let page = w.reader(&second).page(&second, None);
        assert_eq!(page.retired_by, Some(advance.transition_commit));
        let pinned = [&first, &second, &third].map(|r| match w.reader(r).call(r.status()) {
            Ok(Response::PinStatus { pinned, .. }) => pinned,
            other => panic!("{other:?}"),
        });
        // As if they had ended in order.
        assert_eq!(pinned, [!release_first, !release_second, true]);
        w.publisher(&third).publish(&third, &third.block(b"y"));
    }
}

#[test]
fn an_advance_needs_a_current_epoch_and_a_fresh_or_matching_topic() {
    let w = world();
    let r = Repo::new();
    let mut p = w.peer();
    let (next, advance) = r.next_epoch(false);
    let send = |p: &mut Peer, a: &EpochAdvance| p.call(Request::EpochAdvance(a.clone()));
    assert_eq!(send(&mut p, &advance), Err(ErrorCode::NotFound));
    p.open(r.grant(), &r.publisher).unwrap();

    let commit = advance.transition_commit;
    let sign = |old, new| EpochAdvance::sign(&r.admin, (r.topic, old), new, commit, false).unwrap();
    let stale = sign(Epoch(2), (next.topic, next.epoch));
    assert_eq!(send(&mut p, &stale), Err(ErrorCode::EpochMismatch));
    let taken = Repo::new();
    w.publisher(&taken);
    let onto = sign(r.epoch, (taken.topic, next.epoch));
    assert_eq!(send(&mut p, &onto), Err(ErrorCode::Conflict));

    // A member of the new epoch may be quicker than the advance.
    w.publisher(&next);
    let other_epoch = sign(r.epoch, (next.topic, next.epoch.next()));
    assert_eq!(send(&mut p, &other_epoch), Err(ErrorCode::Conflict));
    assert_eq!(send(&mut p, &advance), Ok(Response::Ok));
}

/// It would retire the old topic and leave its members without a new one.
#[test]
fn an_advance_needs_room_for_a_topic() {
    for (max_topics, room) in [(1, false), (2, true)] {
        let w = World::new(BrokerConfig {
            max_topics,
            ..BrokerConfig::default()
        });
        let r = Repo::new();
        let mut p = w.publisher(&r);
        let (_, advance) = r.next_epoch(false);
        let answer = p.call(Request::EpochAdvance(advance));
        assert_eq!(answer.is_ok(), room, "{answer:?}");
        let upload = p.call(r.put(&[r.block(b"a")]));
        assert_eq!(upload.is_ok(), !room, "{upload:?}");
    }
}

#[test]
fn an_advance_does_not_lead_to_a_retired_topic() {
    let w = world();
    let r = Repo::new();
    let mut p = w.publisher(&r);
    let (next, advance) = r.next_epoch(false);
    w.publisher(&next);
    let (_, later) = next.next_epoch(false);
    p.ok(Request::EpochAdvance(later));
    let refused = p.call(Request::EpochAdvance(advance));
    assert_eq!(refused, Err(ErrorCode::Conflict));
}

#[test]
fn removed_publishers_cannot_unpin_history_but_the_admin_can() {
    let w = World::new(BrokerConfig {
        unpinned_ttl_secs: 10,
        ..BrokerConfig::default()
    });
    let r = Repo::new();
    let mut p = w.publisher(&r);
    p.publish(&r, &r.block(b"x"));
    p.ok(r.pin(true));
    let (next, advance) = r.next_epoch(false);
    p.ok(Request::EpochAdvance(advance));
    let pinned = |w: &World, r: &Repo| match w.reader(r).call(r.status()) {
        Ok(Response::PinStatus { pinned, .. }) => pinned,
        other => panic!("{other:?}"),
    };
    assert!(
        pinned(&w, &r) && pinned(&w, &next),
        "forward-only keeps history"
    );
    assert_eq!(p.call(r.pin(false)), Err(ErrorCode::Retired));
    let mut admin = w.peer();
    admin.open(r.admin_grant(), &r.admin).unwrap();
    assert_eq!(admin.call(r.put(&[r.block(b"y")])), Err(ErrorCode::Retired));
    admin.ok(r.pin(false));

    // history-rekeyed releases it in the same step.
    let (last, advance) = next.next_epoch(true);
    p.ok(Request::EpochAdvance(advance));
    assert!(!pinned(&w, &next) && pinned(&w, &last));
}

#[test]
fn an_admin_session_does_not_publish() {
    let w = world();
    let r = Repo::new();
    let mut admin = w.peer();
    admin.open(r.admin_grant(), &r.admin).unwrap();
    assert_eq!(
        admin.call(r.put(&[r.block(b"y")])),
        Err(ErrorCode::NotAdmitted)
    );
    admin.ok(r.pin(true));
}

// ---- retention -------------------------------------------------------------

#[test]
fn unpinned_blocks_expire_after_their_last_upload() {
    let w = World::new(BrokerConfig {
        unpinned_ttl_secs: 10,
        ..BrokerConfig::default()
    });
    let gc = |w: &World| w.broker.lock().unwrap().collect_garbage(w.now()).unwrap();
    let (r, kept) = (Repo::new(), Repo::new());
    let mut p = w.publisher(&r);
    let (a, b) = (r.block(b"a"), r.block(b"b"));
    p.publish(&r, &a);
    p.publish(&r, &b);
    let mut q = w.publisher(&kept);
    q.publish(&kept, &kept.block(b"k"));
    q.ok(kept.pin(true));

    w.wait(9);
    assert_eq!(gc(&w), GcReport::default());
    p.call(r.put(std::slice::from_ref(&b))).unwrap();
    w.wait(1);
    let bytes = a.bytes().len() as u64;
    assert_eq!(gc(&w), GcReport { blocks: 1, bytes });
    let page = p.page(&r, None);
    assert_eq!(page.block_ids, [b.id()]);
    assert_eq!(
        page.events,
        [r.announce(&b)],
        "the announcement went with its root"
    );
    let commits = vec![a.commit_id(), b.commit_id()];
    let topic = r.topic;
    assert_eq!(
        p.call(Request::CommitGet { topic, commits }),
        Ok(Response::Commits {
            found: vec![b.clone()],
            missing: vec![a.commit_id()],
            deferred: vec![],
        }),
        "and so did its digest"
    );
    let mut late = w.reader(&r);
    late.ok(r.subscribe(Some(Cursor {
        log: LogId([0; 32]),
        seq: 0,
    })));
    assert_eq!(announced(&late.pushes()), [b.commit_id()]);
    assert_eq!(
        p.call(r.status()),
        Ok(Response::PinStatus {
            pinned: false,
            blocks: 1,
            bytes: b.bytes().len() as u64,
        })
    );

    w.wait(100);
    gc(&w);
    assert_eq!(
        w.peer().call(r.open()),
        Err(ErrorCode::NotFound),
        "empty topics go too"
    );
    assert_eq!(p.call(r.status()), Err(ErrorCode::NotFound));
    assert_eq!(q.page(&kept, None).block_ids.len(), 1, "pinned");

    // The same grant brings the topic back, and an old subscription follows.
    w.publisher(&r).publish(&r, &a);
}

/// What the broker says about itself counts what is there, and names nothing.
#[test]
fn blocks_that_expired_leave_room_for_others() {
    let r = Repo::new();
    let one = r.block(b"a").bytes().len() as u64;
    let w = World::new(BrokerConfig {
        max_total_bytes: one,
        ..BrokerConfig::default()
    });
    let said = |stored| {
        format!(
            "Broker {{ connections: 0, topics: {stored}, bytes: {}, durable: false, .. }}",
            stored * one
        )
    };
    for _ in 0..3 {
        let topic = Repo::new();
        w.publisher(&topic).publish(&topic, &topic.block(b"a"));
        assert_eq!(format!("{:?}", w.broker.lock().unwrap()), said(1));
        w.wait(BrokerConfig::default().unpinned_ttl_secs);
        w.broker.lock().unwrap().collect_garbage(w.now()).unwrap();
        assert_eq!(format!("{:?}", w.broker.lock().unwrap()), said(0));
    }
}

/// Also if there is nothing else to collect, however many there are.
#[test]
fn topics_without_blocks_expire() {
    for n in 0..4 {
        let w = world();
        let topics: Vec<Repo> = (0..n).map(|_| Repo::new()).collect();
        for r in &topics {
            w.publisher(r);
            assert!(w.peer().call(r.open()).is_ok());
        }
        w.wait(BrokerConfig::default().unpinned_ttl_secs);
        let report = w.broker.lock().unwrap().collect_garbage(w.now()).unwrap();
        assert_eq!((report.blocks, report.bytes), (0, 0));
        for r in &topics {
            assert_eq!(w.peer().call(r.open()), Err(ErrorCode::NotFound));
        }
    }
}

#[test]
fn a_subscription_survives_its_topic_expiring() {
    let w = World::new(BrokerConfig {
        unpinned_ttl_secs: 10,
        ..BrokerConfig::default()
    });
    let r = Repo::new();
    let mut p = w.publisher(&r);
    let mut s = w.reader(&r);
    s.ok(r.subscribe(None));
    p.publish(&r, &r.block(b"a"));
    assert_eq!(s.pushes().len(), 1);
    w.wait(100);
    w.broker.lock().unwrap().collect_garbage(w.now()).unwrap();
    assert_eq!(s.pushes(), []);
    let b = r.block(b"b");
    w.publisher(&r).publish(&r, &b);
    assert_eq!(announced(&s.pushes()), [b.commit_id()]);
}

/// The connection was admitted by an admin whose topic no longer exists.
#[test]
fn write_permission_ends_with_the_topic_it_was_given_for() {
    let w = World::new(BrokerConfig {
        unpinned_ttl_secs: 10,
        ..BrokerConfig::default()
    });
    let r = Repo::new();
    let mallory = Repo {
        topic: r.topic,
        epoch: Epoch(99),
        ..Repo::new()
    };
    let mut m = w.publisher(&mallory);
    let mut a = w.peer();
    a.open(mallory.admin_grant(), &mallory.admin).unwrap();
    a.ok(r.subscribe(None));
    w.wait(100);
    w.broker.lock().unwrap().collect_garbage(w.now()).unwrap();

    let mut p = w.publisher(&r);
    let root = r.block(b"x");
    p.publish(&r, &root);
    let as_mallory = PublishEvent::sign(
        &mallory.publisher,
        r.topic,
        r.epoch,
        root.commit_id(),
        root.id(),
    );
    let refused = Err(ErrorCode::NotAdmitted);
    assert_eq!(m.call(r.put(&[r.block(b"y")])), refused);
    assert_eq!(m.call(Request::PublishEvent(as_mallory)), refused);
    assert_eq!(m.call(r.pin(true)), refused);
    assert_eq!(a.call(r.pin(true)), refused);
    // Reading needs only the topic id, so it goes on.
    assert_eq!(announced(&a.pushes()), [root.commit_id()]);
}

#[test]
fn a_topic_that_was_ever_pinned_keeps_its_admin() {
    let w = World::new(BrokerConfig {
        unpinned_ttl_secs: 10,
        max_topics: 2,
        ..BrokerConfig::default()
    });
    let (kept, loose) = (Repo::new(), Repo::new());
    let mut p = w.publisher(&kept);
    p.publish(&kept, &kept.block(b"x"));
    p.ok(kept.pin(true));
    p.ok(kept.pin(false));
    w.publisher(&loose);
    w.wait(100);
    w.broker.lock().unwrap().collect_garbage(w.now()).unwrap();
    assert!(p.page(&kept, None).block_ids.is_empty(), "blocks do expire");

    let usurp = |r: &Repo| Repo {
        topic: r.topic,
        epoch: r.epoch,
        ..Repo::new()
    };
    let m = usurp(&kept);
    let refused = w.peer().open(m.grant(), &m.publisher);
    assert_eq!(refused, Err(ErrorCode::NotAdmitted));
    // A topic that was never pinned is up for grabs, as documented.
    let m = usurp(&loose);
    w.publisher(&m);
    let refused = w.peer().open(loose.grant(), &loose.publisher);
    assert_eq!(refused, Err(ErrorCode::NotAdmitted));
    // The remembered one still counts.
    let third = Repo::new();
    let refused = w.peer().open(third.grant(), &third.publisher);
    assert_eq!(refused, Err(ErrorCode::QuotaExceeded));
}

#[test]
fn a_retired_topic_is_remembered_after_its_blocks_are_gone() {
    let w = World::new(BrokerConfig {
        unpinned_ttl_secs: 10,
        ..BrokerConfig::default()
    });
    let r = Repo::new();
    let mut p = w.publisher(&r);
    p.publish(&r, &r.block(b"a"));
    p.ok(Request::EpochAdvance(r.next_epoch(true).1));
    w.wait(100);
    w.broker.lock().unwrap().collect_garbage(w.now()).unwrap();
    let mut removed = w.publisher(&r);
    assert_eq!(
        removed.call(r.put(&[r.block(b"b")])),
        Err(ErrorCode::Retired)
    );
}

// ---- logging ---------------------------------------------------------------

/// The log must not let a reader follow a repository, least of all across an
/// epoch change.
#[test]
fn the_log_names_no_identifier() {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&lines);
    let broker = Broker::new(BrokerConfig::default())
        .unwrap()
        .with_log(move |r| sink.lock().unwrap().push(r.to_string()));
    let w = World::with(broker);
    let r = Repo::new();
    let mut p = w.publisher(&r);
    let root = r.block(b"x");
    p.publish(&r, &root);
    p.ok(r.pin(true));
    let _ = p.call(r.get(&[root.id()]));
    let (next, advance) = r.next_epoch(true);
    p.ok(Request::EpochAdvance(advance));
    w.publisher(&next);
    let _ = p.call(r.put(&[r.block(b"y")]));

    let lines = lines.lock().unwrap();
    assert_eq!(lines.len(), 10);
    assert!(lines[2].starts_with("connection=1 kind=BlocksPut received="));
    assert!(lines[9].ends_with("result=Retired"));
    for (key, value) in lines
        .iter()
        .flat_map(|l| l.split(' '))
        .map(|f| f.split_once('=').unwrap())
    {
        match key {
            "connection" | "received" | "sent" => {
                value.parse::<u32>().unwrap();
            }
            "kind" => assert!(value.chars().all(char::is_alphabetic)),
            "result" => assert!(["ok", "Retired"].contains(&value)),
            _ => panic!("unexpected field {key}"),
        }
    }
}
