//! Throwaway generator that prints the deterministic golden vectors baked into
//! `tests/vectors.rs`. Run: `cargo run -p sparq-e2ee-ng --example gen_vectors`.

use curve25519_dalek::constants::EIGHT_TORSION;
use curve25519_dalek::traits::Identity;
use curve25519_dalek::{EdwardsPoint, Scalar};
use sha2::{Digest, Sha512};
use sparq_e2ee_ng::capability::{
    base_grant, Authority, BranchReadSecret, Capability, ScopedBranch, Validity,
    CAPABILITY_WRAP_AAD,
};
use sparq_e2ee_ng::envelope::{open_block, seal_block, BlockContext, Commit, ObjectKind};
use sparq_e2ee_ng::epoch::{EpochTransition, HistoryPolicy};
use sparq_e2ee_ng::ids::{
    AuthorKeyId, BlockId, BranchId, CommitId, Epoch, ObjectId, ObjectRoot, RepoId, Secret32, TopicId,
};
use sparq_e2ee_ng::keyschedule::{block_key, block_key_commitment, object_key, read_secret_digest};
use sparq_e2ee_ng::object::{seal_object_deterministic, ObjectLayout};
use sparq_e2ee_ng::sign::SecretSigningKey;
use sparq_e2ee_ng::suite::AEAD_NONCE_LEN;
use sparq_e2ee_ng::wrap::{wrap_with, RecipientSecretKey};

fn main() {
    // key schedule
    let k = Secret32([4u8; 32]);
    let repo = RepoId::from_bytes([1u8; 32]);
    let branch = BranchId::from_bytes([2u8; 32]);
    let object = ObjectId::from_bytes([5u8; 32]);
    let ok = object_key(&k, &repo, &branch, Epoch(7), &object);
    let bk = block_key(&ok, &BlockId::from_bytes([6u8; 32]), 0);
    println!("OBJECT_KEY = {}", hex::encode(ok));
    println!("BLOCK_KEY  = {}", hex::encode(bk));
    let commitment = block_key_commitment(&ok, &BlockId::from_bytes([6u8; 32]), 0);
    println!("BLOCK_KEY_COMMITMENT = {}", hex::encode(commitment));
    let digest = read_secret_digest(&k, &repo, &branch, Epoch(7));
    println!("READ_SECRET_DIGEST = {}", hex::encode(digest.as_bytes()));

    // capability public grant (admin-signed; ed25519 is deterministic)
    let admin = SecretSigningKey::from_seed([1u8; 32]);
    let mut grant = base_grant(
        repo,
        branch,
        Epoch(7),
        TopicId::from_bytes([3u8; 32]),
        Validity { not_before: 100, not_after: 200 },
        vec!["wss://broker.example".to_string()],
    );
    grant.authority = vec![Authority::Read];
    grant.read_secret_digests = vec![read_secret_digest(&k, &repo, &branch, Epoch(7))];
    grant.cap_nonce = [0x11u8; 32]; // pin the otherwise-random nonce for a stable vector
    grant.sign(&admin);
    println!("GRANT_PUBLIC = {}", hex::encode(grant.encode()));
    println!("CAP_ID = {}", hex::encode(grant.cap_id().as_bytes()));

    // block envelope (fixed nonce + block id => deterministic ciphertext)
    let ctx = BlockContext { repo, branch, epoch: Epoch(7), kind: ObjectKind::Operation };
    let env = seal_block(
        &k,
        &ctx,
        &object,
        &BlockId::from_bytes([6u8; 32]),
        0,
        1,
        [7u8; AEAD_NONCE_LEN],
        b"some quads",
    )
    .unwrap();
    println!("BLOCK_ENVELOPE = {}", hex::encode(env.encode()));
    println!("COMMIT_ID_OF_BLOCK = {}", hex::encode(env.commit_id().as_bytes()));

    // commit plaintext (fixed author seed)
    let author = SecretSigningKey::from_seed([3u8; 32]);
    let mut commit = Commit {
        repo,
        branch,
        epoch: Epoch(7),
        parents: vec![CommitId::from_bytes([8u8; 32])],
        author: AuthorKeyId::from_bytes([0u8; 32]),
        clock: 42,
        crdt_kind: "sparq-crdt-delta/1".to_string(),
        operations: vec![ObjectRoot::from_bytes(*object.as_bytes())],
        snapshot: None,
        author_sig: None,
    };
    commit.sign(&author);
    println!("COMMIT_PLAINTEXT = {}", hex::encode(commit.encode()));
    println!("COMMIT_CONTENT_ID = {}", hex::encode(commit.content_id().as_bytes()));

    // Signatures of the same commit by the same author that must be refused.
    let message = commit.signing_bytes();
    let public = author.public().to_bytes();
    let a = ed25519_dalek::SigningKey::from_bytes(&author.to_seed()).to_scalar();
    let signature = |r_point: EdwardsPoint, r: Scalar| {
        let r_bytes = r_point.compress().to_bytes();
        let k = Scalar::from_hash(Sha512::new().chain_update(r_bytes).chain_update(public).chain_update(&message));
        hex::encode([r_bytes, (r + k * a).to_bytes()].concat())
    };
    println!("SIGNATURE_R_IDENTITY = {}", signature(EdwardsPoint::identity(), Scalar::ZERO));
    let r = Scalar::from(5u8);
    println!("SIGNATURE_R_MIXED_ORDER = {}", signature(EdwardsPoint::mul_base(&r) + EIGHT_TORSION[1], r));

    // epoch transition (fixed admin seed)
    let mut t = EpochTransition {
        repo,
        branch,
        old_epoch: Epoch(7),
        new_epoch: Epoch(8),
        old_topic: TopicId::from_bytes([3u8; 32]),
        new_topic: TopicId::from_bytes([4u8; 32]),
        new_publishers: vec![SecretSigningKey::from_seed([2u8; 32]).public().to_bytes()],
        history_policy: HistoryPolicy::ForwardOnly,
        new_read_secret_digest: read_secret_digest(
            &Secret32([10u8; 32]),
            &repo,
            &branch,
            Epoch(8),
        ),
        admin_sig: None,
    };
    t.sign(&admin, &Secret32([10u8; 32])).unwrap();
    println!("EPOCH_TRANSITION = {}", hex::encode(t.encode()));

    // wrapped secret (fixed ephemeral seed + nonce)
    let recipient = RecipientSecretKey::from_bytes([5u8; 32]);
    let w = wrap_with(
        [11u8; 32],
        [12u8; AEAD_NONCE_LEN],
        &recipient.public(),
        b"K_read",
        b"purpose:cap",
    )
    .unwrap();
    println!("WRAPPED_SECRET = {}", hex::encode(w.encode()));

    // secret-bearing capability
    let publisher = SecretSigningKey::from_seed([2u8; 32]);
    let mut write =
        Capability::new_write(base_grant(
            repo, branch, Epoch(7), TopicId::from_bytes([3u8; 32]),
            Validity { not_before: 100, not_after: 200 },
            vec!["wss://broker.example".to_string()],
        ), Secret32([9u8; 32]), &publisher).unwrap();
    write.grant.cap_nonce = [0x42; 32];
    write.grant.sign(&admin);
    println!("CAP_SECRET = {}", hex::encode(write.encode_secret()));

    // secret-bearing read capability over two branches (field 19), and wrapped
    let branch2 = BranchId::from_bytes([6u8; 32]);
    let mut grant = write.grant.clone();
    grant
        .set_branch_scope(vec![
            ScopedBranch { branch, topic: TopicId::from_bytes([3u8; 32]) },
            ScopedBranch { branch: branch2, topic: TopicId::from_bytes([4u8; 32]) },
        ])
        .unwrap();
    let secrets = vec![
        BranchReadSecret { branch, secret: Secret32([9u8; 32]) },
        BranchReadSecret { branch: branch2, secret: Secret32([10u8; 32]) },
    ];
    let mut read = Capability::new_read_set(grant, secrets).unwrap();
    read.grant.sign(&admin);
    println!("CAP_ID_MULTI_BRANCH = {}", hex::encode(read.grant.cap_id().as_bytes()));
    println!("CAP_SECRET_MULTI_BRANCH = {}", hex::encode(read.encode_secret()));
    let w = wrap_with(
        [11u8; 32],
        [12u8; AEAD_NONCE_LEN],
        &recipient.public(),
        &read.encode_secret(),
        CAPABILITY_WRAP_AAD,
    )
    .unwrap();
    println!("CAP_WRAPPED_MULTI_BRANCH = {}", hex::encode(w.encode()));

    // chunked object: root, leaves, then internal nodes
    let sealed = seal_object_deterministic(
        &k,
        &ctx,
        &object,
        b"some quads",
        ObjectLayout { chunk_size: 4, arity: 2 },
        |i| (BlockId::from_bytes([0x10 + i as u8; 32]), [0x20 + i as u8; AEAD_NONCE_LEN]),
    )
    .unwrap();
    for b in &sealed.blocks {
        if [0, 4, 5].contains(&b.chunk_index) {
            let node = open_block(&k, &ctx, b).unwrap();
            println!("OBJECT_NODE_PLAINTEXT.{} = {}", b.chunk_index, hex::encode(node));
        }
        println!("OBJECT_BLOCKS.{} = {}", b.chunk_index, hex::encode(b.encode()));
    }
    println!("OBJECT_MERKLE_ROOT = {}", hex::encode(sealed.merkle_root().unwrap()));
}
