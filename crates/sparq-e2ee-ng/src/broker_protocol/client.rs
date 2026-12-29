//! The client side of one connection, without IO.

use std::collections::{BTreeMap, BTreeSet};

use super::auth::{AdmissionGrant, OpenAuth, PublishEvent};
use super::message::{
    Cursor, ErrorCode, HelloAck, Request, Response, WireLimits, MAX_HANDSHAKE_BYTES,
};
use crate::error::{Error, Result};
use crate::ids::{BlockId, CommitId, TopicId};
use crate::sign::SecretSigningKey;

/// What a frame from the broker meant.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Incoming {
    /// The answer to a request, checked against it. [`Response::Error`] is one.
    Reply {
        /// Id that [`BrokerClient::request`] returned.
        request_id: u64,
        /// The answer.
        response: Response,
    },
    /// A commit was announced on an open topic. Its signature verified; whether
    /// the publisher was entitled to publish is for the caller to check.
    Event {
        /// The announcement.
        announcement: PublishEvent,
        /// Its position. Where frames can be lost or reordered, resume from the
        /// cursor of a [`Response::SyncResp`] instead: an event may overtake one
        /// that never arrives.
        cursor: Cursor,
    },
    /// The broker says that an open topic was retired. Nothing signed backs this:
    /// stop publishing, but change epoch only on a verified transition.
    TopicRetired {
        /// The topic.
        topic: TopicId,
        /// The commit with the transition.
        transition_commit: CommitId,
    },
    /// The broker refused a frame without saying which.
    Fault(ErrorCode),
    /// An answer to no outstanding request: a repeat, or one given up on.
    Stale,
}

/// What an outstanding request allows as its answer.
#[derive(Debug)]
enum Expect {
    Hello,
    Ok,
    PinStatus,
    Sync(TopicId, Option<Cursor>),
    Exist(usize),
    Blocks(BTreeSet<BlockId>),
    Stored(u64),
    Commits(BTreeSet<CommitId>),
    Published(CommitId),
}

/// The client end of one connection: it numbers requests, keeps them within the
/// broker's limits, and checks each answer against its request. It does no IO and
/// keeps no copy of a request; the caller moves frames through a
/// [`super::BrokerTransport`].
///
/// The broker is not trusted. Blocks are only returned if they were asked for,
/// commit roots only if their hash is the commit id, and announcements only if
/// their signature verifies. Opening blocks and checking grants, parents and
/// completeness stay with the caller. So does bounding a sync: a broker can invent
/// block ids and pages without end.
///
/// To recover from a lost frame, call [`Self::abandon`] and send the request
/// again: requests are idempotent. After a lost connection start a new client.
#[derive(Debug)]
pub struct BrokerClient {
    max_message_bytes: u64,
    next_id: u64,
    session: Option<HelloAck>,
    pending: BTreeMap<u64, Expect>,
    topics: BTreeSet<TopicId>,
}

fn unexpected<T>() -> Result<T> {
    Err(Error::Schema("answer does not fit its request"))
}

/// Each id of `parts` was wanted and none repeats; `all` are accounted for.
fn partition<T: Ord + Copy>(wanted: &BTreeSet<T>, parts: impl Iterator<Item = T>) -> Result<()> {
    let mut left = wanted.clone();
    for id in parts {
        if !left.remove(&id) {
            return Err(Error::Integrity("broker returned an id not asked for"));
        }
    }
    if left.is_empty() {
        Ok(())
    } else {
        Err(Error::Integrity("broker did not account for an id"))
    }
}

impl BrokerClient {
    /// A client that refuses a broker whose frames may exceed
    /// `max_message_bytes`.
    pub fn new(max_message_bytes: u64) -> Self {
        BrokerClient {
            max_message_bytes,
            next_id: 1,
            session: None,
            pending: BTreeMap::new(),
            topics: BTreeSet::new(),
        }
    }

    /// The broker's terms, once negotiated.
    pub fn session(&self) -> Option<&HelloAck> {
        self.session.as_ref()
    }

    /// The first frame of a connection.
    pub fn hello(&mut self) -> (u64, Vec<u8>) {
        self.issue(&Request::hello(), Expect::Hello)
    }

    /// Open a topic under a grant, signing this connection's challenge with the
    /// key the grant names. To open for reading, send [`Request::OpenRepo`]
    /// without `auth`.
    pub fn open_with_grant(
        &mut self,
        grant: AdmissionGrant,
        key: &SecretSigningKey,
    ) -> Result<(u64, Vec<u8>)> {
        let session = self.session.ok_or(Error::Schema("not negotiated"))?;
        self.request(&Request::OpenRepo {
            topic: grant.topic,
            epoch: grant.epoch,
            auth: Some(OpenAuth::sign(grant, key, &session.challenge)?),
        })
    }

    /// Encode a request, returning its id and frame. Fails if it would exceed the
    /// broker's limits; split it instead.
    pub fn request(&mut self, req: &Request) -> Result<(u64, Vec<u8>)> {
        let limits = self.session.ok_or(Error::Schema("not negotiated"))?.limits;
        let mut items = 0;
        let expect = match req {
            Request::Hello { .. } => return Err(Error::Schema("already negotiated")),
            Request::OpenRepo { .. }
            | Request::PinRepo { .. }
            | Request::TopicSub { .. }
            | Request::TopicUnsub { .. }
            | Request::EpochAdvance(_) => Expect::Ok,
            Request::RepoPinStatus { .. } => Expect::PinStatus,
            Request::TopicSyncReq { topic, after } => Expect::Sync(*topic, *after),
            Request::BlocksExist { ids, .. } => {
                items = ids.len();
                Expect::Exist(items)
            }
            Request::BlocksGet { ids, .. } => {
                items = ids.len();
                Expect::Blocks(ids.iter().copied().collect())
            }
            Request::BlocksPut { blocks, .. } => {
                items = blocks.len();
                if blocks
                    .iter()
                    .any(|b| b.bytes().len() as u64 > limits.max_block_bytes)
                {
                    return Err(Error::LimitExceeded("block too large for this broker"));
                }
                Expect::Stored(items as u64)
            }
            Request::CommitGet { commits, .. } => {
                items = commits.len();
                Expect::Commits(commits.iter().copied().collect())
            }
            Request::PublishEvent(p) => Expect::Published(p.commit),
        };
        if items as u64 > limits.max_ids_per_request {
            return Err(Error::LimitExceeded("too many items for one request"));
        }
        let (id, frame) = self.issue(req, expect);
        if frame.len() as u64 > limits.max_message_bytes {
            self.pending.remove(&id);
            return Err(Error::LimitExceeded("request too large for this broker"));
        }
        match req {
            Request::OpenRepo { topic, .. } => {
                self.topics.insert(*topic);
            }
            Request::TopicUnsub { topic } => {
                self.topics.remove(topic);
            }
            _ => {}
        }
        Ok((id, frame))
    }

    fn issue(&mut self, req: &Request, expect: Expect) -> (u64, Vec<u8>) {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, expect);
        (id, req.encode(id))
    }

    /// Stop waiting for an answer. Returns whether it was outstanding.
    pub fn abandon(&mut self, request_id: u64) -> bool {
        self.pending.remove(&request_id).is_some()
    }

    /// Interpret one frame from the broker. An error means the broker broke the
    /// protocol; drop the connection.
    pub fn receive(&mut self, frame: &[u8]) -> Result<Incoming> {
        let (max, limits) = match &self.session {
            Some(s) => (s.limits.max_message_bytes, s.limits.parser_limits()),
            None => (MAX_HANDSHAKE_BYTES, WireLimits::handshake_parser_limits()),
        };
        if frame.len() as u64 > max {
            return Err(Error::LimitExceeded("frame too large"));
        }
        let (id, response) = Response::decode(frame, limits)?;
        if id == 0 {
            return self.unrequested(response);
        }
        let Some(expect) = self.pending.remove(&id) else {
            return Ok(Incoming::Stale);
        };
        if !matches!(response, Response::Error(_)) {
            self.check(&expect, &response)?;
        }
        if let Response::HelloAck(ack) = &response {
            self.session = Some(*ack);
        }
        Ok(Incoming::Reply {
            request_id: id,
            response,
        })
    }

    fn unrequested(&self, response: Response) -> Result<Incoming> {
        match response {
            Response::Event {
                announcement,
                cursor,
            } => {
                if !self.topics.contains(&announcement.topic) {
                    // Sent before the broker saw the topic being closed.
                    return Ok(Incoming::Stale);
                }
                announcement.verify()?;
                Ok(Incoming::Event {
                    announcement,
                    cursor,
                })
            }
            Response::TopicRetired {
                topic,
                transition_commit,
            } => {
                if !self.topics.contains(&topic) {
                    return Ok(Incoming::Stale);
                }
                Ok(Incoming::TopicRetired {
                    topic,
                    transition_commit,
                })
            }
            Response::Error(code) => Ok(Incoming::Fault(code)),
            _ => unexpected(),
        }
    }

    fn check(&self, expect: &Expect, response: &Response) -> Result<()> {
        match (expect, response) {
            (Expect::Hello, Response::HelloAck(a)) => {
                if a.limits.max_message_bytes > self.max_message_bytes {
                    return Err(Error::LimitExceeded("broker frames exceed our ceiling"));
                }
                Ok(())
            }
            (Expect::Ok, Response::Ok) | (Expect::PinStatus, Response::PinStatus { .. }) => Ok(()),
            (
                Expect::Sync(topic, after),
                Response::SyncResp {
                    events,
                    block_ids,
                    cursor,
                    more,
                    ..
                },
            ) => {
                let stuck = |a: &Cursor| a.log == cursor.log && cursor.seq <= a.seq;
                if *more && after.as_ref().is_some_and(stuck) {
                    return Err(Error::Schema("page promises more but does not advance"));
                }
                if *more && events.is_empty() && block_ids.is_empty() {
                    return Err(Error::Schema("empty page promises more"));
                }
                events.iter().try_for_each(|p| {
                    if p.topic != *topic {
                        return Err(Error::Integrity("announcement for another topic"));
                    }
                    p.verify()
                })
            }
            (Expect::Exist(n), Response::Exist { present }) if present.len() == *n => Ok(()),
            (
                Expect::Blocks(ids),
                Response::Blocks {
                    found,
                    missing,
                    deferred,
                },
            ) => {
                if found.is_empty() && !deferred.is_empty() {
                    return Err(Error::Schema("answer makes no progress"));
                }
                let found = found.iter().map(|b| b.id());
                partition(ids, found.chain(missing.iter().chain(deferred).copied()))
            }
            (Expect::Stored(n), Response::Stored { stored, duplicate })
                if stored.checked_add(*duplicate) == Some(*n) =>
            {
                Ok(())
            }
            (
                Expect::Commits(ids),
                Response::Commits {
                    found,
                    missing,
                    deferred,
                },
            ) => {
                if found.is_empty() && !deferred.is_empty() {
                    return Err(Error::Schema("answer makes no progress"));
                }
                let found = found.iter().map(|b| b.commit_id());
                partition(ids, found.chain(missing.iter().chain(deferred).copied()))
            }
            (Expect::Published(want), Response::Published { commit, .. }) if commit == want => {
                Ok(())
            }
            _ => unexpected(),
        }
    }
}
