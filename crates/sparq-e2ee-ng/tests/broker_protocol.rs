//! The client/broker messages: encoding, signed statements, and what the client
//! session accepts from a broker it does not trust.

use sparq_e2ee_ng::broker_protocol::*;
use sparq_e2ee_ng::capability::Validity;
use sparq_e2ee_ng::cbor::{enc_array, enc_bytes, enc_map, enc_uint, Limits, Writer};
use sparq_e2ee_ng::envelope::{open_block, seal_block, BlockContext, BlockEnvelope, ObjectKind};
use sparq_e2ee_ng::ids::*;
use sparq_e2ee_ng::sign::SecretSigningKey;
use sparq_e2ee_ng::Error;

use std::sync::LazyLock;

use proptest::prelude::*;
use sha2::{Digest, Sha256};

const TOPIC: TopicId = TopicId([3; 32]);
const LOG: LogId = LogId([8; 32]);
const CHALLENGE: Challenge = Challenge([7; 32]);

fn admin() -> SecretSigningKey {
    SecretSigningKey::from_seed([1; 32])
}
fn publisher() -> SecretSigningKey {
    SecretSigningKey::from_seed([2; 32])
}
fn limits() -> Limits {
    WireLimits::default().parser_limits()
}
fn cursor(seq: u64) -> Cursor {
    Cursor { log: LOG, seq }
}

fn envelope(n: u8) -> BlockEnvelope {
    let ctx = BlockContext {
        repo: RepoId([1; 32]),
        branch: BranchId([2; 32]),
        epoch: Epoch(4),
        kind: ObjectKind::Commit,
    };
    let (object, block) = (ObjectId([n; 32]), BlockId([n + 100; 32]));
    seal_block(
        &Secret32([4; 32]),
        &ctx,
        &object,
        &block,
        0,
        1,
        [n; 24],
        b"payload",
    )
    .unwrap()
}

fn block(n: u8) -> OpaqueBlock {
    OpaqueBlock::from_envelope(&envelope(n)).unwrap()
}

fn grant() -> AdmissionGrant {
    let validity = Validity {
        not_before: 100,
        not_after: 900,
    };
    AdmissionGrant::sign(
        &admin(),
        TOPIC,
        Epoch(4),
        Some(&publisher().public()),
        validity,
    )
    .unwrap()
}

fn event(n: u8) -> PublishEvent {
    PublishEvent::sign(
        &publisher(),
        TOPIC,
        Epoch(4),
        block(n).commit_id(),
        block(n).id(),
    )
}

fn advance() -> EpochAdvance {
    let new = (TopicId([5; 32]), Epoch(5));
    EpochAdvance::sign(&admin(), (TOPIC, Epoch(4)), new, CommitId([6; 32]), true).unwrap()
}

/// One of each request, with the SHA-256 of its frame under request id 9. A
/// changed hash is a changed wire format.
fn requests() -> Vec<(Request, &'static str)> {
    let auth = OpenAuth::sign(grant(), &publisher(), &CHALLENGE).unwrap();
    let ids = vec![BlockId([1; 32]), BlockId([2; 32])];
    let open = |auth| Request::OpenRepo {
        topic: TOPIC,
        epoch: Epoch(4),
        auth,
    };
    vec![
        (
            Request::hello(),
            "19dd0ae83468768f7858cc0f362596d060442d1cd57ec7af97dd943e53f7fd32",
        ),
        (
            open(None),
            "b7a9b3dde2983e7cb766527346c66ae2dcddfa6c2ef61db5da3c037758a828b4",
        ),
        (
            open(Some(auth)),
            "b92bd0f24906946d1d842fc5bb25866c9b59bbb11d31268efbbd856748e15f28",
        ),
        (
            Request::PinRepo {
                topic: TOPIC,
                pinned: true,
            },
            "0aeb15e6287e822268914e82a2597b0feaa3eb99602f7b923a6eda9dffb14578",
        ),
        (
            Request::RepoPinStatus { topic: TOPIC },
            "f95bed3f687eb0823c7b154b2e52493571bbd7c06362edcc809ca28344ffc147",
        ),
        (
            Request::TopicSub {
                topic: TOPIC,
                after: None,
            },
            "881818f2c70711c6b1dfe337f62d5954a27bf3e7aa6d43928d427d88b6b992d1",
        ),
        (
            Request::TopicSub {
                topic: TOPIC,
                after: Some(cursor(300)),
            },
            "54e84c533940704f5b3bb326cb8384938a6e92f5c904f2058fabddc0b5a0613b",
        ),
        (
            Request::TopicUnsub { topic: TOPIC },
            "0f0f64ada55f217bf9d8d094fefa60b745a245426f8ae9548669072a332470d5",
        ),
        (
            Request::TopicSyncReq {
                topic: TOPIC,
                after: Some(cursor(0)),
            },
            "64ead4860b6fed5e59998b0c23c1f50377543d0a3653f3d7089a7d211ab33ddb",
        ),
        (
            Request::BlocksExist {
                topic: TOPIC,
                ids: ids.clone(),
            },
            "de30ed05387fc82987f916e09fb8cbda409bf8667a954ed4eca16c301b7a0b8d",
        ),
        (
            Request::BlocksGet { topic: TOPIC, ids },
            "6a317996c1e0d049be9e610767af8912c384977e454c80437b7c22297993d3ec",
        ),
        (
            Request::BlocksPut {
                topic: TOPIC,
                blocks: vec![block(1), block(2)],
            },
            "5eab24472c6aeffa4ef7aa671dd7a6883d2805017602dfc3ba2e92e59ec7bebe",
        ),
        (
            Request::CommitGet {
                topic: TOPIC,
                commits: vec![CommitId([9; 32])],
            },
            "c86270c8d141236dd8ea183513028fbf68f43b31706d4c0f8f225af1e129771f",
        ),
        (
            Request::PublishEvent(event(1)),
            "7fd0740bf69f322cb12cd5cbb4fd323c1c817bb63b088ad5bbbf25ea85d60a6a",
        ),
        (
            Request::EpochAdvance(advance()),
            "7d63ae553ad107ad29c8c7ec27db4f9fe72264b369bc9e5ef5a188e13119a9c3",
        ),
    ]
}

fn ack(limits: WireLimits) -> Response {
    Response::HelloAck(HelloAck {
        limits,
        challenge: CHALLENGE,
        unpinned_ttl_secs: u64::MAX,
        max_topic_bytes: 1 << 20,
    })
}

/// One of each response, as [`requests`].
fn responses() -> Vec<(Response, &'static str)> {
    vec![
        (
            ack(WireLimits::default()),
            "1ef30e2a64cfc235622174eabc459883a689f5724e8618e585f0cb48d34411a6",
        ),
        (
            Response::Ok,
            "868f8d061f8014b13c8346da696301add58b37d9540055efbb86e296756280cd",
        ),
        (
            Response::PinStatus {
                pinned: true,
                blocks: 2,
                bytes: 1000,
            },
            "813dbda032d622f8f33784b3013fed41a2409d15570b034c524b9521f324f097",
        ),
        (
            Response::SyncResp {
                events: vec![event(1)],
                block_ids: vec![BlockId([1; 32])],
                cursor: cursor(2),
                more: true,
                retired_by: None,
            },
            "e988ea3d67882d43e31592d7ec2a197ab01763427d718153d1820478070801fd",
        ),
        (
            Response::SyncResp {
                events: vec![],
                block_ids: vec![],
                cursor: cursor(2),
                more: false,
                retired_by: Some(CommitId([6; 32])),
            },
            "f5d5dad12b484ba0710c9e35e5aa0b27239bcfdb29f2272759dfcd93d717152c",
        ),
        (
            Response::Exist {
                present: [true, false].repeat(5),
            },
            "ecee080ef60ae4bda59f7b4ab72e998d069ab77ed984b945790eb629ffb2b1d9",
        ),
        (
            Response::Blocks {
                found: vec![block(1)],
                missing: vec![BlockId([1; 32])],
                deferred: vec![BlockId([2; 32])],
            },
            "9023dcf0aa9b2d451c47bca775cd2264b1585b3e7358f0b7ad381d7c78ea4268",
        ),
        (
            Response::Commits {
                found: vec![block(1)],
                missing: vec![CommitId([1; 32])],
                deferred: vec![],
            },
            "4a82afdcafc36a55624bc12b65f5ea51d1d1d36516835fb100e1fcb32b2781ef",
        ),
        (
            Response::Stored {
                stored: 1,
                duplicate: 1,
            },
            "c385503d847a1e2f0f82eae57055049d7e5dd9d41b7a3f4294f6fbe869253acc",
        ),
        (
            Response::Published {
                commit: CommitId([6; 32]),
                cursor: cursor(3),
            },
            "cc0a13fbad4a805655d5891796648c3451dc9103855f5a9d0ea9bfb47711b0ac",
        ),
        (
            Response::Event {
                announcement: event(1),
                cursor: cursor(3),
            },
            "c12904de4627a38155543a5954fc9f9d556f09a3c7a8b803914c4d9361e2bab7",
        ),
        (
            Response::TopicRetired {
                topic: TOPIC,
                transition_commit: CommitId([6; 32]),
            },
            "a08a25072f030610ecc6968ad4990e67e4217e17e8afbcd7ce608cc57bcd4d18",
        ),
        (
            Response::Error(ErrorCode::QuotaExceeded),
            "6b107a4576941aae3fbf828dd5d68dd7fdeed99e7b3d86507e6aa4cc1a2b167b",
        ),
    ]
}

fn check_vector(name: &str, frame: &[u8], want: &str) {
    assert_eq!(
        hex::encode(Sha256::digest(frame)),
        want,
        "wire format of {name} changed"
    );
}

/// The entries of a CBOR map.
type Fields = Vec<(u64, Vec<u8>)>;

#[test]
fn requests_round_trip_and_match_their_vectors() {
    for (req, want) in requests() {
        let frame = req.encode(9);
        assert_eq!(peek_request_id(&frame), Some(9));
        assert_eq!(Request::decode(&frame, limits()).unwrap(), (9, req.clone()));
        let shown = format!("{req:?}");
        let name = shown.split(|c: char| !c.is_ascii_alphanumeric()).next();
        assert_eq!(name, Some(req.name()));
        check_vector(&format!("{req:?}"), &frame, want);
    }
}

/// Also when an extension field makes the frame as long as an upload.
#[test]
fn requests_for_blocks_are_recognised_at_any_length() {
    for (req, _) in requests() {
        let blocks = matches!(req, Request::BlocksGet { .. } | Request::CommitGet { .. });
        let mut frame = req.encode(9);
        assert_eq!(peek_asks_for_blocks(&frame), blocks, "{req:?}");
        frame[0] += 1; // one more map entry, with key -1
        frame.push(0x20);
        frame.extend(enc_bytes(&vec![0; 300_000]));
        assert!(frame.len() as u64 > WireLimits::default().max_blockless_bytes());
        assert_eq!(Request::decode(&frame, limits()).unwrap(), (9, req.clone()));
        assert_eq!(peek_asks_for_blocks(&frame), blocks, "padded {req:?}");
    }
}

#[test]
fn responses_round_trip_and_match_their_vectors() {
    for (resp, want) in responses() {
        let frame = resp.encode(9);
        assert_eq!(
            Response::decode(&frame, limits()).unwrap(),
            (9, resp.clone())
        );
        check_vector(&format!("{resp:?}"), &frame, want);
    }
}

/// A frame spelled out, so that the layout is pinned by more than a hash.
#[test]
fn a_small_frame_is_exactly_these_bytes() {
    let frame = Request::PinRepo {
        topic: TOPIC,
        pinned: true,
    }
    .encode(9);
    let want = format!("a401000209030304a2015820{}0201", "03".repeat(32));
    assert_eq!(hex::encode(frame), want);
}

#[test]
fn malformed_frames_are_rejected() {
    let head = |version, id, kind| {
        vec![
            (1, enc_uint(version)),
            (2, enc_uint(id)),
            (3, enc_uint(kind)),
        ]
    };
    let topic = || enc_bytes(TOPIC.as_bytes());
    let status = |f: &dyn Fn(&mut Fields)| {
        let mut entries = head(0, 1, 4);
        entries.push((4, enc_map(vec![(1, topic())])));
        f(&mut entries);
        Request::decode(&enc_map(entries), limits())
    };
    assert!(status(&|_| ()).is_ok(), "the base frame is valid");
    assert!(status(&|e| e[0].1 = enc_uint(1)).is_err(), "other version");
    assert!(status(&|e| e[2].1 = enc_uint(99)).is_err(), "unknown kind");
    assert!(
        status(&|e| e.push((9, enc_uint(0)))).is_err(),
        "unknown frame field"
    );
    for missing in 0..4 {
        assert!(
            status(&|e| drop(e.remove(missing))).is_err(),
            "field {missing} missing"
        );
    }
    for body in [
        enc_map(vec![]),
        enc_map(vec![(1, enc_bytes(&[3; 31]))]),
        enc_map(vec![(1, enc_uint(3))]),
        enc_map(vec![(1, topic()), (2, enc_uint(0))]),
        enc_array(&[topic()]),
    ] {
        assert!(
            status(&|e| e[3].1 = body.clone()).is_err(),
            "body {}",
            hex::encode(&body)
        );
    }

    // Keys out of order, repeated, or in the wrong place.
    let raw = |entries: &[(&[u8], Vec<u8>)]| {
        let mut body = vec![0xa0 | entries.len() as u8];
        for (k, v) in entries {
            body.extend([k, v.as_slice()].concat());
        }
        status(&|e| e[3].1 = body.clone())
    };
    assert!(
        raw(&[(&[1], topic()), (&[1], topic())]).is_err(),
        "repeated key"
    );
    assert!(
        raw(&[(&[0x20], enc_uint(0)), (&[1], topic())]).is_err(),
        "misplaced key"
    );
    // Negative keys are extensions and are skipped, in canonical order only.
    assert!(raw(&[
        (&[1], topic()),
        (&[0x20], enc_uint(0)),
        (&[0x21], enc_uint(0))
    ])
    .is_ok());
    assert!(raw(&[
        (&[1], topic()),
        (&[0x21], enc_uint(0)),
        (&[0x20], enc_uint(0))
    ])
    .is_err());
    assert!(raw(&[
        (&[1], topic()),
        (&[0x20], enc_uint(0)),
        (&[0x20], enc_uint(0))
    ])
    .is_err());

    // An id list that declares far more than it holds.
    let mut body = vec![0xa2, 1];
    body.extend(topic());
    body.extend([2, 0x9b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
    let mut frame = vec![0xa4, 1, 0, 2, 1, 3, 9, 4];
    frame.extend(body);
    assert!(matches!(
        Request::decode(&frame, limits()),
        Err(Error::LimitExceeded(_))
    ));
}

#[test]
fn every_truncation_and_every_trailing_byte_is_rejected() {
    let frames = requests().into_iter().map(|(r, _)| r.encode(1));
    for f in frames {
        assert!(Request::decode(&[&f[..], &[0]].concat(), limits()).is_err());
        for n in 0..f.len() {
            assert!(Request::decode(&f[..n], limits()).is_err());
        }
    }
    for (r, _) in responses() {
        let f = r.encode(1);
        assert!(Response::decode(&[&f[..], &[0]].concat(), limits()).is_err());
        for n in 0..f.len() {
            assert!(Response::decode(&f[..n], limits()).is_err());
        }
    }
}

#[test]
fn a_bit_vector_has_one_encoding() {
    let exist = |n: u64, bits: &[u8]| {
        let body = enc_map(vec![(1, enc_uint(n)), (2, enc_bytes(bits))]);
        let head = [
            (1, enc_uint(0)),
            (2, enc_uint(1)),
            (3, enc_uint(132)),
            (4, body),
        ];
        Response::decode(&enc_map(head.to_vec()), limits())
    };
    assert!(exist(9, &[0xff, 1]).is_ok());
    assert!(exist(9, &[0xff, 2]).is_err(), "unused bit set");
    assert!(exist(9, &[0xff]).is_err(), "too short");
    assert!(exist(8, &[0xff, 0]).is_err(), "too long");
    let most = limits().max_array_len;
    let all_absent = |n: usize| exist(n as u64, &vec![0; n.div_ceil(8)]);
    assert!(all_absent(most).is_ok());
    assert!(all_absent(most + 1).is_err(), "over the id limit");
}

proptest! {
    #[test]
    fn decoding_arbitrary_bytes_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..400)) {
        let _ = Request::decode(&bytes, limits());
        let _ = Response::decode(&bytes, limits());
        let _ = peek_request_id(&bytes);
        let _ = peek_asks_for_blocks(&bytes);
        let _ = OpaqueBlock::from_bytes(&bytes, limits());
    }

    /// Whatever decodes has exactly one encoding, unless the change turned a
    /// field into an extension, which is dropped.
    #[test]
    fn mutated_frames_fail_or_reencode(which in 0usize..28, at in any::<prop::sample::Index>(), flip in 1u8..) {
        static FRAMES: LazyLock<Vec<Vec<u8>>> = LazyLock::new(|| {
            let requests = requests().into_iter().map(|(r, _)| r.encode(1));
            requests.chain(responses().into_iter().map(|(r, _)| r.encode(1))).collect()
        });
        let mut f = FRAMES[which].clone();
        let i = at.index(f.len());
        f[i] ^= flip;
        let same = |again: Vec<u8>| again == f || again.len() < f.len();
        if let Ok((id, r)) = Request::decode(&f, limits()) {
            prop_assert!(same(r.encode(id)));
        }
        if let Ok((id, r)) = Response::decode(&f, limits()) {
            prop_assert!(same(r.encode(id)));
        }
    }
}

#[test]
fn opaque_blocks_have_one_encoding_and_a_plausible_shape() {
    let env = envelope(1);
    let good = env.encode();
    let b = OpaqueBlock::from_bytes(&good, limits()).unwrap();
    assert_eq!((b.id(), b.commit_id()), (env.block_id, env.commit_id()));
    assert_eq!(b.envelope().unwrap(), env);
    let shown = format!("OpaqueBlock({:?}, {} bytes)", b.id(), good.len());
    assert_eq!(format!("{b:?}"), shown);

    // The envelope decoder skips an extension field; a second encoding of the
    // same envelope would give one commit two ids.
    let mut extended = good.clone();
    extended[0] += 1;
    extended.extend([0x20, 0]);
    assert_eq!(BlockEnvelope::decode(&extended, limits()).unwrap(), env);
    assert!(OpaqueBlock::from_bytes(&extended, limits()).is_err());

    let reject = |f: &dyn Fn(&mut BlockEnvelope)| {
        let mut e = env.clone();
        f(&mut e);
        assert!(OpaqueBlock::from_envelope(&e).is_err());
        assert!(OpaqueBlock::from_bytes(&e.encode(), limits()).is_err());
    };
    reject(&|e| e.ciphertext.truncate(271));
    reject(&|e| e.pad_class += 1);
    reject(&|e| {
        e.pad_class += 1;
        e.ciphertext.push(0);
    });
    reject(&|e| e.chunk_index = 1);
    reject(&|e| e.suite = "other".into());
}

#[test]
fn a_grant_proves_nothing_without_its_key() {
    let g = grant();
    g.verify().unwrap();
    let decoded = AdmissionGrant::decode(&g.encode(), limits()).unwrap();
    assert_eq!(decoded, g);
    assert!(g.is_valid_at(100) && g.is_valid_at(900));
    assert!(!g.is_valid_at(99) && !g.is_valid_at(901));

    let mut changed = g.clone();
    changed.epoch = Epoch(5);
    assert_eq!(changed.verify(), Err(Error::BadSignature));
    let mut changed = g.clone();
    changed.validity.not_after += 1;
    assert_eq!(changed.verify(), Err(Error::BadSignature));

    let auth = OpenAuth::sign(g.clone(), &publisher(), &CHALLENGE).unwrap();
    auth.verify(&CHALLENGE).unwrap();
    let other = Challenge([0; 32]);
    assert_eq!(
        auth.verify(&other),
        Err(Error::BadSignature),
        "replayed elsewhere"
    );
    let stolen = SecretSigningKey::from_seed([9; 32]);
    assert!(OpenAuth::sign(g, &stolen, &CHALLENGE).is_err());

    // Without a publisher the grant is for the admin key itself.
    let v = Validity {
        not_before: 0,
        not_after: 1,
    };
    let g = AdmissionGrant::sign(&admin(), TOPIC, Epoch(4), None, v).unwrap();
    assert!(OpenAuth::sign(g.clone(), &publisher(), &CHALLENGE).is_err());
    OpenAuth::sign(g, &admin(), &CHALLENGE)
        .unwrap()
        .verify(&CHALLENGE)
        .unwrap();

    // One key never plays both parts, and a window is not inverted.
    let sign = |k: SecretSigningKey, v| {
        AdmissionGrant::sign(&admin(), TOPIC, Epoch(4), Some(&k.public()), v)
    };
    assert!(sign(admin(), v).is_err());
    let inverted = Validity {
        not_before: 2,
        not_after: 1,
    };
    assert!(sign(publisher(), inverted).is_err());
    let one_second = Validity {
        not_before: 1,
        not_after: 1,
    };
    sign(publisher(), one_second).unwrap();
}

#[test]
fn announcements_and_advances_are_bound_to_every_field() {
    let p = event(1);
    p.verify().unwrap();
    let changes: [&dyn Fn(&mut PublishEvent); 5] = [
        &|p| p.topic = TopicId([0; 32]),
        &|p| p.epoch = Epoch(5),
        &|p| p.commit = CommitId([0; 32]),
        &|p| p.root_block = BlockId([0; 32]),
        &|p| p.publisher = admin().public().to_bytes(),
    ];
    for change in changes {
        let mut q = p.clone();
        change(&mut q);
        assert_eq!(q.verify(), Err(Error::BadSignature));
    }

    let a = advance();
    let key = admin().public().to_bytes();
    a.verify(&key).unwrap();
    assert_eq!(EpochAdvance::decode(&a.encode(), limits()).unwrap(), a);
    assert!(a.verify(&publisher().public().to_bytes()).is_err());
    let changes: [&dyn Fn(&mut EpochAdvance); 6] = [
        &|a| a.old_topic = TopicId([0; 32]),
        &|a| a.new_topic = TopicId([0; 32]),
        &|a| a.old_epoch = Epoch(3),
        &|a| a.new_epoch = Epoch(6),
        &|a| a.transition_commit = CommitId([0; 32]),
        &|a| a.release_old = false,
    ];
    for change in changes {
        let mut b = a.clone();
        change(&mut b);
        assert_eq!(b.verify(&key), Err(Error::BadSignature));
    }
    let sign =
        |new| EpochAdvance::sign(&admin(), (TOPIC, Epoch(4)), new, a.transition_commit, true);
    assert!(sign((TopicId([5; 32]), Epoch(4))).is_err(), "same epoch");
    assert!(sign((TOPIC, Epoch(5))).is_err(), "same topic");
}

/// The signature must cover the purpose, not only the fields.
#[test]
fn a_signature_over_the_bare_fields_does_not_verify() {
    let p = event(1);
    let frame = p.encode();
    let mut bare = frame[..frame.len() - 67].to_vec();
    bare[0] = 0xa6;
    let mut forged = bare.clone();
    forged[0] = 0xa7;
    forged.extend([7]);
    let mut w = Writer::new();
    w.bytes(&publisher().sign(&bare));
    forged.extend(w.into_bytes());
    let forged = PublishEvent::decode(&forged, limits()).unwrap();
    assert_eq!((forged.commit, forged.publisher), (p.commit, p.publisher));
    assert_eq!(forged.verify(), Err(Error::BadSignature));
}

#[test]
fn contradictory_limits_are_refused() {
    let ok = WireLimits::default();
    ok.validate().unwrap();
    let extreme = WireLimits {
        max_message_bytes: u32::MAX.into(),
        max_block_bytes: 1024,
        max_ids_per_request: 1,
        max_open_topics: 1,
        max_requests_per_window: 1,
        max_bytes_per_window: 1,
        rate_window_secs: 1,
    };
    extreme.validate().unwrap();
    let mut smallest = extreme;
    smallest.max_message_bytes = smallest.max_blockless_bytes() + 1024;
    smallest.validate().unwrap();
    smallest.max_message_bytes -= 1;
    assert!(smallest.validate().is_err());
    let changes: [&dyn Fn(&mut WireLimits); 8] = [
        &|l| l.max_message_bytes = l.max_block_bytes,
        &|l| l.max_message_bytes = 1 << 32,
        &|l| l.max_block_bytes = 100,
        &|l| l.max_ids_per_request = 0,
        &|l| l.max_ids_per_request = u64::MAX,
        &|l| l.max_open_topics = 0,
        &|l| l.max_requests_per_window = 0,
        &|l| l.rate_window_secs = 0,
    ];
    for change in changes {
        let mut l = ok;
        change(&mut l);
        assert!(l.validate().is_err(), "{l:?}");
        assert!(Response::decode(&ack(l).encode(1), limits()).is_err());
    }
}

#[test]
fn the_default_limits_fit_the_largest_padding_class() {
    let mut e = envelope(1);
    e.pad_class = 4 << 20;
    e.ciphertext = vec![0; (4 << 20) + 16];
    let b = OpaqueBlock::from_envelope(&e).unwrap();
    assert!(b.bytes().len() as u64 <= WireLimits::default().max_block_bytes);
}

// ---- client session --------------------------------------------------------

fn negotiated() -> BrokerClient {
    negotiated_with(WireLimits::default())
}

fn negotiated_with(wire: WireLimits) -> BrokerClient {
    let mut c = BrokerClient::new(8 << 20);
    let (id, frame) = c.hello();
    assert_eq!(
        Request::decode(&frame, limits()).unwrap(),
        (id, Request::hello())
    );
    assert_eq!(c.session(), None);
    c.receive(&ack(wire).encode(id)).unwrap();
    assert_eq!(c.session().map(|terms| terms.limits), Some(wire));
    c
}

fn answer(c: &mut BrokerClient, req: Request, resp: Response) -> Result<Incoming, Error> {
    let (id, _) = c.request(&req).unwrap();
    let got = c.receive(&resp.encode(id));
    if let Ok(i) = &got {
        assert_eq!(
            *i,
            Incoming::Reply {
                request_id: id,
                response: resp
            }
        );
    }
    got
}

#[test]
fn the_client_negotiates_first_and_refuses_larger_frames_than_it_wants() {
    let mut c = BrokerClient::new(8 << 20);
    assert!(c.request(&Request::RepoPinStatus { topic: TOPIC }).is_err());
    assert!(c.open_with_grant(grant(), &publisher()).is_err());

    let mut c = BrokerClient::new((8 << 20) - 1);
    let (id, _) = c.hello();
    assert!(c.receive(&ack(WireLimits::default()).encode(id)).is_err());
    assert!(c.session().is_none());

    // Not an answer to Hello.
    let (id, _) = c.hello();
    assert!(c.receive(&Response::Ok.encode(id)).is_err());
    let (id, _) = c.hello();
    let refused = c
        .receive(&Response::Error(ErrorCode::Unsupported).encode(id))
        .unwrap();
    assert!(matches!(
        refused,
        Incoming::Reply {
            response: Response::Error(_),
            ..
        }
    ));
    assert!(c.session().is_none());
}

#[test]
fn the_client_reads_no_frame_beyond_the_agreed_size() {
    let mut c = BrokerClient::new(8 << 20);
    for (max, session) in [
        (MAX_HANDSHAKE_BYTES, false),
        (WireLimits::default().max_message_bytes, true),
    ] {
        if session {
            c = negotiated();
        }
        for (len, too_large) in [(max, false), (max + 1, true), (max + 2, true)] {
            let refused = c.receive(&vec![0; len as usize]).unwrap_err();
            let expected = Error::LimitExceeded("frame too large");
            assert_eq!(refused == expected, too_large, "{len}: {refused}");
        }
    }
}

#[test]
fn the_client_proves_its_key_against_the_challenge() {
    let mut c = negotiated();
    let (_, frame) = c.open_with_grant(grant(), &publisher()).unwrap();
    let (_, req) = Request::decode(&frame, limits()).unwrap();
    let Request::OpenRepo {
        topic,
        epoch,
        auth: Some(a),
    } = req
    else {
        panic!("not an authorised open")
    };
    assert_eq!((topic, epoch), (TOPIC, Epoch(4)));
    a.verify(&CHALLENGE).unwrap();
}

#[test]
fn the_client_keeps_requests_within_the_broker_limits() {
    let mut c = negotiated();
    let ids = vec![BlockId([0; 32]); 1025];
    assert!(c
        .request(&Request::BlocksGet { topic: TOPIC, ids })
        .is_err());
    let sized = |n, pad_class: usize| {
        let mut e = envelope(n);
        e.pad_class = pad_class as u64;
        e.ciphertext = vec![0; pad_class + 16];
        OpaqueBlock::from_envelope(&e).unwrap()
    };
    let big = sized(1, 4 << 20);
    let put = |n| Request::BlocksPut {
        topic: TOPIC,
        blocks: vec![big.clone(); n],
    };
    assert!(c.request(&put(1)).is_ok());
    assert!(c.request(&put(2)).is_err());

    // Exactly at three limits at once, then over one of them.
    let blocks: Vec<_> = (1..=8).map(|n| sized(n, 4 << 10)).collect();
    let largest = blocks.iter().map(|b| b.bytes().len()).max().unwrap() as u64;
    let put = Request::BlocksPut {
        topic: TOPIC,
        blocks,
    };
    let exact = WireLimits {
        max_message_bytes: put.encode(2).len() as u64,
        max_block_bytes: largest,
        max_ids_per_request: 8,
        ..WireLimits::default()
    };
    type Change = fn(&mut WireLimits);
    let changes: [(bool, Change); 4] = [
        (true, |_| ()),
        (false, |l| l.max_message_bytes -= 1),
        (false, |l| l.max_block_bytes -= 1),
        (false, |l| l.max_ids_per_request -= 1),
    ];
    for (fits, change) in changes {
        let mut wire = exact;
        change(&mut wire);
        let sent = negotiated_with(wire).request(&put);
        assert_eq!(sent.is_ok(), fits, "{wire:?}");
    }
}

#[test]
fn the_client_returns_only_blocks_it_asked_for() {
    let (a, b) = (block(1), block(2));
    let get = |ids: &[BlockId]| Request::BlocksGet {
        topic: TOPIC,
        ids: ids.to_vec(),
    };
    let blocks =
        |found: &[&OpaqueBlock], missing: &[BlockId], deferred: &[BlockId]| Response::Blocks {
            found: found.iter().map(|b| (*b).clone()).collect(),
            missing: missing.to_vec(),
            deferred: deferred.to_vec(),
        };
    let c = &mut negotiated();
    let both = [a.id(), b.id()];
    answer(c, get(&both), blocks(&[&a], &[], &[b.id()])).unwrap();
    answer(c, get(&both), blocks(&[&a], &[b.id()], &[])).unwrap();
    assert!(
        answer(c, get(&both), blocks(&[&a], &[], &[])).is_err(),
        "one unaccounted for"
    );
    assert!(
        answer(c, get(&[a.id()]), blocks(&[&b], &[a.id()], &[])).is_err(),
        "unwanted"
    );
    assert!(
        answer(c, get(&both), blocks(&[&a, &a], &[b.id()], &[])).is_err(),
        "twice"
    );
    assert!(
        answer(c, get(&both), blocks(&[], &[], &both)).is_err(),
        "no progress"
    );
    assert!(answer(c, get(&both), Response::Ok).is_err(), "wrong kind");
    // A block that was returned is one the read secret can be tried on.
    let ctx = BlockContext {
        repo: RepoId([1; 32]),
        branch: BranchId([2; 32]),
        epoch: Epoch(4),
        kind: ObjectKind::Commit,
    };
    let opened = open_block(&Secret32([4; 32]), &ctx, &a.envelope().unwrap());
    assert_eq!(opened.unwrap(), b"payload");
}

#[test]
fn the_client_checks_commit_hashes_counts_and_signatures() {
    let c = &mut negotiated();
    let want = block(1).commit_id();
    let get = || Request::CommitGet {
        topic: TOPIC,
        commits: vec![want],
    };
    let commits = |b| Response::Commits {
        found: vec![b],
        missing: vec![],
        deferred: vec![],
    };
    answer(c, get(), commits(block(1))).unwrap();
    assert!(
        answer(c, get(), commits(block(2))).is_err(),
        "another root block"
    );
    let without = |missing, deferred| Response::Commits {
        found: vec![],
        missing,
        deferred,
    };
    answer(c, get(), without(vec![want], vec![])).unwrap();
    assert!(
        answer(c, get(), without(vec![], vec![want])).is_err(),
        "no progress"
    );
    let two = Request::CommitGet {
        topic: TOPIC,
        commits: vec![want, block(2).commit_id()],
    };
    let one_now = Response::Commits {
        found: vec![block(1)],
        missing: vec![],
        deferred: vec![block(2).commit_id()],
    };
    answer(c, two, one_now).unwrap();

    let put = || Request::BlocksPut {
        topic: TOPIC,
        blocks: vec![block(1)],
    };
    answer(
        c,
        put(),
        Response::Stored {
            stored: 0,
            duplicate: 1,
        },
    )
    .unwrap();
    assert!(answer(
        c,
        put(),
        Response::Stored {
            stored: 0,
            duplicate: 0
        }
    )
    .is_err());
    let exist = || Request::BlocksExist {
        topic: TOPIC,
        ids: vec![BlockId([0; 32])],
    };
    for present in [false, true] {
        let present = vec![present];
        answer(c, exist(), Response::Exist { present }).unwrap();
    }
    assert!(answer(
        c,
        exist(),
        Response::Exist {
            present: vec![true, true]
        }
    )
    .is_err());

    let publish = || Request::PublishEvent(event(1));
    let published = |commit| Response::Published {
        commit,
        cursor: cursor(1),
    };
    answer(c, publish(), published(want)).unwrap();
    assert!(answer(c, publish(), published(CommitId([0; 32]))).is_err());

    let sync = || Request::TopicSyncReq {
        topic: TOPIC,
        after: None,
    };
    let page = |events: Vec<PublishEvent>, more| Response::SyncResp {
        events,
        block_ids: vec![],
        cursor: cursor(1),
        more,
        retired_by: None,
    };
    let mut forged = event(1);
    forged.commit = CommitId([0; 32]);
    answer(c, sync(), page(vec![event(1)], true)).unwrap();
    answer(c, sync(), page(vec![], false)).unwrap();
    assert!(answer(c, sync(), page(vec![forged], false)).is_err());
    assert!(
        answer(c, sync(), page(vec![], true)).is_err(),
        "endless paging"
    );
    // The same page again, or an earlier one, is no progress either.
    for (after, ok) in [(0, true), (1, false), (2, false)] {
        let req = Request::TopicSyncReq {
            topic: TOPIC,
            after: Some(cursor(after)),
        };
        assert_eq!(answer(c, req, page(vec![event(1)], true)).is_ok(), ok);
    }
    let other_log = Request::TopicSyncReq {
        topic: TOPIC,
        after: Some(Cursor {
            log: LogId([9; 32]),
            seq: 7,
        }),
    };
    answer(c, other_log, page(vec![event(1)], true)).unwrap();
}

/// A stream that delivers one byte per read.
struct Trickle(std::io::Cursor<Vec<u8>>);

impl std::io::Read for Trickle {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(&mut buf[..1])
    }
}
impl std::io::Write for Trickle {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_frame_is_sent_with_its_length() {
    let mut link = StreamTransport::new(std::io::Cursor::new(Vec::new()), 10);
    link.send(b"abc").unwrap();
    link.send(b"").unwrap();
    let sent = link.get_ref().get_ref();
    assert_eq!(sent, &[0, 0, 0, 3, b'a', b'b', b'c', 0, 0, 0, 0]);
}

/// A stream whose reads end as listed.
struct Reads(std::collections::VecDeque<std::io::Result<Vec<u8>>>);

impl std::io::Read for Reads {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let bytes = self.0.pop_front().unwrap()?;
        buf[..bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len())
    }
}
impl std::io::Write for Reads {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_read_that_only_took_too_long_is_no_broken_connection() {
    use std::io::ErrorKind::*;
    let reads = [
        Ok(vec![0, 0, 0, 3, b'a']),
        Err(Interrupted.into()),
        Ok(vec![b'b']),
        Err(WouldBlock.into()),
        Err(TimedOut.into()),
        Ok(vec![b'c']),
        Err(ConnectionReset.into()),
        Ok(vec![]),
    ];
    let mut link = StreamTransport::new(Reads(reads.into()), 10);
    assert_eq!(link.recv().unwrap(), None, "would block");
    assert_eq!(link.recv().unwrap(), None, "timed out");
    assert_eq!(link.recv().unwrap().unwrap(), b"abc");
    assert_eq!(link.recv().unwrap_err().kind(), ConnectionReset);
    assert_eq!(link.recv().unwrap_err().kind(), UnexpectedEof);
}

#[test]
fn a_slow_frame_does_not_hold_recv_beyond_its_limit() {
    let bytes = vec![0, 0, 0, 3, b'a', b'b', b'c'];
    let link = || StreamTransport::new(Trickle(std::io::Cursor::new(bytes.clone())), 10);
    assert_eq!(link().recv().unwrap().unwrap(), b"abc");
    let mut link = link().with_max_wait(std::time::Duration::ZERO);
    for _ in 0..6 {
        assert_eq!(link.recv().unwrap(), None, "one read each");
    }
    assert_eq!(link.recv().unwrap().unwrap(), b"abc", "nothing was lost");
}

/// Whoever connects can send a first message, so it has to be a short one.
#[test]
fn a_first_message_has_short_lists_and_names() {
    let decodes = |versions: usize, name: usize| {
        let hello = Request::Hello {
            versions: vec![PROTOCOL_V0; versions],
            suites: vec!["x".repeat(name)],
            header_modes: vec![HEADER_MODE_OPAQUE.to_owned()],
        };
        let read = Request::decode(&hello.encode(1), WireLimits::handshake_parser_limits());
        assert!(read.is_err() || read == Ok((1, hello)));
        read.is_ok()
    };
    assert!(decodes(16, 256));
    assert!(!decodes(17, 256) && !decodes(16, 257));
}

#[test]
fn several_requests_can_wait_for_their_answers() {
    let mut c = negotiated();
    let (status, _) = c.request(&Request::RepoPinStatus { topic: TOPIC }).unwrap();
    let (close, _) = c.request(&Request::TopicUnsub { topic: TOPIC }).unwrap();
    let pinned = Response::PinStatus {
        pinned: true,
        blocks: 1,
        bytes: 1,
    };
    for (request_id, response) in [(close, Response::Ok), (status, pinned)] {
        assert_eq!(
            c.receive(&response.encode(request_id)).unwrap(),
            Incoming::Reply {
                request_id,
                response
            }
        );
    }
}

#[test]
fn unrequested_and_repeated_frames() {
    let mut c = negotiated();
    let push = Response::Event {
        announcement: event(1),
        cursor: cursor(1),
    }
    .encode(0);
    let (topic, transition_commit) = (TOPIC, CommitId([6; 32]));
    let retired = Response::TopicRetired {
        topic,
        transition_commit,
    }
    .encode(0);
    for frame in [&push, &retired] {
        assert_eq!(c.receive(frame).unwrap(), Incoming::Stale, "topic not open");
    }
    let open = Request::OpenRepo {
        topic: TOPIC,
        epoch: Epoch(4),
        auth: None,
    };
    let (id, _) = c.request(&open).unwrap();
    c.receive(&Response::Ok.encode(id)).unwrap();
    assert_eq!(
        c.receive(&Response::Ok.encode(id)).unwrap(),
        Incoming::Stale,
        "repeated"
    );
    assert!(matches!(c.receive(&push).unwrap(), Incoming::Event { .. }));
    assert_eq!(
        c.receive(&retired).unwrap(),
        Incoming::TopicRetired {
            topic,
            transition_commit
        }
    );
    c.request(&Request::TopicUnsub { topic: TOPIC }).unwrap();
    assert_eq!(c.receive(&push).unwrap(), Incoming::Stale, "topic closed");
    c.request(&open).unwrap();
    let mut forged = event(1);
    forged.commit = CommitId([0; 32]);
    let push = Response::Event {
        announcement: forged,
        cursor: cursor(1),
    };
    assert!(c.receive(&push.encode(0)).is_err());
    assert!(
        c.receive(&Response::Ok.encode(0)).is_err(),
        "an answer without a request"
    );
    let fault = Response::Error(ErrorCode::RateLimited).encode(0);
    assert_eq!(
        c.receive(&fault).unwrap(),
        Incoming::Fault(ErrorCode::RateLimited)
    );

    let (id, _) = c.request(&Request::RepoPinStatus { topic: TOPIC }).unwrap();
    assert!(c.abandon(id) && !c.abandon(id));
    let late = Response::PinStatus {
        pinned: false,
        blocks: 0,
        bytes: 0,
    }
    .encode(id);
    assert_eq!(c.receive(&late).unwrap(), Incoming::Stale);
}

// ---- framing ---------------------------------------------------------------

#[test]
fn frames_split_anywhere_are_put_together() {
    let frames: [&[u8]; 3] = [b"one", b"", b"three"];
    let mut stream = Vec::new();
    for f in frames {
        stream.extend(FrameBuffer::prefix(f).unwrap());
        stream.extend(f);
    }
    for step in 1..stream.len() {
        let mut buf = FrameBuffer::default();
        let mut got = Vec::new();
        for part in stream.chunks(step) {
            buf.extend(part);
            assert!(!buf.is_empty());
            while let Some(f) = buf.next_frame(5).unwrap() {
                got.push(f);
            }
        }
        assert_eq!(got, frames);
        assert!(buf.is_empty());
    }
    let mut buf = FrameBuffer::default();
    buf.extend(&[0, 0, 0, 6]);
    assert!(
        buf.next_frame(5).is_err(),
        "refused before the body arrives"
    );
}

fn bundle(blocks: impl IntoIterator<Item = u8>, announcement: Option<PublishEvent>) -> Bundle {
    Bundle {
        blocks: blocks.into_iter().map(block).collect(),
        announcement,
    }
}

#[test]
fn an_upload_has_one_encoding() {
    for upload in [
        bundle([], None),
        bundle([1, 2], None),
        bundle([], Some(event(1))),
        bundle([1, 2], Some(event(1))),
    ] {
        let bytes = upload.encode().unwrap();
        assert_eq!(Bundle::decode(&bytes).unwrap(), upload);
        for end in 0..bytes.len() {
            assert!(Bundle::decode(&bytes[..end]).is_err(), "{end}");
        }
        assert!(Bundle::decode(&[&bytes[..], &[0]].concat()).is_err());
    }
    let one = |n| enc_bytes(block(n).bytes());
    let written = |version, more: Vec<(u64, Vec<u8>)>| {
        let fields = vec![(1, enc_uint(version)), (2, enc_array(&[one(1), one(2)]))];
        enc_map(fields.into_iter().chain(more).collect())
    };
    assert_eq!(written(0, vec![]), bundle([1, 2], None).encode().unwrap());
    for wrong in [written(1, vec![]), written(0, vec![(4, enc_uint(0))])] {
        assert!(Bundle::decode(&wrong).is_err());
    }
}

#[test]
fn an_upload_announces_nothing_that_is_not_signed() {
    let good = event(1);
    for change in [
        |e: &mut PublishEvent| e.commit = CommitId([9; 32]),
        |e: &mut PublishEvent| e.root_block = BlockId([9; 32]),
        |e: &mut PublishEvent| e.topic = TopicId([9; 32]),
        |e: &mut PublishEvent| e.epoch = Epoch(5),
        |e: &mut PublishEvent| e.publisher = admin().public().to_bytes(),
    ] {
        let mut forged = good.clone();
        change(&mut forged);
        let bytes = bundle([1], Some(forged)).encode().unwrap();
        assert_eq!(Bundle::decode(&bytes), Err(Error::BadSignature));
    }
}

#[test]
fn an_upload_has_a_largest_size() {
    // A block of the largest padding class fits, with an announcement and small ones.
    let mut envelope = envelope(1);
    envelope.pad_class = 4 << 20;
    envelope.ciphertext = vec![0; (4 << 20) + 16];
    let mut upload = bundle([], Some(event(1)));
    let largest = OpaqueBlock::from_envelope(&envelope).unwrap();
    upload.blocks.push(largest);
    while let Ok(bytes) = upload.encode() {
        assert_eq!(Bundle::decode(&bytes).unwrap(), upload);
        upload.blocks.push(block(1));
    }
    assert!(upload.blocks.len() > 3);
    // To the octet: a larger number of chunks takes up to eight more.
    upload.blocks.pop();
    let counted = |chunk_count| {
        let small = BlockEnvelope {
            chunk_count,
            ..self::envelope(1)
        };
        OpaqueBlock::from_envelope(&small).unwrap()
    };
    upload.blocks[1] = counted(1 << 32);
    let bytes = upload.encode().unwrap();
    assert_eq!(bytes.len(), Bundle::MAX_BYTES);
    assert_eq!(Bundle::decode(&bytes).unwrap(), upload);
    upload.blocks[2] = counted(24);
    assert!(matches!(upload.encode(), Err(Error::LimitExceeded(_))));

    let many = |count: usize| bundle(std::iter::repeat_n(1, count), None);
    let full = many(Bundle::MAX_BLOCKS);
    assert_eq!(Bundle::decode(&full.encode().unwrap()).unwrap(), full);
    let too_many = many(Bundle::MAX_BLOCKS + 1);
    assert!(matches!(too_many.encode(), Err(Error::LimitExceeded(_))));
    let blocks = vec![enc_bytes(block(1).bytes()); Bundle::MAX_BLOCKS + 1];
    let bytes = enc_map(vec![(1, enc_uint(0)), (2, enc_array(&blocks))]);
    assert!(Bundle::decode(&bytes).is_err());

    let too_large = Err(Error::LimitExceeded("bundle too large"));
    let mut long = vec![0; Bundle::MAX_BYTES + 1];
    assert_eq!(Bundle::decode(&long), too_large);
    long.pop();
    assert_ne!(Bundle::decode(&long), too_large, "just not a bundle");
}

#[test]
fn a_note_on_a_retired_topic_has_one_encoding() {
    let note = Retirement {
        topic: TOPIC,
        transition_commit: CommitId([6; 32]),
    };
    let fields = |version, topic: &[u8]| {
        let commit = enc_bytes(&[6; 32]);
        vec![(1, enc_uint(version)), (2, enc_bytes(topic)), (3, commit)]
    };
    let bytes = note.encode();
    assert_eq!(bytes, enc_map(fields(0, &[3; 32])));
    assert_eq!(Retirement::decode(&bytes).unwrap(), note);
    for end in 0..bytes.len() {
        assert!(Retirement::decode(&bytes[..end]).is_err());
    }
    assert!(Retirement::decode(&[&bytes[..], &[0]].concat()).is_err());
    assert!(Retirement::decode(&enc_map(fields(1, &[3; 32]))).is_err());
    assert!(Retirement::decode(&enc_map(fields(0, &[3; 31]))).is_err());
    let more = [fields(0, &[3; 32]), vec![(4, enc_uint(0))]].concat();
    assert!(Retirement::decode(&enc_map(more)).is_err());
}
