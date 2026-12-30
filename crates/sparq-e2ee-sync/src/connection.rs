//! Request and answer over one connection to an untrusted broker.

use crate::Error;
use sparq_e2ee_ng::broker_protocol::{
    BrokerClient, BrokerTransport, Cursor, ErrorCode, Incoming, OpaqueBlock, Request, Response,
};
use sparq_e2ee_ng::error::{Error as NgError, Result as NgResult};
use sparq_e2ee_ng::ids::{BlockId, CommitId, LogId, TopicId};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::future::Future;
use std::io;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

/// A framed connection to a broker for callers that must not block, such as a page in a
/// browser. Every [`BrokerTransport`] is one, too.
///
/// A future may be dropped before it is done. No frame may get lost then that a later
/// call could still have returned, and the connection must go on or fail.
pub trait AsyncTransport {
    /// Hand one frame to the transport, as [`BrokerTransport::send`] does.
    fn send_frame(&mut self, frame: &[u8]) -> impl Future<Output = io::Result<()>>;

    /// The next frame from the broker. `None` means that none arrived in the time this
    /// transport waits; an error means that the connection is gone.
    fn next_frame(&mut self) -> impl Future<Output = io::Result<Option<Vec<u8>>>>;
}

impl<T: BrokerTransport> AsyncTransport for T {
    async fn send_frame(&mut self, frame: &[u8]) -> io::Result<()> {
        self.send(frame)
    }
    async fn next_frame(&mut self) -> io::Result<Option<Vec<u8>>> {
        self.recv()
    }
}

/// Run a future over a [`BrokerTransport`]. That blocks instead of waiting, so the
/// future is done when it was polled once, unless the store has to be waited for.
pub(crate) fn finish<R>(future: impl Future<Output = Result<R, Error>>) -> Result<R, Error> {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(output) => output,
        Poll::Pending => Err(Error::StoreIo(io::Error::new(
            io::ErrorKind::WouldBlock,
            "this store needs `sync_async`",
        ))),
    }
}

/// Patience with a broker and its transport.
#[derive(Debug, Clone, Copy)]
pub struct ConnectionLimits {
    /// The largest frame accepted from the broker.
    pub max_frame_bytes: u64,
    /// How often a request is sent before the connection counts as lost.
    pub attempts: u32,
    /// Most frames read while waiting for one answer.
    pub max_frames_per_answer: u32,
    /// Most requests in one [`Client::sync`](crate::Client::sync). It then stops,
    /// and the next call goes on from there.
    pub max_requests_per_sync: u32,
}

impl Default for ConnectionLimits {
    fn default() -> Self {
        ConnectionLimits {
            max_frame_bytes: 16 << 20,
            attempts: 8,
            max_frames_per_answer: 4096,
            max_requests_per_sync: 1 << 16,
        }
    }
}

/// What the broker said about one topic on this connection.
#[derive(Debug, Default)]
pub(crate) struct Remote {
    /// Whether the broker let us open it.
    pub(crate) opened: bool,
    /// Why it takes no uploads from us, if so.
    pub(crate) no_uploads: Option<ErrorCode>,
    pub(crate) subscribed: bool,
    pub(crate) pinned: bool,
    pub(crate) cursor: Option<Cursor>,
    /// Blocks and announcements in the current log.
    pub(crate) blocks: HashSet<BlockId>,
    pub(crate) announced: HashSet<CommitId>,
    pub(crate) retired: bool,
}

impl Remote {
    /// Forget what was listed if the broker started another log.
    pub(crate) fn follow_log(&mut self, log: LogId) {
        if self.cursor.is_none_or(|c| c.log != log) {
            self.blocks.clear();
            self.announced.clear();
        }
    }
}

/// One connection to a broker. After an error other than [`Error::Refused`] drop
/// it and open another one over a new transport; nothing is lost.
#[derive(Debug)]
pub struct Connection<T> {
    link: T,
    client: BrokerClient,
    limits: ConnectionLimits,
    pub(crate) remotes: BTreeMap<TopicId, Remote>,
    requests_left: u32,
    news: bool,
}

impl<T: BrokerTransport> Connection<T> {
    /// Negotiate with the broker at the other end of `link`.
    pub fn open(link: T, limits: ConnectionLimits) -> Result<Self, Error> {
        finish(Self::open_async(link, limits))
    }

    /// Wait for the transport once, and say whether something was announced or
    /// retired since the last [`Client::sync`](crate::Client::sync), which is what
    /// to call then. The broker may stay silent, so sync from time to time anyway.
    pub fn wait(&mut self) -> Result<bool, Error> {
        finish(self.wait_async())
    }
}

impl<T: AsyncTransport> Connection<T> {
    /// [`Self::open`] without blocking.
    pub async fn open_async(link: T, limits: ConnectionLimits) -> Result<Self, Error> {
        let mut connection = Connection {
            link,
            client: BrokerClient::new(limits.max_frame_bytes),
            limits,
            remotes: BTreeMap::new(),
            requests_left: limits.max_requests_per_sync,
            news: false,
        };
        match connection.ask(|c| Ok(c.hello())).await? {
            Response::HelloAck(_) => Ok(connection),
            _ => Err(unexpected()),
        }
    }

    /// The transport that this connection was opened with.
    pub fn transport(&self) -> &T {
        &self.link
    }

    /// [`Self::wait`] without blocking. The future may be dropped to do something else.
    pub async fn wait_async(&mut self) -> Result<bool, Error> {
        if !self.news {
            if let Some(frame) = self.link.next_frame().await.map_err(Error::Transport)? {
                self.receive(&frame)?;
            }
        }
        Ok(self.news)
    }

    /// A new call of `sync` begins.
    pub(crate) fn begin(&mut self) {
        self.requests_left = self.limits.max_requests_per_sync;
        self.news = false;
    }

    fn receive(&mut self, frame: &[u8]) -> Result<Incoming, Error> {
        let incoming = self.client.receive(frame)?;
        self.news |= matches!(
            incoming,
            Incoming::Event { .. } | Incoming::TopicRetired { .. }
        );
        Ok(incoming)
    }

    /// Send a request until it is answered; every request may be repeated.
    pub(crate) async fn ask(
        &mut self,
        make: impl Fn(&mut BrokerClient) -> NgResult<(u64, Vec<u8>)>,
    ) -> Result<Response, Error> {
        self.requests_left = self.requests_left.checked_sub(1).ok_or(Error::Paused)?;
        for _ in 0..self.limits.attempts {
            let (id, frame) = make(&mut self.client)?;
            let sent = self.link.send_frame(&frame).await;
            sent.map_err(Error::Transport)?;
            for _ in 0..self.limits.max_frames_per_answer {
                let frame = self.link.next_frame().await;
                let Some(frame) = frame.map_err(Error::Transport)? else {
                    break;
                };
                match self.receive(&frame)? {
                    Incoming::Reply {
                        request_id,
                        response,
                    } if request_id == id => {
                        return match response {
                            Response::Error(code) => Err(Error::Refused(code)),
                            response => Ok(response),
                        }
                    }
                    _ => {}
                }
            }
            self.client.abandon(id);
        }
        Err(Error::Transport(io::ErrorKind::TimedOut.into()))
    }

    pub(crate) async fn request(&mut self, request: &Request) -> Result<Response, Error> {
        self.ask(|c| c.request(request)).await
    }

    /// Make room for other topics.
    pub(crate) async fn close_topics(&mut self) -> Result<(), Error> {
        let opened = self.remotes.iter().filter(|(_, remote)| remote.opened);
        for topic in opened.map(|(topic, _)| *topic).collect::<Vec<_>>() {
            self.request(&Request::TopicUnsub { topic }).await?;
            if let Some(remote) = self.remotes.get_mut(&topic) {
                (remote.opened, remote.subscribed) = (false, false);
            }
        }
        Ok(())
    }

    fn max_ids(&self) -> usize {
        let limits = self.client.session().map(|s| s.limits.max_ids_per_request);
        limits.map_or(1, |n| usize::try_from(n).unwrap_or(usize::MAX).max(1))
    }

    /// Fetch blocks. Returns those the broker has.
    pub(crate) async fn blocks(
        &mut self,
        topic: TopicId,
        ids: Vec<BlockId>,
        sink: impl FnMut(OpaqueBlock),
    ) -> Result<(), Error> {
        self.fetch(
            ids,
            sink,
            |ids| Request::BlocksGet { topic, ids },
            |response| match response {
                Response::Blocks {
                    found, deferred, ..
                } => Some((found, deferred)),
                _ => None,
            },
        )
        .await
    }

    /// Fetch the blocks with these digests.
    pub(crate) async fn by_digest(
        &mut self,
        topic: TopicId,
        digests: Vec<CommitId>,
        sink: impl FnMut(OpaqueBlock),
    ) -> Result<(), Error> {
        let make = |commits| Request::CommitGet { topic, commits };
        self.fetch(digests, sink, make, |response| match response {
            Response::Commits {
                found, deferred, ..
            } => Some((found, deferred)),
            _ => None,
        })
        .await
    }

    async fn fetch<Id: Ord + Copy>(
        &mut self,
        ids: Vec<Id>,
        mut sink: impl FnMut(OpaqueBlock),
        make: impl Fn(Vec<Id>) -> Request,
        parts: impl Fn(Response) -> Option<(Vec<OpaqueBlock>, Vec<Id>)>,
    ) -> Result<(), Error> {
        let mut left: BTreeSet<Id> = ids.into_iter().collect();
        while !left.is_empty() {
            let chunk: Vec<Id> = left.iter().take(self.max_ids()).copied().collect();
            chunk.iter().for_each(|id| {
                left.remove(id);
            });
            let answer = self.request(&make(chunk)).await?;
            let (found, deferred) = parts(answer).ok_or_else(unexpected)?;
            found.into_iter().for_each(&mut sink);
            left.extend(deferred);
        }
        Ok(())
    }

    /// Upload blocks in as few requests as the broker allows.
    pub(crate) async fn put(
        &mut self,
        topic: TopicId,
        blocks: Vec<OpaqueBlock>,
    ) -> Result<(), Error> {
        let session = self.client.session().ok_or_else(unexpected)?;
        let max_bytes = session.limits.max_message_bytes.saturating_sub(1024);
        let max_ids = self.max_ids();
        let mut blocks = blocks.into_iter().peekable();
        while blocks.peek().is_some() {
            let (mut batch, mut bytes) = (Vec::new(), 0u64);
            while let Some(block) = blocks.peek() {
                // A byte string has a head of at most nine bytes.
                bytes = bytes.saturating_add(block.bytes().len() as u64 + 9);
                if !batch.is_empty() && (bytes > max_bytes || batch.len() >= max_ids) {
                    break;
                }
                batch.extend(blocks.next());
            }
            let request = Request::BlocksPut {
                topic,
                blocks: batch,
            };
            self.request(&request).await?;
        }
        Ok(())
    }
}

/// An answer of a kind that [`BrokerClient`] does not let through.
pub(crate) fn unexpected() -> Error {
    Error::Protocol(NgError::Schema("answer does not fit its request"))
}

/// Whether a refusal concerns one topic only, so that others are worth a try.
pub(crate) fn is_local(code: ErrorCode) -> bool {
    !matches!(
        code,
        ErrorCode::RateLimited
            | ErrorCode::Protocol
            | ErrorCode::NotNegotiated
            | ErrorCode::Unsupported
    )
}
