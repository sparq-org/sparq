// The relay of encrypted sync under any sequence of requests, by members and by strangers.
// #2625.
//
// It answers each request, whatever is in it. After a restart it still has what it had: a
// second relay that reads the journal of the first one gives a reader the same answers.
#![no_main]

use libfuzzer_sys::fuzz_target;
use sparq_e2ee_ng::broker_protocol::{
    AdmissionGrant, Cursor, EpochAdvance, OpaqueBlock, OpenAuth, PublishEvent, Request, Response,
    WireLimits,
};
use sparq_e2ee_ng::capability::Validity;
use sparq_e2ee_ng::envelope::{seal_block, BlockContext, ObjectKind};
use sparq_e2ee_ng::ids::{
    BlockId, BranchId, Challenge, CommitId, Epoch, LogId, ObjectId, RepoId, Secret32, TopicId,
};
use sparq_e2ee_ng::sign::SecretSigningKey;
use sparq_e2ee_ng_broker::{Broker, BrokerConfig, ConnectionId};
use std::sync::LazyLock;

const TOPICS: u8 = 3;
const BLOCKS: u8 = 6;

/// Little enough that a few requests reach each limit.
fn config() -> BrokerConfig {
    BrokerConfig {
        limits: WireLimits {
            max_message_bytes: 16 << 10,
            max_block_bytes: 2 << 10,
            max_ids_per_request: 4,
            max_open_topics: 2,
            max_requests_per_window: 40,
            max_bytes_per_window: 64 << 10,
            rate_window_secs: 60,
        },
        max_connections: 3,
        max_topics: 3,
        max_topic_bytes: 5 << 10,
        max_total_bytes: 8 << 10,
        unpinned_ttl_secs: 100,
        admins: None,
    }
}

/// The names, keys and blocks of the members, the same in every run.
struct Members {
    admins: [SecretSigningKey; 2],
    publishers: [SecretSigningKey; 2],
    blocks: Vec<OpaqueBlock>,
}

static MEMBERS: LazyLock<Members> = LazyLock::new(|| {
    let key = |n| SecretSigningKey::from_seed([n; 32]);
    let context = BlockContext {
        repo: RepoId([1; 32]),
        branch: BranchId([2; 32]),
        epoch: Epoch(0),
        kind: ObjectKind::Operation,
    };
    let blocks = (0..BLOCKS).map(|n| {
        // The last two claim the same identifier.
        let id = BlockId([n.min(BLOCKS - 2); 32]);
        let (object, secret) = (ObjectId([n; 32]), Secret32([3; 32]));
        let sealed = seal_block(&secret, &context, &object, &id, 0, 1, [n; 24], &[n]);
        OpaqueBlock::from_envelope(&sealed.unwrap()).unwrap()
    });
    Members {
        admins: [key(1), key(2)],
        publishers: [key(3), key(4)],
        blocks: blocks.collect(),
    }
});

fn topic(n: u8) -> TopicId {
    TopicId([n % TOPICS; 32])
}

/// The epoch of a topic. Only an advance to the next one is good.
fn epoch(n: u8) -> Epoch {
    Epoch((n % TOPICS).into())
}

/// The bytes that are left to choose from. At the end, all choices are 0.
struct Choices<'a>(&'a [u8]);

impl<'a> Choices<'a> {
    fn next(&mut self) -> u8 {
        let Some((first, rest)) = self.0.split_first() else {
            return 0;
        };
        self.0 = rest;
        *first
    }

    fn bytes(&mut self, most: usize) -> &'a [u8] {
        let (taken, rest) = self.0.split_at(most.min(self.0.len()));
        self.0 = rest;
        taken
    }
}

fn answer(frame: &[u8]) -> Response {
    let limits = config().limits;
    assert!(frame.len() as u64 <= limits.max_message_bytes, "too large");
    let (_, response) = Response::decode(frame, limits.parser_limits()).expect("an answer");
    response
}

struct Session {
    id: ConnectionId,
    challenge: Challenge,
}

fn connect(broker: &mut Broker, now: u64) -> Option<Session> {
    let id = broker.connect(now)?;
    match answer(&broker.receive(id, now, &Request::hello().encode(1)).reply) {
        Response::HelloAck(ack) => Some(Session {
            id,
            challenge: ack.challenge,
        }),
        other => panic!("{other:?}"),
    }
}

/// Everything that somebody can read who knows the names of the topics. Cursors are left out:
/// a broker that starts again begins to count anew.
fn contents(broker: &mut Broker, now: u64) -> Vec<Response> {
    let mut contents = Vec::new();
    for n in 0..TOPICS {
        let topic = topic(n);
        let session = connect(broker, now).expect("room for a reader");
        let mut ask = |request: Request| {
            let turn = broker.receive(session.id, now, &request.encode(2));
            let answered = answer(&turn.reply);
            contents.push(match answered.clone() {
                Response::SyncResp {
                    events,
                    block_ids,
                    more,
                    retired_by,
                    ..
                } => Response::SyncResp {
                    events,
                    block_ids,
                    cursor: Cursor {
                        log: LogId([0; 32]),
                        seq: 0,
                    },
                    more,
                    retired_by,
                },
                other => other,
            });
            answered
        };
        ask(Request::OpenRepo {
            topic,
            epoch: epoch(n),
            auth: None,
        });
        ask(Request::RepoPinStatus { topic });
        let mut after = None;
        while let Response::SyncResp { cursor, more, .. } =
            ask(Request::TopicSyncReq { topic, after })
        {
            if !more {
                break;
            }
            after = Some(cursor);
        }
        for ids in MEMBERS.blocks.chunks(4) {
            let ids = ids.iter().map(OpaqueBlock::id).collect();
            ask(Request::BlocksGet { topic, ids });
        }
        broker.disconnect(session.id);
    }
    contents
}

fuzz_target!(|data: &[u8]| {
    let members = &*MEMBERS;
    let mut choices = Choices(data);
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal");
    let mut broker = Broker::open(config(), &journal).unwrap();
    let mut now = 1_000;
    let mut sessions: Vec<Session> = connect(&mut broker, now).into_iter().collect();
    let mut cursor: Option<Cursor> = None;

    while !choices.0.is_empty() {
        let (action, n) = (choices.next(), choices.next());
        let topic = topic(n);
        let block = &members.blocks[usize::from(n / TOPICS % BLOCKS)];
        let which = usize::from(n >> 7);
        let request = match action % 16 {
            0 => {
                if let Some(session) = connect(&mut broker, now) {
                    sessions.push(session);
                }
                continue;
            }
            1 => {
                if !sessions.is_empty() {
                    let session = sessions.remove(usize::from(n) % sessions.len());
                    broker.disconnect(session.id);
                }
                continue;
            }
            2 => {
                now += u64::from(n);
                broker.collect_garbage(now).unwrap();
                continue;
            }
            // Another connection has its turn.
            3 => {
                if !sessions.is_empty() {
                    let by = usize::from(n) % sessions.len();
                    sessions.rotate_left(by);
                }
                continue;
            }
            4 => Request::OpenRepo {
                topic,
                epoch: epoch(n),
                auth: None,
            },
            5..=7 => {
                let Some(session) = sessions.first() else {
                    continue;
                };
                let admin = &members.admins[which];
                let publisher = &members.publishers[usize::from(n >> 6 & 1)];
                let not_after = if n >> 5 & 1 == 0 { u64::MAX } else { 1_100 };
                let validity = Validity {
                    not_before: 0,
                    not_after,
                };
                let public = (action % 16 != 7).then(|| publisher.public());
                let grant = AdmissionGrant::sign(admin, topic, epoch(n), public.as_ref(), validity);
                let key = if public.is_some() { publisher } else { admin };
                let auth = OpenAuth::sign(grant.unwrap(), key, &session.challenge).unwrap();
                Request::OpenRepo {
                    topic,
                    epoch: epoch(n),
                    auth: Some(auth),
                }
            }
            8 => Request::BlocksPut {
                topic,
                blocks: vec![block.clone()],
            },
            9 => {
                let (commit, id) = (block.commit_id(), block.id());
                let publisher = &members.publishers[which];
                let event = PublishEvent::sign(publisher, topic, epoch(n), commit, id);
                Request::PublishEvent(event)
            }
            10 => Request::PinRepo {
                topic,
                pinned: n >> 7 == 0,
            },
            11 => {
                let new = (self::topic(n.wrapping_add(1)), epoch(n.wrapping_add(1)));
                let commit = CommitId([n >> 6; 32]);
                let release = n >> 5 & 1 == 1;
                let old = (topic, epoch(n));
                let advance = EpochAdvance::sign(&members.admins[which], old, new, commit, release);
                let Ok(advance) = advance else {
                    continue;
                };
                Request::EpochAdvance(advance)
            }
            12 => Request::TopicSub {
                topic,
                after: cursor.filter(|_| which == 1),
            },
            13 => Request::TopicSyncReq {
                topic,
                after: cursor.filter(|_| which == 1),
            },
            14 => Request::BlocksGet {
                topic,
                ids: vec![block.id(), BlockId([n; 32])],
            },
            _ => {
                // Anything else, or one of the requests above with other bytes in it.
                if let Some(session) = sessions.first() {
                    let bytes = choices.bytes(n.into());
                    answer(&broker.receive(session.id, now, bytes).reply);
                }
                continue;
            }
        };
        let Some(session) = sessions.first() else {
            continue;
        };
        let turn = broker.receive(session.id, now, &request.encode(9));
        if let Response::SyncResp { cursor: end, .. } = answer(&turn.reply) {
            cursor = Some(end);
        }
        if turn.close {
            broker.disconnect(sessions.remove(0).id);
        }
        for session in &sessions {
            while let Some(frame) = broker.poll(session.id, now) {
                let news = answer(&frame);
                assert!(matches!(
                    news,
                    Response::Event { .. } | Response::TopicRetired { .. }
                ));
            }
        }
    }

    for session in sessions {
        broker.disconnect(session.id);
    }
    let before = contents(&mut broker, now);
    drop(broker);
    // The first one that opens the journal also writes it anew.
    for _ in 0..2 {
        let mut again = Broker::open(config(), &journal).unwrap();
        assert_eq!(again.dropped_on_open(), 0);
        assert_eq!(contents(&mut again, now), before);
    }
});
