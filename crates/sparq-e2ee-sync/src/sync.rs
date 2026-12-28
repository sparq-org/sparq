//! The exchange with a broker.

use crate::client::{remember, Changes, Held, TopicKey};
use crate::connection::{is_local, unexpected, Connection};
use crate::{Client, Error, Gaps, Store};
use sparq_e2ee_ng::broker_protocol::{
    BrokerTransport, EpochAdvance, ErrorCode, OpaqueBlock, PublishEvent, Request, Response,
};
use sparq_e2ee_ng::epoch::HistoryPolicy;
use sparq_e2ee_ng::ids::{BlockId, CommitId, Epoch};
use sparq_e2ee_ng::repo::{Missing, Rejection, SealedCommit};
use std::collections::{BTreeMap, BTreeSet};

/// What one [`Client::sync`] did.
#[derive(Debug)]
pub struct SyncReport {
    /// Commits that count now and did not before.
    pub accepted: BTreeSet<CommitId>,
    /// Commits that do not count, or no longer: a transition closed their epoch
    /// without them. Own ones are in [`Client::lost_writes`].
    pub superseded: BTreeSet<CommitId>,
    /// Invalid commits. Their authors, or the broker, are at fault.
    pub rejected: Vec<(CommitId, Rejection)>,
    /// Commits that this client uploaded and announced, also those of others that the
    /// broker had lost.
    pub published: BTreeSet<CommitId>,
    /// Epochs whose topic the broker refused to serve, or to take uploads for.
    pub refused: BTreeMap<Epoch, ErrorCode>,
    /// Whether everything was exchanged that the broker offered or lacked. If not,
    /// call [`Client::sync`] again, after a while if the broker is
    /// [rate-limiting](ErrorCode::RateLimited).
    pub complete: bool,
    /// What is known to be missing now, whatever the broker claims to have.
    pub gaps: Gaps,
}

/// The state of one call.
#[derive(Default)]
struct Run {
    now: u64,
    changes: Changes,
    published: BTreeSet<CommitId>,
    refused: BTreeMap<TopicKey, ErrorCode>,
    /// What was asked for since the last commit was completed.
    asked: BTreeSet<(TopicKey, Missing)>,
}

impl<S: Store> Client<S> {
    /// Fetch what the broker has, and publish what it lacks. `now` is the current
    /// unix time in seconds, for the validity of capabilities.
    ///
    /// The broker is not trusted: whatever it sends or leaves out, the dataset only
    /// ever consists of commits that members signed. After an error everything that
    /// was received is kept; go on with a new [`Connection`] unless it is
    /// [`Error::Refused`].
    pub fn sync<T: BrokerTransport>(
        &mut self,
        connection: &mut Connection<T>,
        now: u64,
    ) -> Result<SyncReport, Error> {
        self.check_usable()?;
        connection.begin();
        let mut run = Run {
            now,
            ..Run::default()
        };
        let outcome = self.exchange(connection, &mut run);
        self.refresh()?;
        let finished = outcome.is_ok();
        let mut refused: BTreeMap<Epoch, ErrorCode> = run
            .refused
            .into_iter()
            .map(|((epoch, _), code)| (epoch, code))
            .collect();
        match outcome {
            Ok(()) | Err(Error::Paused) => {}
            Err(Error::Refused(code)) => {
                refused.insert(self.current_topic().map_or(Epoch::ZERO, |t| t.0), code);
                connection
                    .remotes
                    .values_mut()
                    .for_each(|remote| remote.opened = false);
            }
            Err(e) => return Err(e),
        }
        let Changes {
            accepted,
            superseded,
            rejected,
        } = run.changes;
        Ok(SyncReport {
            accepted,
            superseded,
            rejected,
            published: run.published,
            complete: finished && refused.is_empty(),
            refused,
            gaps: self.gaps(),
        })
    }

    fn exchange<T: BrokerTransport>(
        &mut self,
        conn: &mut Connection<T>,
        run: &mut Run,
    ) -> Result<(), Error> {
        loop {
            let before = run.changes.len();
            for (id, key) in &self.evicted {
                if let Some(topic) = self.topics.get_mut(key) {
                    topic.want(*id);
                }
            }
            let keys: Vec<TopicKey> = self.topics.keys().copied().collect();
            for key in &keys {
                if self.concerns(key) {
                    self.pull(conn, *key, run)?;
                }
            }
            loop {
                let mut progress = false;
                for key in &keys {
                    progress |= self.repair(conn, *key, run)?;
                }
                if !progress {
                    break;
                }
            }
            if self.enter()? || self.replace_start()? {
                // What came before could not be placed.
                conn.remotes
                    .values_mut()
                    .for_each(|remote| remote.cursor = None);
                for topic in self.topics.values_mut() {
                    topic.seen.clear();
                    topic.settled.clear();
                }
                continue;
            }
            // There is new room in the quarantine only if something was settled.
            if self.evicted.is_empty() || run.changes.len() == before {
                break;
            }
        }
        self.drop_hearsay();
        self.push(conn, run)?;
        self.advance(conn, run)?;
        self.subscribe(conn)
    }

    /// Whether a topic can hold anything of interest. One of an earlier epoch can if
    /// something is missing there, or if the transition to it is not here: it may
    /// win against the one that this client followed.
    fn concerns(&self, key: &TopicKey) -> bool {
        let Some((current, _)) = self.current_topic() else {
            return true;
        };
        // A client that started from a snapshot knows of no epoch before it.
        let started = self.transitions.values().map(|t| t.new_epoch).min();
        let first = if self.branch.first.is_some() {
            Some(Epoch(1))
        } else {
            started
        };
        let known = || self.transitions.values().any(|t| t.new_topic == key.1);
        key.0 >= current
            || (first.is_some_and(|first| key.0 >= first) && !known())
            || self.topics.get(key).is_some_and(|t| !t.wanted.is_empty())
    }

    /// Open a topic, for uploads if possible. Returns whether it is open.
    fn open_topic<T: BrokerTransport>(
        &self,
        conn: &mut Connection<T>,
        key: TopicKey,
        run: &mut Run,
    ) -> Result<bool, Error> {
        let Some(topic) = self.topics.get(&key) else {
            return Ok(false);
        };
        if conn.remotes.get(&key.1).is_some_and(|remote| remote.opened) {
            return Ok(true);
        }
        if run.refused.contains_key(&key) {
            return Ok(false);
        }
        let validity = topic.grant.validity;
        if !(validity.not_before..=validity.not_after).contains(&run.now) {
            run.refused.insert(key, ErrorCode::NotAdmitted);
            return Ok(false);
        }
        let admitted = topic
            .writer
            .as_ref()
            .and_then(|w| Some((&w.key, w.admission.as_ref()?)));
        let mut may_retry = true;
        loop {
            let mut refusal = Some(ErrorCode::NotAdmitted);
            if let Some((author, admission)) = admitted {
                refusal = refused(conn.ask(|c| c.open_with_grant(admission.clone(), author)))?;
            }
            let read = Request::OpenRepo {
                topic: key.1,
                epoch: key.0,
                auth: None,
            };
            let failure = match refusal {
                None => None,
                Some(_) => refused(conn.request(&read))?,
            };
            match failure {
                None => {
                    let remote = conn.remotes.entry(key.1).or_default();
                    (remote.opened, remote.no_uploads) = (true, refusal);
                    return Ok(true);
                }
                Some(ErrorCode::LimitExceeded) if may_retry => conn.close_topics()?,
                Some(code) => {
                    run.refused.insert(key, code);
                    return Ok(false);
                }
            }
            may_retry = false;
        }
    }

    /// Go through what the broker lists on a topic since the last time.
    fn pull<T: BrokerTransport>(
        &mut self,
        conn: &mut Connection<T>,
        key: TopicKey,
        run: &mut Run,
    ) -> Result<(), Error> {
        if !self.open_topic(conn, key, run)? {
            return Ok(());
        }
        loop {
            let after = conn.remotes.get(&key.1).and_then(|remote| remote.cursor);
            let request = Request::TopicSyncReq {
                topic: key.1,
                after,
            };
            let Response::SyncResp {
                events,
                block_ids,
                cursor,
                more,
                retired_by,
            } = conn.request(&request)?
            else {
                return Err(unexpected());
            };
            let (Some(remote), Some(topic)) =
                (conn.remotes.get_mut(&key.1), self.topics.get_mut(&key))
            else {
                return Ok(());
            };
            remote.follow_log(cursor.log);
            remote.retired = retired_by.is_some();
            if remote.retired {
                self.retired.insert(key.1);
            } else {
                self.retired.remove(&key.1);
            }
            for event in events.iter().filter(|e| (e.epoch, e.topic) == key) {
                let id = event.commit;
                remember(&mut remote.announced, id);
                if !self.kept.contains_key(&id) && !topic.settled.contains(&id) {
                    topic.announce(id, event.publisher);
                }
            }
            let new = |id: &BlockId| !self.kept_blocks.contains(id) && !topic.seen.contains(id);
            let fetch: Vec<BlockId> = block_ids.iter().copied().filter(new).collect();
            block_ids
                .into_iter()
                .for_each(|id| remember(&mut remote.blocks, id));
            self.fetch(conn, key, fetch, Vec::new())?;
            self.take_in(key, run)?;
            if let Some(remote) = conn.remotes.get_mut(&key.1) {
                remote.cursor = Some(cursor);
            }
            if !more {
                return Ok(());
            }
        }
    }

    fn fetch<T: BrokerTransport>(
        &mut self,
        conn: &mut Connection<T>,
        key: TopicKey,
        ids: Vec<BlockId>,
        digests: Vec<CommitId>,
    ) -> Result<(), Error> {
        let Some(topic) = self.topics.get_mut(&key) else {
            return Ok(());
        };
        let mut take = |block: OpaqueBlock| {
            remember(&mut topic.seen, block.id());
            // The broker checks that it is a block, and so did the connection.
            let _ = topic.inbox.add_block(block.bytes());
        };
        conn.by_digest(key.1, digests, &mut take)?;
        conn.blocks(key.1, ids, &mut take)
    }

    /// Admit the commits that are complete.
    fn take_in(&mut self, key: TopicKey, run: &mut Run) -> Result<(), Error> {
        let Some(topic) = self.topics.get_mut(&key) else {
            return Ok(());
        };
        for (sealed, opened) in topic.inbox.take_ready() {
            run.asked.clear();
            let id = opened.id();
            self.evicted.remove(&id);
            let held = Held {
                topic: key,
                sealed,
                opened,
            };
            if let Some(topic) = self.topics.get_mut(&key) {
                topic.wanted.remove(&id);
                if self.repo.is_some() {
                    remember(&mut topic.settled, id);
                }
            }
            if self.repo.is_some() {
                self.admit(held, &mut run.changes)?;
            } else if self.is_entry(&held) {
                self.entries.insert(id, held);
            }
        }
        Ok(())
    }

    /// Ask for what is incomplete on a topic. Returns whether anything came of it.
    fn repair<T: BrokerTransport>(
        &mut self,
        conn: &mut Connection<T>,
        key: TopicKey,
        run: &mut Run,
    ) -> Result<bool, Error> {
        let limits = self.snapshot_limits();
        let Some(topic) = self.topics.get(&key) else {
            return Ok(false);
        };
        let mut missing = topic.inbox.missing();
        let mut progress = false;
        self.entries.retain(|_, entry| {
            if entry.topic != key || entry.sealed.snapshot.is_some() {
                return true;
            }
            match topic.inbox.snapshot(&entry.opened, limits) {
                Ok(Ok((object, _))) => {
                    entry.sealed.snapshot = Some(object);
                    progress = true;
                }
                Ok(Err(parts)) => missing.extend(parts),
                // Unusable, so there is no way to start here.
                Err(_) => return false,
            }
            true
        });
        missing.retain(|m| run.asked.insert((key, *m)));
        let (mut ids, mut digests) = (Vec::new(), Vec::new());
        for m in missing {
            match m {
                Missing::Commit(id) => digests.push(id),
                Missing::Object(root) => digests.push(CommitId(root.0)),
                Missing::Block(id) => ids.push(id),
                Missing::ReadSecret(_) => {}
            }
        }
        if (ids.is_empty() && digests.is_empty()) || !self.open_topic(conn, key, run)? {
            return Ok(progress);
        }
        self.fetch(conn, key, ids, digests)?;
        self.take_in(key, run)?;
        Ok(true)
    }

    /// Stop looking for commits that only the broker says exist.
    fn drop_hearsay(&mut self) {
        if self.repo.is_none() {
            return;
        }
        let needed = self.gaps().missing;
        for topic in self.topics.values_mut() {
            let inbox = &mut topic.inbox;
            topic.wanted.retain(|id, _| {
                let keep = needed.contains(id);
                if !keep {
                    inbox.forget(id);
                }
                keep
            });
        }
    }

    /// Upload the commits of the current epoch that the broker does not have.
    fn push<T: BrokerTransport>(
        &mut self,
        conn: &mut Connection<T>,
        run: &mut Run,
    ) -> Result<(), Error> {
        let Some(key) = self.current_topic() else {
            return Ok(());
        };
        if !self.open_topic(conn, key, run)? {
            return Ok(());
        }
        let mut commits: Vec<(u64, CommitId)> = self
            .kept
            .iter()
            .filter(|(_, kept)| kept.topic == key && self.counts(kept))
            .filter_map(|(id, kept)| Some((kept.content?.0, *id)))
            .collect();
        // Parents first, as others can use nothing without them.
        commits.sort_unstable();
        let mut may_write = self.is_latest_epoch() && self.check_author().is_ok();
        if may_write {
            if let Some(code) = self.claim(conn, key)? {
                run.refused.insert(key, code);
                may_write = false;
            }
        }
        for (_, id) in commits {
            let Some(remote) = conn.remotes.get(&key.1) else {
                return Ok(());
            };
            let Some(kept) = self.kept.get(&id) else {
                continue;
            };
            let mut stored = remote.announced.contains(&id)
                && kept
                    .blocks
                    .iter()
                    .all(|block| remote.blocks.contains(block));
            if !stored && may_write {
                match self.publish(conn, key, &id) {
                    Ok(()) => {
                        stored = true;
                        run.published.insert(id);
                    }
                    Err(Error::Refused(code)) if is_local(code) => {
                        // Look again next time at what it has.
                        if let Some(remote) = conn.remotes.get_mut(&key.1) {
                            (remote.cursor, remote.opened) = (None, false);
                        }
                        if code == ErrorCode::Retired {
                            self.retired.insert(key.1);
                        }
                        run.refused.insert(key, code);
                        may_write = false;
                    }
                    Err(e) => return Err(e),
                }
            }
            if stored {
                self.acknowledged.insert(id);
            } else {
                self.acknowledged.remove(&id);
            }
        }
        Ok(())
    }

    /// Have the topic's blocks kept, and keep others from taking it over once they
    /// expire. Returns why the broker takes no uploads, if so.
    fn claim<T: BrokerTransport>(
        &self,
        conn: &mut Connection<T>,
        (_, topic): TopicKey,
    ) -> Result<Option<ErrorCode>, Error> {
        let Some(remote) = conn.remotes.get(&topic) else {
            return Ok(None);
        };
        if remote.pinned || remote.no_uploads.is_some() {
            return Ok(remote.no_uploads);
        }
        let refusal = refused(conn.request(&Request::PinRepo {
            topic,
            pinned: true,
        }))?;
        if let Some(remote) = conn.remotes.get_mut(&topic) {
            remote.pinned = refusal.is_none();
        }
        Ok(refusal)
    }

    fn publish<T: BrokerTransport>(
        &self,
        conn: &mut Connection<T>,
        (epoch, topic): TopicKey,
        id: &CommitId,
    ) -> Result<(), Error> {
        let author = self
            .topics
            .get(&(epoch, topic))
            .and_then(|t| t.writer.as_ref());
        let author = &author.ok_or(Error::ReadOnly)?.key;
        let record = self.record(id)?;
        let SealedCommit { commit, .. } = &record.sealed;
        let event = PublishEvent::sign(author, topic, epoch, *id, commit.root()?.block_id);
        let remote = conn.remotes.entry(topic).or_default();
        let lacks = record
            .blocks()
            .filter(|b| !remote.blocks.contains(&b.block_id));
        let blocks = lacks
            .map(OpaqueBlock::from_envelope)
            .collect::<Result<Vec<_>, _>>()?;
        conn.put(topic, blocks)?;
        conn.request(&Request::PublishEvent(event))?;
        let remote = conn.remotes.entry(topic).or_default();
        record
            .blocks()
            .for_each(|b| remember(&mut remote.blocks, b.block_id));
        remember(&mut remote.announced, *id);
        Ok(())
    }

    /// As the admin, tell the broker about the ends of epochs, once their successors
    /// are there.
    fn advance<T: BrokerTransport>(
        &mut self,
        conn: &mut Connection<T>,
        run: &mut Run,
    ) -> Result<(), Error> {
        let Some(admin) = &self.admin else {
            return Ok(());
        };
        for (id, t) in &self.transitions {
            let known = conn
                .remotes
                .get(&t.new_topic)
                .is_some_and(|r| r.announced.contains(id));
            let retired = conn.remotes.get(&t.old_topic).is_some_and(|r| r.retired);
            if !known || retired || !self.kept.get(id).is_some_and(|k| self.counts(k)) {
                continue;
            }
            let (old, new) = ((t.old_topic, t.old_epoch), (t.new_topic, t.new_epoch));
            let release = t.history_policy == HistoryPolicy::HistoryRekeyed;
            let advance = EpochAdvance::sign(admin, old, new, *id, release)?;
            match refused(conn.request(&Request::EpochAdvance(advance)))? {
                // It is done, was done before, or there is nothing to retire.
                None | Some(ErrorCode::Retired | ErrorCode::NotFound) => {
                    conn.remotes.entry(t.old_topic).or_default().retired = true;
                }
                Some(code) => {
                    run.refused.insert((t.old_epoch, t.old_topic), code);
                }
            }
        }
        Ok(())
    }

    /// Be told about news on the current topic.
    fn subscribe<T: BrokerTransport>(&self, conn: &mut Connection<T>) -> Result<(), Error> {
        let Some((_, topic)) = self.current_topic() else {
            return Ok(());
        };
        let Some(remote) = conn.remotes.get(&topic) else {
            return Ok(());
        };
        if !remote.opened || remote.subscribed {
            return Ok(());
        }
        conn.request(&Request::TopicSub {
            topic,
            after: remote.cursor,
        })?;
        if let Some(remote) = conn.remotes.get_mut(&topic) {
            remote.subscribed = true;
        }
        Ok(())
    }
}

/// Split off a refusal that concerns one topic only.
fn refused(answer: Result<Response, Error>) -> Result<Option<ErrorCode>, Error> {
    match answer {
        Ok(_) => Ok(None),
        Err(Error::Refused(code)) if is_local(code) => Ok(Some(code)),
        Err(e) => Err(e),
    }
}
