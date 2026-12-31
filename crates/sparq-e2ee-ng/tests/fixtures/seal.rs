//! Makes the sealed bytes of the fixtures from their descriptions. All keys, ids and nonces are
//! digests of names, so the same description always gives the same bytes. That would be
//! fatal for real data.

use crate::record::{self, Fields};
use crate::{list, maybe, number, text, texts};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sparq_crdt::codec::{b64url_decode, b64url_encode};
use sparq_e2ee_ng::cbor::{enc_array, enc_bytes, enc_text, enc_uint};
use sparq_e2ee_ng::crdt::{dataset_id, CrdtDataset};
use sparq_e2ee_ng::envelope::{BlockContext, BlockEnvelope, ObjectKind};
use sparq_e2ee_ng::ids::{
    BlockId, BranchId, CommitId, ContentId, Epoch, ObjectId, RepoId, Secret32, TopicId,
};
use sparq_e2ee_ng::keyschedule::read_secret_digest;
use sparq_e2ee_ng::object::{seal_object_deterministic, ObjectLayout, SealedObject};
use sparq_e2ee_ng::repo::{
    Apply, BranchTrust, CommitScope, EpochAuthority, Materialized, Repo, SealedCommit, DELTA_KIND,
    EPOCH_TRANSITION_KIND,
};
use sparq_e2ee_ng::sign::SecretSigningKey;
use std::collections::BTreeMap;

/// 32 bytes that stand for a name.
pub fn named(what: &str, name: &str) -> [u8; 32] {
    Sha256::digest(format!("sparq-e2ee-fixtures/1 {what} {name}")).into()
}

pub fn key(name: &str) -> SecretSigningKey {
    SecretSigningKey::from_seed(named("signing key", name))
}

pub fn public(name: &str) -> [u8; 32] {
    key(name).public().to_bytes()
}

/// An epoch as a fixture describes it.
#[derive(Clone)]
pub struct Keys {
    pub epoch: Epoch,
    pub topic: TopicId,
    pub k_read: Secret32,
    pub publishers: Vec<String>,
}

/// The branch of a fixture, and all that its members get from the administrator.
pub struct Setting {
    pub trust: BranchTrust,
    pub epochs: BTreeMap<String, Keys>,
}

impl Setting {
    pub fn of(fixture: &Value) -> Self {
        let id = text(&fixture["id"]);
        let epochs = fixture["epochs"].as_object().expect("epochs");
        let epochs = epochs.iter().map(|(name, epoch)| {
            let secret = format!("{id} {name}");
            let keys = Keys {
                epoch: Epoch(number(&epoch["epoch"])),
                topic: TopicId(named("topic", &secret)),
                k_read: Secret32(named("read secret", &secret)),
                publishers: texts(&epoch["publishers"])
                    .into_iter()
                    .map(String::from)
                    .collect(),
            };
            (name.clone(), keys)
        });
        Setting {
            trust: BranchTrust {
                repo: RepoId(named("repository", id)),
                branch: BranchId(named("branch", id)),
                admin: key("admin").public(),
            },
            epochs: epochs.collect(),
        }
    }

    pub fn authority(&self, epoch: &str) -> EpochAuthority {
        let keys = &self.epochs[epoch];
        EpochAuthority {
            epoch: keys.epoch,
            topic: keys.topic,
            publishers: keys.publishers.iter().map(|name| public(name)).collect(),
            read_secret_digest: self.digest(keys),
        }
    }

    fn digest(&self, keys: &Keys) -> sparq_e2ee_ng::ids::ReadSecretDigest {
        read_secret_digest(
            &keys.k_read,
            &self.trust.repo,
            &self.trust.branch,
            keys.epoch,
        )
    }

    pub fn scope(&self, epoch: Epoch) -> CommitScope {
        CommitScope {
            repo: self.trust.repo,
            branch: self.trust.branch,
            epoch,
        }
    }

    pub fn context(&self, epoch: Epoch, kind: ObjectKind) -> BlockContext {
        BlockContext {
            repo: self.trust.repo,
            branch: self.trust.branch,
            epoch,
            kind,
        }
    }

    pub fn to_json(&self) -> Value {
        let epochs = self.epochs.iter().map(|(name, keys)| {
            let publishers = keys.publishers.iter();
            let publishers: Map<_, _> = publishers
                .map(|name| (name.clone(), json!(hex::encode(public(name)))))
                .collect();
            let epoch = json!({
                "epoch": keys.epoch.0,
                "topic": hex::encode(keys.topic.0),
                "readSecret": hex::encode(keys.k_read.expose()),
                "readSecretDigest": hex::encode(self.digest(keys).as_bytes()),
                "publishers": publishers,
            });
            (name.clone(), epoch)
        });
        json!({
            "repository": hex::encode(self.trust.repo.0),
            "branch": hex::encode(self.trust.branch.0),
            "administrator": hex::encode(self.trust.admin.to_bytes()),
            "epochs": epochs.collect::<Map<_, _>>(),
        })
    }
}

/// Seal `plaintext`, with ids and nonces that `name` stands for.
pub fn seal(
    k_read: &Secret32,
    context: &BlockContext,
    name: &str,
    plaintext: &[u8],
    layout: ObjectLayout,
) -> SealedObject {
    let object = ObjectId(named("object", name));
    seal_object_deterministic(k_read, context, &object, plaintext, layout, |index| {
        let name = format!("{name} {index}");
        let mut nonce = [0; 24];
        nonce.copy_from_slice(&named("nonce", &name)[..24]);
        (BlockId(named("block", &name)), nonce)
    })
    .unwrap()
}

/// The sealed commits of a fixture.
pub struct Sealed {
    pub id: CommitId,
    pub content: ContentId,
    pub objects: SealedCommit,
}

fn blocks_to_json(object: &SealedObject) -> Value {
    let blocks = object.blocks.iter();
    blocks.map(|block| b64url_encode(&block.encode())).collect()
}

impl Sealed {
    fn to_json(&self) -> Value {
        let mut value = json!({
            "id": hex::encode(self.id.0),
            "content": hex::encode(self.content.0),
            "commit": blocks_to_json(&self.objects.commit),
        });
        let operations = &self.objects.operations;
        if !operations.is_empty() {
            value["operations"] = operations.iter().map(blocks_to_json).collect();
        }
        if let Some(snapshot) = &self.objects.snapshot {
            value["snapshot"] = blocks_to_json(snapshot);
        }
        value
    }
}

/// Everything that is generated for a fixture of the class `replay`.
pub fn replay(fixture: &Value) -> Value {
    let setting = Setting::of(fixture);
    let sealed = commits(fixture, &setting);
    let sealed = sealed.iter().map(|(name, c)| (name.clone(), c.to_json()));
    json!({
        "setting": setting.to_json(),
        "commits": sealed.collect::<Map<_, _>>(),
    })
}

fn commits(fixture: &Value, setting: &Setting) -> BTreeMap<String, Sealed> {
    let described = fixture["commits"].as_object().expect("commits");
    let mut sealed: BTreeMap<String, Sealed> = BTreeMap::new();
    while sealed.len() < described.len() {
        let before = sealed.len();
        for (name, about) in described {
            let needs = maybe(&about["parents"], texts).unwrap_or_default();
            let needs = needs.into_iter().chain(maybe(&about["sealedAgain"], text));
            let snapshot = maybe(&about["snapshotOf"], texts).unwrap_or_default();
            let ready = needs.chain(snapshot).all(|p| sealed.contains_key(p));
            if ready && !sealed.contains_key(name) {
                let commit = commit(fixture, setting, &sealed, name, about);
                sealed.insert(name.clone(), commit);
            }
        }
        assert!(sealed.len() > before, "the parents form a cycle");
    }
    sealed
}

fn commit(
    fixture: &Value,
    setting: &Setting,
    sealed: &BTreeMap<String, Sealed>,
    name: &str,
    about: &Value,
) -> Sealed {
    let unique = format!("{} {name}", text(&fixture["id"]));
    let keys = &setting.epochs[text(&about["in"])];
    // Anything else than the right secret is a fault to be found.
    let made_up = Secret32(named("read secret", &unique));
    let k_read = match maybe(&about["sealedUnder"], text) {
        None => &keys.k_read,
        Some("a made-up secret") => &made_up,
        Some(epoch) => &setting.epochs[epoch].k_read,
    };
    let context = |kind| setting.context(keys.epoch, kind);
    let part = |kind, what: &str, plaintext: &[u8]| {
        let name = format!("{unique} {what}");
        seal(
            k_read,
            &context(kind),
            &name,
            plaintext,
            ObjectLayout::default(),
        )
    };
    if let Some(original) = maybe(&about["sealedAgain"], text) {
        let original = &sealed[original];
        let from = &setting.epochs[text(&fixture["commits"][text(&about["sealedAgain"])]["in"])];
        let scope = setting.scope(from.epoch);
        let opened = original.objects.open(&from.k_read, &scope).unwrap();
        let record = opened.commit().expect("a valid commit").encode();
        let commit = part(ObjectKind::Commit, "commit", &record);
        return Sealed {
            id: commit.commit_id().unwrap(),
            content: original.content,
            objects: SealedCommit {
                commit,
                ..original.objects.clone()
            },
        };
    }

    let parents = texts(&about["parents"]).into_iter().map(|p| sealed[p].id);
    let mut payloads = Vec::new();
    let transition = maybe(&about["closes"], text).map(|old| &setting.epochs[old]);
    if let Some(old) = transition {
        payloads.push(transition_record(setting, old, keys, about));
    }
    for delta in maybe(&about["deltas"], list).into_iter().flatten() {
        payloads.push(envelope(setting, keys.epoch, delta));
    }
    payloads.extend(maybe(&about["operation"], text).map(|t| t.as_bytes().to_vec()));
    let kind = maybe(&about["operationSealedAs"], kind_of).unwrap_or(ObjectKind::Operation);
    let operations: Vec<SealedObject> = payloads
        .iter()
        .enumerate()
        .map(|(i, p)| part(kind, &format!("operation {i}"), p))
        .collect();
    let snapshot = maybe(&about["snapshotOf"], texts).map(|covered| {
        let state = snapshot(setting, sealed, &covered, about);
        part(ObjectKind::Snapshot, "snapshot", &state)
    });

    let author = text(&about["by"]);
    let kind = if transition.is_some() {
        EPOCH_TRANSITION_KIND
    } else {
        DELTA_KIND
    };
    let kind = maybe(&about["kind"], text).unwrap_or(kind);
    let recorded = maybe(&about["recordsEpoch"], number).unwrap_or(keys.epoch.0);
    let mut parents: Vec<[u8; 32]> = parents.map(|id| id.0).collect();
    parents.sort_unstable();
    let bytes = |octets: &[u8; 32]| enc_bytes(octets);
    let root = |object: &SealedObject| bytes(&object.merkle_root().unwrap());
    let mut record = Fields::from([
        (1, enc_uint(0)),
        (2, bytes(&setting.trust.repo.0)),
        (3, bytes(&setting.trust.branch.0)),
        (4, enc_uint(recorded)),
        (5, enc_array(&parents.iter().map(bytes).collect::<Vec<_>>())),
        (6, bytes(&public(author))),
        (7, enc_uint(number(&about["clock"]))),
        (8, enc_text(kind)),
        (
            9,
            enc_array(&operations.iter().map(root).collect::<Vec<_>>()),
        ),
    ]);
    record.extend(snapshot.as_ref().map(|object| (10, root(object))));
    let special = |value: &Value| {
        let ids = maybe(&value["identifiersOf"], texts);
        let mut ids: Vec<_> = match ids {
            None => record::made_up(maybe(&value["made-up identifiers"], number)?),
            Some(names) => names.into_iter().map(|name| sealed[name].id.0).collect(),
        };
        put_in_order(&mut ids, &value["order"]);
        Some(enc_array(&ids.iter().map(bytes).collect::<Vec<_>>()))
    };
    record::replace(&mut record, &about["fields"], &special);
    let signer = key(maybe(&about["signedBy"], text).unwrap_or(author));
    let signed = record::sign(&mut record, 11, &[], &signer);
    record::replace(&mut record, &about["changedAfterwards"], &special);
    let commit = part(
        ObjectKind::Commit,
        "commit",
        &record::encode(&record, about),
    );
    let label = "urn:jeswr:w3id:e2ee-ng:draft:2026-07 commit-content v0";
    let content = Sha256::new()
        .chain_update(label)
        .chain_update(&signed)
        .finalize();
    Sealed {
        id: commit.commit_id().unwrap(),
        content: ContentId(content.into()),
        objects: SealedCommit {
            commit,
            operations,
            snapshot,
        },
    }
}

/// Ascending, unless `order` says something else.
fn put_in_order(ids: &mut Vec<[u8; 32]>, order: &Value) {
    ids.sort_unstable();
    match maybe(order, text) {
        None => {}
        Some("descending") => ids.reverse(),
        Some("the first one twice") => ids.insert(0, ids[0]),
        Some(other) => panic!("unknown order {other}"),
    }
}

/// The canonical bytes of a delta that is described without what `ED-2` and `ED-3` fix.
fn envelope(setting: &Setting, epoch: Epoch, delta: &Value) -> Vec<u8> {
    let dataset = dataset_id(&setting.trust.repo, &setting.trust.branch);
    let mut envelope = json!({
        "format": "sparq-crdt-delta/1",
        "dataset": dataset.as_str(),
        "epoch": epoch.0.to_string(),
    });
    for (field, value) in delta.as_object().expect("a delta") {
        envelope[field] = value.clone();
    }
    // Its keys are sorted, and it has no numbers and only ASCII, so this is RFC 8785.
    envelope.to_string().into_bytes()
}

fn transition_record(setting: &Setting, old: &Keys, new: &Keys, about: &Value) -> Vec<u8> {
    let rekeyed = !about["snapshotOf"].is_null();
    let policy = if rekeyed {
        "history-rekeyed"
    } else {
        "forward-only"
    };
    let mut publishers: Vec<_> = new.publishers.iter().map(|name| public(name)).collect();
    publishers.sort_unstable();
    let publishers: Vec<_> = publishers.iter().map(|key| enc_bytes(key)).collect();
    let mut record = Fields::from([
        (1, enc_uint(0)),
        (2, enc_bytes(&setting.trust.repo.0)),
        (3, enc_bytes(&setting.trust.branch.0)),
        (4, enc_uint(old.epoch.0)),
        (5, enc_uint(new.epoch.0)),
        (6, enc_bytes(&old.topic.0)),
        (7, enc_bytes(&new.topic.0)),
        (8, enc_array(&publishers)),
        (9, enc_text(policy)),
        (11, enc_bytes(setting.digest(new).as_bytes())),
    ]);
    let special = |value: &Value| {
        let keys = &setting.epochs[maybe(&value["readSecretDigestOf"], text)?];
        Some(enc_bytes(setting.digest(keys).as_bytes()))
    };
    let changes = &about["record"];
    record::replace(&mut record, &changes["fields"], &special);
    let signer = maybe(&changes["signedBy"], text).unwrap_or("admin");
    record::sign(&mut record, 10, &[], &key(signer));
    record::replace(&mut record, &changes["changedAfterwards"], &special);
    record::encode(&record, changes)
}

/// The snapshot record for a transition whose ancestors are `covered`.
fn snapshot(
    setting: &Setting,
    sealed: &BTreeMap<String, Sealed>,
    covered: &[&str],
    about: &Value,
) -> Vec<u8> {
    let trust = setting.trust;
    let closes = text(&about["closes"]);
    assert_eq!(
        closes, "e0",
        "snapshots of later transitions are not described yet"
    );
    let mut repo = Repo::new(trust, setting.authority(closes), Default::default()).unwrap();
    let keys = &setting.epochs[closes];
    for name in covered {
        let opened = sealed[*name]
            .objects
            .open(&keys.k_read, &setting.scope(keys.epoch));
        repo.admit(opened.unwrap());
    }
    let mut state = Materialized::new(CrdtDataset::new(&trust.repo, &trust.branch));
    state.update(&repo).unwrap();
    let new = setting.epochs[text(&about["in"])].epoch;
    let mut label = repo.label();
    label.epoch = new;
    let state = state.state().save(&label).unwrap();
    let digests = |names: &Value, order: &Value| {
        let mut digests: Vec<_> = texts(names)
            .iter()
            .map(|name| sealed[*name].content.0)
            .collect();
        put_in_order(&mut digests, order);
        enc_bytes(&digests.concat())
    };
    let mut record = Fields::from([
        (1, enc_uint(0)),
        (2, enc_bytes(&trust.repo.0)),
        (3, enc_bytes(&trust.branch.0)),
        (4, enc_uint(new.0)),
        (5, digests(&about["parents"], &Value::Null)),
        (6, enc_bytes(&[])),
        (7, enc_bytes(&state)),
        (8, enc_bytes(&[])),
    ]);
    let changes = &about["snapshotRecord"];
    let special = |value: &Value| {
        let names = maybe(&value["contentDigestsOf"], |names| names)?;
        Some(digests(names, &value["order"]))
    };
    record::replace(&mut record, &changes["fields"], &special);
    record::encode(&record, changes)
}

/// The blocks of an object as they are in a fixture.
pub fn read_blocks(value: &Value) -> Vec<Vec<u8>> {
    let blocks = texts(value).into_iter();
    blocks.map(|block| b64url_decode(block).unwrap()).collect()
}

pub fn read_block(bytes: &[u8]) -> BlockEnvelope {
    BlockEnvelope::decode(bytes, Default::default()).unwrap()
}

pub fn digest(value: &Value) -> [u8; 32] {
    hex::decode(text(value)).unwrap().try_into().unwrap()
}

/// The read secret and the context for a block, where `about` says what is different from
/// a block of `kind` in the epoch `e0`.
pub fn part_of(setting: &Setting, about: &Value, kind: ObjectKind) -> (Secret32, BlockContext) {
    let keys = &setting.epochs[maybe(&about["epoch"], text).unwrap_or("e0")];
    let another = |member: &str| match maybe(&about[member], text) {
        None => None,
        Some("another") => Some(named(member, "another")),
        Some(other) => panic!("unknown {member} {other}"),
    };
    let mut context = setting.context(keys.epoch, kind);
    context.repo = another("repository").map_or(context.repo, RepoId);
    context.branch = another("branch").map_or(context.branch, BranchId);
    context.kind = maybe(&about["kind"], kind_of).unwrap_or(kind);
    let k_read = match another("readSecret") {
        None => setting.epochs["e0"].k_read.clone(),
        Some(secret) => Secret32(secret),
    };
    (k_read, context)
}

pub fn kind_of(value: &Value) -> ObjectKind {
    match text(value) {
        "commit" => ObjectKind::Commit,
        "operation" => ObjectKind::Operation,
        "snapshot" => ObjectKind::Snapshot,
        other => panic!("unknown kind {other}"),
    }
}
