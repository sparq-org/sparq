//! A joint answer by separate programs: three credential holders, three
//! computing parties and a verifier.
//!
//! `cargo run --release -p sparq-zk-exact --example joint -- run DIR [QUERY] [DELAY_MS]`
//! starts one process for each of them on this machine and prints what each
//! party measured. The verifier uses the ordinary request and presentation
//! code. DELAY_MS holds every message between two parties back for that time.
//!
//! The parties talk over plain TCP on the loopback interface, and the holders
//! leave their pieces in files. Both stand in for confidential authenticated
//! channels. Do not run this between machines as it is.
use sparq_merkle_suite::{columns, poseidon::keypair_from_seed};
use sparq_zk_exact::{
    joint::Link,
    service::{AcceptOnce, StoredRequest},
    Approved, Checks, Digest, Error, HolderCache, Imported, Inputs, Issuer, Request, Setup,
    VerifierKey,
};
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::mpsc::{channel, Sender},
    time::{Duration, Instant},
};

const ORIGIN: &str = "https://bank.example";
const WAIT: Duration = Duration::from_secs(120);
const TOTAL: &str = "PREFIX : <urn:payments:>
SELECT (SUM(?v) AS ?total) { ?s :category :g0 . ?s :amount ?v }";
const LIMIT: &str = "PREFIX : <urn:payments:>
ASK { { SELECT (SUM(?v) AS ?total) { ?s :category :g0 . ?s :amount ?v } } FILTER(?total > 1000) }";
const PLAIN: &str = "PREFIX : <urn:payments:>
SELECT (SUM(?v) AS ?total) { ?s :amount ?v }";

fn issuer(i: u8) -> Issuer {
    Issuer {
        schema: columns::SCHEMA,
        iri: format!("urn:bank:{i}"),
        method: format!("urn:bank:{i}#key"),
        key: keypair_from_seed(&[i; 32]).public_key().into(),
    }
}

/// The first holder knows which payments count, the others the amounts.
fn credential(i: u8) -> Imported {
    let facts = match i {
        1 => {
            "<urn:s0> <urn:payments:category> <urn:payments:g0> .
<urn:s1> <urn:payments:category> <urn:payments:g0> .
<urn:s2> <urn:payments:category> <urn:payments:g1> ."
        }
        2 => {
            "<urn:s0> <urn:payments:amount> \"1250.0\"^^<http://www.w3.org/2001/XMLSchema#decimal> .
<urn:s2> <urn:payments:amount> \"1310.5\"^^<http://www.w3.org/2001/XMLSchema#decimal> ."
        }
        _ => {
            "<urn:s1> <urn:payments:amount> \"20.25\"^^<http://www.w3.org/2001/XMLSchema#decimal> ."
        }
    };
    let document = format!(
        "<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{}> .
<urn:vc> <https://www.w3.org/2018/credentials#issuer> <urn:bank:{i}> .
<urn:vc> <https://www.w3.org/2018/credentials#credentialSubject> <urn:account> .
<urn:vc> <https://www.w3.org/2018/credentials#validFrom> \"2026-01-01T00:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .
{facts}
",
        columns::LICENCE
    );
    let key = keypair_from_seed(&[i; 32]);
    let salt = keypair_from_seed(&[i + 100; 32]).public_key().0.x;
    let salt = sparq_merkle_suite::poseidon::field_bytes(salt);
    let c = columns::issue(&document, &issuer(i).method, &key, salt).expect("issue");
    Imported::import(&c).expect("import")
}

fn template(query: &str) -> Request {
    Request {
        digest: [0; 32],
        domain: ORIGIN.into(),
        challenge: [1; 32],
        from: 1,
        until: 1 << 33,
        max_bytes: 1 << 16,
        max_results: 1,
        min_credentials: 3,
        max_credentials: 3,
        verification_key: [0; 32],
        allowed_types: vec![columns::LICENCE.into()],
        issuers: (1..=3).map(issuer).collect(),
        checks: Checks::default(),
        trust_list: None,
        input_commitment: None,
        query: query.into(),
    }
}

// A file appears at once with its whole content.
fn put(path: PathBuf, bytes: &[u8]) {
    let partial = path.with_extension("partial");
    fs::write(&partial, bytes).expect("write");
    fs::rename(partial, path).expect("rename");
}
fn get(path: PathBuf) -> Vec<u8> {
    let start = Instant::now();
    while !path.exists() {
        assert!(start.elapsed() < WAIT, "no {}", path.display());
        std::thread::sleep(Duration::from_millis(5));
    }
    fs::read(path).expect("read")
}
fn digests(dir: &Path) -> Vec<Digest> {
    (0..3)
        .map(|i| get(dir.join(format!("digest-{i}"))).try_into().unwrap())
        .collect()
}
fn load(dir: &Path) -> (Approved, StoredRequest) {
    let pin = get(dir.join("pin")).try_into().unwrap();
    let key = HolderCache::default()
        .prefetch(pin, &get(dir.join("key")))
        .expect("approve");
    let issuers = (1..=3).map(issuer).collect();
    let request = StoredRequest::read(&get(dir.join("request")), issuers, &key).expect("request");
    (key, request)
}

fn holder(dir: &Path, i: usize) {
    let c = credential(i as u8 + 1);
    let (key, stored) = load(dir);
    let session = key.joint(stored.request(), ORIGIN).expect("session");
    put(
        dir.join(format!("digest-{i}")),
        &session.digest(&c).expect("fits"),
    );
    let digests = digests(dir);
    let start = Instant::now();
    let pieces = session.contribute(&digests, i, &c).expect("contribute");
    println!(
        "holder {i}: contributed {} bytes in {:?}",
        pieces.iter().map(|p| p.len()).sum::<usize>(),
        start.elapsed()
    );
    for (party, piece) in pieces.iter().enumerate() {
        put(dir.join(format!("piece-{i}-for-{party}")), piece);
    }
}

type Outbox = Sender<(Instant, Vec<u8>)>;

/// TCP with a length before each message. A thread per peer sends, so that
/// large messages in both directions do not block each other.
struct Tcp {
    out: [Option<Outbox>; 3],
    into: [Option<TcpStream>; 3],
}
impl Tcp {
    // Lower numbers listen, higher numbers connect and say who they are.
    fn connect(dir: &Path, id: usize, delay: Duration) -> Self {
        let mut streams: [Option<TcpStream>; 3] = [None, None, None];
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().unwrap().port();
        put(dir.join(format!("port-{id}")), port.to_string().as_bytes());
        for (peer, slot) in streams.iter_mut().enumerate().take(id) {
            let port = String::from_utf8(get(dir.join(format!("port-{peer}")))).unwrap();
            let mut s = TcpStream::connect(format!("127.0.0.1:{port}")).expect("connect");
            s.write_all(&[id as u8]).unwrap();
            *slot = Some(s);
        }
        for _ in id + 1..3 {
            let (mut s, _) = listener.accept().expect("accept");
            let mut peer = [0];
            s.read_exact(&mut peer).unwrap();
            streams[peer[0] as usize] = Some(s);
        }
        let out = streams.each_ref().map(|s| {
            let mut s = s.as_ref()?.try_clone().unwrap();
            s.set_nodelay(true).unwrap();
            let (tx, rx) = channel::<(Instant, Vec<u8>)>();
            std::thread::spawn(move || {
                for (at, message) in rx {
                    std::thread::sleep((at + delay).saturating_duration_since(Instant::now()));
                    let size = (message.len() as u32).to_be_bytes();
                    if s.write_all(&[&size[..], &message].concat()).is_err() {
                        break;
                    }
                }
            });
            Some(tx)
        });
        for s in streams.iter().flatten() {
            s.set_read_timeout(Some(WAIT)).unwrap();
        }
        Self { out, into: streams }
    }
}
impl Link for Tcp {
    fn send(&mut self, to: usize, message: Vec<u8>) -> Result<(), Error> {
        let out = self.out[to].as_ref().ok_or(Error::Peer)?;
        out.send((Instant::now(), message)).map_err(|_| Error::Peer)
    }
    fn receive(&mut self, from: usize) -> Result<Vec<u8>, Error> {
        let s = self.into[from].as_mut().ok_or(Error::Peer)?;
        let mut size = [0; 4];
        s.read_exact(&mut size).map_err(|_| Error::Peer)?;
        let size = u32::from_be_bytes(size) as usize;
        if size > 1 << 26 {
            return Err(Error::Peer);
        }
        let mut message = vec![0; size];
        s.read_exact(&mut message).map_err(|_| Error::Peer)?;
        Ok(message)
    }
}

fn party(dir: &Path, id: usize, delay: Duration) {
    let (key, stored) = load(dir);
    let session = key.joint(stored.request(), ORIGIN).expect("session");
    let digests = digests(dir);
    let pieces: Vec<_> = (0..3)
        .map(|i| get(dir.join(format!("piece-{i}-for-{id}"))))
        .collect();
    let mut link = Tcp::connect(dir, id, delay);
    let start = Instant::now();
    let (evidence, traffic) = session
        .compute(id, &digests, &pieces, &mut link)
        .expect("compute");
    println!("party {id}: {:?}, {traffic:?}", start.elapsed());
    let presentation = stored.present_joint(&evidence).expect("present");
    put(dir.join(format!("presentation-{id}")), &presentation);
}

struct Once;
impl AcceptOnce for Once {
    fn accept_once(&self, _: Digest, _: u64, _: u64) -> Result<(), Error> {
        Ok(())
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [role, dir, rest @ ..] = &args[..] else {
        eprintln!("usage: joint run DIR [total | limit | plain] [DELAY_MS]");
        std::process::exit(2);
    };
    let dir = Path::new(dir);
    let number = |i: usize| rest.get(i).map_or(0, |v| v.parse::<u64>().expect("number"));
    match role.as_str() {
        "holder" => return holder(dir, number(0) as usize),
        "party" => return party(dir, number(0) as usize, Duration::from_millis(number(1))),
        "run" => {}
        _ => panic!("unknown role {role}"),
    }
    let query = match rest.first().map(String::as_str) {
        None | Some("total") => TOTAL,
        Some("limit") => LIMIT,
        Some("plain") => PLAIN,
        Some(other) => panic!("unknown query {other}"),
    };
    // The verifier makes the key and the request, and keeps the session.
    fs::create_dir(dir).expect("DIR must be new");
    let template = template(query);
    let setup = Setup::generate_for(&template).expect("setup");
    let artifact = setup.encode();
    let verifier: VerifierKey = setup.verifier().expect("verifier");
    let stored = StoredRequest::create(template, &verifier, [9; 32]).expect("request");
    put(dir.join("key"), &artifact);
    put(dir.join("pin"), &verifier.digest());
    put(dir.join("request"), stored.bytes());
    let program = std::env::current_exe().unwrap();
    let start = |role: &str, i: usize| -> Child {
        let mut c = Command::new(&program);
        c.args([role, dir.to_str().unwrap(), &i.to_string()]);
        c.arg(number(1).to_string());
        c.spawn().expect("start")
    };
    for role in ["holder", "party"] {
        let mut children: Vec<_> = (0..3).map(|i| start(role, i)).collect();
        for c in &mut children {
            assert!(c.wait().unwrap().success(), "a {role} failed");
        }
    }
    let first = get(dir.join("presentation-0"));
    for id in 0..3 {
        assert_eq!(first, get(dir.join(format!("presentation-{id}"))));
    }
    let began = Instant::now();
    let accepted = stored
        .verify(&verifier, &first, ORIGIN, &Once)
        .expect("verify");
    println!(
        "verifier: accepted {} bytes in {:?}: {} {:?}",
        first.len(),
        began.elapsed(),
        accepted.answer,
        accepted.select.map(|s| s.rows)
    );
    // The same answer by one holder who has every credential.
    let (key, _) = load(dir);
    let wallet: Vec<_> = (1..=3).map(credential).collect();
    let inputs = Inputs::default();
    for _ in 0..3 {
        let began = Instant::now();
        key.prove_many(
            stored.request(),
            ORIGIN,
            &wallet,
            &inputs,
            |_| Some(vec![0, 1, 2]),
            |_, _| true,
        )
        .expect("prove");
        println!("one holder: {:?}", began.elapsed());
    }
}
