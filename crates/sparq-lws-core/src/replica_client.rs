//! Private writer client. A transport failure can be retried. A response
//! contradicting the configured store or history stops this replica.

use super::{wire, Shipping};
use reqwest::{redirect, Client, RequestBuilder, Response, StatusCode};
use sparq_core::shipping::Position;
use std::{io, time::Duration};
use url::Url;

pub(super) enum Failure {
    Retry,
    Timeout,
    /// The writer no longer has what was asked for.
    Gone,
    Stop(&'static str),
}

impl From<reqwest::Error> for Failure {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else {
            Self::Retry
        }
    }
}

pub(super) struct Writer {
    http: Client,
    origin: Url,
    token: String,
    name: Option<String>,
    fingerprint: String,
    replay: String,
    wait: Duration,
    required_delay: Duration,
}

impl Writer {
    pub(super) fn new(
        settings: &Shipping,
        fingerprint: String,
        deadline: Duration,
    ) -> io::Result<Self> {
        let replica = settings
            .replica
            .as_ref()
            .ok_or_else(|| super::invalid("missing writer origin"))?;
        let replay = settings
            .replay_id
            .get()
            .ok_or_else(|| super::invalid("missing shared replay store"))?;
        let mut builder = Client::builder()
            .redirect(redirect::Policy::none())
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .read_timeout(Duration::from_secs(30));
        for root in &replica.roots {
            builder = builder.add_root_certificate(root.clone());
        }
        let http = builder.build().map_err(io::Error::other)?;
        Ok(Self {
            http,
            origin: replica.origin.clone(),
            token: settings.token.clone(),
            name: replica.name.clone(),
            fingerprint,
            replay: replay.clone(),
            wait: replica.wait,
            required_delay: replica
                .wait
                .checked_add(deadline)
                .ok_or_else(|| super::invalid("replica wait and query deadline are too large"))?,
        })
    }

    fn request(&self, path: &str) -> RequestBuilder {
        let mut url = self.origin.clone();
        url.set_path(path);
        self.http.post(url).bearer_auth(&self.token)
    }

    pub(super) async fn head(&self) -> Result<Position, Failure> {
        self.state()
            .await?
            .position
            .parse()
            .map_err(|_| Failure::Stop("invalid writer position"))
    }

    /// The newest snapshot, if the writer still has every entry after it.
    pub(super) async fn latest_image(&self) -> Result<Option<String>, Failure> {
        let image = self.state().await?.latest_image;
        Ok(image.filter(|i| i.resumable).map(|i| i.timestamp))
    }

    async fn state(&self) -> Result<wire::Head, Failure> {
        let reply = self.request(wire::HEAD).timeout(self.wait).send().await?;
        if reply.status() != StatusCode::OK {
            return Err(status(reply.status()));
        }
        let head: wire::Head = serde_json::from_slice(&limited(reply, 16 * 1024).await?)
            .map_err(|_| Failure::Stop("invalid writer head"))?;
        if head.fingerprint != self.fingerprint {
            return Err(Failure::Stop("writer store fingerprint differs"));
        }
        if head.replay_id.as_ref() != Some(&self.replay) {
            return Err(Failure::Stop("writer replay store differs"));
        }
        if Duration::from_secs(head.reclaim_delay_secs) <= self.required_delay {
            return Err(Failure::Stop(
                "writer reclaim delay must exceed replica wait plus query deadline",
            ));
        }
        Ok(head)
    }

    /// The stream of the snapshot `timestamp` from `offset` on.
    pub(super) async fn image(&self, timestamp: &str, offset: u64) -> Result<Response, Failure> {
        let ask = wire::Download {
            timestamp: timestamp.to_owned(),
            offset,
        };
        let reply = self.request(wire::IMAGE).json(&ask).send().await?;
        self.from_this_store(reply)
    }

    pub(super) async fn pull(&self, after: Position) -> Result<Option<Vec<u8>>, Failure> {
        let mut request = self.request(wire::FEED).json(&wire::Cursor::from(after));
        if let Some(name) = &self.name {
            request = request.header(wire::REPLICA, name);
        }
        let reply = request.send().await?;
        if reply.status() == StatusCode::NO_CONTENT {
            return Ok(None);
        }
        let reply = self.from_this_store(reply)?;
        // The batching target is soft for one large journal entry. The
        // SPQSHIP1 length field bounds a single entry (including framing).
        limited(reply, u64::from(u32::MAX) + 20).await.map(Some)
    }

    fn from_this_store(&self, reply: Response) -> Result<Response, Failure> {
        if reply.status() != StatusCode::OK {
            return Err(status(reply.status()));
        }
        if reply.headers().get(wire::FINGERPRINT).map(|v| v.as_bytes())
            != Some(self.fingerprint.as_bytes())
        {
            return Err(Failure::Stop("feed store fingerprint differs"));
        }
        Ok(reply)
    }
}

fn status(code: StatusCode) -> Failure {
    match code {
        StatusCode::REQUEST_TIMEOUT => Failure::Timeout,
        StatusCode::CONFLICT => Failure::Stop("writer rejected replica history (409)"),
        StatusCode::GONE => Failure::Gone,
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            Failure::Stop("writer refused the shipping token")
        }
        _ if code.is_server_error() || code == StatusCode::TOO_MANY_REQUESTS => Failure::Retry,
        _ => Failure::Stop("unexpected response from writer"),
    }
}

async fn limited(mut reply: Response, limit: u64) -> Result<Vec<u8>, Failure> {
    if reply.content_length().is_some_and(|n| n > limit) {
        return Err(Failure::Stop("writer response too large"));
    }
    let mut body = Vec::new();
    while let Some(chunk) = reply.chunk().await? {
        if chunk.len() as u64 > limit - body.len() as u64 || body.try_reserve(chunk.len()).is_err()
        {
            return Err(Failure::Stop("writer response too large"));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
