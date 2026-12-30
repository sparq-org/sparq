//! The class `capabilities`: which capabilities a member may use, and for what.
//!
//! The crate only makes well-formed capabilities, so this encodes them itself, from
//! "Capabilities" and "Wrapped secrets" in Annex A of the draft.

use crate::seal::{key, named, public};
use crate::{fixtures, generated, list, maybe, number, record, text, texts};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sparq_crdt::codec::{b64url_decode, b64url_encode};
use sparq_e2ee_ng::capability::{
    delegate, unwrap_capability, Authority, Capability, Delegation, PublicGrant, Validity,
};
use sparq_e2ee_ng::cbor::{enc_array, enc_bytes, enc_map, enc_text, enc_uint, Limits};
use sparq_e2ee_ng::error::Result;
use sparq_e2ee_ng::ids::{BranchId, Epoch, RepoId, Secret32};
use sparq_e2ee_ng::keyschedule::{read_secret_digest, wrap_key, wrap_key_commitment};
use sparq_e2ee_ng::suite::aead_seal;
use sparq_e2ee_ng::wrap::{RecipientSecretKey, WrappedSecret};
use sparq_e2ee_ng::SUITE_V0;
use std::collections::{BTreeMap, BTreeSet};
use x25519_dalek::{PublicKey, StaticSecret};

const PURPOSE: &str = "urn:jeswr:w3id:e2ee-ng:draft:2026-07 capability-wrap v0";

/// The names of a fixture, and the octets that they stand for.
struct Names<'a> {
    fixture: &'a str,
    /// Their identifiers ascend in this order.
    branches: Vec<&'a str>,
}

impl<'a> Names<'a> {
    fn of(fixture: &'a Value) -> Self {
        Names {
            fixture: text(&fixture["id"]),
            branches: texts(&fixture["branches"]),
        }
    }

    fn named(&self, what: &str, name: &str) -> [u8; 32] {
        named(what, &format!("{} {name}", self.fixture))
    }

    fn repository(&self) -> RepoId {
        RepoId(self.named("repository", ""))
    }

    fn branch(&self, name: &str) -> BranchId {
        let mut id = self.named("branch", name);
        let place = self.branches.iter().position(|branch| *branch == name);
        id[0] = place.unwrap_or_else(|| panic!("no branch {name}")) as u8;
        BranchId(id)
    }

    fn topic(&self, branch: &str, epoch: u64) -> [u8; 32] {
        self.named("topic", &format!("{branch} {epoch}"))
    }

    fn read_secret(&self, branch: &str, epoch: u64) -> Secret32 {
        Secret32(self.named("read secret", &format!("{branch} {epoch}")))
    }

    /// The digest of the read secret of one branch, computed for another one if `about`
    /// says so.
    fn digest(&self, about: &Value, epoch: u64) -> [u8; 32] {
        let secret = text(&about["digestFor"]);
        let branch = maybe(&about["asBranch"], text).unwrap_or(secret);
        let as_epoch = Epoch(maybe(&about["asEpoch"], number).unwrap_or(epoch));
        let secret = self.read_secret(secret, epoch);
        let digest =
            read_secret_digest(&secret, &self.repository(), &self.branch(branch), as_epoch);
        *digest.as_bytes()
    }

    /// The octets that a map in a fixture stands for.
    fn octets(&self, value: &Value, epoch: u64) -> Option<Vec<u8>> {
        let member = |name: &str| maybe(&value[name], text);
        let octets = if let Some(branch) = member("branch") {
            self.branch(branch).0
        } else if let Some(branch) = member("topicOf") {
            self.topic(branch, epoch)
        } else if let Some(branch) = member("readSecretOf") {
            *self.read_secret(branch, epoch).expose()
        } else if member("digestFor").is_some() {
            self.digest(value, epoch)
        } else if let Some(name) = member("publicKeyOf") {
            public(name)
        } else {
            named("signing key", member("privateKeyOf")?)
        };
        Some(enc_bytes(&octets))
    }

    fn entry(&self, branch: &str, value: Vec<u8>) -> Vec<u8> {
        enc_map(vec![(1, enc_bytes(&self.branch(branch).0)), (2, value)])
    }

    /// The fields of a capability or, without the secret ones, of a grant.
    fn fields(&self, name: &str, about: &Value) -> BTreeMap<u64, Vec<u8>> {
        let epoch = number(&about["epoch"]);
        let authority = texts(&about["authority"]);
        let (reads, publishes, administers) = (
            authority.contains(&"read"),
            authority.contains(&"publish"),
            authority.contains(&"admin"),
        );
        let branches = texts(&about["branches"]);
        let (first, others) = branches.split_first().expect("a branch");
        let [from, until] = list(&about["validity"]) else {
            panic!("a validity has two ends")
        };
        let tokens: Vec<_> = authority.iter().map(|token| enc_text(token)).collect();
        let relays = maybe(&about["relays"], texts).unwrap_or_default();
        let relays: Vec<_> = relays.into_iter().map(enc_text).collect();
        let secret = |branch: &str| enc_bytes(self.read_secret(branch, epoch).expose());
        let mut fields = BTreeMap::from([
            (1, enc_uint(0)),
            (2, enc_bytes(&self.repository().0)),
            (3, enc_bytes(&self.branch(first).0)),
            (4, enc_uint(epoch)),
            (5, enc_bytes(&self.topic(first, epoch))),
            (6, enc_array(&tokens)),
            (
                7,
                enc_map(vec![
                    (1, enc_uint(number(from))),
                    (2, enc_uint(number(until))),
                ]),
            ),
            (8, enc_array(&relays)),
            (9, enc_text(SUITE_V0)),
            (13, enc_bytes(&self.named("nonce", name))),
        ]);
        if !others.is_empty() {
            let topics = others
                .iter()
                .map(|b| self.entry(b, enc_bytes(&self.topic(b, epoch))));
            fields.insert(18, enc_array(&topics.collect::<Vec<_>>()));
        }
        if reads {
            fields.insert(10, secret(first));
            let digests = branches
                .iter()
                .map(|b| enc_bytes(&self.digest(&json!({"digestFor": b}), epoch)));
            fields.insert(20, enc_array(&digests.collect::<Vec<_>>()));
            if !others.is_empty() {
                let secrets = others.iter().map(|b| self.entry(b, secret(b)));
                fields.insert(19, enc_array(&secrets.collect::<Vec<_>>()));
            }
        }
        if publishes {
            let name = text(&about["publisher"]);
            fields.insert(11, enc_bytes(&named("signing key", name)));
            fields.insert(15, enc_bytes(&public(name)));
        }
        if administers {
            fields.insert(12, enc_bytes(&named("signing key", "admin")));
        }
        if let Some(epoch) = maybe(&about["lastEpoch"], number) {
            fields.insert(17, enc_uint(epoch));
        }
        fields
    }

    fn encode(&self, name: &str, about: &Value) -> Vec<u8> {
        let mut fields = self.fields(name, about);
        let special = |value: &Value| self.octets(value, number(&about["epoch"]));
        if about["form"] == "grant" {
            [10, 11, 12, 19]
                .iter()
                .for_each(|secret| drop(fields.remove(secret)));
        }
        record::replace(&mut fields, &about["fields"], &special);
        let signer = key(maybe(&about["signedBy"], text).unwrap_or("admin"));
        record::sign(&mut fields, 14, &[10, 11, 12, 19], &signer);
        record::replace(&mut fields, &about["changedAfterwards"], &special);
        record::encode(&fields, about)
    }

    /// Wrap a capability for a member.
    fn wrap(&self, name: &str, about: &Value, plaintext: &[u8]) -> Vec<u8> {
        let recipient = x25519(maybe(&about["wrappedFor"], text).unwrap_or("bob")).1;
        let ephemeral = StaticSecret::from(self.named("ephemeral key", name));
        let sent = PublicKey::from(&ephemeral);
        // A point of small order gives the secret of all zeros with any key.
        let (sent, shared) = match maybe(&about["ephemeralKey"], text) {
            None => (sent, *ephemeral.diffie_hellman(&recipient).as_bytes()),
            Some("of small order") => (PublicKey::from([0; 32]), [0; 32]),
            Some(other) => panic!("unknown key {other}"),
        };
        let mut nonce = [0; 24];
        nonce.copy_from_slice(&self.named("wrap nonce", name)[..24]);
        let purpose = maybe(&about["purpose"], text).unwrap_or(PURPOSE);
        let wrapping = wrap_key(&shared, recipient.as_bytes(), sent.as_bytes());
        let committed = match maybe(&about["commitsTo"], text) {
            None => shared,
            Some("another key") => self.named("another key", name),
            Some(other) => panic!("unknown key {other}"),
        };
        let commitment = wrap_key_commitment(&committed, recipient.as_bytes(), sent.as_bytes());
        let mut fields = BTreeMap::from([
            (1, enc_uint(0)),
            (2, enc_bytes(sent.as_bytes())),
            (3, enc_bytes(&nonce)),
            (
                4,
                enc_bytes(&aead_seal(&wrapping, &nonce, purpose.as_bytes(), plaintext)),
            ),
            (5, enc_bytes(&commitment)),
        ]);
        let changed = maybe(&about["changed"], text).map(|field| match field {
            "nonce" => 3,
            "ciphertext" => 4,
            "commitment" => 5,
            other => panic!("cannot change {other}"),
        });
        if let Some(field) = changed {
            *fields.get_mut(&field).unwrap().last_mut().unwrap() ^= 1;
        }
        let wrapping = &about["wrapping"];
        record::replace(&mut fields, &wrapping["fields"], &|_| None);
        record::encode(&fields, wrapping)
    }
}

fn x25519(name: &str) -> ([u8; 32], PublicKey) {
    let secret = named("recipient key", name);
    (secret, PublicKey::from(&StaticSecret::from(secret)))
}

fn seal(fixture: &Value) -> Value {
    let names = Names::of(fixture);
    let cases = fixture["cases"].as_object().unwrap().iter();
    let cases = cases.map(|(name, about)| {
        let plaintext = names.encode(name, about);
        let sealed = match maybe(&about["form"], text) {
            None => json!({"wrapped": b64url_encode(&names.wrap(name, about, &plaintext))}),
            Some("grant") => json!({"grant": b64url_encode(&plaintext)}),
            Some(other) => panic!("unknown form {other}"),
        };
        (name.clone(), sealed)
    });
    let branches = names.branches.iter();
    let branches =
        branches.map(|name| ((*name).to_owned(), json!(hex::encode(names.branch(name).0))));
    json!({
        "setting": {
            "repository": hex::encode(names.repository().0),
            "branches": branches.collect::<Map<_, _>>(),
            "administrator": hex::encode(public("admin")),
            "recipient": hex::encode(x25519("bob").0),
        },
        "cases": cases.collect::<Map<_, _>>(),
    })
}

fn open(sealed: &Value) -> Result<Capability> {
    let bytes = b64url_decode(text(&sealed["wrapped"])).unwrap();
    let wrapped = WrappedSecret::decode(&bytes, Limits::default())?;
    let recipient = RecipientSecretKey::from_bytes(x25519("bob").0);
    unwrap_capability(
        &recipient,
        &wrapped,
        &key("admin").public(),
        Limits::default(),
    )
}

/// What a capability lets its holder do, as a fixture says it.
fn rights(names: &Names, capability: &Capability) -> Value {
    let grant = &capability.grant;
    let mut rights = json!({"epoch": grant.epoch.0});
    let mut topics = Map::new();
    let mut reads = Vec::new();
    for name in &names.branches {
        let id = names.branch(name);
        let scope = grant.branch_scope();
        if let Some(entry) = scope.iter().find(|entry| entry.branch == id) {
            assert_eq!(entry.topic.0, names.topic(name, grant.epoch.0));
            topics.insert((*name).into(), json!(true));
        }
        if let Some(secret) = capability.read_secret_for(&id, grant.epoch) {
            assert_eq!(
                secret.expose(),
                names.read_secret(name, grant.epoch.0).expose()
            );
            reads.push(*name);
        }
        // It is for this epoch only.
        for other in [grant.epoch.0 + 1, grant.epoch.0.saturating_sub(1)] {
            let other = Epoch(other);
            assert!(other == grant.epoch || capability.read_secret_for(&id, other).is_none());
        }
    }
    rights["branches"] = topics.keys().cloned().collect();
    if !reads.is_empty() {
        rights["reads"] = json!(reads);
    }
    if let Some(publisher) = capability.publisher_key() {
        let people = ["bob", "carol"].into_iter();
        let mut name = people.filter(|name| public(name) == publisher.public().to_bytes());
        rights["publishesAs"] = json!(name.next().expect("a known publisher"));
    }
    if let Some(admin) = capability.admin_key() {
        assert_eq!(admin.public(), key("admin").public());
        rights["administers"] = json!(true);
    }
    rights
}

fn check(id: &str, names: &Names, about: &Value, sealed: &Value) {
    let found = match maybe(&about["form"], text) {
        None => open(sealed).map(|capability| rights(names, &capability)),
        Some(_) => {
            let bytes = b64url_decode(text(&sealed["grant"])).unwrap();
            let grant = PublicGrant::decode(&bytes, Limits::default());
            let verified = grant.and_then(|grant| grant.verify(&key("admin").public()));
            verified.map(|()| json!({}))
        }
    };
    match (found, &about["accepted"]) {
        (Ok(found), expected) if expected.is_object() => assert_eq!(found, *expected, "{id}"),
        (Err(_), Value::Bool(false)) => {}
        (found, _) => panic!("{id}: {found:?}"),
    }
}

fn authorities(value: &Value) -> Vec<Authority> {
    let tokens = texts(value).into_iter().map(|token| match token {
        "read" => Authority::Read,
        "publish" => Authority::Publish,
        "admin" => Authority::Admin,
        other => panic!("unknown authority {other}"),
    });
    tokens.collect()
}

/// A member asks for a part of what a grant gives. The signer has to check that it is one.
fn check_delegation(id: &str, names: &Names, case: &Value) {
    let parent = &case["parent"];
    let mut about = parent.clone();
    about["form"] = "grant".into();
    let grant = names.encode(id, &about);
    let grant = PublicGrant::decode(&grant, Limits::default()).unwrap();
    let asked = &case["asks"];
    let whole = |member: &str| {
        maybe(&asked[member], |v| v)
            .unwrap_or(&parent[member])
            .clone()
    };
    let validity = whole("validity");
    let narrower = Delegation {
        branches: maybe(&asked["branches"], |branches| {
            texts(branches)
                .into_iter()
                .map(|name| names.branch(name))
                .collect()
        }),
        authority: authorities(&whole("authority")),
        validity: Validity {
            not_before: number(&validity[0]),
            not_after: number(&validity[1]),
        },
        max_epoch: maybe(&asked["lastEpoch"], number),
    };
    let child = delegate(&grant, &key(text(&case["signedBy"])), narrower);
    let expected = &case["delegated"];
    if *expected == Value::Bool(false) {
        return assert!(child.is_err(), "{id}");
    }
    let child = child.unwrap_or_else(|e| panic!("{id}: {e}"));
    child.verify(&key("admin").public()).unwrap();
    // What a recipient does with it.
    assert_eq!(
        PublicGrant::decode(&child.encode(), Limits::default()).unwrap(),
        child,
        "{id}"
    );
    let digest: [u8; 32] = Sha256::digest(grant.signing_bytes()).into();
    assert_eq!(child.parent_grant_id.map(|id| id.0), Some(digest), "{id}");
    assert_ne!(child.cap_nonce, grant.cap_nonce, "{id}");
    let scope = child.branch_scope();
    let branches: BTreeSet<&str> = names
        .branches
        .iter()
        .copied()
        .filter(|name| scope.iter().any(|entry| entry.branch == names.branch(name)))
        .collect();
    let mut found = json!({
        "epoch": child.epoch.0,
        "branches": branches,
        "authority": child.authority.iter().map(|a| match a {
            Authority::Read => "read",
            Authority::Publish => "publish",
            Authority::Admin => "admin",
        }).collect::<Vec<_>>(),
        "validity": [child.validity.not_before, child.validity.not_after],
    });
    if let Some(epoch) = child.max_epoch {
        found["lastEpoch"] = json!(epoch.0);
    }
    if child.publisher_pub == Some(public("bob")) {
        found["publisher"] = json!("bob");
    }
    assert_eq!(found, *expected, "{id}");
}

#[test]
fn capability_fixtures() {
    for fixture in fixtures("capabilities") {
        let names = Names::of(&fixture);
        for (name, case) in fixture["delegations"].as_object().into_iter().flatten() {
            check_delegation(name, &names, case);
        }
        if fixture["cases"].is_null() {
            continue;
        }
        let sealed = generated(&fixture, seal);
        for (name, case) in fixture["cases"].as_object().unwrap() {
            let id = format!("{}, {name}", text(&fixture["id"]));
            check(&id, &names, case, &sealed["cases"][name]);
        }
    }
}
