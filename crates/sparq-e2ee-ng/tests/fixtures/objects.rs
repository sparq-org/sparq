//! The class `objects`: which trees of blocks are an object, and which plaintext it has.
//!
//! The crate only seals well-formed objects, so this seals the blocks itself, from
//! "Blocks and objects" in Annex A of the draft.

use crate::record::{encode, replace};
use crate::seal::{digest, kind_of, named, part_of, Setting};
use crate::{fixtures, generated, list, maybe, number, text, texts};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sparq_crdt::codec::{b64url_decode, b64url_encode};
use sparq_e2ee_ng::cbor::{
    enc_array, enc_bytes, enc_map, enc_text, enc_uint, read_struct_map, Limits, Reader,
};
use sparq_e2ee_ng::envelope::{BlockContext, BlockEnvelope, Commit, ObjectKind, PAD_CLASSES};
use sparq_e2ee_ng::error::Error;
use sparq_e2ee_ng::ids::{AuthorKeyId, BlockId, ObjectId, ObjectRoot};
use sparq_e2ee_ng::keyschedule::{block_key, block_key_commitment, object_key};
use sparq_e2ee_ng::object::{open_object_to, seal_object, ObjectLimits};
use sparq_e2ee_ng::repo::{
    Inbox, DELTA_KIND, MAX_OBJECT_BLOCKS, MAX_OBJECT_SIZE, MAX_OPERATION_LEN,
};
use sparq_e2ee_ng::suite::{aead_open, aead_seal};
use sparq_e2ee_ng::SUITE_V0;
use std::collections::{BTreeMap, BTreeSet};

/// What the object of a case is, unless it says something else.
fn kind(case: &Value) -> ObjectKind {
    maybe(&case["kind"], kind_of).unwrap_or(ObjectKind::Operation)
}

/// A sealed block, and what a node says about it.
struct Block {
    id: [u8; 32],
    position: u64,
    level: u64,
    /// Plaintext octets below it.
    len: u64,
    bytes: Vec<u8>,
    digest: [u8; 32],
}

/// The associated data of a block. `place` is its position and the number of blocks.
fn associated(
    context: &BlockContext,
    suite: &str,
    object: [u8; 32],
    block: [u8; 32],
    place: [u64; 2],
    class: u64,
    commitment: [u8; 32],
) -> Vec<u8> {
    enc_map(vec![
        (1, enc_uint(0)),
        (2, enc_text(suite)),
        (3, enc_bytes(&context.repo.0)),
        (4, enc_bytes(&context.branch.0)),
        (5, enc_uint(context.epoch.0)),
        (6, enc_bytes(&object)),
        (7, enc_bytes(&block)),
        (8, enc_uint(place[0])),
        (9, enc_uint(place[1])),
        (10, enc_uint(context.kind as u64)),
        (11, enc_uint(class)),
        (12, enc_bytes(&commitment)),
    ])
}

/// The blocks of one case, children before the nodes that name them.
struct Maker<'a> {
    setting: &'a Setting,
    /// Different for each case, so that all identifiers are.
    unique: String,
    case: &'a Value,
    made: BTreeMap<String, Block>,
}

impl Maker<'_> {
    fn blocks(mut self) -> BTreeMap<String, Block> {
        let described = match maybe(&self.case["levels"], number) {
            None => list(&self.case["blocks"]).to_vec(),
            Some(levels) => tower(levels, &self.case["plaintext"]),
        };
        for (index, about) in described.iter().enumerate().rev() {
            let block = self.block(index as u64, described.len() as u64, about);
            self.made.insert(text(&about["name"]).to_owned(), block);
        }
        self.made
    }

    fn named(&self, what: &str, name: &str) -> [u8; 32] {
        named(what, &format!("{} {name}", self.unique))
    }

    /// The plaintext of a node, its level, and the octets below it.
    fn node(&self, about: &Value, children: &[Value]) -> (Vec<u8>, u64, u64) {
        let (mut below, mut len) = (0, 0);
        let links = children.iter().map(|child| {
            let name = child.as_str().unwrap_or_else(|| text(&child["block"]));
            let block = &self.made[name];
            below = below.max(block.level);
            len += block.len;
            let made_up = |member: &str| self.named(member, &format!("made up for {name}"));
            let get = |member: &str, real| match maybe(&child[member], text) {
                None => real,
                Some("made up") => made_up(member),
                Some(other) => panic!("unknown {member} {other}"),
            };
            enc_map(vec![
                (1, enc_bytes(&get("identifier", block.id))),
                (
                    2,
                    enc_uint(maybe(&child["position"], number).unwrap_or(block.position)),
                ),
                (3, enc_bytes(&get("digest", block.digest))),
            ])
        });
        let links: Vec<Vec<u8>> = links.collect();
        let level = maybe(&about["level"], number).unwrap_or(below + 1);
        let len = maybe(&about["octetsBelow"], number).unwrap_or(len);
        let node = vec![
            (
                1,
                enc_uint(maybe(&about["nodeVersion"], number).unwrap_or(0)),
            ),
            (2, enc_uint(level)),
            (3, enc_array(&links)),
            (4, enc_uint(len)),
        ];
        (enc_map(node), level, len)
    }

    fn block(&self, index: u64, count: u64, about: &Value) -> Block {
        let name = text(&about["name"]);
        let (plaintext, level, len) = match maybe(&about["children"], list) {
            Some(children) => self.node(about, children),
            None => {
                let plaintext = text(&about["text"]).as_bytes().to_vec();
                let len = plaintext.len() as u64;
                (plaintext, 0, len)
            }
        };
        let id = match maybe(&about["identifierOf"], text) {
            None => self.named("block", name),
            Some(other) => self.made[other].id,
        };
        let object = self.named("object", maybe(&about["object"], text).unwrap_or("object"));
        let position = maybe(&about["position"], number).unwrap_or(index);
        let count = maybe(&about["count"], number).unwrap_or(count);
        let suite = maybe(&about["suite"], text).unwrap_or(SUITE_V0);

        let smallest = PAD_CLASSES
            .into_iter()
            .find(|class| *class >= 4 + plaintext.len());
        let padded = maybe(&about["paddedTo"], number).map_or(smallest.unwrap(), |n| n as usize);
        let class = maybe(&about["class"], number).unwrap_or(padded as u64);
        let filler = maybe(&about["filler"], number).unwrap_or(0) as u8;
        let declared = maybe(&about["length"], number).unwrap_or(plaintext.len() as u64);
        let mut octets = (declared as u32).to_be_bytes().to_vec();
        octets.extend(&plaintext);
        octets.resize(padded, filler);

        // What the author took for the context.
        let sealed_for = &about["sealedFor"];
        let (k_read, context) = part_of(self.setting, sealed_for, kind(self.case));
        let for_position = maybe(&sealed_for["position"], number).unwrap_or(position);
        let for_count = maybe(&sealed_for["count"], number).unwrap_or(count);
        let for_object = maybe(&sealed_for["object"], text);
        let for_object = for_object.map_or(object, |name| self.named("object", name));
        let (block_id, object_id) = (BlockId(id), ObjectId(for_object));
        let scope = (&context.repo, &context.branch, context.epoch);
        let under = object_key(&k_read, scope.0, scope.1, scope.2, &object_id);
        let commitment = match maybe(&about["commitsTo"], text) {
            None => block_key_commitment(&under, &block_id, for_position),
            Some("another key") => {
                block_key_commitment(&self.named("object key", name), &block_id, for_position)
            }
            Some(other) => panic!("unknown key {other}"),
        };
        let place = [for_position, for_count];
        let associated = associated(&context, suite, for_object, id, place, class, commitment);
        let mut nonce = [0; 24];
        nonce.copy_from_slice(&self.named("nonce", name)[..24]);
        let key = block_key(&under, &block_id, for_position);
        let mut fields = BTreeMap::from([
            (1, enc_uint(maybe(&about["version"], number).unwrap_or(0))),
            (2, enc_bytes(&id)),
            (3, enc_bytes(&object)),
            (4, enc_uint(position)),
            (5, enc_uint(count)),
            (6, enc_text(suite)),
            (7, enc_bytes(&nonce)),
            (8, enc_bytes(&aead_seal(&key, &nonce, &associated, &octets))),
            (9, enc_uint(class)),
            (10, enc_bytes(&commitment)),
        ]);
        replace(&mut fields, &about["fields"], &|_| None);
        change(&mut fields, &about["changed"]);
        // It covers the fields that are known, in their one encoding, unless the author hashed
        // the octets.
        let covered = match maybe(&about["digestOf"], text) {
            None => encode(&fields, &Value::Null),
            Some("these octets") => encode(&fields, about),
            Some(other) => panic!("unknown digest of {other}"),
        };
        replace(&mut fields, &about["changedAfterwards"], &|_| None);
        change(&mut fields, &about["changedOnTheWay"]);
        Block {
            id,
            position,
            level,
            len,
            bytes: encode(&fields, about),
            digest: Sha256::digest(covered).into(),
        }
    }
}

/// Change one bit of a field.
fn change(fields: &mut BTreeMap<u64, Vec<u8>>, field: &Value) {
    let field = match maybe(field, text) {
        None => return,
        Some("nonce") => 7,
        Some("ciphertext") => 8,
        Some("commitment") => 10,
        Some(other) => panic!("cannot change {other}"),
    };
    *fields.get_mut(&field).unwrap().last_mut().unwrap() ^= 1;
}

/// A root of the given level above one node per level and a single leaf.
fn tower(levels: u64, plaintext: &Value) -> Vec<Value> {
    let name = |level| match level {
        level if level == levels => "root".into(),
        0 => "leaf".into(),
        level => format!("level {level}"),
    };
    let nodes = (1..=levels).rev();
    let nodes = nodes.map(|level| json!({"name": name(level), "children": [name(level - 1)]}));
    let leaf = json!({"name": name(0), "text": plaintext});
    nodes.chain([leaf]).collect()
}

fn seal(fixture: &Value) -> Value {
    let setting = Setting::of(fixture);
    let cases = fixture["cases"].as_object().unwrap().iter();
    let cases = cases.map(|(name, case)| {
        let blocks = Maker {
            setting: &setting,
            unique: format!("{} {name}", text(&fixture["id"])),
            case,
            made: BTreeMap::new(),
        }
        .blocks();
        let sealed = json!({
            "root": hex::encode(blocks["root"].digest),
            "blocks": blocks
                .iter()
                .map(|(name, block)| (name.clone(), json!(b64url_encode(&block.bytes))))
                .collect::<Map<_, _>>(),
        });
        (name.clone(), sealed)
    });
    json!({
        "setting": setting.to_json(),
        "cases": cases.collect::<Map<_, _>>(),
    })
}

/// The fixed limits of Annex A for an operation object. A snapshot has local ones only.
fn limits(kind: ObjectKind) -> ObjectLimits {
    match kind {
        ObjectKind::Snapshot => ObjectLimits::default(),
        _ => ObjectLimits {
            max_blocks: MAX_OBJECT_BLOCKS,
            max_padded_len: MAX_OBJECT_SIZE,
            max_plaintext_len: MAX_OPERATION_LEN,
            max_level: 64,
            cbor: Limits::default(),
        },
    }
}

/// What a commit that names an operation object says about it.
fn through_a_commit(setting: &Setting, root: [u8; 32], blocks: &[Vec<u8>]) -> &'static str {
    let keys = &setting.epochs["e0"];
    let trust = setting.trust;
    let author = crate::seal::key("alice");
    let mut commit = Commit {
        repo: trust.repo,
        branch: trust.branch,
        epoch: keys.epoch,
        parents: Vec::new(),
        author: AuthorKeyId(author.public().to_bytes()),
        clock: 1,
        crdt_kind: DELTA_KIND.into(),
        operations: vec![ObjectRoot(root)],
        snapshot: None,
        author_sig: None,
    };
    commit.sign(&author);
    let context = setting.context(keys.epoch, ObjectKind::Commit);
    let object = seal_object(
        &keys.k_read,
        &context,
        &ObjectId::random(),
        &commit.encode(),
    );
    let object = object.unwrap();
    let mut inbox = Inbox::new(trust.repo, trust.branch, 1 << 26);
    inbox.add_read_secret(keys.epoch, keys.k_read.clone());
    inbox.want(object.commit_id().unwrap());
    let commit = object.blocks.iter().map(BlockEnvelope::encode);
    for block in commit.chain(blocks.iter().cloned()) {
        // An error says that this is no block.
        let _ = inbox.add_block(&block);
    }
    let ready = inbox.take_ready();
    match ready.first() {
        None => "incomplete",
        Some((_, opened)) if opened.unreadable().is_some() => "invalid",
        Some(_) => "opens",
    }
}

fn check(id: &str, setting: &Setting, case: &Value, sealed: &Value) {
    let blocks: BTreeMap<&str, Vec<u8>> = sealed["blocks"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, block)| (name.as_str(), b64url_decode(text(block)).unwrap()))
        .collect();
    let received = maybe(&case["received"], texts);
    let received = received.unwrap_or_else(|| blocks.keys().copied().collect());
    let received: Vec<Vec<u8>> = received.into_iter().map(|b| blocks[b].clone()).collect();
    let root = digest(&sealed["root"]);

    // Octets that are not a block do not count as received.
    let decoded = received
        .iter()
        .filter_map(|b| BlockEnvelope::decode(b, Limits::default()).ok());
    let mut store: BTreeMap<BlockId, BlockEnvelope> = decoded.map(|b| (b.block_id, b)).collect();
    let first = store.values().find(|block| block.digest() == root).cloned();
    let kind = kind(case);
    let opened_as = &case["openedAs"];
    let (k_read, context) = part_of(setting, opened_as, kind);
    let mut limits = limits(kind);
    if let Some(len) = maybe(&case["localLimit"], number) {
        limits.max_plaintext_len = len as usize;
    }
    let opened = first
        .map(|first| open_object_to(&k_read, &context, &first, &mut store, Vec::new(), limits));
    match text(&case["expect"]) {
        "opens" => {
            let plaintext = opened
                .expect("the root")
                .unwrap_or_else(|e| panic!("{id}: {e}"));
            assert_eq!(
                String::from_utf8(plaintext).unwrap(),
                text(&case["plaintext"]),
                "{id}"
            );
        }
        "not processed" => {
            let error = opened.expect("the root").unwrap_err();
            assert!(matches!(error, Error::LimitExceeded(_)), "{id}: {error}");
        }
        "invalid" => assert!(opened.expect("the root").is_err(), "{id}"),
        "incomplete" => assert!(opened.is_none_or(|opened| opened.is_err()), "{id}"),
        other => panic!("{id}: unknown outcome {other}"),
    }
    if kind == ObjectKind::Operation && opened_as.is_null() {
        let found = through_a_commit(setting, root, &received);
        assert_eq!(found, text(&case["expect"]), "{id}, named by a commit");
    }
}

/// The rules for senders, on two seals of one plaintext by this crate.
fn check_sealing(id: &str, setting: &Setting, octets: usize) {
    let keys = &setting.epochs["e0"];
    let context = setting.context(keys.epoch, ObjectKind::Snapshot);
    let plaintext = vec![7; octets];
    let mut seen = BTreeSet::new();
    let mut new = |value: &[u8]| assert!(seen.insert(value.to_vec()), "{id}: used twice");
    for _ in 0..2 {
        let object = ObjectId::random();
        let sealed = seal_object(&keys.k_read, &context, &object, &plaintext).unwrap();
        new(&object.0);
        let scope = (&context.repo, &context.branch, context.epoch);
        let under = object_key(&keys.k_read, scope.0, scope.1, scope.2, &object);
        // By position. What is left are the inner blocks.
        let mut leaves = sealed.block_count();
        let mut inner = BTreeMap::new();
        for block in &sealed.blocks {
            for value in [&block.block_id.0[..], &block.nonce, &block.key_commitment] {
                new(value);
            }
            new(&block.ciphertext);
            let key = block_key(&under, &block.block_id, block.chunk_index);
            let associated = associated(
                &context,
                SUITE_V0,
                object.0,
                block.block_id.0,
                [block.chunk_index, sealed.block_count() as u64],
                block.pad_class,
                block_key_commitment(&under, &block.block_id, block.chunk_index),
            );
            let padded = aead_open(&key, &block.nonce, &associated, &block.ciphertext).unwrap();
            let (len, rest) = padded.split_first_chunk::<4>().unwrap();
            let (content, filler) = rest.split_at(u32::from_be_bytes(*len) as usize);
            let class = PAD_CLASSES
                .into_iter()
                .find(|class| *class >= 4 + content.len());
            assert_eq!(padded.len(), class.unwrap(), "{id}: not the smallest class");
            assert!(filler.iter().all(|octet| *octet == 0), "{id}: filler");
            if content.iter().any(|octet| *octet != 7) {
                inner.insert(block.chunk_index, level(content));
                leaves -= 1;
            }
        }
        // The root, then the levels from below, after the leaves.
        let root = inner.remove(&0).expect("a root");
        let positions: Vec<u64> = inner.keys().copied().collect();
        let after: Vec<u64> = (leaves as u64 + 1..sealed.block_count() as u64).collect();
        assert_eq!(positions, after, "{id}: positions");
        assert!(
            inner.values().is_sorted() && inner.values().all(|level| *level < root),
            "{id}"
        );
    }
}

/// Field 2 of a node.
fn level(node: &[u8]) -> u64 {
    let mut reader = Reader::new(node, Limits::default());
    let mut level = 0;
    read_struct_map(&mut reader, |reader, key| {
        match key {
            2 => level = reader.uint()?,
            _ => reader.skip_value()?,
        }
        Ok(true)
    })
    .unwrap();
    level
}

#[test]
fn object_fixtures() {
    for fixture in fixtures("objects") {
        let sealed = generated(&fixture, seal);
        let setting = Setting::of(&fixture);
        for octets in maybe(&fixture["seals"], list).into_iter().flatten() {
            let octets = number(octets) as usize;
            check_sealing(text(&fixture["id"]), &setting, octets);
        }
        for (name, case) in fixture["cases"].as_object().unwrap() {
            let id = format!("{}, {name}", text(&fixture["id"]));
            check(&id, &setting, case, &sealed["cases"][name]);
        }
    }
}
