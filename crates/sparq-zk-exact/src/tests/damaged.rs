//! Requests, presentations, trust lists, status summaries and documents with
//! small damage. A reader refuses each one with an error, unless the damage
//! makes another valid one. `DAMAGED=1000..5000` in the environment tries
//! those seeds.
use super::*;
use crate::{
    service::{AcceptOnce, StoredRequest},
    SignedSnapshot, Snapshot,
};
use columns::registry as entries;
use rand::{rngs::StdRng, seq::SliceRandom, Rng, SeedableRng};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::ops::Range;

struct Always;

impl AcceptOnce for Always {
    fn accept_once(&self, _: Digest, _: u64, _: u64) -> Result<()> {
        Ok(())
    }
}

fn seeds(few: u64) -> Range<u64> {
    let Ok(range) = std::env::var("DAMAGED") else {
        return 0..few;
    };
    let (from, to) = range.split_once("..").unwrap();
    from.parse().unwrap()..to.parse().unwrap()
}

/// The JSON pointers of a value and of all values in it.
fn places(value: &Value, at: &str, out: &mut Vec<String>) {
    out.push(at.into());
    match value {
        Value::Object(members) => {
            for (name, value) in members {
                let name = name.replace('~', "~0").replace('/', "~1");
                places(value, &format!("{at}/{name}"), out);
            }
        }
        Value::Array(items) => {
            for (i, value) in items.iter().enumerate() {
                places(value, &format!("{at}/{i}"), out);
            }
        }
        _ => (),
    }
}

fn change_text(r: &mut StdRng, text: &str) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    let other = [
        '0', '1', '9', 'a', 'Z', '_', '-', '.', '"', '\\', '<', '>', ':', '%', '\0', '\n', 'é',
    ];
    let other = *other.choose(r).unwrap();
    let at = r.gen_range(0..=chars.len());
    match r.gen_range(0..4) {
        0 => chars.insert(at, other),
        1 | 2 if at < chars.len() => chars[at] = other,
        _ => drop(chars.drain(at..)),
    }
    chars.into_iter().collect()
}

fn change_value(r: &mut StdRng, value: &mut Value) {
    let mut at = vec![];
    places(value, "", &mut at);
    let other = value.pointer(at.choose(r).unwrap()).unwrap().clone();
    let place = value.pointer_mut(at.choose(r).unwrap()).unwrap();
    *place = match (r.gen_range(0..5), place.take()) {
        (0, _) => other,
        (1, _) => match r.gen_range(0..4) {
            0 => Value::Null,
            1 => (-1).into(),
            2 => 1e300.into(),
            _ => u64::MAX.into(),
        },
        (_, Value::String(text)) => change_text(r, &text).into(),
        (_, Value::Number(n)) => n.as_u64().unwrap_or(0).wrapping_sub(1).into(),
        (_, Value::Bool(b)) => (!b).into(),
        (_, Value::Array(mut items)) if !items.is_empty() => {
            let (i, j) = (r.gen_range(0..items.len()), r.gen_range(0..items.len()));
            match r.gen_range(0..3) {
                0 => drop(items.remove(i)),
                1 => items.insert(i, items[j].clone()),
                _ => items.swap(i, j),
            }
            items.into()
        }
        (_, Value::Object(mut members)) if !members.is_empty() => {
            let names: Vec<_> = members.keys().cloned().collect();
            let value = members.remove(names.choose(r).unwrap()).unwrap();
            if r.gen() {
                members.insert(names.choose(r).unwrap().clone(), value);
            }
            members.into()
        }
        (_, value) => vec![value].into(),
    };
}

/// JSON with one change to its values or to its bytes, or to both.
fn damage(r: &mut StdRng, bytes: &[u8]) -> Vec<u8> {
    let mut bad = bytes.to_vec();
    if r.gen_bool(0.7) {
        let mut value = serde_json::from_slice(bytes).unwrap();
        change_value(r, &mut value);
        bad = crate::compact_json(&value).into_bytes();
    }
    if bad != bytes && r.gen_bool(0.9) {
        return bad;
    }
    let at = r.gen_range(0..bad.len());
    match r.gen_range(0..5) {
        0 => bad[at] ^= 1 << r.gen_range(0..8),
        1 => bad[at] = *b"0129{}[]\",:\\ae-+. ".choose(r).unwrap(),
        2 => drop(bad.remove(at)),
        3 => {
            let end = (at + r.gen_range(0..40)).min(bad.len());
            let twice = bad[at..end].to_vec();
            bad.splice(at..at, twice);
        }
        _ => bad.truncate(at),
    }
    bad
}

/// A proof with one change to its field elements, hashes or lengths.
fn change_proof(r: &mut StdRng, proof: &mut [u8]) {
    let mut word = |size: usize| {
        let at = r.gen_range(0..proof.len() / size) * size;
        at..at + size
    };
    let (a, b, small) = (word(32), word(32), word(8));
    match r.gen_range(0..5) {
        0 => proof[a].fill(0),
        1 => proof[a].fill(255),
        2 => proof.copy_within(b, a.start),
        3 => proof[small].fill(0),
        _ => proof[small.start] ^= 1 << r.gen_range(0..8),
    }
}

fn documents() -> [(u8, String); 2] {
    [
        (1, bags::payments(1, 3).document),
        (2, bags::payments(2, 2).document),
    ]
}

#[test]
fn a_damaged_request_or_presentation_is_refused() {
    let (issuers, wallet) = registry::wallet(columns::SCHEMA, &documents());
    for (n, query) in [
        "SELECT ?s ?v { ?s :category ?v }",
        "ASK { ?s :amount ?v FILTER(?v > 3) }",
        "CONSTRUCT { <urn:x> :account <urn:y> } WHERE { ?s :account ?v }",
    ]
    .into_iter()
    .enumerate()
    {
        let mut r = bags::req(query, 1);
        r.issuers.clone_from(&issuers);
        r.max_bytes = 1 << 20;
        r.max_results = 16;
        if let Err(Error::NeededConditions(needed)) = r.admit(r.verification_key) {
            r.checks.conditions = needed.to_vec();
        }
        let stored = StoredRequest::create_pq(r, [3; 32]).unwrap();
        let read = |bytes: &[u8]| StoredRequest::read_pq(bytes, issuers.clone());
        let domain = &stored.request().domain;
        let inputs = Inputs {
            min_registry: 1,
            allow_conditions: true,
            ..Default::default()
        };
        let clock = Clock::new(5);
        let good = read(stored.bytes())
            .unwrap()
            .present_pq(domain, &wallet, &inputs, clock.slot(), |_| Some(vec![0]))
            .unwrap();
        let verify = |bytes: &[u8]| stored.verify_pq(bytes, domain, &Always);
        verify(&good).unwrap();
        for seed in seeds(80) {
            let r = &mut StdRng::seed_from_u64(seed * 4 + n as u64);
            let bad = damage(r, stored.bytes());
            // A changed challenge or domain makes the request of another
            // verifier. The reader accepts no second spelling of one.
            if let Ok(other) = read(&bad) {
                assert_eq!(other.bytes(), bad, "query {n}, seed {seed}");
            }
            let bad = damage(r, &good);
            assert!(bad == good || verify(&bad).is_err(), "{n}, seed {seed}");
            let mut value: Value = serde_json::from_slice(&good).unwrap();
            let text = value["proof"]["proofValue"].as_str().unwrap();
            let mut proof = crate::service::multibase(text).unwrap();
            change_proof(r, &mut proof);
            value["proof"]["proofValue"] = crate::service::mb(&proof).into();
            let bad = crate::compact_json(&value).into_bytes();
            assert!(bad == good || verify(&bad).is_err(), "{n}, seed {seed}");
        }
    }
}

#[test]
fn a_damaged_list_or_summary_is_refused() {
    let (issuers, _) = registry::wallet(columns::SCHEMA, &documents());
    let url = "https://list.example/issuers";
    let list = TrustList::pin(url.into(), &issuers).unwrap();
    let bits = Snapshot::MIN_SIGNED_BITS;
    let tree = Snapshot::new(
        "https://list.example/status",
        &[columns::Purpose::Revocation],
        &vec![0; bits.div_ceil(8) as usize],
        bits,
    )
    .unwrap();
    let hidden = tree.sign(&issuer(1), &keypair_from_seed(&[1; 32]), 1, 91);
    let secret = registry::Authority::new(1).secret;
    let entry = tree.sign_registry(&issuers[0], &secret, 1, 91);
    let summaries = [(issuer(1), hidden), (issuers[0].clone(), entry)];
    let summaries = summaries.map(|(issuer, summary)| (issuer, summary.unwrap().encode()));
    for seed in seeds(300) {
        let r = &mut StdRng::seed_from_u64(seed);
        let content = damage(r, &list.content);
        let other = TrustList {
            url: url.into(),
            digest: Sha256::digest(&content).into(),
            content,
        };
        if let Ok(keys) = other.resolve() {
            let again = TrustList::pin(url.into(), &keys).unwrap();
            assert_eq!(again.content, other.content, "seed {seed}");
        }
        for (issuer, good) in &summaries {
            let bad = damage(r, good);
            let read = SignedSnapshot::read(issuer, &bad);
            assert!(bad == *good || read.is_err(), "seed {seed}");
        }
    }
}

#[test]
fn a_damaged_document_is_refused_or_signed_as_it_stands() {
    let [(_, first), (_, second)] = documents();
    let lines: Vec<&str> = first.lines().chain(second.lines()).collect();
    let words: Vec<&str> = lines.iter().flat_map(|line| line.split(' ')).collect();
    let authority = registry::Authority::new(1);
    let (good, _) = authority.issue(columns::SCHEMA, &first, 1);
    let mut signed = 0;
    for seed in seeds(300) {
        let r = &mut StdRng::seed_from_u64(seed);
        let mut mine: Vec<String> = first.lines().map(Into::into).collect();
        let at = r.gen_range(0..mine.len());
        match r.gen_range(0..6) {
            0 => drop(mine.remove(at)),
            1 => mine.insert(at, (*lines.choose(r).unwrap()).into()),
            2 | 3 => {
                let mut line: Vec<&str> = mine[at].split(' ').collect();
                *line.choose_mut(r).unwrap() = words.choose(r).unwrap();
                mine[at] = line.join(" ");
            }
            _ => mine[at] = change_text(r, &mine[at]),
        }
        let text = mine.join("\n") + "\n";
        let mut changed = good.clone();
        changed.document.clone_from(&text);
        assert!(text == first || entries::open(&changed).is_err(), "{seed}");
        let issue = |schema, text: &str| {
            let salt = [seed as u8; 32];
            let (method, secret) = (&authority.method, &authority.secret);
            entries::issue(schema, text, method, secret, salt, Default::default())
        };
        if let Ok((credential, message)) = issue(columns::SCHEMA, &text) {
            assert_eq!(entries::open(&credential).unwrap().1, message, "{seed}");
            signed += 1;
        }
    }
    assert!(signed > 30, "{signed}");
}
