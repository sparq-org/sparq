//! A loopback relay with independent switches for the private routes.
//! It can hold an answer after the writer has sampled its published head,
//! or forward the next request to a writer restarted on a different port.

use super::*;
use axum::{
    body::to_bytes,
    extract::Request,
    response::{IntoResponse, Response as Reply},
};
use std::sync::{Mutex, RwLock};
use tokio::sync::{oneshot, watch};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mode {
    Pass,
    Pause,
    Error(StatusCode),
    Corrupt,
    NoFingerprint,
}

struct Hold {
    sampled: oneshot::Sender<()>,
    release: oneshot::Receiver<()>,
}

pub(super) struct Pending {
    pub sampled: oneshot::Receiver<()>,
    pub release: oneshot::Sender<()>,
}

struct Routes {
    target: RwLock<String>,
    http: Client,
    head: watch::Sender<Mode>,
    feed: watch::Sender<Mode>,
    image: watch::Sender<Mode>,
    /// After how many bytes the next downloads break off.
    cuts: Mutex<std::collections::VecDeque<usize>>,
    /// The body of each download request.
    downloads: Mutex<Vec<serde_json::Value>>,
    hold: Mutex<Option<Hold>>,
    polls: watch::Sender<usize>,
    heads: watch::Sender<usize>,
}

pub(super) struct Relay {
    routes: Arc<Routes>,
    listener: Listener,
}

impl Relay {
    pub async fn start(site: &Site, writer: &Server) -> Self {
        let routes = Arc::new(Routes {
            target: RwLock::new(writer.listener.url.clone()),
            http: site.http.clone(),
            head: watch::channel(Mode::Pass).0,
            feed: watch::channel(Mode::Pass).0,
            image: watch::channel(Mode::Pass).0,
            cuts: Mutex::default(),
            downloads: Mutex::default(),
            hold: Mutex::default(),
            polls: watch::channel(0).0,
            heads: watch::channel(0).0,
        });
        let r = routes.clone();
        let app = Router::new().fallback(move |req: Request| r.clone().handle(req));
        let drain = Drain::new(None).unwrap();
        drain.ready(|| None);
        Self {
            listener: Listener::start(app, drain).await,
            routes,
        }
    }

    pub fn url(&self) -> &str {
        &self.listener.url
    }

    pub async fn stop(self) {
        self.feed(Mode::Pass);
        self.head(Mode::Pass);
        self.image(Mode::Pass);
        self.listener.stop().await;
    }

    pub fn target(&self, server: &Server) {
        *self.routes.target.write().unwrap() = server.listener.url.clone();
    }

    pub fn feed(&self, mode: Mode) {
        self.routes.feed.send_replace(mode);
    }

    pub fn head(&self, mode: Mode) {
        self.routes.head.send_replace(mode);
    }

    pub fn image(&self, mode: Mode) {
        self.routes.image.send_replace(mode);
    }

    pub fn cut_downloads(&self, after: &[usize]) {
        self.routes.cuts.lock().unwrap().extend(after);
    }

    pub fn downloads(&self) -> Vec<serde_json::Value> {
        self.routes.downloads.lock().unwrap().clone()
    }

    pub fn hold_next_answer(&self) -> Pending {
        let (sampled, ready) = oneshot::channel();
        let (resume, release) = oneshot::channel();
        assert!(self
            .routes
            .hold
            .lock()
            .unwrap()
            .replace(Hold { sampled, release })
            .is_none());
        Pending {
            sampled: ready,
            release: resume,
        }
    }

    pub async fn polling(&self) {
        timeout(Duration::from_secs(5), async {
            self.routes
                .polls
                .subscribe()
                .wait_for(|n| *n > 0)
                .await
                .unwrap();
        })
        .await
        .expect("replica never sent a feed request");
    }

    pub fn head_count(&self) -> usize {
        *self.routes.heads.borrow()
    }

    pub async fn after(&self, count: usize) {
        timeout(Duration::from_secs(3), async {
            self.routes
                .heads
                .subscribe()
                .wait_for(|n| *n > count)
                .await
                .unwrap();
        })
        .await
        .expect("missing fresh head request");
    }
}

impl Routes {
    async fn handle(self: Arc<Self>, req: Request) -> Reply {
        assert_eq!(req.method(), Method::POST);
        let path = req.uri().path().to_owned();
        let gate = match path.as_str() {
            HEAD => {
                self.heads.send_modify(|n| *n += 1);
                &self.head
            }
            FEED => {
                self.polls.send_modify(|n| *n += 1);
                &self.feed
            }
            IMAGE => &self.image,
            _ => return StatusCode::NOT_FOUND.into_response(),
        };
        let mut control = gate.subscribe();
        if let Mode::Error(code) = *control.wait_for(|v| *v != Mode::Pause).await.unwrap() {
            return code.into_response();
        }
        let target = self.target.read().unwrap().clone();
        let mut request = self
            .http
            .post(format!("{target}{path}"))
            .header("authorization", req.headers()["authorization"].clone())
            .header("content-type", "application/json");
        if let Some(name) = req.headers().get("x-sparq-replica") {
            request = request.header("x-sparq-replica", name.clone());
        }
        let ask = to_bytes(req.into_body(), 4096).await.unwrap();
        if path == IMAGE {
            let ask = serde_json::from_slice(&ask).unwrap();
            self.downloads.lock().unwrap().push(ask);
        }
        let request = request.body(ask);
        let Ok(reply) = request.send().await else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        let mut result = axum::http::Response::builder().status(reply.status());
        for key in ["content-type", "x-sparq-store"] {
            if key == "x-sparq-store" && *control.borrow() == Mode::NoFingerprint {
                continue;
            }
            if let Some(value) = reply.headers().get(key) {
                result = result.header(key, value.clone());
            }
        }
        let mut bytes = reply.bytes().await.unwrap().to_vec();
        if path == HEAD {
            let frozen = self.hold.lock().unwrap().take();
            if let Some(frozen) = frozen {
                let _ = frozen.sampled.send(());
                let _ = frozen.release.await;
            }
        }
        // A feed long poll may have started before the pause.
        match *control.wait_for(|v| *v != Mode::Pause).await.unwrap() {
            Mode::Error(code) => return code.into_response(),
            // The end of a snapshot stream is its number of entries, the start its format.
            Mode::Corrupt if path == IMAGE => {
                let middle = bytes.len() / 2;
                bytes[middle] ^= 1;
            }
            Mode::Corrupt if !bytes.is_empty() => bytes[0] ^= 1,
            _ => {}
        }
        if path == IMAGE {
            if let Some(cut) = self.cuts.lock().unwrap().pop_front() {
                bytes.truncate(cut);
                // Let the first part leave before the connection breaks.
                let parts = futures_util::stream::unfold(Some(bytes), |part| async move {
                    if let Some(bytes) = part {
                        return Some((Ok(Bytes::from(bytes)), None));
                    }
                    sleep(Duration::from_millis(50)).await;
                    Some((Err(io::Error::other("cut off")), None))
                });
                return result.body(axum::body::Body::from_stream(parts)).unwrap();
            }
        }
        result.body(axum::body::Body::from(bytes)).unwrap()
    }
}
