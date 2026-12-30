//! Local two-build test. Run scripts/tests/test_exact_json.sh from the repository root.
//! Both processes belong to the same test. Never register a remote party's setup.
#[path = "measure_routing/fixtures.rs"]
#[allow(dead_code)]
mod fixtures;

use fixtures::{AUDIENCE, Store, options, verifier};
use sha2::{Digest as _, Sha256};
use sparq_merkle_suite::{columns, poseidon::keypair_from_seed};
use sparq_vcq_disclosed::fixtures::licence;
use sparq_zk_answers::*;
use sparq_zk_exact::{
    self as exact,
    service::{ReleaseClock, ReleaseSlot, StoredRequest},
};
use std::{
    cell::Cell,
    fs,
    io::{Read, Write},
    process::{Command, Stdio},
};

// Different insertion and sorted orders in the binding and in the typed literal.
// The leading unbound cell makes a row reversal visible even with duplicates.
// The closed ORDER BY profile permits one column. The licence's birth date
// enables the entire table without changing its order or multiplicity.
const QUERY: &str = r#"SELECT ?2 ?10 WHERE {
    VALUES (?2 ?10) { (1 "é") (2 UNDEF) (1 "é") }
    FILTER EXISTS { ?driver <https://schema.org/birthDate> ?dob }
} ORDER BY DESC(?2)"#;

struct Clock(Cell<u64>);
impl ReleaseClock for Clock {
    fn now(&self) -> u64 {
        self.0.get()
    }
    fn wait_until(&self, at: u64) {
        self.0.set(at)
    }
}

fn template() -> exact::Request {
    let from = fixtures::now();
    exact::Request {
        query: QUERY.into(),
        digest: [0; 32],
        domain: AUDIENCE.into(),
        challenge: [1; 32],
        from,
        until: from + 3600,
        max_bytes: 65536,
        max_results: 3,
        min_credentials: 1,
        max_credentials: 1,
        verification_key: [0; 32],
        allowed_types: vec![columns::LICENCE.into()],
        issuers: vec![exact::Issuer {
            schema: columns::SCHEMA,
            iri: licence::ISSUER.into(),
            method: fixtures::vm("columns"),
            key: keypair_from_seed(&[7; 32]).public_key().into(),
        }],
        checks: Default::default(),
        trust_list: None,
        input_commitment: None,
    }
}

fn adapter(owner: exact::VerifierKey, bytes: &[u8]) -> ExactG16 {
    let key = exact::HolderCache::default()
        .prefetch(owner.digest(), bytes)
        .unwrap();
    ExactG16::new(owner, key, AUDIENCE, |_| Some(0), |_, _| true).unwrap()
}

fn request(method: &ExactG16, stored: &StoredRequest) -> Request {
    let r = stored.request();
    let keys = [IssuerKey {
        issuer: licence::ISSUER.into(),
        verification_method: fixtures::vm("columns"),
        key: Key::Columns(keypair_from_seed(&[7; 32]).public_key()),
    }];
    let mut req = fixtures::request(QUERY, &keys, method.declaration());
    req.valid_from = r.from;
    req.valid_until = r.until;
    req.max_result_size = r.max_results;
    req.max_presentation_bytes = r.max_bytes;
    req.challenge = r.challenge;
    req.challenge[0] ^= 1;
    req
}

fn holder() {
    // The parent pins its own artifact on the private pipe. The comparison
    // adapter needs both handles even on the proving side.
    let mut pin = [0; 32];
    std::io::stdin().read_exact(&mut pin).unwrap();
    let request_bytes = fs::read("request").unwrap();
    StoredRequest::check_profile(&request_bytes).unwrap();
    let bytes = fs::read("setup").unwrap();
    let owner = exact::VerifierKey::register_own(&bytes, pin).unwrap();
    let method = adapter(owner, &bytes);
    let stored =
        StoredRequest::read(&request_bytes, template().issuers, method.approved()).unwrap();
    let req = request(&method, &stored);
    let credential = columns::issue(
        &licence::document(licence::Variant::Base),
        &fixtures::vm("columns"),
        &keypair_from_seed(&[7; 32]),
        [5; 32],
    )
    .unwrap();
    let wallet = Wallet {
        columns: vec![exact::Imported::import(&credential).unwrap()],
        ..Default::default()
    };
    let clock = Clock(Cell::new(req.valid_from));
    let slot = ReleaseSlot {
        at: req.valid_from + 1,
        clock: &clock,
        consent: &|_, _| true,
    };
    let draft = stored
        .present(method.approved(), AUDIENCE, &wallet.columns, slot, |_| {
            Some(0)
        })
        .unwrap();
    fs::write("draft", draft).unwrap();
    let p = prove(&method, &req, &wallet, &options()).unwrap();
    fs::write("adapter", p.encode()).unwrap();
}

fn exchange(peer: &std::ffi::OsStr, peer_map: &str) {
    let dir = tempfile::tempdir().unwrap();
    let path = |s: &str| dir.path().join(s);
    let r = template();
    let setup = exact::Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    let stored = StoredRequest::create(r, &owner, [9; 32]).unwrap();
    let bytes = setup.encode();
    fs::write(path("setup"), &bytes).unwrap();
    fs::write(path("request"), stored.bytes()).unwrap();
    let mut child = Command::new(peer)
        .current_dir(dir.path())
        .arg(peer_map)
        .arg("holder")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&Sha256::digest(&bytes))
        .unwrap();
    assert!(child.wait().unwrap().success());

    let store = Store::default();
    let draft = fs::read(path("draft")).unwrap();
    let check = |b: &[u8]| stored.verify(&owner, b, AUDIENCE, &store);
    let mut bad = draft.clone();
    bad.push(b' ');
    assert_eq!(check(&bad), Err(exact::Error::Encoding));
    let accepted = check(&draft).unwrap();
    assert_eq!(accepted.session, [9; 32]);
    let select = accepted.select.unwrap();
    assert_eq!(select.variables, ["2", "10"]);
    let one = r#""1"^^<http://www.w3.org/2001/XMLSchema#integer>"#;
    let two = r#""2"^^<http://www.w3.org/2001/XMLSchema#integer>"#;
    let rows = vec![
        vec![Some(two.into()), None],
        vec![Some(one.into()), Some(r#""é""#.into())],
        vec![Some(one.into()), Some(r#""é""#.into())],
    ];
    let cells: Vec<Vec<_>> = select
        .rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| cell.as_ref().map(ToString::to_string))
                .collect()
        })
        .collect();
    assert_eq!(cells, rows);
    assert_eq!(check(&draft), Err(exact::Error::Replay));

    let method = adapter(owner, &bytes);
    let req = request(&method, &stored);
    let wire = fs::read(path("adapter")).unwrap();
    let check = |b: &[u8]| verify(&method, &req, b, &verifier(&store));
    let mut bad = wire.clone();
    bad.push(b' ');
    assert_eq!(check(&bad), Err(Rejection::Malformed));
    let checked = check(&wire).unwrap();
    assert_eq!(
        checked.result,
        Answer::Select {
            variables: select.variables,
            rows
        }
    );
    assert_eq!(check(&wire), Err(Rejection::Replay));
    println!("verified both presentations from the {peer_map} build");
}

fn main() {
    let [_, mode, peer]: [_; 3] = std::env::args_os().collect::<Vec<_>>().try_into().unwrap();
    let probe = serde_json::json!({"z": 0, "a": 1});
    let ordered = probe.as_object().unwrap().keys().next().unwrap() == "z";
    assert_eq!(mode, if ordered { "ordered" } else { "default" });
    if peer == "holder" {
        holder();
    } else {
        exchange(&peer, if ordered { "default" } else { "ordered" });
    }
}
