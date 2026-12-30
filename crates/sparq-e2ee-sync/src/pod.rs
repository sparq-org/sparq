//! A Solid pod as the relay.
//!
//! [`PodRelay`] is an [`AsyncTransport`]: it answers the requests of a
//! [`Connection`](crate::Connection) by reading and writing files on a pod. The pod needs
//! no change, and the application supplies HTTP with the user's login as a [`Pod`].

mod log;
mod web;

use crate::AsyncTransport;
use log::{Cache, Digest, Log};
use sparq_e2ee_ng::broker_protocol::{
    AdmissionGrant, Bundle, Cursor, EpochAdvance, ErrorCode, HelloAck, OpaqueBlock, OpenAuth,
    PublishEvent, Request, Response, Retirement, WireLimits,
};
use sparq_e2ee_ng::ids::{BlockId, Challenge, CommitId, Epoch, LogId, TopicId};
use sparq_e2ee_ng::sign::PUBLIC_KEY_LEN;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::{poll_fn, Future};
use std::io;
use std::task::Poll;
pub use web::notification_socket;

/// A request to a pod.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PodRequest {
    /// `GET`, `HEAD`, `PUT`, `POST` or `DELETE`.
    pub method: &'static str,
    /// Where to. It is always on the server of the address given to [`PodRelay::new`].
    pub url: String,
    /// Header fields.
    pub headers: Vec<(&'static str, String)>,
    /// What to send. Empty for `GET`, `HEAD` and `DELETE`.
    pub body: Vec<u8>,
    /// Stop reading a longer answer, and return an error.
    pub max_answer_bytes: usize,
}

impl PodRequest {
    fn get(url: &str, accept: &str, max_answer_bytes: usize) -> Self {
        PodRequest {
            method: "GET",
            url: url.to_owned(),
            headers: vec![("Accept", accept.to_owned())],
            body: Vec::new(),
            max_answer_bytes,
        }
    }
}

/// The answer of a pod.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PodResponse {
    /// Status code.
    pub status: u16,
    /// Header fields, with names in any case. `ETag`, `Last-Modified`, `Date`, `Location`
    /// and `Link` are used. In a browser some may be missing: more is read again then.
    pub headers: Vec<(String, String)>,
    /// Content.
    pub body: Vec<u8>,
}

impl PodResponse {
    fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        let named = self.headers.iter();
        named.filter_map(move |(n, value)| n.eq_ignore_ascii_case(name).then_some(value.as_str()))
    }

    fn succeeded(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// HTTP with the login of one user, and a way to hear of changes.
///
/// Any future may be dropped before it is done.
pub trait Pod {
    /// Send a request and wait for the answer. An error means that there was none, and
    /// ends the connection. Several requests can be under way at the same time.
    fn request(&self, request: PodRequest) -> impl Future<Output = io::Result<PodResponse>>;

    /// Wait until something may have changed in one of these containers, or for as long
    /// as [`Connection::wait_async`](crate::Connection::wait_async) should wait.
    /// [`notification_socket`] gives a socket to listen to. Without one, a timer will do.
    fn news(&self, containers: &[String]) -> impl Future<Output = io::Result<()>>;
}

/// Files that are read, and deleted, at the same time.
const PARALLEL: usize = 16;
/// A bundle is written once its blocks reach this size, as servers limit what they take.
const BUNDLE_BYTES: usize = 1 << 20;
/// Most octets of a list of files.
const LIST_BYTES: usize = 64 << 20;
const CBOR: &str = "application/cbor";

/// One connection to the topics below one address of a pod.
///
/// The relay of the draft is here the pod, its access rules, and this object on the side
/// of each member. So it takes a member's word for nothing: a file may contain anything,
/// and the client checks all of it as it does with a broker.
///
/// It reads each file once and keeps an index of what is where. [`Self::index`] can be
/// stored and given to the next [`PodRelay`]. Without it that one reads all files of the
/// current epoch again.
///
/// The administrator has to give the members access after the first sync of each epoch, see
/// `skills/e2ee-ng/references/pod-relay.md`.
///
/// ```no_run
/// use sparq_e2ee_sync::{Client, Connection, MemoryStore, Pod, PodRelay, PodRequest, PodResponse};
/// use std::cell::RefCell;
///
/// struct Http; // your HTTP client, which signs each request with the user's Solid login
///
/// impl Pod for Http {
///     async fn request(&self, request: PodRequest) -> std::io::Result<PodResponse> {
///         todo!("send {} {}", request.method, request.url)
///     }
///     async fn news(&self, containers: &[String]) -> std::io::Result<()> {
///         // `notification_socket` gives a WebSocket for each container. Return at once after
///         // opening one, then on every message. Or just wait for a while.
///         todo!("wait for a change in {containers:?}")
///     }
/// }
///
/// async fn follow(client: &RefCell<Client<MemoryStore>>) -> Result<(), Box<dyn std::error::Error>> {
///     let relay = PodRelay::new(Http, "https://alice.example/shared/notes/")?;
///     let mut link = Connection::open_async(relay, Default::default()).await?;
///     loop {
///         let now = 1_000; // unix time
///         Client::sync_async(client, &mut link, now).await?;
///         // Store this, and next time start with `PodRelay::new(..)?.with_index(&index)?`.
///         let index = link.transport().index();
///         while !link.wait_async().await? {}
///     }
/// }
/// ```
#[derive(Debug)]
pub struct PodRelay<P> {
    pod: P,
    base: String,
    challenge: Challenge,
    limits: WireLimits,
    negotiated: bool,
    topics: BTreeMap<TopicId, Topic>,
    cache: Cache,
    requests: VecDeque<(u64, Request)>,
    answers: VecDeque<Vec<u8>>,
}

#[derive(Debug)]
struct Topic {
    log: Log,
    log_id: LogId,
    /// Validator of the last list of files.
    etag: Option<String>,
    /// Who administers the topic, and its epoch. Known once it was opened.
    about: Option<([u8; PUBLIC_KEY_LEN], Epoch)>,
    open: bool,
    /// The key of the member that publishes over this connection.
    writer: Option<[u8; PUBLIC_KEY_LEN]>,
    /// Blocks that wait for their announcement.
    staged: Vec<OpaqueBlock>,
    /// A file was sent, and whether it arrived is not known.
    unsure: bool,
    retired: Option<CommitId>,
    /// Up to where the client was told of news, if it wants to hear of them.
    told: Option<u64>,
}

impl Topic {
    fn new(log: Log) -> Self {
        Topic {
            log,
            log_id: LogId::random(),
            etag: None,
            about: None,
            open: false,
            writer: None,
            staged: Vec::new(),
            unsure: false,
            retired: None,
            told: None,
        }
    }

    fn cursor(&self, seq: u64) -> Cursor {
        Cursor {
            log: self.log_id,
            seq,
        }
    }

    /// The positions are others now, and everything counts as new again.
    fn restart(&mut self) {
        self.log_id = LogId::random();
        self.told = self.told.map(|_| 0);
    }

    /// The position that a cursor means, or the start if it is from another log.
    fn position(&self, cursor: Option<Cursor>) -> u64 {
        let here = cursor.filter(|c| c.log == self.log_id);
        here.map_or(0, |c| c.seq.min(self.log.end()))
    }
}

/// Why there is no answer.
enum Failure {
    /// The client is told so.
    Refused(ErrorCode),
    Io(io::Error),
}

impl From<ErrorCode> for Failure {
    fn from(code: ErrorCode) -> Self {
        Failure::Refused(code)
    }
}

impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Failure::Io(e)
    }
}

/// What a status means that is not a success.
fn refusal(status: u16) -> ErrorCode {
    match status {
        401 | 403 => ErrorCode::NotAdmitted,
        404 | 410 => ErrorCode::NotFound,
        409 | 412 => ErrorCode::Conflict,
        413 => ErrorCode::LimitExceeded,
        429 => ErrorCode::RateLimited,
        507 => ErrorCode::QuotaExceeded,
        _ => ErrorCode::Unavailable,
    }
}

fn succeed(response: PodResponse) -> Result<PodResponse, ErrorCode> {
    match response.succeeded() {
        true => Ok(response),
        false => Err(refusal(response.status)),
    }
}

/// Run futures at the same time, and return their results in order.
async fn together<F: Future>(futures: impl IntoIterator<Item = F>) -> Vec<F::Output> {
    let mut running: Vec<_> = futures.into_iter().map(Box::pin).collect();
    let mut outputs: Vec<Option<F::Output>> = running.iter().map(|_| None).collect();
    poll_fn(|cx| {
        for (future, output) in running.iter_mut().zip(&mut outputs) {
            if output.is_none() {
                if let Poll::Ready(o) = future.as_mut().poll(cx) {
                    *output = Some(o);
                }
            }
        }
        match outputs.iter().all(Option::is_some) {
            true => Poll::Ready(()),
            false => Poll::Pending,
        }
    })
    .await;
    outputs.into_iter().flatten().collect()
}

impl<P: Pod> PodRelay<P> {
    /// Use the topics in the container `base`, an absolute `https:` address. Every topic
    /// has a container of its own there, named by its identifier.
    ///
    /// Only the administrator needs access to `base` itself, and nobody else should have
    /// it: who can list it sees the topics of later epochs.
    pub fn new(pod: P, base: &str) -> io::Result<Self> {
        let rest = base.strip_prefix("https://");
        // Without encryption on the way only for tests on one machine.
        let rest = rest.or_else(|| base.strip_prefix("http://"));
        let plain = |b: u8| b.is_ascii_graphic() && !b"?#<>\"\\^`{|}".contains(&b);
        if !rest.is_some_and(|r| !r.is_empty() && !r.starts_with('/') && r.bytes().all(plain)) {
            let why = "not the address of a container";
            return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
        }
        let end = if base.ends_with('/') { "" } else { "/" };
        Ok(PodRelay {
            pod,
            base: format!("{base}{end}"),
            challenge: Challenge::random(),
            limits: WireLimits::default(),
            negotiated: false,
            topics: BTreeMap::new(),
            cache: Cache::default(),
            requests: VecDeque::new(),
            answers: VecDeque::new(),
        })
    }

    /// Start with what an earlier connection knew.
    pub fn with_index(mut self, index: &[u8]) -> io::Result<Self> {
        let logs = log::restore(index).map_err(io::Error::other)?;
        let logs = logs.into_iter();
        self.topics = logs.map(|(topic, log)| (topic, Topic::new(log))).collect();
        Ok(self)
    }

    /// Which file has which blocks and announcements. It contains nothing that the pod
    /// does not see, but whoever can change it can hide commits from this client.
    pub fn index(&self) -> Vec<u8> {
        log::save(self.topics.iter().map(|(topic, t)| (topic, &t.log)))
    }

    /// The HTTP client.
    pub fn pod(&self) -> &P {
        &self.pod
    }

    /// The container of a topic. Members need to read it and everything in it.
    pub fn container(&self, topic: &TopicId) -> String {
        let hex: String = topic.0.iter().map(|b| format!("{b:02x}")).collect();
        format!("{}{hex}/", self.base)
    }

    /// The container of the uploads on a topic. Publishers need to add files to it, but
    /// neither to change nor to delete any.
    pub fn uploads(&self, topic: &TopicId) -> String {
        format!("{}log/", self.container(topic))
    }

    /// As the administrator, delete all uploads on a retired topic, also those that nobody
    /// has read. An error means that some may be left: call it again.
    ///
    /// The history of an epoch that ended with
    /// [`HistoryRekeyed`](sparq_e2ee_ng::epoch::HistoryPolicy::HistoryRekeyed) is meant to
    /// go, but a pod deletes nothing by itself. Give the members time first: whoever lacks
    /// a commit of the old epoch then can only begin again from the snapshot, with a new
    /// store. Whoever copied the files keeps them, and so may the server.
    pub async fn delete_uploads(&self, topic: &TopicId) -> io::Result<()> {
        let give_up = |failure| match failure {
            Failure::Io(e) => e,
            Failure::Refused(code) => io::Error::other(format!("the pod refused: {code:?}")),
        };
        self.delete(topic).await.map_err(give_up)
    }

    async fn delete(&self, topic: &TopicId) -> Result<(), Failure> {
        if self.read_note(&self.retirement(topic)).await?.is_none() {
            return Err(ErrorCode::NotFound.into());
        }
        let url = self.uploads(topic);
        let get = PodRequest::get(&url, "text/turtle", LIST_BYTES);
        let list = succeed(self.pod.request(get).await?)?;
        let names = web::files(&list.body, &url, 2).map_err(io::Error::other)?;
        for some in names.chunks(PARALLEL) {
            let delete = some.iter().map(|name| PodRequest {
                method: "DELETE",
                url: format!("{url}{name}"),
                headers: Vec::new(),
                body: Vec::new(),
                max_answer_bytes: 1 << 20,
            });
            for response in together(delete.map(|r| self.pod.request(r))).await {
                let response = response?;
                if !matches!(response.status, 404 | 410) {
                    succeed(response)?;
                }
            }
        }
        Ok(())
    }

    fn about(&self, topic: &TopicId) -> String {
        format!("{}topic", self.container(topic))
    }

    fn retirement(&self, topic: &TopicId) -> String {
        format!("{}retired", self.container(topic))
    }

    fn opened(&mut self, topic: &TopicId) -> Result<&mut Topic, ErrorCode> {
        let found = self.topics.get_mut(topic).filter(|t| t.open);
        found.ok_or(ErrorCode::NotOpen)
    }

    /// The topic, if its administrator admitted the member at this end.
    fn writable(&mut self, topic: &TopicId) -> Result<&mut Topic, ErrorCode> {
        let found = self.opened(topic)?;
        match (found.writer, found.retired) {
            (None, _) => Err(ErrorCode::NotAdmitted),
            (_, Some(_)) => Err(ErrorCode::Retired),
            _ => Ok(found),
        }
    }

    async fn answer(&mut self, request: Request) -> Result<Response, Failure> {
        if !self.negotiated && !matches!(request, Request::Hello { .. }) {
            return Err(ErrorCode::NotNegotiated.into());
        }
        match request {
            Request::Hello { .. } => {
                self.negotiated = true;
                Ok(Response::HelloAck(HelloAck {
                    limits: self.limits,
                    challenge: self.challenge,
                    unpinned_ttl_secs: u64::MAX,
                    max_topic_bytes: u64::MAX,
                }))
            }
            Request::OpenRepo { topic, epoch, auth } => self.open(topic, epoch, auth).await,
            Request::PinRepo { topic, .. } => {
                // The pod keeps everything until the administrator deletes it.
                self.writable(&topic)?;
                Ok(Response::Ok)
            }
            Request::TopicSub { topic, after } => {
                let t = self.opened(&topic)?;
                t.told = Some(after.map_or(t.log.end(), |c| t.position(Some(c))));
                self.tell(&topic);
                Ok(Response::Ok)
            }
            Request::TopicUnsub { topic } => {
                let t = self.opened(&topic)?;
                (t.open, t.told, t.writer) = (false, None, None);
                Ok(Response::Ok)
            }
            Request::TopicSyncReq { topic, after } => self.sync(topic, after).await,
            Request::BlocksExist { topic, ids } => {
                let t = self.opened(&topic)?;
                let present = ids.iter().map(|id| t.log.has_block(id)).collect();
                Ok(Response::Exist { present })
            }
            Request::BlocksGet { topic, ids } => {
                let t = self.opened(&topic)?;
                let ids: BTreeSet<BlockId> = ids.into_iter().collect();
                let wanted = ids.into_iter().map(|id| (id, t.log.digest_of(&id)));
                let wanted = wanted.collect();
                let (found, missing, deferred) = self.find(topic, wanted).await?;
                Ok(Response::Blocks {
                    found,
                    missing,
                    deferred,
                })
            }
            Request::CommitGet { topic, commits } => {
                self.opened(&topic)?;
                let commits: BTreeSet<CommitId> = commits.into_iter().collect();
                let wanted = commits.into_iter().map(|id| (id, Some(id.0))).collect();
                let (found, missing, deferred) = self.find(topic, wanted).await?;
                Ok(Response::Commits {
                    found,
                    missing,
                    deferred,
                })
            }
            Request::BlocksPut { topic, blocks } => self.stage(topic, blocks).await,
            Request::PublishEvent(event) => self.publish(event).await,
            Request::EpochAdvance(advance) => self.retire(&advance).await,
            // How much room is used is between the pod and its owner.
            _ => Err(ErrorCode::Unavailable.into()),
        }
    }

    /// Read a file of a topic that says something about it. `None` if there is none.
    async fn read_note(&self, url: &str) -> Result<Option<Vec<u8>>, Failure> {
        let response = self.pod.request(PodRequest::get(url, CBOR, 4096)).await?;
        match response.status {
            404 | 410 => Ok(None),
            _ => Ok(Some(succeed(response)?.body)),
        }
    }

    /// Write such a file, unless there is one. Returns whether this one is there now.
    async fn write_note(&self, url: String, body: Vec<u8>) -> Result<bool, Failure> {
        let headers = vec![
            ("Content-Type", CBOR.to_owned()),
            ("If-None-Match", "*".to_owned()),
        ];
        let put = PodRequest {
            method: "PUT",
            url,
            headers,
            body,
            max_answer_bytes: 1 << 20,
        };
        let response = self.pod.request(put).await?;
        match response.status {
            409 | 412 => Ok(false),
            _ => Ok(succeed(response).map(|_| true)?),
        }
    }

    /// Who administers a topic, and its epoch.
    async fn learn_about(
        &mut self,
        topic: &TopicId,
    ) -> Result<Option<([u8; PUBLIC_KEY_LEN], Epoch)>, Failure> {
        if let Some(about) = self.topics.get(topic).and_then(|t| t.about) {
            return Ok(Some(about));
        }
        let Some(note) = self.read_note(&self.about(topic)).await? else {
            return Ok(None);
        };
        let limits = WireLimits::handshake_parser_limits();
        let grant = AdmissionGrant::decode(&note, limits)
            .and_then(|grant| grant.verify().map(|()| grant))
            .map_err(|_| ErrorCode::Conflict)?;
        if grant.topic != *topic {
            return Err(ErrorCode::Conflict.into());
        }
        let about = (grant.admin, grant.epoch);
        let new = || Topic::new(Log::default());
        self.topics.entry(*topic).or_insert_with(new).about = Some(about);
        Ok(Some(about))
    }

    async fn open(
        &mut self,
        topic: TopicId,
        epoch: Epoch,
        auth: Option<OpenAuth>,
    ) -> Result<Response, Failure> {
        if let Some(auth) = &auth {
            let good = auth.verify(&self.challenge);
            good.map_err(|_| ErrorCode::BadSignature)?;
            if (auth.grant.topic, auth.grant.epoch) != (topic, epoch) {
                return Err(ErrorCode::EpochMismatch.into());
            }
        }
        let mut about = self.learn_about(&topic).await?;
        if let (None, Some(auth)) = (about, &auth) {
            self.create(&topic, &auth.grant).await?;
            about = self.learn_about(&topic).await?;
        }
        let (admin, its_epoch) = about.ok_or(ErrorCode::NotFound)?;
        if its_epoch != epoch {
            return Err(ErrorCode::EpochMismatch.into());
        }
        if auth.as_ref().is_some_and(|auth| auth.grant.admin != admin) {
            return Err(ErrorCode::NotAdmitted.into());
        }
        let t = self.topics.get_mut(&topic).ok_or(ErrorCode::NotFound)?;
        t.open = true;
        let writer = auth.map(|auth| auth.grant.publisher.unwrap_or(auth.grant.admin));
        t.writer = writer.or(t.writer);
        Ok(Response::Ok)
    }

    /// Make the containers of a topic. The access rules of the pod decide who can.
    async fn create(&self, topic: &TopicId, grant: &AdmissionGrant) -> Result<(), Failure> {
        let url = self.uploads(topic);
        let container = "<http://www.w3.org/ns/ldp#BasicContainer>; rel=\"type\"";
        let put = PodRequest {
            method: "PUT",
            url: url.clone(),
            headers: vec![
                ("Content-Type", "text/turtle".to_owned()),
                ("Link", container.to_owned()),
            ],
            body: Vec::new(),
            max_answer_bytes: 1 << 20,
        };
        let response = self.pod.request(put).await?;
        if !response.succeeded() {
            // It may be there already, from an attempt that ended here.
            let get = PodRequest::get(&url, "text/turtle", LIST_BYTES);
            if !self.pod.request(get).await?.succeeded() {
                return Err(refusal(response.status).into());
            }
        }
        // Last, so that a topic with this file is complete. Somebody else may be faster.
        self.write_note(self.about(topic), grant.encode()).await?;
        Ok(())
    }

    /// Look which files there are.
    async fn list(&mut self, topic: &TopicId) -> Result<(), Failure> {
        let url = self.uploads(topic);
        let mut get = PodRequest::get(&url, "text/turtle", LIST_BYTES);
        let etag = self.topics.get(topic).and_then(|t| t.etag.clone());
        get.headers.extend(etag.map(|etag| ("If-None-Match", etag)));
        let response = self.pod.request(get).await?;
        if response.status == 304 {
            return Ok(());
        }
        let response = succeed(response)?;
        // The names of the topic and of this container.
        let names = web::files(&response.body, &url, 2).map_err(io::Error::other)?;
        if let Some(t) = self.topics.get_mut(topic) {
            t.etag = web::validator(&response);
            if t.log.listed(names) {
                t.restart();
                self.cache.forget(topic);
            }
        }
        Ok(())
    }

    async fn read(&self, topic: &TopicId, name: &str) -> Result<Option<Bundle>, Failure> {
        let url = format!("{}{name}", self.uploads(topic));
        let get = PodRequest::get(&url, CBOR, Bundle::MAX_BYTES);
        let response = self.pod.request(get).await?;
        match response.status {
            // Others may have put anything there, or taken it away.
            403 | 404 | 406 | 410 => Ok(None),
            _ => {
                let bundle = Bundle::decode(&succeed(response)?.body).ok();
                Ok(bundle.filter(|b| b.announcement.as_ref().is_none_or(|a| a.topic == *topic)))
            }
        }
    }

    /// Read some of the files that were not read yet.
    async fn read_some(&mut self, topic: &TopicId) -> Result<(), Failure> {
        let Some(t) = self.topics.get(topic) else {
            return Ok(());
        };
        let names = t.log.next_unread(PARALLEL);
        let bundles = together(names.iter().map(|name| self.read(topic, name))).await;
        let Some(t) = self.topics.get_mut(topic) else {
            return Ok(());
        };
        let mut failure = None;
        for (name, bundle) in names.into_iter().zip(bundles) {
            match bundle {
                Ok(Some(bundle)) => {
                    let epoch = t.about.map(|(_, epoch)| epoch);
                    let bundle = Bundle {
                        announcement: bundle.announcement.filter(|a| Some(a.epoch) == epoch),
                        ..bundle
                    };
                    if let Some(file) = t.log.add(name, &bundle, false) {
                        self.cache.insert((*topic, file), bundle.blocks);
                    }
                }
                Ok(None) => t.log.skip(name),
                Err(e) => failure = failure.or(Some(e)),
            }
        }
        failure.map_or(Ok(()), Err)
    }

    /// Whether the topic was retired. Nobody can take that back.
    async fn look_for_end(&mut self, topic: &TopicId) -> Result<(), Failure> {
        if self.topics.get(topic).is_none_or(|t| t.retired.is_some()) {
            return Ok(());
        }
        let note = self.read_note(&self.retirement(topic)).await?;
        let end = note.and_then(|note| Retirement::decode(&note).ok());
        if let (Some(end), Some(t)) = (end, self.topics.get_mut(topic)) {
            t.retired = (end.topic == *topic).then_some(end.transition_commit);
        }
        Ok(())
    }

    async fn sync(&mut self, topic: TopicId, after: Option<Cursor>) -> Result<Response, Failure> {
        let t = self.opened(&topic)?;
        let start = t.position(after);
        if !t.log.has_unread() && (start == 0 || start == t.log.end()) {
            self.list(&topic).await?;
        }
        // The log may be another one now.
        let start = self.opened(&topic)?.position(after);
        loop {
            let t = self.opened(&topic)?;
            if t.log.end() > start || !t.log.has_unread() {
                break;
            }
            self.read_some(&topic).await?;
        }
        if !self.opened(&topic)?.log.has_unread() {
            self.look_for_end(&topic).await?;
        }
        let most = self.limits.max_ids_per_request;
        let t = self.opened(&topic)?;
        let page = t.log.page(start, most);
        t.told = t.told.map(|told| told.max(page.end));
        Ok(Response::SyncResp {
            events: page.events,
            block_ids: page.blocks,
            cursor: t.cursor(page.end),
            more: page.end < t.log.end() || t.log.has_unread(),
            retired_by: t.retired,
        })
    }

    /// Find blocks by digest: those that there are, the names of those that there are not,
    /// and of those that are too many for one answer.
    async fn find<Id: Copy>(
        &mut self,
        topic: TopicId,
        wanted: Vec<(Id, Option<Digest>)>,
    ) -> Result<(Vec<OpaqueBlock>, Vec<Id>, Vec<Id>), Failure> {
        let room = self.limits.max_message_bytes - self.limits.max_blockless_bytes();
        let room = usize::try_from(room).unwrap_or(usize::MAX);
        let (mut found, mut missing) = (Vec::new(), Vec::new());
        let mut changed = BTreeSet::new();
        let mut left = VecDeque::new();
        let t = self.opened(&topic)?;
        for (id, digest) in wanted {
            let file = digest.and_then(|d| Some((id, d, t.log.file_of(&d)?)));
            match file {
                Some(file) => left.push_back(file),
                None => missing.push(id),
            }
        }
        while found.is_empty() && !left.is_empty() {
            let files: BTreeSet<usize> = left.iter().map(|(_, _, file)| *file).collect();
            let absent = |file: &usize| self.cache.get(&(topic, *file)).is_none();
            let absent: Vec<(usize, String)> = {
                let absent = files.into_iter().filter(absent).take(PARALLEL);
                let named = |file| Some((file, self.topics.get(&topic)?.log.name(file)?));
                absent.filter_map(named).collect()
            };
            let bundles = together(absent.iter().map(|(_, name)| self.read(&topic, name))).await;
            for ((file, _), bundle) in absent.iter().zip(bundles) {
                let blocks = bundle?.map(|b| b.blocks).unwrap_or_default();
                self.cache.insert((topic, *file), blocks);
            }
            let mut size = 0;
            let mut later = VecDeque::new();
            for (id, digest, file) in left {
                let Some(blocks) = self.cache.get(&(topic, file)) else {
                    later.push_back((id, digest, file));
                    continue;
                };
                match blocks.iter().find(|b| b.commit_id().0 == digest) {
                    None => {
                        missing.push(id);
                        changed.insert(file);
                    }
                    Some(block) if found.is_empty() || size + block.bytes().len() <= room => {
                        size += block.bytes().len();
                        found.push(block.clone());
                    }
                    Some(_) => later.push_back((id, digest, file)),
                }
            }
            left = later;
        }
        // They are other files than those that were read before. The next list has them.
        let t = self.opened(&topic)?;
        let changed = changed.into_iter().filter_map(|file| t.log.name(file));
        if t.log.changed(&changed.collect()) {
            t.etag = None;
            t.restart();
            self.cache.forget(&topic);
        }
        Ok((
            found,
            missing,
            left.into_iter().map(|(id, ..)| id).collect(),
        ))
    }

    /// Take blocks for the next announcement. If they are many, write them already.
    async fn stage(
        &mut self,
        topic: TopicId,
        blocks: Vec<OpaqueBlock>,
    ) -> Result<Response, Failure> {
        self.settle(&topic).await?;
        let t = self.writable(&topic)?;
        // The same block can be sent again, and those that arrived before this request was
        // given up are here.
        let mut staged: BTreeSet<Digest> = t.staged.iter().map(|b| b.commit_id().0).collect();
        let count = blocks.len() as u64;
        let mut duplicate = 0;
        for block in blocks {
            let digest = block.commit_id().0;
            let t = self.writable(&topic)?;
            if t.log.file_of(&digest).is_some() || staged.contains(&digest) {
                duplicate += 1;
                continue;
            }
            let size: usize = t.staged.iter().map(|b| b.bytes().len()).sum();
            let full = t.staged.len() >= Bundle::MAX_BLOCKS - 1;
            if !t.staged.is_empty() && (full || size + block.bytes().len() > BUNDLE_BYTES) {
                self.write(&topic, None).await?;
            }
            self.writable(&topic)?.staged.push(block);
            staged.insert(digest);
        }
        Ok(Response::Stored {
            stored: count - duplicate,
            duplicate,
        })
    }

    /// If a file may have arrived that is not known here, look for it.
    async fn settle(&mut self, topic: &TopicId) -> Result<(), Failure> {
        if !self.writable(topic)?.unsure {
            return Ok(());
        }
        self.list(topic).await?;
        while self.writable(topic)?.log.has_unread() {
            self.read_some(topic).await?;
        }
        let t = self.writable(topic)?;
        t.unsure = false;
        let log = &t.log;
        t.staged.retain(|b| log.file_of(&b.commit_id().0).is_none());
        Ok(())
    }

    /// Write a file with the staged blocks and an announcement.
    async fn write(
        &mut self,
        topic: &TopicId,
        announcement: Option<PublishEvent>,
    ) -> Result<(), Failure> {
        let url = self.uploads(topic);
        let t = self.writable(topic)?;
        let log = &t.log;
        let announcement =
            announcement.filter(|a| log.announced(&a.commit, &a.publisher).is_none());
        let bundle = Bundle {
            blocks: t.staged.clone(),
            announcement,
        };
        if bundle.blocks.is_empty() && bundle.announcement.is_none() {
            return Ok(());
        }
        let body = bundle.encode().map_err(|_| ErrorCode::LimitExceeded)?;
        // Readers go through the names in order, so that they mostly see parents first. The
        // second part only keeps two writers from asking for the same name.
        let token = bundle.announcement.as_ref().map(|a| a.commit.0);
        let token = token.or(bundle.blocks.first().map(|b| b.commit_id().0));
        let token = token.unwrap_or_default();
        let slug = format!(
            "{:08}-{:02x}{:02x}{:02x}{:02x}",
            t.log.files(),
            token[0],
            token[1],
            token[2],
            token[3]
        );
        let post = PodRequest {
            method: "POST",
            url,
            headers: vec![("Content-Type", CBOR.to_owned()), ("Slug", slug)],
            body,
            max_answer_bytes: 1 << 20,
        };
        let was_unsure = std::mem::replace(&mut t.unsure, true);
        let response = self.pod.request(post).await?;
        let t = self.writable(topic)?;
        // Any other status than a failure of the server says that nothing was written.
        t.unsure = was_unsure || response.status >= 500;
        let response = succeed(response)?;
        t.staged.clear();
        let name = response.all("location").next().and_then(web::name_of);
        match name {
            Some(name) => {
                if let Some(file) = t.log.add(name, &bundle, true) {
                    self.cache.insert((*topic, file), bundle.blocks);
                }
            }
            // The next list has it.
            None => t.unsure = true,
        }
        Ok(())
    }

    async fn publish(&mut self, event: PublishEvent) -> Result<Response, Failure> {
        let topic = event.topic;
        let t = self.writable(&topic)?;
        if t.about.map(|(_, epoch)| epoch) != Some(event.epoch) {
            return Err(ErrorCode::EpochMismatch.into());
        }
        if t.writer != Some(event.publisher) {
            return Err(ErrorCode::NotAdmitted.into());
        }
        event.verify().map_err(|_| ErrorCode::BadSignature)?;
        self.settle(&topic).await?;
        let t = self.writable(&topic)?;
        let commit = event.commit;
        let is_root = |b: &OpaqueBlock| (b.id(), b.commit_id()) == (event.root_block, commit);
        if t.log.file_of(&commit.0).is_none() && !t.staged.iter().any(is_root) {
            return Err(ErrorCode::NotFound.into());
        }
        self.write(&topic, Some(event.clone())).await?;
        let t = self.writable(&topic)?;
        let position = t.log.announced(&commit, &event.publisher);
        let position = position.unwrap_or(t.log.end());
        Ok(Response::Published {
            commit,
            cursor: t.cursor(position + 1),
        })
    }

    /// As the administrator, mark a topic as retired. Nothing is deleted, see
    /// [`Self::delete_uploads`].
    async fn retire(&mut self, advance: &EpochAdvance) -> Result<Response, Failure> {
        let old = advance.old_topic;
        let about = self.learn_about(&old).await?;
        let (admin, epoch) = about.ok_or(ErrorCode::NotFound)?;
        let good = advance.verify(&admin);
        good.map_err(|_| ErrorCode::BadSignature)?;
        if epoch != advance.old_epoch {
            return Err(ErrorCode::EpochMismatch.into());
        }
        self.look_for_end(&old).await?;
        let retired = |relay: &Self| relay.topics.get(&old).and_then(|t| t.retired);
        if retired(self).is_none() {
            let note = Retirement {
                topic: old,
                transition_commit: advance.transition_commit,
            };
            self.write_note(self.retirement(&old), note.encode())
                .await?;
            self.look_for_end(&old).await?;
        }
        if retired(self) != Some(advance.transition_commit) {
            return Err(ErrorCode::Retired.into());
        }
        Ok(Response::Ok)
    }

    /// Queue what a subscriber was not told yet.
    fn tell(&mut self, topic: &TopicId) {
        let Some(t) = self.topics.get_mut(topic) else {
            return;
        };
        let Some(told) = t.told else {
            return;
        };
        for (at, event) in t.log.news(told) {
            let event = Response::Event {
                announcement: event.clone(),
                cursor: t.cursor(at + 1),
            };
            self.answers.push_back(event.encode(0));
        }
        t.told = Some(t.log.end());
        if let Some(transition_commit) = t.retired {
            t.told = None;
            let retired = Response::TopicRetired {
                topic: *topic,
                transition_commit,
            };
            self.answers.push_back(retired.encode(0));
        }
    }

    /// Look for news on the topics that the client subscribed to.
    async fn look(&mut self) -> Result<(), Failure> {
        let subscribed = self.topics.iter().filter(|(_, t)| t.told.is_some());
        let subscribed: Vec<TopicId> = subscribed.map(|(topic, _)| *topic).collect();
        for topic in subscribed {
            self.list(&topic).await?;
            while self.opened(&topic)?.log.has_unread() {
                self.read_some(&topic).await?;
            }
            self.look_for_end(&topic).await?;
            self.tell(&topic);
        }
        Ok(())
    }
}

impl<P: Pod> AsyncTransport for PodRelay<P> {
    async fn send_frame(&mut self, frame: &[u8]) -> io::Result<()> {
        let request = Request::decode(frame, self.limits.parser_limits());
        self.requests.push_back(request.map_err(io::Error::other)?);
        Ok(())
    }

    async fn next_frame(&mut self) -> io::Result<Option<Vec<u8>>> {
        if self.answers.is_empty() && self.requests.is_empty() {
            let subscribed = self.topics.iter().filter(|(_, t)| t.told.is_some());
            let containers: Vec<String> = subscribed
                .flat_map(|(topic, _)| [self.uploads(topic), self.container(topic)])
                .collect();
            self.pod.news(&containers).await?;
            // A pod that cannot be asked now may be later.
            match self.look().await {
                Ok(()) | Err(Failure::Refused(_)) => {}
                Err(Failure::Io(e)) => return Err(e),
            }
        }
        // A request stays here until it is answered, since this future can be dropped.
        while self.answers.is_empty() {
            let Some((id, request)) = self.requests.front().cloned() else {
                break;
            };
            let response = match self.answer(request).await {
                Ok(response) => response,
                Err(Failure::Refused(code)) => Response::Error(code),
                Err(Failure::Io(e)) => return Err(e),
            };
            self.requests.pop_front();
            self.answers.push_back(response.encode(id));
        }
        Ok(self.answers.pop_front())
    }
}
