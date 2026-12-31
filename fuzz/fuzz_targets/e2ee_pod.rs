// Encrypted sync over a Solid pod that answers as it likes. #2625.
//
// Whatever the pod says, each request goes to the topic that it is about, and each frame gets
// an answer unless the connection breaks. When the pod did as it was told, a member who comes
// later finds everything that was published.
//
// The first byte says what the rest is:
//   i  an index that was stored
//   n  the answers of a pod that is asked for its notifications
//   otherwise, requests of two members, and in between what the pod answers
#![no_main]

use libfuzzer_sys::fuzz_target;
use sparq_e2ee_ng::broker_protocol::{
    AdmissionGrant, Cursor, EpochAdvance, OpaqueBlock, OpenAuth, PublishEvent, Request, Response,
    WireLimits,
};
use sparq_e2ee_ng::capability::Validity;
use sparq_e2ee_ng::envelope::{seal_block, BlockContext, ObjectKind};
use sparq_e2ee_ng::ids::{
    BlockId, BranchId, Challenge, CommitId, Epoch, ObjectId, RepoId, Secret32, TopicId,
};
use sparq_e2ee_ng::sign::SecretSigningKey;
use sparq_e2ee_sync::{
    notification_socket, AsyncTransport, Pod, PodRelay, PodRequest, PodResponse,
};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::future::{pending, Future};
use std::io;
use std::pin::pin;
use std::sync::LazyLock;
use std::task::{Context, Poll, Waker};

const SERVER: &str = "https://pod.example/";
const BASE: &str = "https://pod.example/shared/notes/";
const BLOCKS: u8 = 6;

struct Members {
    admin: SecretSigningKey,
    publisher: SecretSigningKey,
    blocks: Vec<OpaqueBlock>,
}

static MEMBERS: LazyLock<Members> = LazyLock::new(|| {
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
        admin: SecretSigningKey::from_seed([1; 32]),
        publisher: SecretSigningKey::from_seed([2; 32]),
        blocks: blocks.collect(),
    }
});

fn topic(n: u8) -> TopicId {
    TopicId([n % 2; 32])
}

/// A pod, and what is left of the input.
#[derive(Default)]
struct Server {
    input: Vec<u8>,
    /// How much of it is used up.
    at: Cell<usize>,
    files: RefCell<BTreeMap<String, Vec<u8>>>,
    /// Whether it ever did something else than it was asked for.
    lied: Cell<bool>,
    /// Where all requests have to go.
    within: &'static str,
}

impl Server {
    /// At the end of the input, all choices are 0.
    fn next(&self) -> u8 {
        let next = self.input.get(self.at.get());
        self.at.set(self.at.get() + 1);
        next.copied().unwrap_or(0)
    }

    fn bytes(&self) -> Vec<u8> {
        let length = usize::from(self.next()) * 2;
        std::iter::repeat_with(|| self.next())
            .take(length)
            .collect()
    }

    fn is_used_up(&self) -> bool {
        self.at.get() >= self.input.len()
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes()).into_owned()
    }

    /// What a pod should answer.
    fn answer(&self, request: &PodRequest) -> PodResponse {
        let mut files = self.files.borrow_mut();
        let (url, status) = (&request.url, |status| PodResponse {
            status,
            ..PodResponse::default()
        });
        let header = |name| request.headers.iter().find(|(n, _)| *n == name);
        match (request.method, files.get(url)) {
            ("GET", Some(_)) if url.ends_with('/') => {
                let names = files.keys().filter_map(|f| f.strip_prefix(url.as_str()));
                let names = names.filter(|name| !name.is_empty());
                let names = names.map(|name| format!("; ldp:contains <{name}>"));
                let container = "@prefix ldp: <http://www.w3.org/ns/ldp#>. <> a ldp:Container";
                let body = format!("{container}{}.", names.collect::<String>());
                PodResponse {
                    body: body.into_bytes(),
                    ..status(200)
                }
            }
            ("GET", Some(file)) => PodResponse {
                body: file.clone(),
                ..status(200)
            },
            ("PUT", Some(_)) if header("If-None-Match").is_some() => status(412),
            ("PUT", _) => {
                files.insert(url.clone(), request.body.clone());
                status(201)
            }
            ("POST", Some(_)) => {
                let file = format!("{url}{}", header("Slug").map_or("file", |(_, name)| name));
                let new = !files.contains_key(&file);
                files.entry(file.clone()).or_insert(request.body.clone());
                PodResponse {
                    headers: vec![("Location".to_owned(), file)],
                    ..status(if new { 201 } else { 409 })
                }
            }
            ("DELETE", Some(_)) => {
                files.remove(url);
                status(205)
            }
            _ => status(404),
        }
    }
}

impl Pod for &Server {
    async fn request(&self, request: PodRequest) -> io::Result<PodResponse> {
        let path = request.url.strip_prefix(self.within).expect(&request.url);
        let leaves = |step| matches!(step, "." | "..");
        let ends = |b| matches!(b, ' ' | '?' | '#' | '\\');
        let stays = !path.split('/').any(leaves) && !path.contains(ends);
        assert!(stays || self.within == SERVER, "{}", request.url);
        let sends = matches!(request.method, "PUT" | "POST");
        assert!(sends || request.body.is_empty());
        let choice = self.next();
        if choice < 128 {
            return Ok(self.answer(&request));
        }
        self.lied.set(true);
        let mut response = match choice % 8 {
            0 => return Err(io::ErrorKind::ConnectionReset.into()),
            // Something else entirely.
            1 => {
                const STATUS: [u16; 16] = [
                    200, 201, 204, 205, 304, 400, 401, 403, 404, 406, 409, 410, 412, 413, 429, 503,
                ];
                PodResponse {
                    status: STATUS[usize::from(self.next() % 16)],
                    headers: Vec::new(),
                    body: self.bytes(),
                }
            }
            // It does not do it, but says that it did.
            2 => PodResponse {
                status: 201,
                ..PodResponse::default()
            },
            // Another file.
            3 => {
                let files = self.files.borrow();
                let file = files.values().nth(self.next().into());
                PodResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: file.cloned().unwrap_or_default(),
                }
            }
            // A container with other names in it.
            4 => {
                let names = self.text().replace('\n', ">, <");
                let contains = "<http://www.w3.org/ns/ldp#contains>";
                PodResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: format!("<> {contains} <{names}>.").into_bytes(),
                }
            }
            _ => self.answer(&request),
        };
        match choice % 8 {
            5 => {
                let at = usize::from(self.next());
                if let Some(byte) = response.body.get_mut(at) {
                    *byte = self.next();
                }
            }
            6 => response.body.truncate(self.next().into()),
            _ => {}
        }
        const NAMES: [&str; 5] = ["ETag", "Last-Modified", "Date", "Location", "Link"];
        for name in NAMES {
            if choice & 64 != 0 && self.next() & 1 == 1 {
                response.headers.push((name.to_owned(), self.text()));
            }
        }
        response.body.truncate(request.max_answer_bytes);
        Ok(response)
    }

    async fn news(&self, containers: &[String]) -> io::Result<()> {
        assert!(containers.iter().all(|c| c.starts_with(BASE)));
        if self.next() & 1 == 0 {
            pending::<()>().await;
        }
        Ok(())
    }
}

/// The result, unless it has to wait for news.
fn now<F: Future>(future: F) -> Option<F::Output> {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(output) => Some(output),
        Poll::Pending => None,
    }
}

struct Member<'a> {
    relay: PodRelay<&'a Server>,
    challenge: Challenge,
    cursor: Option<Cursor>,
}

impl<'a> Member<'a> {
    fn new(server: &'a Server) -> Self {
        let mut member = Member {
            relay: PodRelay::new(server, BASE).unwrap(),
            challenge: Challenge([0; 32]),
            cursor: None,
        };
        match member.ask(&Request::hello()) {
            Some(Response::HelloAck(ack)) => member.challenge = ack.challenge,
            other => panic!("{other:?}"),
        }
        member
    }

    /// `None` if the connection broke.
    fn ask(&mut self, request: &Request) -> Option<Response> {
        now(self.relay.send_frame(&request.encode(7)))
            .unwrap()
            .unwrap();
        let limits = WireLimits::default().parser_limits();
        let response = loop {
            let frame = now(self.relay.next_frame())
                .expect("no need to wait")
                .ok()?;
            match Response::decode(&frame.unwrap(), limits).expect("an answer") {
                (7, response) => break response,
                // News that were waiting.
                (0, Response::Event { .. } | Response::TopicRetired { .. }) => {}
                other => panic!("{other:?}"),
            }
        };
        if let Response::SyncResp { cursor, .. } = &response {
            self.cursor = Some(*cursor);
        }
        Some(response)
    }

    fn open(&self, n: u8, publisher: Option<&SecretSigningKey>, admin: bool) -> Request {
        let auth = |key: &SecretSigningKey, named| {
            let validity = Validity {
                not_before: 0,
                not_after: u64::MAX,
            };
            let of = &MEMBERS.admin;
            let grant = AdmissionGrant::sign(of, topic(n), Epoch((n % 2).into()), named, validity);
            OpenAuth::sign(grant.unwrap(), key, &self.challenge).unwrap()
        };
        Request::OpenRepo {
            topic: topic(n),
            epoch: Epoch((n % 2).into()),
            auth: match publisher {
                Some(key) => Some(auth(key, Some(&key.public()))),
                None => admin.then(|| auth(&MEMBERS.admin, None)),
            },
        }
    }
}

fn sync(server: &Server) {
    let mut members = [Member::new(server), Member::new(server)];
    let mut published = Vec::new();
    while !server.is_used_up() {
        let (action, n) = (server.next(), server.next());
        let member = &mut members[usize::from(action >> 7)];
        let block = &MEMBERS.blocks[usize::from(n >> 1) % MEMBERS.blocks.len()];
        let after = member.cursor.filter(|_| n >> 7 == 1);
        let topic = topic(n);
        let request = match action % 11 {
            0 => member.open(n, None, false),
            1 => member.open(n, None, true),
            2 | 3 => member.open(n, Some(&MEMBERS.publisher), false),
            4 => Request::BlocksPut {
                topic,
                blocks: vec![block.clone()],
            },
            5 => Request::PublishEvent(PublishEvent::sign(
                &MEMBERS.publisher,
                topic,
                Epoch((n % 2).into()),
                block.commit_id(),
                block.id(),
            )),
            6 | 7 => Request::TopicSyncReq { topic, after },
            8 => Request::BlocksGet {
                topic,
                ids: vec![block.id(), BlockId([n; 32])],
            },
            9 => {
                let (old, new) = ((TopicId([0; 32]), Epoch(0)), (TopicId([1; 32]), Epoch(1)));
                let commit = CommitId([n; 32]);
                let advance = EpochAdvance::sign(&MEMBERS.admin, old, new, commit, n >> 7 == 1);
                Request::EpochAdvance(advance.unwrap())
            }
            _ if n & 2 == 0 => Request::TopicSub { topic, after },
            _ => {
                // News, if there are any. Then the connection may go on in another process.
                if now(member.relay.next_frame()).is_some_and(|news| news.is_err()) {
                    return;
                }
                let index = member.relay.index();
                let relay = PodRelay::new(server, BASE).unwrap();
                let relay = relay.with_index(&index).expect("its own index");
                assert_eq!(relay.index(), index);
                continue;
            }
        };
        match (member.ask(&request), request) {
            // It ends with the connection.
            (None, _) => return,
            (Some(Response::Published { .. }), Request::PublishEvent(event)) => {
                published.push(event);
            }
            _ => {}
        }
    }
    if server.lied.get() {
        return;
    }
    for event in published {
        let mut late = Member::new(server);
        let n = event.topic.0[0];
        assert!(matches!(
            late.ask(&late.open(n, None, false)),
            Some(Response::Ok)
        ));
        let mut found = false;
        loop {
            let after = late.cursor;
            let topic = event.topic;
            let Some(Response::SyncResp { events, more, .. }) =
                late.ask(&Request::TopicSyncReq { topic, after })
            else {
                panic!("no answer to a sync");
            };
            found |= events.contains(&event);
            if !more {
                break;
            }
        }
        assert!(found, "{event:?} is lost");
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((kind, bytes)) = data.split_first() else {
        return;
    };
    let server = Server {
        input: bytes.to_vec(),
        within: if *kind == b'n' { SERVER } else { BASE },
        ..Server::default()
    };
    if *kind == b'i' {
        if let Ok(relay) = PodRelay::new(&server, BASE).unwrap().with_index(bytes) {
            let index = relay.index();
            let again = PodRelay::new(&server, BASE).unwrap().with_index(&index);
            assert_eq!(again.expect("its own index").index(), index);
        }
        return;
    }
    if *kind == b'n' {
        let _ = now(notification_socket(&&server, BASE)).expect("no need to wait");
    } else {
        sync(&server);
    }
});
