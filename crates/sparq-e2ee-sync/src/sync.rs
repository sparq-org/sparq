//! The exchange with a broker.

use crate::client::{remember, Changes, Held, Topic, TopicKey, MAX_PENDING};
use crate::connection::{finish, is_local, unexpected, Connection};
use crate::{AsyncTransport, Client, Error, Gaps, SnapshotCheck, Store};
use sparq_e2ee_ng::broker_protocol::{
    BrokerClient, BrokerTransport, EpochAdvance, ErrorCode, OpaqueBlock, PublishEvent, Request,
    Response,
};
use sparq_e2ee_ng::epoch::HistoryPolicy;
use sparq_e2ee_ng::error::Error as NgError;
use sparq_e2ee_ng::ids::{BlockId, CommitId, Epoch};
use sparq_e2ee_ng::object::SealedObject;
use sparq_e2ee_ng::repo::{Inbox, Missing, OpenedCommit, Rejection, Snapshot};
use std::cell::{RefCell, RefMut};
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
    /// Whether everything was exchanged that the broker offered or lacked, and nothing
    /// is [unpublished](Client::unpublished). If not, call [`Client::sync`] again, after a
    /// while if the broker is [rate-limiting](ErrorCode::RateLimited), and on a new
    /// connection if that changes nothing.
    pub complete: bool,
    /// What is known to be missing now, whatever the broker claims to have.
    pub gaps: Gaps,
    /// The [snapshots](Client::snapshots) that do not say what the history here says, also
    /// those found earlier. Members that started from them see something else and cannot know
    /// it, so tell the user.
    pub wrong_snapshots: BTreeMap<CommitId, SnapshotCheck>,
}

/// The state of one call.
#[derive(Default)]
struct Run {
    now: u64,
    changes: Changes,
    published: BTreeSet<CommitId>,
    refused: BTreeMap<TopicKey, ErrorCode>,
    /// More was announced than there is room to look for.
    overflow: bool,
    /// How many topics were gone through. There is one more after access to another epoch.
    topics: usize,
}

/// A client that an exchange uses between two requests, and others while it waits.
trait Lend {
    type Store: Store;

    fn lend(&self) -> RefMut<'_, Client<Self::Store>>;
}

impl<S: Store> Lend for RefCell<Client<S>> {
    type Store = S;

    fn lend(&self) -> RefMut<'_, Client<S>> {
        self.borrow_mut()
    }
}

impl<S: Store> Lend for RefCell<&mut Client<S>> {
    type Store = S;

    fn lend(&self) -> RefMut<'_, Client<S>> {
        RefMut::map(self.borrow_mut(), |client| &mut **client)
    }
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
        finish(exchange(&RefCell::new(self), connection, now))
    }

    /// [`Self::sync`] without blocking.
    ///
    /// The client is free whenever this waits. Queries then answer from the dataset as it
    /// was before this call, or before the last edit. Edits and access to other epochs are
    /// taken in, but an edit may not be published before the next call. The future may be
    /// dropped: that is like an error, except that `connection` can still be used.
    pub async fn sync_async<T: AsyncTransport>(
        client: &RefCell<Self>,
        connection: &mut Connection<T>,
        now: u64,
    ) -> Result<SyncReport, Error> {
        exchange(client, connection, now).await
    }

    /// Whether a topic can hold anything of interest. One of an earlier epoch can if
    /// something is missing there, or if the transition to it is not here: it may win
    /// against the one that this client followed, or against one before that.
    fn concerns(&self, key: &TopicKey) -> bool {
        let Some((current, _)) = self.current_topic() else {
            return true;
        };
        let known = || self.transitions.values().any(|t| t.new_topic == key.1);
        key.0 >= current
            || (key.0 > Epoch::ZERO && !known())
            || self.topics.get(key).is_some_and(|t| !t.wanted.is_empty())
    }

    /// Admit the commits that are complete. Returns whether there are any.
    fn take_in(&mut self, key: TopicKey, changes: &mut Changes) -> Result<bool, Error> {
        let Some(topic) = self.topics.get_mut(&key) else {
            return Ok(false);
        };
        let mut commits = Vec::new();
        for (sealed, opened) in topic.inbox.take_ready() {
            let id = opened.id();
            topic.wanted.remove(&id);
            self.evicted.remove(&id);
            commits.push(Held {
                topic: key,
                sealed,
                opened,
            });
            if self.repo.is_some() {
                remember(&mut topic.settled, id);
            }
        }
        let any = !commits.is_empty();
        if self.repo.is_some() {
            self.admit(commits, changes)?;
        } else {
            let entries = commits.into_iter().filter(|held| self.is_entry(held));
            let entries: Vec<_> = entries.map(|held| (held.opened.id(), held)).collect();
            self.entries.extend(entries);
        }
        Ok(any)
    }

    /// Stop looking for commits that only the broker says exist, and for all but `most`
    /// of those that a member announced and nothing builds on.
    pub(crate) fn drop_hearsay(&mut self, most: usize) {
        let mut needed = BTreeSet::new();
        let mut announced = BTreeSet::new();
        if let Some(repo) = &self.repo {
            let again = self.evicted.keys().chain(self.unstored.keys());
            needed.extend(repo.missing().chain(again.copied()));
            let known = |id: &CommitId| !needed.contains(id);
            announced = self
                .announced_by_members()
                .filter(known)
                .take(most)
                .collect();
        }
        for topic in self.topics.values_mut() {
            let inbox = &mut topic.inbox;
            topic.wanted.retain(|id, _| {
                let keep = needed.contains(id) || announced.contains(id);
                if !keep {
                    inbox.forget(id);
                }
                keep
            });
        }
    }

    /// Look for what is here but had no room, or cannot be read again without its parents.
    fn want_again(&mut self) {
        for (id, key) in self.evicted.iter().chain(&self.unstored) {
            // An own one is here, and no broker may have it.
            if self.kept.contains_key(id) {
                continue;
            }
            if let Some(topic) = self.topics.get_mut(key) {
                topic.want(*id);
            }
        }
    }
}

async fn exchange<C: Lend, T: AsyncTransport>(
    client: &C,
    conn: &mut Connection<T>,
    now: u64,
) -> Result<SyncReport, Error> {
    client.lend().check_usable()?;
    conn.begin();
    let run = Run {
        now,
        ..Run::default()
    };
    let mut exchange = Exchange { client, conn, run };
    let outcome = exchange.exchange().await;
    let Exchange { conn, run, .. } = exchange;
    let mut client = client.lend();
    client.refresh()?;
    let finished = outcome.is_ok();
    let mut refused: BTreeMap<Epoch, ErrorCode> = run
        .refused
        .into_iter()
        .map(|((epoch, _), code)| (epoch, code))
        .collect();
    match outcome {
        Ok(()) | Err(Error::Paused) => {}
        Err(Error::Refused(code)) => {
            refused.insert(client.current_topic().map_or(Epoch::ZERO, |t| t.0), code);
            conn.remotes
                .values_mut()
                .for_each(|remote| remote.opened = false);
        }
        Err(e) => return Err(e),
    }
    let Changes {
        accepted,
        superseded,
        rejected,
        ..
    } = run.changes;
    Ok(SyncReport {
        accepted,
        superseded,
        rejected,
        published: run.published,
        complete: finished
            && !run.overflow
            && run.topics == client.topics.len()
            && refused.is_empty()
            && client.unpublished().is_empty(),
        refused,
        gaps: client.gaps(),
        wrong_snapshots: client
            .snapshots()
            .into_iter()
            .filter(|(_, check)| check.is_wrong())
            .collect(),
    })
}

/// One call of [`Client::sync`]. The client may have changed after each request.
struct Exchange<'a, C, T> {
    client: &'a C,
    conn: &'a mut Connection<T>,
    run: Run,
}

impl<C: Lend, T: AsyncTransport> Exchange<'_, C, T> {
    async fn exchange(&mut self) -> Result<(), Error> {
        {
            let mut client = self.client.lend();
            if self.conn.remotes.is_empty() {
                // Another broker may have what the last one did not, and lists it again.
                client.drop_hearsay(MAX_PENDING);
            }
            for topic in client.topics.values_mut() {
                topic.inbox.retry();
            }
        }
        loop {
            let before = self.run.changes.settled;
            let keys: Vec<TopicKey> = {
                let mut client = self.client.lend();
                client.want_again();
                client.topics.keys().copied().collect()
            };
            for key in &keys {
                let concerns = self.client.lend().concerns(key);
                if concerns {
                    self.pull(*key).await?;
                }
            }
            loop {
                let mut progress = false;
                for key in &keys {
                    progress |= self.repair(*key).await?;
                }
                if !progress {
                    break;
                }
            }
            let mut client = self.client.lend();
            if client.enter()? || client.replace_start()? {
                self.conn
                    .remotes
                    .values_mut()
                    .for_each(|remote| remote.cursor = None);
                client.start_topics_over();
                continue;
            }
            // Of those that found no room, the oldest did now, and there is room for others.
            let settled = client.evicted.is_empty() || self.run.changes.settled == before;
            self.run.topics = keys.len();
            if settled && client.topics.len() == keys.len() {
                client.drop_hearsay(usize::MAX);
                break;
            }
        }
        self.push().await?;
        self.advance().await?;
        self.subscribe().await?;
        let checked = self.compare().await?;
        self.prune(checked).await
    }

    /// Open a topic, for uploads if possible. Returns whether it is open.
    async fn open_topic(&mut self, key: TopicKey) -> Result<bool, Error> {
        let (validity, admitted) = match self.client.lend().topics.get(&key) {
            Some(topic) => (topic.grant.validity, topic.admitted().is_some()),
            None => return Ok(false),
        };
        let remote = self.conn.remotes.get(&key.1);
        if remote.is_some_and(|remote| remote.opened) {
            return Ok(true);
        }
        if self.run.refused.contains_key(&key) {
            return Ok(false);
        }
        if !(validity.not_before..=validity.not_after).contains(&self.run.now) {
            self.run.refused.insert(key, ErrorCode::NotAdmitted);
            return Ok(false);
        }
        let client = self.client;
        let open_for_uploads = |c: &mut BrokerClient| {
            let client = client.lend();
            let admitted = client.topics.get(&key).and_then(Topic::admitted);
            let (grant, author) = admitted.ok_or(NgError::Separation("no write access"))?;
            c.open_with_grant(grant.clone(), author)
        };
        let mut may_retry = true;
        loop {
            let mut refusal = Some(ErrorCode::NotAdmitted);
            if admitted {
                refusal = refused(self.conn.ask(open_for_uploads).await)?;
            }
            let read = Request::OpenRepo {
                topic: key.1,
                epoch: key.0,
                auth: None,
            };
            let failure = match refusal {
                None => None,
                Some(_) => refused(self.conn.request(&read).await)?,
            };
            match failure {
                None => {
                    let remote = self.conn.remotes.entry(key.1).or_default();
                    (remote.opened, remote.no_uploads) = (true, refusal);
                    return Ok(true);
                }
                Some(ErrorCode::LimitExceeded) if may_retry => self.conn.close_topics().await?,
                Some(code) => {
                    self.run.refused.insert(key, code);
                    return Ok(false);
                }
            }
            may_retry = false;
        }
    }

    /// Go through what the broker lists on a topic since the last time.
    async fn pull(&mut self, key: TopicKey) -> Result<(), Error> {
        if !self.open_topic(key).await? {
            return Ok(());
        }
        loop {
            let after = self.conn.remotes.get(&key.1).and_then(|r| r.cursor);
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
            } = self.conn.request(&request).await?
            else {
                return Err(unexpected());
            };
            let fetch: Vec<BlockId> = {
                let mut client = self.client.lend();
                let client = &mut *client;
                let (Some(remote), Some(topic)) = (
                    self.conn.remotes.get_mut(&key.1),
                    client.topics.get_mut(&key),
                ) else {
                    return Ok(());
                };
                remote.follow_log(cursor.log);
                remote.retired = retired_by.is_some();
                if remote.retired {
                    client.retired.insert(key.1);
                } else {
                    client.retired.remove(&key.1);
                }
                for event in events.iter().filter(|e| (e.epoch, e.topic) == key) {
                    let id = event.commit;
                    remember(&mut remote.announced, id);
                    if !client.kept.contains_key(&id)
                        && !topic.settled.contains(&id)
                        && !topic.announce(id, event.publisher)
                    {
                        // Look at this page again when there is room.
                        self.run.overflow = true;
                        return Ok(());
                    }
                }
                let new =
                    |id: &BlockId| !client.kept_blocks.contains(id) && !topic.seen.contains(id);
                let fetch = block_ids.iter().copied().filter(new).collect();
                block_ids
                    .into_iter()
                    .for_each(|id| remember(&mut remote.blocks, id));
                fetch
            };
            self.fetch(key, main_inbox, fetch, Vec::new()).await?;
            self.client.lend().take_in(key, &mut self.run.changes)?;
            if let Some(remote) = self.conn.remotes.get_mut(&key.1) {
                remote.cursor = Some(cursor);
            }
            if !more {
                return Ok(());
            }
        }
    }

    /// Returns whether any of the blocks was one that a commit waited for whose turn it is.
    async fn fetch(
        &mut self,
        key: TopicKey,
        into: fn(&mut Topic) -> &mut Inbox,
        ids: Vec<BlockId>,
        digests: Vec<CommitId>,
    ) -> Result<bool, Error> {
        let mut awaited = false;
        let client = self.client;
        let mut take = |block: OpaqueBlock| {
            if let Some(topic) = client.lend().topics.get_mut(&key) {
                remember(&mut topic.seen, block.id());
                // The broker checks that it is a block, and so did the connection.
                awaited |= into(topic).add_block(block.bytes()).unwrap_or(false);
            }
        };
        self.conn.by_digest(key.1, digests, &mut take).await?;
        self.conn.blocks(key.1, ids, &mut take).await?;
        Ok(awaited)
    }

    /// Ask for blocks by the names that an inbox gives them.
    async fn fetch_missing(
        &mut self,
        key: TopicKey,
        into: fn(&mut Topic) -> &mut Inbox,
        missing: Vec<Missing>,
    ) -> Result<bool, Error> {
        let (mut ids, mut digests) = (Vec::new(), Vec::new());
        for name in missing {
            match name {
                Missing::Commit(id) => digests.push(id),
                Missing::Object(root) => digests.push(CommitId(root.0)),
                Missing::Block(id) => ids.push(id),
                Missing::ReadSecret(_) => {}
            }
        }
        self.fetch(key, into, ids, digests).await
    }

    /// Ask for what is incomplete on a topic. Returns whether anything was completed.
    ///
    /// Each commit has its turn once in an [`Self::exchange`]: a broker need not have it,
    /// and may lie about it. Between turns, blocks that somebody else needs may take the
    /// place of what arrived, so the same block can be asked for more than once.
    async fn repair(&mut self, key: TopicKey) -> Result<bool, Error> {
        // All blocks of what was asked for last may have been here.
        let mut any = self.client.lend().take_in(key, &mut self.run.changes)?;
        loop {
            let missing = match self.client.lend().topics.get_mut(&key) {
                Some(topic) => topic.inbox.missing(),
                None => break,
            };
            let nothing = missing.iter().all(|m| matches!(m, Missing::ReadSecret(_)));
            if nothing || !self.open_topic(key).await? {
                break;
            }
            let awaited = self.fetch_missing(key, main_inbox, missing).await?;
            let mut client = self.client.lend();
            any |= client.take_in(key, &mut self.run.changes)?;
            let Some(topic) = client.topics.get_mut(&key) else {
                break;
            };
            if !awaited && !topic.inbox.postpone() {
                break;
            }
        }
        let entries: Vec<OpenedCommit> = self
            .client
            .lend()
            .entries
            .values()
            .filter(|entry| entry.topic == key && entry.sealed.snapshot.is_none())
            .map(|entry| entry.opened.clone())
            .collect();
        for opened in entries {
            let found = self.fetch_snapshot(key, &opened).await?;
            let (mut client, id) = (self.client.lend(), opened.id());
            match found {
                Some(Ok((object, _))) => {
                    if let Some(entry) = client.entries.get_mut(&id) {
                        entry.sealed.snapshot = Some(object);
                        any = true;
                    }
                }
                // Unusable, so there is no way to start here.
                Some(Err(_)) => drop(client.entries.remove(&id)),
                None => {}
            }
        }
        Ok(any)
    }

    /// Fetch the snapshot of a transition. `None` if the broker does not have all of it, and
    /// an error inside if it is unusable.
    async fn fetch_snapshot(
        &mut self,
        key: TopicKey,
        opened: &OpenedCommit,
    ) -> Result<Option<Result<(SealedObject, Snapshot), NgError>>, Error> {
        // Other blocks can push parts of a large snapshot out of the first inbox.
        let inboxes: [fn(&mut Topic) -> &mut Inbox; 2] = [main_inbox, snapshot_inbox];
        for inbox in inboxes {
            let mut asked = BTreeSet::new();
            loop {
                let mut missing = {
                    let mut client = self.client.lend();
                    let limits = client.snapshot_limits();
                    let Some(topic) = client.topics.get_mut(&key) else {
                        return Ok(None);
                    };
                    match inbox(topic).snapshot(opened, limits) {
                        Ok(Ok(found)) => {
                            inbox(topic).drop_snapshot(&found.0);
                            return Ok(Some(Ok(found)));
                        }
                        Ok(Err(missing)) => missing,
                        Err(e) => return Ok(Some(Err(e))),
                    }
                };
                missing.retain(|name| asked.insert(*name));
                if missing.is_empty() || !self.open_topic(key).await? {
                    break;
                }
                self.fetch_missing(key, inbox, missing).await?;
            }
        }
        Ok(None)
    }

    /// Compare the snapshots that others will start from with the history here. Returns the
    /// last one that is the same.
    async fn compare(&mut self) -> Result<Option<(CommitId, SealedObject)>, Error> {
        let pending = self.client.lend().pending_snapshots()?;
        let mut last = None;
        for (key, opened) in pending {
            if let Some(found) = self.fetch_snapshot(key, &opened).await? {
                let same = self.client.lend().compare(&opened.id(), found)?;
                last = same.map(|object| (opened.id(), object)).or(last);
            }
        }
        Ok(last)
    }

    /// Drop the history that a snapshot replaces, if the user wants that.
    async fn prune(&mut self, checked: Option<(CommitId, SealedObject)>) -> Result<(), Error> {
        let Some(Held {
            topic,
            sealed,
            opened,
        }) = self.client.lend().prunable()?
        else {
            return Ok(());
        };
        let id = opened.id();
        let checked = checked
            .filter(|(at, _)| *at == id)
            .map(|(_, object)| object);
        let snapshot = match sealed.snapshot.or(checked) {
            Some(object) => object,
            None => match self.fetch_snapshot(topic, &opened).await? {
                Some(Ok((object, _))) => object,
                _ => return Ok(()),
            },
        };
        self.client.lend().prune(id, snapshot)
    }

    /// Upload the commits of the current epoch that the broker does not have.
    async fn push(&mut self) -> Result<(), Error> {
        let current = self.client.lend().current_topic();
        let Some(key) = current else {
            return Ok(());
        };
        if !self.open_topic(key).await? {
            return Ok(());
        }
        let (commits, mut may_write) = {
            let client = self.client.lend();
            let mut commits: Vec<(u64, CommitId)> = client
                .kept
                .iter()
                .filter(|(_, kept)| kept.topic == key && client.counts(kept))
                .filter_map(|(id, kept)| Some((kept.content?.0, *id)))
                .collect();
            // Parents first, as others can use nothing without them.
            commits.sort_unstable();
            // Whoever was removed can still read this topic. But the admin has to publish what
            // the transition will name.
            let may_write = client.check_author().is_ok()
                && !client.is_closed()
                && (client.admin.is_some() || client.is_latest_epoch());
            (commits, may_write)
        };
        if may_write {
            if let Some(code) = self.claim(key).await? {
                self.run.refused.insert(key, code);
                may_write = false;
            }
        }
        for (_, id) in commits {
            let mut stored = {
                let client = self.client.lend();
                let Some(remote) = self.conn.remotes.get(&key.1) else {
                    return Ok(());
                };
                let Some(kept) = client.kept.get(&id) else {
                    continue;
                };
                let has = |block| remote.blocks.contains(block);
                remote.announced.contains(&id) && kept.blocks.iter().all(has)
            };
            if !stored && may_write {
                match self.publish(key, &id).await {
                    Ok(()) => {
                        stored = true;
                        self.run.published.insert(id);
                    }
                    Err(Error::Refused(code)) if is_local(code) => {
                        // Look again next time at what it has.
                        if let Some(remote) = self.conn.remotes.get_mut(&key.1) {
                            (remote.cursor, remote.opened) = (None, false);
                        }
                        if code == ErrorCode::Retired {
                            self.client.lend().retired.insert(key.1);
                        }
                        self.run.refused.insert(key, code);
                        may_write = false;
                    }
                    Err(e) => return Err(e),
                }
            }
            let mut client = self.client.lend();
            if stored {
                client.acknowledged.insert(id);
            } else {
                client.acknowledged.remove(&id);
            }
        }
        Ok(())
    }

    /// Have the topic's blocks kept, and keep others from taking it over once they
    /// expire. Returns why the broker takes no uploads, if so.
    async fn claim(&mut self, (_, topic): TopicKey) -> Result<Option<ErrorCode>, Error> {
        let Some(remote) = self.conn.remotes.get(&topic) else {
            return Ok(None);
        };
        if remote.pinned || remote.no_uploads.is_some() {
            return Ok(remote.no_uploads);
        }
        let pin = Request::PinRepo {
            topic,
            pinned: true,
        };
        let refusal = refused(self.conn.request(&pin).await)?;
        if let Some(remote) = self.conn.remotes.get_mut(&topic) {
            remote.pinned = refusal.is_none();
        }
        Ok(refusal)
    }

    async fn publish(&mut self, (epoch, topic): TopicKey, id: &CommitId) -> Result<(), Error> {
        let (event, record, persisted) = {
            let client = self.client.lend();
            let author = client.topics.get(&(epoch, topic));
            let author = author.and_then(|t| t.writer.as_ref());
            let author = &author.ok_or(Error::ReadOnly)?.key;
            let record = client.record(id)?;
            let root = record.sealed.commit.root()?.block_id;
            let event = PublishEvent::sign(author, topic, epoch, *id, root);
            (event, record, client.persisted())
        };
        // An edit that nobody has seen can be lost. One that others have cannot: this
        // client would use its identity again.
        persisted.await?;
        let remote = self.conn.remotes.entry(topic).or_default();
        let lacks = record
            .blocks()
            .filter(|b| !remote.blocks.contains(&b.block_id));
        let blocks = lacks
            .map(OpaqueBlock::from_envelope)
            .collect::<Result<Vec<_>, _>>()?;
        self.conn.put(topic, blocks).await?;
        self.conn.request(&Request::PublishEvent(event)).await?;
        let remote = self.conn.remotes.entry(topic).or_default();
        record
            .blocks()
            .for_each(|b| remember(&mut remote.blocks, b.block_id));
        remember(&mut remote.announced, *id);
        Ok(())
    }

    /// As the admin, tell the broker about the ends of epochs, once their successors
    /// are there.
    async fn advance(&mut self) -> Result<(), Error> {
        let mut advances = Vec::new();
        {
            let client = self.client.lend();
            let Some(admin) = &client.admin else {
                return Ok(());
            };
            for (id, t) in &client.transitions {
                let remote = |topic| self.conn.remotes.get(topic);
                let known = remote(&t.new_topic).is_some_and(|r| r.announced.contains(id));
                let retired = remote(&t.old_topic).is_some_and(|r| r.retired);
                if known && !retired && client.kept.get(id).is_some_and(|k| client.counts(k)) {
                    let (old, new) = ((t.old_topic, t.old_epoch), (t.new_topic, t.new_epoch));
                    let release = t.history_policy == HistoryPolicy::HistoryRekeyed;
                    advances.push(EpochAdvance::sign(admin, old, new, *id, release)?);
                }
            }
        }
        for advance in advances {
            let old = (advance.old_epoch, advance.old_topic);
            match refused(self.conn.request(&Request::EpochAdvance(advance)).await)? {
                // It is done, was done before, or there is nothing to retire.
                None | Some(ErrorCode::Retired | ErrorCode::NotFound) => {
                    self.conn.remotes.entry(old.1).or_default().retired = true;
                }
                Some(code) => {
                    self.run.refused.insert(old, code);
                }
            }
        }
        Ok(())
    }

    /// Be told about news on the current topic.
    async fn subscribe(&mut self) -> Result<(), Error> {
        let current = self.client.lend().current_topic();
        let Some((_, topic)) = current else {
            return Ok(());
        };
        let Some(remote) = self.conn.remotes.get(&topic) else {
            return Ok(());
        };
        if !remote.opened || remote.subscribed {
            return Ok(());
        }
        let after = remote.cursor;
        self.conn
            .request(&Request::TopicSub { topic, after })
            .await?;
        if let Some(remote) = self.conn.remotes.get_mut(&topic) {
            remote.subscribed = true;
        }
        Ok(())
    }
}

fn main_inbox(topic: &mut Topic) -> &mut Inbox {
    &mut topic.inbox
}

fn snapshot_inbox(topic: &mut Topic) -> &mut Inbox {
    &mut topic.snapshots
}

/// Split off a refusal that concerns one topic only.
fn refused(answer: Result<Response, Error>) -> Result<Option<ErrorCode>, Error> {
    match answer {
        Ok(_) => Ok(None),
        Err(Error::Refused(code)) if is_local(code) => Ok(Some(code)),
        Err(e) => Err(e),
    }
}
