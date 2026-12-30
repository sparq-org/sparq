//! Members sync through the pod server of this repository, over HTTP and with its access
//! rules, logins and notifications.

mod common;

use axum::body::Bytes;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use common::*;
use futures_util::StreamExt;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use p256::elliptic_curve::Generate;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use solid_oidc_verifier::config::{StaticJwksProvider, VerifierConfig};
use solid_oidc_verifier::replay::InMemoryReplayStore;
use solid_oidc_verifier::verifier::Verifier;
use sparq_e2ee_ng::epoch::HistoryPolicy;
use sparq_e2ee_ng::ids::TopicId;
use sparq_e2ee_sync::{
    notification_socket, Client, Connection, ConnectionLimits, MemoryStore, Pod, PodRelay,
    PodRequest, PodResponse, SyncReport,
};
use sparq_lws_core::app::{build_router, AppState};
use sparq_lws_core::auth::AuthContext;
use sparq_lws_core::ldp::handler::LdpState;
use sparq_lws_core::store::{CompositeStore, InMemoryBlobStore, InMemorySparqClient, Store as _};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::TcpStream;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const ISSUER: &str = "https://idp.example";
const ADMIN: usize = 0;

fn webid(user: usize) -> String {
    format!("https://id.example/{user}#me")
}

fn encoded(bytes: impl AsRef<[u8]>) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// A key that signs tokens.
struct Key {
    key: SigningKey,
    jwk: Value,
    thumbprint: String,
}

impl Key {
    fn generate() -> Self {
        let key = SigningKey::generate();
        let point = key.verifying_key().to_sec1_point(false);
        let (x, y) = (encoded(point.x().unwrap()), encoded(point.y().unwrap()));
        let canonical = format!(r#"{{"crv":"P-256","kty":"EC","x":"{x}","y":"{y}"}}"#);
        Key {
            key,
            jwk: serde_json::from_str(&canonical).unwrap(),
            thumbprint: encoded(Sha256::digest(canonical)),
        }
    }

    fn token(&self, header: Value, claims: Value) -> String {
        let signed = format!(
            "{}.{}",
            encoded(header.to_string()),
            encoded(claims.to_string())
        );
        let signature: Signature = self.key.sign(signed.as_bytes());
        format!("{signed}.{}", encoded(signature.to_bytes()))
    }
}

struct Server {
    base: String,
    issuer: Key,
}

/// A server whose owner is the administrator of the branch.
async fn serve() -> Server {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let issuer = Key::generate();
    let config = VerifierConfig::new(vec![ISSUER.to_owned()], &base);
    let replay = InMemoryReplayStore::with_window(config.replay_ttl());
    let jwk = serde_json::from_value(issuer.jwk.clone()).unwrap();
    let jwks = StaticJwksProvider::new().with_issuer(ISSUER.to_owned(), vec![jwk]);
    let verifier = Verifier::new(config, jwks, replay).unwrap();
    let store = CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
    let rules = Rules::new(&format!("{base}/"));
    store
        .write(
            &format!("{base}/.acl"),
            Bytes::from(rules.turtle()),
            "text/turtle",
        )
        .await
        .unwrap();
    let app = build_router(AppState {
        auth: Arc::new(AuthContext::new(verifier, base.clone())),
        ldp: Arc::new(LdpState::new(store, base.clone())),
        identity: None,
        cors: Default::default(),
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Server { base, issuer }
}

/// The access rules of a container, as the README describes them.
struct Rules {
    container: String,
    /// Who may do what, to the container and whether also to all that is in it.
    rules: Vec<(usize, &'static str, bool)>,
}

impl Rules {
    fn new(container: &str) -> Self {
        Rules {
            container: container.to_owned(),
            rules: vec![(ADMIN, "Read, acl:Write, acl:Control", true)],
        }
    }

    fn allow(mut self, users: &[usize], mode: &'static str, all_in_it: bool) -> Self {
        self.rules
            .extend(users.iter().map(|user| (*user, mode, all_in_it)));
        self
    }

    fn turtle(&self) -> String {
        let mut turtle = "@prefix acl: <http://www.w3.org/ns/auth/acl#>.\n".to_owned();
        for (n, (user, mode, all_in_it)) in self.rules.iter().enumerate() {
            let container = &self.container;
            let default = match all_in_it {
                true => format!("acl:default <{container}>;"),
                false => String::new(),
            };
            turtle.push_str(&format!(
                "<#r{n}> a acl:Authorization; acl:agent <{}>; acl:accessTo <{container}>; \
                 {default} acl:mode acl:{mode}.\n",
                webid(*user)
            ));
        }
        turtle
    }
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// The HTTP client of one user.
struct Login<'a> {
    server: &'a Server,
    http: reqwest::Client,
    key: Key,
    user: usize,
    proofs: Cell<u64>,
    sockets: RefCell<BTreeMap<String, Socket>>,
}

impl Server {
    fn login(&self, user: usize) -> Login<'_> {
        Login {
            server: self,
            http: reqwest::Client::builder().no_proxy().build().unwrap(),
            key: Key::generate(),
            user,
            proofs: Cell::new(0),
            sockets: RefCell::default(),
        }
    }

    fn topics(&self) -> String {
        format!("{}/shared/notes/", self.base)
    }

    fn relay(&self, user: usize) -> PodRelay<Login<'_>> {
        PodRelay::new(self.login(user), &self.topics()).unwrap()
    }

    async fn connect(&self, user: usize) -> Connection<PodRelay<Login<'_>>> {
        let limits = ConnectionLimits::default();
        let link = Connection::open_async(self.relay(user), limits).await;
        link.unwrap()
    }

    async fn sync(&self, client: &Member, user: usize) -> SyncReport {
        let mut link = self.connect(user).await;
        let synced = Client::sync_async(client, &mut link, NOW).await;
        synced.unwrap()
    }

    /// Let the administrator give members access to a topic.
    async fn share(&self, topic: &TopicId, publishers: &[usize], readers: &[usize]) {
        let relay = self.relay(ADMIN);
        let (container, uploads) = (relay.container(topic), relay.uploads(topic));
        let read = |container| {
            let rules = Rules::new(container).allow(publishers, "Read", true);
            rules.allow(readers, "Read", true)
        };
        let rules = [
            read(&container),
            read(&uploads).allow(publishers, "Append", false),
        ];
        for rules in rules {
            let acl = format!("{}.acl", rules.container);
            let status = send(relay.pod(), "PUT", &acl, "text/turtle", rules.turtle()).await;
            assert!((200..300).contains(&status), "{status}");
        }
    }
}

/// Send a request, and return the status.
async fn send(
    pod: &Login<'_>,
    method: &'static str,
    url: &str,
    content: &str,
    body: String,
) -> u16 {
    let request = PodRequest {
        method,
        url: url.to_owned(),
        headers: vec![("Content-Type", content.to_owned())],
        body: body.into_bytes(),
        max_answer_bytes: 1 << 20,
    };
    pod.request(request).await.unwrap().status
}

impl Pod for Login<'_> {
    async fn request(&self, request: PodRequest) -> io::Result<PodResponse> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let now = now.as_secs();
        let user = webid(self.user);
        let access = self.server.issuer.token(
            json!({ "alg": "ES256", "typ": "at+jwt" }),
            json!({
                "iss": ISSUER, "sub": user, "webid": user, "aud": self.server.base,
                "client_id": "notes", "cnf": { "jkt": self.key.thumbprint },
                "jti": format!("{}", self.proofs.get()), "iat": now, "exp": now + 300,
            }),
        );
        self.proofs.set(self.proofs.get() + 1);
        let proof = self.key.token(
            json!({ "alg": "ES256", "typ": "dpop+jwt", "jwk": self.key.jwk }),
            json!({
                "htm": request.method, "htu": request.url, "iat": now,
                "jti": format!("{}-{}", self.key.thumbprint, self.proofs.get()),
                "ath": encoded(Sha256::digest(&access)),
            }),
        );
        let method = reqwest::Method::from_bytes(request.method.as_bytes()).unwrap();
        let mut sent = self
            .http
            .request(method, &request.url)
            .header("Authorization", format!("DPoP {access}"))
            .header("DPoP", proof)
            .body(request.body);
        for (name, value) in request.headers {
            sent = sent.header(name, value);
        }
        let answer = sent.send().await.map_err(io::Error::other)?;
        let headers = answer.headers().iter();
        let headers = headers.map(|(n, v)| (n.to_string(), v.to_str().unwrap().to_owned()));
        let (status, headers) = (answer.status().as_u16(), headers.collect());
        let body = answer.bytes().await.map_err(io::Error::other)?.to_vec();
        assert!(body.len() <= request.max_answer_bytes);
        Ok(PodResponse {
            status,
            headers,
            body,
        })
    }

    /// Wait for a message on one of the sockets.
    async fn news(&self, containers: &[String]) -> io::Result<()> {
        for container in containers {
            if !self.sockets.borrow().contains_key(container) {
                let address = notification_socket(self, container).await?;
                let address = address.expect("the server offers sockets");
                let (socket, _) = tokio_tungstenite::connect_async(address).await.unwrap();
                self.sockets.borrow_mut().insert(container.clone(), socket);
                // Something may have changed before the socket was open.
                return Ok(());
            }
        }
        let mut sockets = std::mem::take(&mut *self.sockets.borrow_mut());
        let messages = sockets.values_mut().map(StreamExt::next);
        let first = futures_util::future::select_all(messages);
        let news = tokio::time::timeout(Duration::from_secs(20), first).await;
        assert!(news.expect("no message").0.unwrap().is_ok());
        *self.sockets.borrow_mut() = sockets;
        Ok(())
    }
}

type Member = RefCell<Client<MemoryStore>>;

fn add(client: &Member, s: u64) {
    insert(&mut client.borrow_mut(), s, s);
}

fn assert_same(world: &World, members: &[&Member], subjects: &[u64]) {
    for member in members {
        assert_eq!(rows(&member.borrow()), expected_rows(world, subjects));
    }
}

#[tokio::test]
async fn members_sync_through_the_pod_server() {
    let server = serve().await;
    let mut world = World::new(3);
    let [a, b, c] = [0, 1, 2].map(|who| RefCell::new(world.client(who)));
    let first = world.topic(0);
    add(&a, 1);
    // Nobody but the administrator can begin.
    assert!(!server.sync(&b, 1).await.complete);
    assert!(server.sync(&a, 0).await.complete);
    assert!(!server.sync(&b, 1).await.complete, "without access");
    server.share(&first, &[1, 2], &[]).await;

    let mut link = server.connect(1).await;
    let synced = Client::sync_async(&b, &mut link, NOW).await.unwrap();
    assert!(synced.complete);
    assert_same(&world, &[&a, &b], &[1]);
    for s in 2..=20 {
        add(&b, s);
    }
    assert!(server.sync(&b, 1).await.complete);
    assert!(server.sync(&c, 2).await.complete);
    // The member hears of the edit of another.
    let hears = tokio::time::timeout(Duration::from_secs(60), async {
        while !link.wait_async().await.unwrap() {}
    });
    hears.await.expect("nothing heard");
    let all: Vec<u64> = (1..=20).collect();
    assert_same(&world, &[&b, &c], &all);

    // A publisher can add files, but not change or delete any, and has no access to
    // anything outside of the topic.
    let relay = server.relay(1);
    let (pod, uploads) = (relay.pod(), relay.uploads(&first));
    let get = |url: String| PodRequest {
        method: "GET",
        url,
        headers: vec![("Accept", "text/turtle".to_owned())],
        body: Vec::new(),
        max_answer_bytes: 1 << 20,
    };
    let list = pod.request(get(uploads.clone())).await.unwrap().body;
    let list = String::from_utf8(list).unwrap();
    let file = list
        .split(['<', '>', '"'])
        .find(|part| part.contains("00000000-"));
    let file = file.expect("a name that the relay asked for");
    let file = format!(
        "{uploads}{}",
        &file[file.rfind('/').map_or(0, |at| at + 1)..]
    );
    let container = relay.container(&first);
    for (method, url) in [
        ("PUT", &file),
        ("DELETE", &file),
        ("PUT", &format!("{container}retired")),
        ("PUT", &format!("{container}.acl")),
        ("POST", &server.topics()),
    ] {
        let status = send(pod, method, url, "text/turtle", String::new()).await;
        assert_eq!(status, 403, "{method} {url}");
    }
    let above = pod.request(get(server.topics())).await.unwrap();
    assert_eq!(above.status, 403);

    // Member 2 is removed: the next topic is not shared with it.
    assert!(server.sync(&a, 0).await.complete);
    let next = world.add_epoch(1);
    let policy = HistoryPolicy::HistoryRekeyed;
    world
        .begin(&mut a.borrow_mut(), next, &[0, 1], policy)
        .unwrap();
    assert!(server.sync(&a, 0).await.complete);
    server.share(&world.topic(next), &[1], &[]).await;
    let ended = tokio::time::timeout(Duration::from_secs(60), async {
        while !b.borrow().gaps().epoch_closed {
            link.wait_async().await.unwrap();
            Client::sync_async(&b, &mut link, NOW).await.unwrap();
        }
    });
    ended.await.expect("the end of the epoch was not heard");
    b.borrow_mut().import(&world.publisher(next, 1)).unwrap();
    assert!(server.sync(&b, 1).await.complete);
    add(&b, 21);
    assert!(server.sync(&b, 1).await.complete);
    assert!(server.sync(&a, 0).await.complete);
    let all: Vec<u64> = (1..=21).collect();
    assert_same(&world, &[&a, &b], &all);
    add(&c, 22);
    let report = server.sync(&c, 2).await;
    assert!(report.published.is_empty() && report.gaps.epoch_closed);

    // The administrator deletes the old uploads, and can still sync.
    let relay = server.relay(ADMIN);
    relay.delete_uploads(&first).await.unwrap();
    let list = relay.pod().request(get(uploads)).await.unwrap().body;
    assert!(!String::from_utf8(list).unwrap().contains("contains"));
    assert!(server.sync(&a, 0).await.complete);
    assert_same(&world, &[&a], &all);
}
