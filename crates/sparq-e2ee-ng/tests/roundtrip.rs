//! Behavioral tests: deterministic encoding, fail-closed parsing, seal/open,
//! sign/verify, capability separation + delegation, and epoch transitions.

use sparq_e2ee_ng::capability::{
    base_grant, delegate, delegate_capability, unwrap_capability, wrap_capability, Authority,
    BranchReadSecret, Capability, Delegation, PublicGrant, ScopedBranch, Validity,
    CAPABILITY_WRAP_AAD,
};
use sparq_e2ee_ng::cbor::{enc_bytes, enc_map, enc_uint, Limits, Reader, Writer};
use sparq_e2ee_ng::envelope::{
    open_block, seal_block, seal_block_random, BlockContext, BlockEnvelope, Commit, ObjectKind,
    PAD_CLASSES,
};
use sparq_e2ee_ng::epoch::{EpochTransition, HistoryPolicy};
use sparq_e2ee_ng::error::Error;
use sparq_e2ee_ng::ids::{
    AuthorKeyId, BranchId, CommitId, Epoch, ObjectId, ObjectRoot, ReadSecretDigest, RepoId,
    Secret32, TopicId,
};
use sparq_e2ee_ng::keyschedule::{
    block_key, block_key_commitment, object_key, read_secret_digest, wrap_key, wrap_key_commitment,
};
use sparq_e2ee_ng::sign::SecretSigningKey;
use sparq_e2ee_ng::suite::AEAD_NONCE_LEN;
use sparq_e2ee_ng::wrap::{
    unwrap, wrap, wrap_with, RecipientPublicKey, RecipientSecretKey, WrappedSecret,
};

fn lim() -> Limits {
    Limits::default()
}

// --- helpers ----------------------------------------------------------------

fn admin() -> SecretSigningKey {
    SecretSigningKey::from_seed([1u8; 32])
}

/// A single-branch read capability, signed by [`admin`].
fn signed_read_cap() -> Capability {
    let mut cap = Capability::new_read(sample_grant(), Secret32([9u8; 32])).unwrap();
    cap.grant.sign(&admin());
    cap
}

fn primary_secret(cap: &Capability) -> Option<[u8; 32]> {
    cap.read_secret_for(&cap.grant.branch, cap.grant.epoch).map(|s| *s.expose())
}

fn sample_grant() -> PublicGrant {
    base_grant(
        RepoId::from_bytes([1u8; 32]),
        BranchId::from_bytes([2u8; 32]),
        Epoch(7),
        TopicId::from_bytes([3u8; 32]),
        Validity { not_before: 100, not_after: 200 },
        vec!["wss://broker.example".to_string()],
    )
}

// ============================================================================
// CBOR determinism + fail-closed parsing
// ============================================================================

#[test]
fn cbor_canonical_is_deterministic() {
    // A map supplied out of key order encodes identically to in-order.
    let a = enc_map(vec![
        (3, enc_uint(30)),
        (1, enc_uint(10)),
        (2, enc_bytes(b"x")),
    ]);
    let b = enc_map(vec![
        (1, enc_uint(10)),
        (2, enc_bytes(b"x")),
        (3, enc_uint(30)),
    ]);
    assert_eq!(a, b, "map key order must not affect canonical bytes");
}

#[test]
fn cbor_rejects_indefinite_length() {
    // 0xbf = map(indefinite). Must be rejected.
    let mut r = Reader::new(&[0xbf], lim());
    assert!(matches!(r.map_header(), Err(Error::NonCanonical(_))));
}

#[test]
fn cbor_rejects_non_shortest_int() {
    // 0x18 0x05 = uint 5 in 1-byte form, but 5 fits inline -> non-canonical.
    let mut r = Reader::new(&[0x18, 0x05], lim());
    assert!(matches!(r.uint(), Err(Error::NonCanonical(_))));
}

#[test]
fn cbor_rejects_trailing_bytes() {
    let mut w = Writer::new();
    w.uint(1);
    let mut bytes = w.into_bytes();
    bytes.push(0x00); // trailing
    let mut r = Reader::new(&bytes, lim());
    r.uint().unwrap();
    assert!(matches!(r.finish(), Err(Error::NonCanonical(_))));
}

#[test]
fn cbor_enforces_limits() {
    // Declare a byte string of length 10 but with a tiny max_str_len.
    let tight = Limits { max_str_len: 4, ..Limits::default() };
    let mut w = Writer::new();
    w.bytes(&[0u8; 10]);
    let bytes = w.into_bytes();
    let mut r = Reader::new(&bytes, tight);
    assert!(matches!(r.bytes(), Err(Error::LimitExceeded(_))));
}

#[test]
fn cbor_negative_extension_key_is_skipped() {
    // A map with one positive field (1 -> 9) and one negative extension key
    // (-1 -> "ext") must decode, ignoring the extension. RFC 8949 canonical
    // order is by encoded key bytes, so uint 1 (0x01) precedes -1 (0x20).
    let mut w = Writer::new();
    // map(2): key 1 -> 9, then key -1 (nint 0) -> text "ext"
    w.raw(&[0xa2]); // map of 2
    w.uint(1);
    w.uint(9);
    w.raw(&[0x20]); // nint 0 == -1
    w.text("ext");
    let bytes = w.into_bytes();
    let mut r = Reader::new(&bytes, lim());
    let mut got = None;
    sparq_e2ee_ng::cbor::read_struct_map(&mut r, |r, k| {
        if k == 1 {
            got = Some(r.uint()?);
            Ok(true)
        } else {
            Ok(false)
        }
    })
    .unwrap();
    assert_eq!(got, Some(9));
}

#[test]
fn cbor_rejects_negative_key_before_same_length_positive() {
    // Encoded-byte order puts uint 1 (0x01) before -1 (0x20); supplying -1
    // first is non-canonical and must be rejected.
    let mut w = Writer::new();
    w.raw(&[0xa2]); // map of 2
    w.raw(&[0x20]); // nint 0 == -1
    w.text("ext");
    w.uint(1);
    w.uint(9);
    let bytes = w.into_bytes();
    let mut r = Reader::new(&bytes, lim());
    let res = sparq_e2ee_ng::cbor::read_struct_map(&mut r, |r, _| {
        r.uint()?;
        Ok(true)
    });
    assert!(matches!(res, Err(Error::NonCanonical(_))));
}

#[test]
fn cbor_rejects_duplicate_negative_keys() {
    let mut w = Writer::new();
    w.raw(&[0xa2]); // map of 2
    w.raw(&[0x20]); // nint 0 == -1
    w.text("a");
    w.raw(&[0x20]); // -1 again: duplicate extension key
    w.text("b");
    let bytes = w.into_bytes();
    let mut r = Reader::new(&bytes, lim());
    let res = sparq_e2ee_ng::cbor::read_struct_map(&mut r, |_, _| Ok(true));
    assert!(matches!(res, Err(Error::NonCanonical(_))));
}

/// Build a struct map `{1: 9, -1: <ext_value>}` whose extension value is the
/// raw bytes `ext_value`, and decode it through the real `read_struct_map`
/// extension-skipping path.
fn decode_with_extension_value(ext_value: &[u8]) -> Result<(), Error> {
    let mut w = Writer::new();
    w.raw(&[0xa2]); // map of 2
    w.uint(1);
    w.uint(9);
    w.raw(&[0x20]); // nint 0 == -1
    w.raw(ext_value);
    let bytes = w.into_bytes();
    let mut r = Reader::new(&bytes, lim());
    sparq_e2ee_ng::cbor::read_struct_map(&mut r, |r, k| {
        if k == 1 {
            r.uint()?;
            Ok(true)
        } else {
            Ok(false)
        }
    })?;
    r.finish()
}

#[test]
fn cbor_skipped_extension_map_must_be_canonical() {
    // A canonical nested map {1: 0, 2: 0} as the extension value is fine.
    decode_with_extension_value(&[0xa2, 0x01, 0x00, 0x02, 0x00]).unwrap();
    // Reverse key order {2: 0, 1: 0} inside the skipped value is non-canonical.
    assert!(matches!(
        decode_with_extension_value(&[0xa2, 0x02, 0x00, 0x01, 0x00]),
        Err(Error::NonCanonical(_))
    ));
    // Duplicate keys {1: 0, 1: 0} inside the skipped value are rejected too.
    assert!(matches!(
        decode_with_extension_value(&[0xa2, 0x01, 0x00, 0x01, 0x00]),
        Err(Error::NonCanonical(_))
    ));
    // A non-integer (text) key inside the skipped value is outside the profile.
    assert!(matches!(
        decode_with_extension_value(&[0xa1, 0x61, 0x61, 0x00]), // {"a": 0}
        Err(Error::Schema(_))
    ));
}

// ============================================================================
// Signatures
// ============================================================================

#[test]
fn sign_verify_roundtrip_and_tamper() {
    let sk = SecretSigningKey::from_seed([9u8; 32]);
    let pk = sk.public();
    let sig = sk.sign(b"message");
    pk.verify(b"message", &sig).unwrap();
    assert!(matches!(pk.verify(b"tampered", &sig), Err(Error::BadSignature)));
}

// ============================================================================
// Recipient wrapping
// ============================================================================

#[test]
fn wrap_unwrap_roundtrip() {
    let recipient = RecipientSecretKey::from_bytes([5u8; 32]);
    let w = wrap(&recipient.public(), b"K_read-secret-bytes", b"purpose:cap").unwrap();
    let pt = unwrap(&recipient, &w, b"purpose:cap").unwrap();
    assert_eq!(pt, b"K_read-secret-bytes");
}

#[test]
fn wrap_wrong_aad_fails_closed() {
    let recipient = RecipientSecretKey::from_bytes([6u8; 32]);
    let w = wrap(&recipient.public(), b"secret", b"aad-A").unwrap();
    assert!(matches!(unwrap(&recipient, &w, b"aad-B"), Err(Error::Decrypt)));
}

#[test]
fn wrap_wrong_recipient_fails_closed() {
    let recipient = RecipientSecretKey::from_bytes([7u8; 32]);
    let attacker = RecipientSecretKey::from_bytes([8u8; 32]);
    let w = wrap(&recipient.public(), b"secret", b"aad").unwrap();
    assert!(matches!(unwrap(&attacker, &w, b"aad"), Err(Error::Decrypt)));
}

#[test]
fn wrap_rejects_low_order_recipient_key() {
    // The all-zero u-coordinate is a low-order point: X25519 against it yields
    // the all-zero shared secret regardless of the ephemeral key, so sealing
    // must fail closed rather than derive a key from public context only.
    let low_order = RecipientPublicKey([0u8; 32]);
    assert!(matches!(wrap(&low_order, b"secret", b"aad"), Err(Error::BadKey(_))));
    assert!(matches!(
        wrap_with([11u8; 32], [12u8; AEAD_NONCE_LEN], &low_order, b"secret", b"aad"),
        Err(Error::BadKey(_))
    ));
}

#[test]
fn unwrap_rejects_low_order_ephemeral_key() {
    // An attacker-supplied low-order ephemeral key must fail closed on open.
    let recipient = RecipientSecretKey::from_bytes([5u8; 32]);
    let good = wrap(&recipient.public(), b"secret", b"aad").unwrap();
    let forged = WrappedSecret { ephemeral_pub: [0u8; 32], ..good };
    assert!(matches!(unwrap(&recipient, &forged, b"aad"), Err(Error::Decrypt)));
}

/// The commitment of one wrap does not open another, and the field is required.
#[test]
fn a_wrap_opens_only_under_the_key_it_commits_to() {
    let recipient = RecipientSecretKey::from_bytes([5u8; 32]);
    let make = || wrap(&recipient.public(), b"secret", b"aad").unwrap();
    let (good, other) = (make(), make());
    assert_ne!(good.key_commitment, other.key_commitment, "one per wrap");
    let forged = WrappedSecret { key_commitment: other.key_commitment, ..good.clone() };
    assert!(matches!(unwrap(&recipient, &forged, b"aad"), Err(Error::Decrypt)));

    let bytes = good.encode();
    let mut without = bytes[..bytes.len() - 35].to_vec(); // the last entry
    without[0] -= 1;
    assert!(matches!(
        WrappedSecret::decode(&without, lim()),
        Err(Error::Schema("missing key commitment"))
    ));
}

#[test]
fn key_commitments_are_separate_values_over_the_whole_context() {
    use sparq_e2ee_ng::ids::BlockId;
    let object = |k: u8, epoch| {
        let (repo, branch) = (RepoId::from_bytes([1; 32]), BranchId::from_bytes([2; 32]));
        object_key(&Secret32([k; 32]), &repo, &branch, Epoch(epoch), &ObjectId::from_bytes([5; 32]))
    };
    let block = |b: u8| BlockId::from_bytes([b; 32]);
    let base = block_key_commitment(&object(4, 7), &block(6), 0);
    for other in [
        block_key(&object(4, 7), &block(6), 0),
        block_key_commitment(&object(9, 7), &block(6), 0),
        block_key_commitment(&object(4, 8), &block(6), 0),
        block_key_commitment(&object(4, 7), &block(8), 0),
        block_key_commitment(&object(4, 7), &block(6), 1),
    ] {
        assert_ne!(base, other);
    }
    let base = wrap_key_commitment(&[1; 32], &[2; 32], &[3; 32]);
    for other in [
        wrap_key(&[1; 32], &[2; 32], &[3; 32]),
        wrap_key_commitment(&[9; 32], &[2; 32], &[3; 32]),
        wrap_key_commitment(&[1; 32], &[9; 32], &[3; 32]),
        wrap_key_commitment(&[1; 32], &[2; 32], &[9; 32]),
    ] {
        assert_ne!(base, other);
    }
}

#[test]
fn wrapped_secret_encode_decode_roundtrip() {
    let recipient = RecipientSecretKey::from_bytes([5u8; 32]);
    let w = wrap_with(
        [11u8; 32],
        [12u8; AEAD_NONCE_LEN],
        &recipient.public(),
        b"payload",
        b"aad",
    )
    .unwrap();
    let bytes = w.encode();
    let w2 = WrappedSecret::decode(&bytes, lim()).unwrap();
    assert_eq!(w, w2);
    assert_eq!(unwrap(&recipient, &w2, b"aad").unwrap(), b"payload");
}

// ============================================================================
// Capabilities: separation, encoding, delegation
// ============================================================================

#[test]
fn read_write_admin_separation() {
    let admin = SecretSigningKey::from_seed([1u8; 32]);
    let publisher = SecretSigningKey::from_seed([2u8; 32]);

    let read = Capability::new_read(sample_grant(), Secret32([9u8; 32])).unwrap();
    assert_eq!(read.grant.authority, vec![Authority::Read]);
    read.validate().unwrap();

    let write =
        Capability::new_write(sample_grant(), Secret32([9u8; 32]), &publisher).unwrap();
    assert!(write.grant.authority.contains(&Authority::Publish));
    assert!(write.grant.publisher_pub.is_some());
    write.validate().unwrap();

    let adm = Capability::new_admin(sample_grant(), &admin).unwrap();
    assert_eq!(adm.grant.authority, vec![Authority::Admin]);
    adm.validate().unwrap();
}

#[test]
fn publisher_secret_must_match_signed_publisher_pub() {
    let key_a = SecretSigningKey::from_seed([2u8; 32]);
    let key_b = SecretSigningKey::from_seed([4u8; 32]);
    let mut cap = Capability::new_write(sample_grant(), Secret32([9u8; 32]), &key_a).unwrap();
    // The bearer secret signs under key A, but the grant binds key B's public
    // key: validation must reject the split identity.
    cap.grant.publisher_pub = Some(key_b.public().to_bytes());
    assert!(matches!(cap.validate(), Err(Error::Separation(_))));
    // The mismatch is also caught on the decode path (decode_secret validates).
    let bytes = cap.encode_secret();
    assert!(matches!(Capability::decode_secret(&bytes, &admin().public(), lim()), Err(Error::Separation(_))));
}

#[test]
fn public_grant_excludes_secret_fields() {
    let publisher = SecretSigningKey::from_seed([2u8; 32]);
    let write =
        Capability::new_write(sample_grant(), Secret32([9u8; 32]), &publisher).unwrap();
    let public = write.grant.encode();
    let secret = write.encode_secret();
    assert!(secret.len() > public.len(), "secret encoding carries more");
    // The read secret bytes must not appear in the public grant.
    assert!(
        !public.windows(32).any(|w| w == [9u8; 32]),
        "read secret leaked into public grant"
    );
    // But they DO appear in the secret-bearing encoding.
    assert!(secret.windows(32).any(|w| w == [9u8; 32]));
}

#[test]
fn public_grant_admin_sign_verify() {
    let admin = SecretSigningKey::from_seed([1u8; 32]);
    let mut grant = sample_grant();
    grant.authority = vec![Authority::Read];
    grant.read_secret_digests = vec![ReadSecretDigest([0xD1; 32])];
    grant.sign(&admin);
    grant.verify(&admin.public()).unwrap();

    // Tamper: flip epoch, signature must fail.
    let mut bad = grant.clone();
    bad.epoch = Epoch(999);
    assert!(matches!(bad.verify(&admin.public()), Err(Error::BadSignature)));
    let mut bad = grant.clone();
    bad.read_secret_digests[0].0[0] ^= 1;
    assert!(matches!(bad.verify(&admin.public()), Err(Error::BadSignature)));
}

#[test]
fn cap_id_is_stable_and_nonce_sensitive() {
    let g = sample_grant();
    assert_eq!(g.cap_id(), g.cap_id());
    let mut g2 = g.clone();
    g2.cap_nonce = [0xAA; 32];
    assert_ne!(g.cap_id(), g2.cap_id(), "cap_id must depend on the nonce");
}

#[test]
fn capability_secret_roundtrip() {
    let publisher = SecretSigningKey::from_seed([2u8; 32]);
    let mut write =
        Capability::new_write(sample_grant(), Secret32([9u8; 32]), &publisher).unwrap();
    let admin = SecretSigningKey::from_seed([1u8; 32]);
    write.grant.sign(&admin);

    let bytes = write.encode_secret();
    let decoded = Capability::decode_secret(&bytes, &admin.public(), lim()).unwrap();
    assert_eq!(decoded.grant, write.grant);
    assert_eq!(primary_secret(&decoded), Some([9u8; 32]));
    assert_eq!(decoded.publisher_key().unwrap().to_seed(), publisher.to_seed());
    assert!(decoded.admin_key().is_none());
    decoded.grant.verify(&admin.public()).unwrap();
}

// --- typed capability wrapping (§4.2 recommended secret-transfer path) -------

#[test]
fn wrap_capability_roundtrip_recovers_every_secret_field() {
    let publisher = SecretSigningKey::from_seed([2u8; 32]);
    let admin = SecretSigningKey::from_seed([1u8; 32]);
    let mut write =
        Capability::new_write(sample_grant(), Secret32([9u8; 32]), &publisher).unwrap();
    write.grant.sign(&admin);

    let recipient = RecipientSecretKey::from_bytes([5u8; 32]);
    let wrapped = wrap_capability(&write, &admin.public(), &recipient.public()).unwrap();

    // The bearer secrets must not survive in the clear anywhere in the wrapping.
    let bytes = wrapped.encode();
    assert!(
        !bytes.windows(32).any(|w| w == [9u8; 32]),
        "read secret leaked into the wrapping"
    );
    assert!(
        !bytes.windows(32).any(|w| w == publisher.to_seed()),
        "publisher key leaked into the wrapping"
    );

    let opened = unwrap_capability(&recipient, &wrapped, &admin.public(), lim()).unwrap();
    assert_eq!(opened.grant, write.grant);
    assert_eq!(primary_secret(&opened), Some([9u8; 32]));
    assert_eq!(opened.publisher_key().unwrap().to_seed(), publisher.to_seed());
    assert!(opened.admin_key().is_none());
    opened.grant.verify(&admin.public()).unwrap();
}

#[test]
fn wrap_capability_aad_is_domain_separated() {
    let recipient = RecipientSecretKey::from_bytes([5u8; 32]);
    let cap = signed_read_cap();

    // A wrapping of the very same bytes under any other AAD is NOT a capability
    // wrapping: the typed unwrap must reject it rather than open a payload some
    // other purpose produced.
    let foreign = wrap(&recipient.public(), &cap.encode_secret(), b"purpose:dek").unwrap();
    assert!(matches!(
        unwrap_capability(&recipient, &foreign, &admin().public(), lim()),
        Err(Error::Decrypt)
    ));

    // ...and symmetrically, a capability wrapping does not open under a
    // caller-chosen label, only under the fixed domain-separation AAD.
    let wrapped = wrap_capability(&cap, &admin().public(), &recipient.public()).unwrap();
    assert!(matches!(
        unwrap(&recipient, &wrapped, b"purpose:dek"),
        Err(Error::Decrypt)
    ));
    assert_eq!(
        unwrap(&recipient, &wrapped, CAPABILITY_WRAP_AAD).unwrap(),
        *cap.encode_secret()
    );
}

#[test]
fn wrap_capability_wrong_recipient_fails_closed() {
    let recipient = RecipientSecretKey::from_bytes([5u8; 32]);
    let attacker = RecipientSecretKey::from_bytes([6u8; 32]);
    let cap = signed_read_cap();
    let wrapped = wrap_capability(&cap, &admin().public(), &recipient.public()).unwrap();
    assert!(matches!(
        unwrap_capability(&attacker, &wrapped, &admin().public(), lim()),
        Err(Error::Decrypt)
    ));
}

#[test]
fn wrap_capability_rejects_a_structurally_invalid_public_grant() {
    // Separation-correct secrets are NOT enough: every `PublicGrant` field is
    // public, so a caller can hand `wrap_capability` a read capability whose
    // grant half only `PublicGrant::decode` would have caught. Wrapping such a
    // grant would produce bytes that `unwrap_capability` must reject on the far
    // side, so it has to fail here instead.
    let recipient = RecipientSecretKey::from_bytes([5u8; 32]);
    let read_cap = signed_read_cap;

    // An unsupported suite.
    let mut cap = read_cap();
    cap.grant.suite = "urn:jeswr:w3id:e2ee-ng:suite:not-a-suite".to_string();
    assert!(matches!(
        wrap_capability(&cap, &admin().public(), &recipient.public()),
        Err(Error::UnknownSuite)
    ));

    // An inverted validity window.
    let mut cap = read_cap();
    cap.grant.validity = Validity { not_before: 200, not_after: 100 };
    assert!(matches!(
        wrap_capability(&cap, &admin().public(), &recipient.public()),
        Err(Error::Schema(_))
    ));

    // A max_epoch ceiling behind the epoch the grant is scoped to.
    let mut cap = read_cap();
    cap.grant.max_epoch = Some(Epoch(3));
    assert!(matches!(
        wrap_capability(&cap, &admin().public(), &recipient.public()),
        Err(Error::Schema(_))
    ));

    // A branch set assigned directly rather than via `set_branch_scope`, so not
    // strictly ascending by branch id.
    let mut cap = read_cap();
    cap.grant.extra_branches = vec![ScopedBranch {
        branch: BranchId::from_bytes([1u8; 32]),
        topic: TopicId::from_bytes([4u8; 32]),
    }];
    assert!(matches!(
        wrap_capability(&cap, &admin().public(), &recipient.public()),
        Err(Error::NonCanonical(_))
    ));

    // The baseline the four above differ from by exactly one field still wraps
    // AND opens with the matching recipient — the invariant this guards is that
    // a successful typed wrap is always openable, not that wrapping is hard.
    let cap = read_cap();
    let wrapped = wrap_capability(&cap, &admin().public(), &recipient.public()).unwrap();
    let opened = unwrap_capability(&recipient, &wrapped, &admin().public(), lim()).unwrap();
    assert_eq!(opened.grant, cap.grant);
}

#[test]
fn wrap_capability_rejects_low_order_recipient_key() {
    let cap = signed_read_cap();
    let low_order = RecipientPublicKey([0u8; 32]);
    assert!(matches!(
        wrap_capability(&cap, &admin().public(), &low_order),
        Err(Error::BadKey(_))
    ));
}

#[test]
fn public_grant_decode_rejects_secret_field() {
    // A secret field (key 10) is not permitted in a standalone public grant.
    let publisher = SecretSigningKey::from_seed([2u8; 32]);
    let write =
        Capability::new_write(sample_grant(), Secret32([9u8; 32]), &publisher).unwrap();
    let secret_bytes = write.encode_secret();
    assert!(matches!(
        PublicGrant::decode(&secret_bytes, lim()),
        Err(Error::Schema(_))
    ));
}

#[test]
fn delegation_narrows_only() {
    let admin = SecretSigningKey::from_seed([1u8; 32]);
    let mut parent = sample_grant();
    parent.authority = vec![Authority::Read, Authority::Publish];
    parent.read_secret_digests = vec![ReadSecretDigest([0xD1; 32])];
    parent.publisher_pub = Some(SecretSigningKey::from_seed([2u8; 32]).public().to_bytes());
    parent.sign(&admin);

    // Valid narrowing: drop publish, tighten validity, cap the forward extent.
    let child = delegate(
        &parent,
        &admin,
        Delegation {
            branches: None,
            authority: vec![Authority::Read],
            validity: Validity { not_before: 120, not_after: 180 },
            max_epoch: Some(9),
        },
    )
    .unwrap();
    child.verify(&admin.public()).unwrap();
    assert_eq!(child.parent_grant_id, Some(parent.cap_id()));
    assert_eq!(child.authority, vec![Authority::Read]);
    // The epoch ceiling is its OWN field: the child keeps the parent's exact
    // epoch scope and its epoch-specific topic, so the grant never claims an
    // epoch that disagrees with the topic it carries.
    assert_eq!(child.epoch, parent.epoch);
    assert_eq!(child.topic, parent.topic);
    assert_eq!(child.max_epoch, Some(Epoch(9)));

    // ...and that ceiling is admin-authenticated: it survives a canonical
    // round-trip, and tampering with it invalidates the signature.
    let decoded = PublicGrant::decode(&child.encode(), lim()).unwrap();
    assert_eq!(decoded, child);
    decoded.verify(&admin.public()).unwrap();
    let mut tampered = child.clone();
    tampered.max_epoch = Some(Epoch(11));
    assert!(tampered.verify(&admin.public()).is_err());

    // A ceiling below the epoch the grant is scoped to is unusable, not narrow.
    assert!(matches!(
        delegate(
            &parent,
            &admin,
            Delegation {
                branches: None,
                authority: vec![Authority::Read],
                validity: Validity { not_before: 120, not_after: 180 },
                max_epoch: Some(5),
            }
        ),
        Err(Error::Delegation(_))
    ));

    // Re-delegating may only lower the ceiling, never raise it.
    assert!(matches!(
        delegate(
            &child,
            &admin,
            Delegation {
                branches: None,
                authority: vec![Authority::Read],
                validity: Validity { not_before: 120, not_after: 180 },
                max_epoch: Some(10),
            }
        ),
        Err(Error::Delegation(_))
    ));
    let until = |max_epoch| Delegation {
        branches: None,
        authority: vec![Authority::Read],
        validity: child.validity,
        max_epoch: Some(max_epoch),
    };
    // The same one is fine.
    let same = delegate(&child, &admin, until(9)).unwrap();
    assert_eq!(same.max_epoch, Some(Epoch(9)));
    // It can end with the epoch of the grant, but not before that.
    let Epoch(own) = child.epoch;
    assert!(delegate(&child, &admin, until(own)).is_ok());
    assert!(matches!(
        delegate(&child, &admin, until(own - 1)),
        Err(Error::Delegation(_))
    ));
    // An unspecified ceiling inherits the parent's rather than escaping it.
    let grandchild = delegate(
        &child,
        &admin,
        Delegation {
            branches: None,
            authority: vec![Authority::Read],
            validity: Validity { not_before: 120, not_after: 180 },
            max_epoch: None,
        },
    )
    .unwrap();
    assert_eq!(grandchild.max_epoch, Some(Epoch(9)));

    // Widen authority -> rejected.
    assert!(matches!(
        delegate(
            &parent,
            &admin,
            Delegation {
                branches: None,
                authority: vec![Authority::Read, Authority::Publish, Authority::Admin],
                validity: Validity { not_before: 120, not_after: 180 },
                max_epoch: None,
            }
        ),
        Err(Error::Delegation(_))
    ));

    // The window may be the parent's own or one second long, but not wider or empty.
    let whole = parent.validity;
    for (not_before, not_after, ok) in [
        (whole.not_before, whole.not_after, true),
        (150, 150, true),
        (151, 150, false),
        (whole.not_before - 1, whole.not_after, false),
        (whole.not_before, whole.not_after + 1, false),
    ] {
        let narrower = Delegation {
            branches: None,
            authority: vec![Authority::Read],
            validity: Validity {
                not_before,
                not_after,
            },
            max_epoch: None,
        };
        match delegate(&parent, &admin, narrower) {
            Ok(child) => assert!(ok, "{:?}", child.validity),
            Err(e) => assert!(!ok && matches!(e, Error::Delegation(_)), "{e}"),
        }
    }
}

#[test]
fn an_error_says_what_went_wrong_and_a_key_does_not_show_itself() {
    let error = Error::Delegation("max_epoch exceeds parent max_epoch");
    assert_eq!(
        error.to_string(),
        "invalid delegation: max_epoch exceeds parent max_epoch"
    );
    let key = RecipientSecretKey::from_bytes([0xAB; 32]);
    assert_eq!(format!("{key:?}"), "RecipientSecretKey(REDACTED)");
    assert_eq!(format!("{:?}", admin()), "SecretSigningKey(REDACTED)");
    let public = admin().public();
    let start: String = public.to_bytes()[..4]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        format!("{public:?}"),
        format!("PublicVerifyingKey({start}…)")
    );
}

// --- branch-set delegation (design §4.2) ------------------------------------

fn sb(branch: u8, topic: u8) -> ScopedBranch {
    ScopedBranch {
        branch: BranchId::from_bytes([branch; 32]),
        topic: TopicId::from_bytes([topic; 32]),
    }
}

/// A grant scoped to three branches. The entries are supplied out of order on
/// purpose: `set_branch_scope` is what establishes the canonical order.
fn branch_set_grant() -> PublicGrant {
    let mut g = sample_grant();
    g.authority = vec![Authority::Admin];
    g.set_branch_scope(vec![sb(0x30, 0xA3), sb(0x10, 0xA1), sb(0x20, 0xA2)]).unwrap();
    g
}

#[test]
fn branch_scope_is_canonical_and_authenticated() {
    let admin = SecretSigningKey::from_seed([1u8; 32]);
    let mut g = branch_set_grant();

    // Lowest-ordered branch becomes the primary (fields 3 + 5); the rest follow
    // in ascending order, each still paired with its own topic.
    assert_eq!(g.branch, BranchId::from_bytes([0x10; 32]));
    assert_eq!(g.topic, TopicId::from_bytes([0xA1; 32]));
    assert_eq!(g.extra_branches, vec![sb(0x20, 0xA2), sb(0x30, 0xA3)]);
    assert_eq!(g.branch_scope(), vec![sb(0x10, 0xA1), sb(0x20, 0xA2), sb(0x30, 0xA3)]);

    for b in [0x10u8, 0x20, 0x30] {
        assert!(g.covers_branch(&BranchId::from_bytes([b; 32])));
    }
    assert!(!g.covers_branch(&BranchId::from_bytes([0x40; 32])));

    // The set is part of the admin-signed bytes and survives a canonical
    // round-trip unchanged.
    g.sign(&admin);
    let decoded = PublicGrant::decode(&g.encode(), lim()).unwrap();
    assert_eq!(decoded, g);
    assert_eq!(decoded.cap_id(), g.cap_id());
    decoded.verify(&admin.public()).unwrap();

    // Swapping in a different branch — or re-pointing one at another topic —
    // breaks the signature, so a broker cannot be handed a widened set.
    let mut wider = g.clone();
    wider.extra_branches.push(sb(0x40, 0xA4));
    assert!(wider.verify(&admin.public()).is_err());
    let mut retopiced = g.clone();
    retopiced.extra_branches[0].topic = TopicId::from_bytes([0xEE; 32]);
    assert!(retopiced.verify(&admin.public()).is_err());
    // ...and the cap_id moves with the set, so the two are not interchangeable.
    assert_ne!(wider.cap_id(), g.cap_id());
}

#[test]
fn set_branch_scope_rejects_degenerate_sets() {
    let mut g = sample_grant();
    assert!(matches!(g.set_branch_scope(vec![]), Err(Error::Schema(_))));
    // Same branch twice.
    assert!(matches!(
        g.set_branch_scope(vec![sb(0x10, 0xA1), sb(0x10, 0xA2)]),
        Err(Error::NonCanonical(_))
    ));
    // Two branches claiming one epoch-specific topic.
    assert!(matches!(
        g.set_branch_scope(vec![sb(0x10, 0xA1), sb(0x20, 0xA1)]),
        Err(Error::Schema(_))
    ));
}

#[test]
fn delegation_narrows_branch_set() {
    let admin = SecretSigningKey::from_seed([1u8; 32]);
    let mut parent = branch_set_grant();
    parent.sign(&admin);

    // Narrow to a two-branch subset (requested out of order). Each retained
    // branch keeps the topic the PARENT bound to it; the primary is re-picked
    // as the lowest retained branch, so the child is canonical too.
    let child = delegate(
        &parent,
        &admin,
        Delegation {
            branches: Some(vec![
                BranchId::from_bytes([0x30; 32]),
                BranchId::from_bytes([0x20; 32]),
            ]),
            authority: vec![Authority::Admin],
            validity: Validity { not_before: 120, not_after: 180 },
            max_epoch: None,
        },
    )
    .unwrap();
    child.verify(&admin.public()).unwrap();
    assert_eq!(child.branch_scope(), vec![sb(0x20, 0xA2), sb(0x30, 0xA3)]);
    assert_eq!(child.branch, BranchId::from_bytes([0x20; 32]));
    assert_eq!(child.topic, TopicId::from_bytes([0xA2; 32]));
    assert_eq!(child.parent_grant_id, Some(parent.cap_id()));
    assert!(!child.covers_branch(&BranchId::from_bytes([0x10; 32])));
    assert_eq!(PublicGrant::decode(&child.encode(), lim()).unwrap(), child);

    // An unspecified set inherits the parent's whole set rather than escaping it.
    let inherited = delegate(
        &parent,
        &admin,
        Delegation {
            branches: None,
            authority: vec![Authority::Admin],
            validity: Validity { not_before: 120, not_after: 180 },
            max_epoch: None,
        },
    )
    .unwrap();
    assert_eq!(inherited.branch_scope(), parent.branch_scope());

    // Narrowing all the way to one branch drops field 18 entirely, so the child
    // is an ordinary single-branch grant.
    let single = delegate(
        &parent,
        &admin,
        Delegation {
            branches: Some(vec![BranchId::from_bytes([0x30; 32])]),
            authority: vec![Authority::Admin],
            validity: Validity { not_before: 120, not_after: 180 },
            max_epoch: None,
        },
    )
    .unwrap();
    assert_eq!(single.branch_scope(), vec![sb(0x30, 0xA3)]);
    assert!(single.extra_branches.is_empty());
    assert_eq!(PublicGrant::decode(&single.encode(), lim()).unwrap(), single);

    let narrow = |from: &PublicGrant, branches: Option<Vec<BranchId>>| {
        delegate(
            from,
            &admin,
            Delegation {
                branches,
                authority: vec![Authority::Admin],
                validity: Validity { not_before: 120, not_after: 180 },
                max_epoch: None,
            },
        )
    };

    // A branch the parent never had -> rejected, not minted.
    assert!(matches!(
        narrow(&parent, Some(vec![BranchId::from_bytes([0x40; 32])])),
        Err(Error::Delegation(_))
    ));
    // An empty set is not a narrow grant, it is an unusable one.
    assert!(matches!(narrow(&parent, Some(vec![])), Err(Error::Delegation(_))));
    // A repeated branch is rejected rather than silently collapsed.
    assert!(matches!(
        narrow(
            &parent,
            Some(vec![BranchId::from_bytes([0x20; 32]), BranchId::from_bytes([0x20; 32])])
        ),
        Err(Error::Delegation(_))
    ));
    // THE transitive invariant: re-delegating cannot recover a branch an
    // ancestor already dropped, from either the two-branch or one-branch child.
    assert!(matches!(
        narrow(&child, Some(vec![BranchId::from_bytes([0x10; 32])])),
        Err(Error::Delegation(_))
    ));
    assert!(matches!(
        narrow(&single, Some(vec![BranchId::from_bytes([0x20; 32])])),
        Err(Error::Delegation(_))
    ));
    // ...and inheriting from the child inherits only what the child still has.
    assert_eq!(narrow(&child, None).unwrap().branch_scope(), child.branch_scope());
}

// --- per-branch read secrets (design §8.2 field 19) --------------------------

fn b(branch: u8) -> BranchId {
    BranchId::from_bytes([branch; 32])
}

fn secret(branch: u8, s: u8) -> BranchReadSecret {
    BranchReadSecret { branch: b(branch), secret: Secret32([s; 32]) }
}

/// The read secrets of [`branch_set_grant`], out of order like its scope.
fn branch_set_secrets() -> Vec<BranchReadSecret> {
    vec![secret(0x30, 0x73), secret(0x10, 0x71), secret(0x20, 0x72)]
}

fn secret_of(cap: &Capability, branch: u8) -> Option<[u8; 32]> {
    cap.read_secret_for(&b(branch), cap.grant.epoch).map(|s| *s.expose())
}

/// A wrapped multi-branch read capability is self-contained: the recipient can
/// open every granted branch, and each secret opens only its own branch.
#[test]
fn multi_branch_capability_opens_every_granted_branch() {
    let admin = SecretSigningKey::from_seed([1u8; 32]);
    let mut cap = Capability::new_read_set(branch_set_grant(), branch_set_secrets()).unwrap();
    cap.grant.sign(&admin);

    let recipient = RecipientSecretKey::from_bytes([5u8; 32]);
    let wrapped = wrap_capability(&cap, &admin.public(), &recipient.public()).unwrap();
    let wire = wrapped.encode();
    let public = cap.grant.encode();
    for s in [0x71, 0x72, 0x73] {
        assert!(!wire.windows(32).any(|w| w == [s; 32]), "secret in the wrapping");
        assert!(!public.windows(32).any(|w| w == [s; 32]), "secret in the public grant");
    }

    let opened = unwrap_capability(&recipient, &wrapped, &admin.public(), lim()).unwrap();
    opened.grant.verify(&admin.public()).unwrap();
    assert_eq!(opened.grant, cap.grant);
    for scoped in opened.grant.branch_scope() {
        let ctx = BlockContext { branch: scoped.branch, ..sample_ctx() };
        let written_under = Secret32([scoped.branch.0[0] / 0x10 + 0x70; 32]);
        let env =
            seal_block_random(&written_under, &ctx, &ObjectId::random(), 0, 1, b"q").unwrap();
        for held in opened.grant.branch_scope() {
            let got = open_block(opened.read_secret_for(&held.branch, Epoch(7)).unwrap(), &ctx, &env);
            assert_eq!(got.is_ok(), held.branch == scoped.branch);
        }
    }
    assert!(opened.read_secret_for(&b(0x40), Epoch(7)).is_none());
    // The grant has no ceiling, but its secrets are for its own epoch.
    opened.grant.check_epoch(Epoch(8)).unwrap();
    for scoped in opened.grant.branch_scope() {
        for other in [Epoch(6), Epoch(8)] {
            assert!(opened.read_secret_for(&scoped.branch, other).is_none());
        }
    }
}

/// The grant names the secrets by digest only, and refuses an encoding that
/// contains them.
#[test]
fn read_secrets_stay_out_of_the_public_grant() {
    let grant = branch_set_grant();
    let a = Capability::new_read_set(grant.clone(), branch_set_secrets()).unwrap();
    let other = vec![secret(0x10, 1), secret(0x20, 2), secret(0x30, 3)];
    let c = Capability::new_read_set(grant, other).unwrap();
    let bytes = a.grant.encode();
    for s in [0x71, 0x72, 0x73] {
        assert!(!bytes.windows(32).any(|w| w == [s; 32]));
    }
    // The digests are signed content, so different secrets are different grants.
    assert_ne!(a.grant.cap_id(), c.grant.cap_id());

    // Field 19 alone, without the other secret fields, is refused too.
    let mut only_19 = branch_set_grant().encode();
    only_19[0] += 1; // one more map entry (still a one-byte head)
    only_19.extend_from_slice(&[0x13, 0x80]);
    assert!(matches!(PublicGrant::decode(&only_19, lim()), Err(Error::Schema(_))));
}

/// Read authority over a branch set needs a secret for exactly every branch.
#[test]
fn read_secrets_must_match_the_branch_set() {
    let publisher = SecretSigningKey::from_seed([2u8; 32]);
    let with = |secrets| Capability::new_read_set(branch_set_grant(), secrets);
    for bad in [
        vec![],
        vec![secret(0x10, 1), secret(0x20, 2)],
        vec![secret(0x10, 1), secret(0x20, 2), secret(0x40, 3)],
        vec![secret(0x10, 1), secret(0x20, 2), secret(0x20, 3)],
        vec![secret(0x10, 1), secret(0x20, 2), secret(0x30, 3), secret(0x40, 4)],
        // One secret for two branches: dropping one of them would drop nothing.
        vec![secret(0x10, 1), secret(0x20, 2), secret(0x30, 1)],
        vec![secret(0x10, 1), secret(0x20, 2), secret(0x30, 2)],
    ] {
        let got = with(bad.clone());
        assert!(matches!(got, Err(Error::Separation(_))), "{bad:?}: {got:?}");
    }

    // The single-secret constructors do not build a half-usable capability.
    let k = || Secret32([1; 32]);
    assert!(matches!(
        Capability::new_read(branch_set_grant(), k()),
        Err(Error::Separation(_))
    ));
    assert!(matches!(
        Capability::new_write(branch_set_grant(), k(), &publisher),
        Err(Error::Separation(_))
    ));

    // The grant is public, so a caller can exchange it: the read-authority rule
    // holds in both directions.
    let mut read = with(branch_set_secrets()).unwrap();
    let mut adm = Capability::new_admin(branch_set_grant(), &admin()).unwrap();
    std::mem::swap(&mut read.grant, &mut adm.grant);
    assert!(matches!(read.validate(), Err(Error::Separation(_))));
    assert!(matches!(adm.validate(), Err(Error::Separation(_))));
}

/// Delegating a capability to a subset leaves the dropped branches' secrets out
/// of the child entirely, including when the primary branch is what was dropped.
#[test]
fn capability_delegation_drops_secrets_of_dropped_branches() {
    let admin = SecretSigningKey::from_seed([1u8; 32]);
    let publisher = SecretSigningKey::from_seed([2u8; 32]);
    let mut parent =
        Capability::new_write_set(branch_set_grant(), branch_set_secrets(), &publisher).unwrap();
    parent.grant.sign(&admin);
    let narrow = |from: &Capability, branches: Option<Vec<BranchId>>, authority: &[Authority]| {
        delegate_capability(
            from,
            &admin,
            Delegation {
                branches,
                authority: authority.to_vec(),
                validity: Validity { not_before: 120, not_after: 180 },
                max_epoch: None,
            },
        )
    };
    use Authority::{Admin, Publish, Read};

    let child = narrow(&parent, Some(vec![b(0x30), b(0x20)]), &[Read]).unwrap();
    child.grant.verify(&admin.public()).unwrap();
    assert_eq!(child.grant.branch_scope(), vec![sb(0x20, 0xA2), sb(0x30, 0xA3)]);
    assert_eq!(child.grant.parent_grant_id, Some(parent.grant.cap_id()));
    assert_eq!(secret_of(&child, 0x20), Some([0x72; 32]));
    assert_eq!(secret_of(&child, 0x30), Some([0x73; 32]));
    assert_eq!(secret_of(&child, 0x10), None);
    // Each branch keeps its own digest although the primary branch changed.
    assert_eq!(child.grant.read_secret_digests, parent.grant.read_secret_digests[1..]);
    let bytes = child.encode_secret();
    assert!(!bytes.windows(32).any(|w| w == [0x71; 32]), "dropped branch's secret");
    assert!(!bytes.windows(32).any(|w| w == publisher.to_seed()), "dropped publisher key");
    assert_eq!(Capability::decode_secret(&bytes, &admin.public(), lim()).unwrap().grant, child.grant);

    // Down to one branch: an ordinary single-branch capability.
    let single = narrow(&child, Some(vec![b(0x30)]), &[Read]).unwrap();
    assert_eq!(secret_of(&single, 0x30), Some([0x73; 32]));
    assert!(!single.encode_secret().windows(32).any(|w| w == [0x72; 32]));
    // A dropped branch cannot be recovered from the child.
    assert!(matches!(
        narrow(&single, Some(vec![b(0x20)]), &[Read]),
        Err(Error::Delegation(_))
    ));

    // Inheriting keeps everything; dropping `read` drops every read secret.
    let same = narrow(&parent, None, &[Read, Publish]).unwrap();
    assert_eq!([0x10, 0x20, 0x30].map(|b| secret_of(&same, b).unwrap()[0]), [0x71, 0x72, 0x73]);
    assert_eq!(same.publisher_key().unwrap().to_seed(), publisher.to_seed());
    let publish_only = narrow(&parent, None, &[Publish]).unwrap();
    let bytes = publish_only.encode_secret();
    assert!([0x71, 0x72, 0x73].iter().all(|s| !bytes.windows(32).any(|w| w == [*s; 32])));
    assert!(publish_only.grant.read_secret_digests.is_empty());

    // Authority the parent lacks, an admin key, and an inconsistent parent.
    assert!(matches!(narrow(&child, None, &[Publish]), Err(Error::Delegation(_))));
    let adm = Capability::new_admin(branch_set_grant(), &admin).unwrap();
    assert!(matches!(narrow(&adm, None, &[Admin]), Err(Error::Delegation(_))));
    // The parent is validated as a whole, not just the part the child keeps.
    let kept = || Some(vec![b(0x20)]);
    let other = vec![secret(0x10, 0x71), secret(0x20, 0x72), secret(0x30, 0x99)];
    let mut forged = Capability::new_write_set(branch_set_grant(), other, &publisher).unwrap();
    forged.grant = parent.grant.clone();
    assert!(matches!(narrow(&forged, kept(), &[Read]), Err(Error::Integrity(_))));
    let mut bad_suite =
        Capability::new_read_set(branch_set_grant(), branch_set_secrets()).unwrap();
    bad_suite.grant.suite = "urn:example:not-a-suite".to_string();
    assert!(matches!(narrow(&bad_suite, kept(), &[Read]), Err(Error::UnknownSuite)));
}

fn all_of(parent: &Capability) -> Delegation {
    Delegation {
        branches: None,
        authority: parent.grant.authority.clone(),
        validity: parent.grant.validity,
        max_epoch: None,
    }
}

/// A child only inherits what the same admin already signed.
#[test]
fn delegation_needs_a_parent_signed_by_the_same_admin() {
    let other = SecretSigningKey::from_seed([8u8; 32]);
    let mut parent = Capability::new_read_set(branch_set_grant(), branch_set_secrets()).unwrap();
    let both = |p: &Capability, admin: &SecretSigningKey| {
        let grant = delegate(&p.grant, admin, all_of(p)).map(drop);
        assert_eq!(grant, delegate_capability(p, admin, all_of(p)).map(drop));
        grant
    };
    assert!(matches!(both(&parent, &admin()), Err(Error::Schema(_))));
    parent.grant.sign(&other);
    assert!(matches!(both(&parent, &admin()), Err(Error::BadSignature)));
    parent.grant.sign(&admin());
    both(&parent, &admin()).unwrap();
}

// --- read secrets are bound to the admin signature (design §8.2 field 20) ----

/// A wrapping of `cap` made without any check, as a sender of its own making
/// could produce it.
fn wrapped_unchecked(cap: &Capability, to: &RecipientPublicKey) -> WrappedSecret {
    wrap(to, &cap.encode_secret(), CAPABILITY_WRAP_AAD).unwrap()
}

/// What `wrap_capability`, `unwrap_capability` and `Capability::verify` make of
/// `cap` when the expected admin is [`admin`]: always the same.
fn checked(cap: &Capability) -> Result<(), Error> {
    let recipient = RecipientSecretKey::from_bytes([5u8; 32]);
    let expected = admin().public();
    let verified = cap.verify(&expected);
    let sent = wrap_capability(cap, &expected, &recipient.public()).map(drop);
    assert_eq!(sent, verified, "wrap");
    let wrapped = wrapped_unchecked(cap, &recipient.public());
    let opened = unwrap_capability(&recipient, &wrapped, &expected, lim()).map(drop);
    assert_eq!(opened, verified, "unwrap");
    verified
}

#[test]
fn only_the_secrets_the_admin_signed_for_are_accepted() {
    let publisher = SecretSigningKey::from_seed([2u8; 32]);
    let secrets = |s: [u8; 3]| vec![secret(0x10, s[0]), secret(0x20, s[1]), secret(0x30, s[2])];
    let with = |s| Capability::new_write_set(branch_set_grant(), secrets(s), &publisher).unwrap();
    let mut honest = with([0x71, 0x72, 0x73]);
    honest.grant.sign(&admin());
    checked(&honest).unwrap();
    // Other secrets delivered with the grant that the admin signed.
    let deliver = |mut cap: Capability| {
        cap.grant = honest.grant.clone();
        checked(&cap)
    };

    // Another secret for one branch, primary or not, and the right secrets on the
    // wrong branches.
    for s in [[0x99, 0x72, 0x73], [0x71, 0x72, 0x99], [0x72, 0x71, 0x73]] {
        assert!(matches!(deliver(with(s)), Err(Error::Integrity(_))), "{s:?}");
    }

    // A secret too few, a secret too many.
    let mut all = vec![sb(0x10, 0xA1), sb(0x20, 0xA2), sb(0x30, 0xA3), sb(0x40, 0xA4)];
    let mut held = secrets([0x71, 0x72, 0x73]);
    held.push(secret(0x40, 0x74));
    for n in [4, 2] {
        all.truncate(n);
        held.truncate(n);
        let mut grant = branch_set_grant();
        grant.set_branch_scope(all.clone()).unwrap();
        let cap = Capability::new_write_set(grant, held.clone(), &publisher).unwrap();
        assert!(matches!(deliver(cap), Err(Error::Separation(_))), "{n}");
    }

    // Naming the other secret in the grant as well breaks the signature.
    let mut cap = with([0x71, 0x72, 0x99]);
    let digests = cap.grant.read_secret_digests.clone();
    cap.grant = honest.grant.clone();
    cap.grant.read_secret_digests = digests;
    assert!(matches!(checked(&cap), Err(Error::BadSignature)));

    // Another publisher key does not match the signed public key.
    let other = SecretSigningKey::from_seed([4u8; 32]);
    let cap = Capability::new_write_set(branch_set_grant(), branch_set_secrets(), &other);
    assert!(matches!(deliver(cap.unwrap()), Err(Error::Separation(_))));
}

#[test]
fn digests_match_read_authority_and_the_branch_set() {
    let signed = |change: &dyn Fn(&mut PublicGrant)| {
        let mut cap = Capability::new_read_set(branch_set_grant(), branch_set_secrets()).unwrap();
        change(&mut cap.grant);
        cap.grant.sign(&admin());
        assert_eq!(PublicGrant::decode(&cap.grant.encode(), lim()).err(), checked(&cap).err());
        checked(&cap)
    };
    signed(&|_| ()).unwrap();
    let bad: [&dyn Fn(&mut PublicGrant); 3] = [
        &|g| g.read_secret_digests.clear(),
        &|g| g.read_secret_digests.truncate(2),
        &|g| g.read_secret_digests.push(ReadSecretDigest([1; 32])),
    ];
    for change in bad {
        assert!(matches!(signed(change), Err(Error::Separation(_))));
    }

    // Without `read` there is nothing to name.
    let mut adm = Capability::new_admin(sample_grant(), &admin()).unwrap();
    adm.grant.sign(&admin());
    checked(&adm).unwrap();
    adm.grant.read_secret_digests = vec![ReadSecretDigest([1; 32])];
    adm.grant.sign(&admin());
    assert!(matches!(checked(&adm), Err(Error::Separation(_))));
}

/// Digests go by position in the branch set, so they do not outlive it, and an
/// admin capability built from a read grant has none.
#[test]
fn digests_are_cleared_with_what_they_describe() {
    let read = Capability::new_read_set(branch_set_grant(), branch_set_secrets()).unwrap();
    let mut rescoped = read.grant.clone();
    rescoped.set_branch_scope(vec![sb(0x20, 0xA2), sb(0x30, 0xA3), sb(0x40, 0xA4)]).unwrap();
    assert!(rescoped.read_secret_digests.is_empty());

    let mut adm = Capability::new_admin(read.grant.clone(), &admin()).unwrap();
    assert!(adm.grant.read_secret_digests.is_empty());
    adm.grant.sign(&admin());
    checked(&adm).unwrap();
}

#[test]
fn a_capability_must_be_signed_by_the_expected_admin() {
    let other = SecretSigningKey::from_seed([8u8; 32]);
    let mut cap = Capability::new_read(sample_grant(), Secret32([9u8; 32])).unwrap();
    assert!(matches!(checked(&cap), Err(Error::Schema(_))));
    cap.grant.sign(&other);
    assert!(matches!(checked(&cap), Err(Error::BadSignature)));
    cap.grant.sign(&admin());
    checked(&cap).unwrap();
    cap.grant.epoch = Epoch(8);
    assert!(matches!(checked(&cap), Err(Error::Integrity(_))), "secret of another epoch");

    // An admin key delivered with a grant is the key that signed it.
    let mut adm = Capability::new_admin(sample_grant(), &other).unwrap();
    adm.grant.sign(&admin());
    assert!(matches!(checked(&adm), Err(Error::Separation(_))));
}

#[test]
fn read_secret_digest_covers_the_secret_and_its_whole_context() {
    let digest = |k: u8, repo: u8, branch: u8, epoch: u64| {
        let (repo, branch) = (RepoId::from_bytes([repo; 32]), BranchId::from_bytes([branch; 32]));
        read_secret_digest(&Secret32([k; 32]), &repo, &branch, Epoch(epoch))
    };
    let base = digest(9, 1, 2, 7);
    assert_eq!(base, digest(9, 1, 2, 7));
    for other in [digest(8, 1, 2, 7), digest(9, 3, 2, 7), digest(9, 1, 3, 7), digest(9, 1, 2, 8)] {
        assert_ne!(base, other);
    }
}

/// Every `PublicGrant` field is public, so a parent can be hand-built (or
/// mutated) into a non-canonical branch set without ever passing through
/// `decode` / `set_branch_scope`. `delegate` must reject such a parent on BOTH
/// paths — the inheriting one (`branches: None`, which copies the parent's set
/// verbatim) as much as the selecting one. Otherwise it would admin-sign a child
/// over a malformed set: `verify` would then succeed on a grant its own `decode`
/// rejects, i.e. an authenticated but structurally invalid grant.
#[test]
fn delegation_rejects_a_non_canonical_parent() {
    let admin = SecretSigningKey::from_seed([1u8; 32]);
    let mut good = branch_set_grant();
    good.sign(&admin);

    // Each of these is a shape `PublicGrant::decode` refuses; the primary entry
    // of `branch_set_grant` is sb(0x10, 0xA1).
    let bad_sets = [
        // extras out of ascending order
        vec![sb(0x30, 0xA3), sb(0x20, 0xA2)],
        // an extra repeating the primary branch
        vec![sb(0x10, 0xA9), sb(0x20, 0xA2)],
        // an extra below the primary (the primary must be the lowest)
        vec![sb(0x05, 0xA5), sb(0x20, 0xA2)],
        // two branches claiming one epoch-specific topic
        vec![sb(0x20, 0xA1)],
    ];

    for bad in bad_sets {
        let mut parent = good.clone();
        parent.extra_branches = bad;
        parent.sign(&admin);
        // The malformed parent really is one `decode` refuses...
        assert!(PublicGrant::decode(&parent.encode(), lim()).is_err());

        for branches in [
            None,
            // ...and selecting out of it is refused too, including a selection
            // that would look canonical on its own.
            Some(vec![BranchId::from_bytes([0x20; 32])]),
        ] {
            let r = delegate(
                &parent,
                &admin,
                Delegation {
                    branches,
                    authority: vec![Authority::Admin],
                    validity: Validity { not_before: 120, not_after: 180 },
                    max_epoch: None,
                },
            );
            // No child at all — never a signed one.
            assert!(r.is_err(), "delegate minted a child from a non-canonical parent");
        }
    }

    // The same delegation off the canonical parent still succeeds, so the guard
    // rejects malformed parents rather than delegation generally.
    delegate(
        &good,
        &admin,
        Delegation {
            branches: None,
            authority: vec![Authority::Admin],
            validity: Validity { not_before: 120, not_after: 180 },
            max_epoch: None,
        },
    )
    .unwrap();
}

// --- #3956: exercise-time epoch check ---------------------------------------

#[test]
fn check_epoch_enforces_max_epoch_ceiling() {
    let mut g = sample_grant(); // scoped to Epoch(7)
    g.max_epoch = Some(Epoch(9));
    g.check_epoch(Epoch(7)).unwrap();
    g.check_epoch(Epoch(8)).unwrap();
    g.check_epoch(Epoch(9)).unwrap(); // the ceiling is inclusive
    assert!(matches!(g.check_epoch(Epoch(10)), Err(Error::EpochOutOfRange(_))));
    assert!(matches!(g.check_epoch(Epoch(u64::MAX)), Err(Error::EpochOutOfRange(_))));
}

#[test]
fn check_epoch_rejects_epoch_before_grant_scope() {
    let mut g = sample_grant();
    g.max_epoch = Some(Epoch(9));
    assert!(matches!(g.check_epoch(Epoch(6)), Err(Error::EpochOutOfRange(_))));
    g.max_epoch = None;
    assert!(matches!(g.check_epoch(Epoch(0)), Err(Error::EpochOutOfRange(_))));
}

#[test]
fn check_epoch_unbounded_grant_has_no_ceiling() {
    let g = sample_grant();
    assert_eq!(g.max_epoch, None);
    g.check_epoch(Epoch(7)).unwrap();
    g.check_epoch(Epoch(u64::MAX)).unwrap();
}

#[test]
fn check_epoch_follows_delegated_ceiling() {
    // A delegated child carries the narrowed, admin-signed ceiling, and
    // check_epoch enforces the child's bound, not the parent's.
    let admin = SecretSigningKey::from_seed([1u8; 32]);
    let mut parent = sample_grant();
    parent.authority = vec![Authority::Read];
    parent.read_secret_digests = vec![ReadSecretDigest([0xD1; 32])];
    parent.sign(&admin);
    let child = delegate(
        &parent,
        &admin,
        Delegation {
            branches: None,
            authority: vec![Authority::Read],
            validity: Validity { not_before: 100, not_after: 200 },
            max_epoch: Some(8),
        },
    )
    .unwrap();
    child.check_epoch(Epoch(8)).unwrap();
    assert!(matches!(child.check_epoch(Epoch(9)), Err(Error::EpochOutOfRange(_))));
    parent.check_epoch(Epoch(9)).unwrap();
}

// ============================================================================
// Block & commit envelopes
// ============================================================================

fn sample_ctx() -> BlockContext {
    BlockContext {
        repo: RepoId::from_bytes([1u8; 32]),
        branch: BranchId::from_bytes([2u8; 32]),
        epoch: Epoch(7),
        kind: ObjectKind::Operation,
    }
}

#[test]
fn block_seal_open_roundtrip() {
    let k = Secret32([4u8; 32]);
    let ctx = sample_ctx();
    let object = ObjectId::from_bytes([5u8; 32]);
    let env = seal_block_random(&k, &ctx, &object, 0, 1, b"some quads").unwrap();
    let pt = open_block(&k, &ctx, &env).unwrap();
    assert_eq!(pt, b"some quads");
}

#[test]
fn block_open_wrong_epoch_fails_closed() {
    let k = Secret32([4u8; 32]);
    let ctx = sample_ctx();
    let object = ObjectId::from_bytes([5u8; 32]);
    let env = seal_block_random(&k, &ctx, &object, 0, 1, b"payload").unwrap();

    let mut wrong = ctx;
    wrong.epoch = Epoch(8); // wrong epoch -> AD mismatch AND wrong key
    assert!(matches!(open_block(&k, &wrong, &env), Err(Error::Decrypt)));
}

#[test]
fn block_open_wrong_branch_fails_closed() {
    let k = Secret32([4u8; 32]);
    let ctx = sample_ctx();
    let object = ObjectId::from_bytes([5u8; 32]);
    let env = seal_block_random(&k, &ctx, &object, 0, 1, b"payload").unwrap();

    let mut wrong = ctx;
    wrong.branch = BranchId::from_bytes([0xEE; 32]);
    assert!(matches!(open_block(&k, &wrong, &env), Err(Error::Decrypt)));
}

#[test]
fn block_tampered_ciphertext_fails_closed() {
    let k = Secret32([4u8; 32]);
    let ctx = sample_ctx();
    let object = ObjectId::from_bytes([5u8; 32]);
    let mut env =
        seal_block(&k, &ctx, &object, &sparq_e2ee_ng::ids::BlockId::from_bytes([6u8; 32]),
                   0, 1, [7u8; AEAD_NONCE_LEN], b"payload").unwrap();
    env.ciphertext[0] ^= 0x01;
    assert!(matches!(open_block(&k, &ctx, &env), Err(Error::Decrypt)));
}

#[test]
fn block_padding_hides_length() {
    let k = Secret32([4u8; 32]);
    let ctx = sample_ctx();
    let object = ObjectId::from_bytes([5u8; 32]);
    // A 1-byte and a 100-byte payload land in the same smallest pad class.
    let e1 = seal_block_random(&k, &ctx, &object, 0, 1, b"a").unwrap();
    let e2 = seal_block_random(&k, &ctx, &object, 0, 1, &[0u8; 100]).unwrap();
    assert_eq!(e1.pad_class, PAD_CLASSES[0] as u64);
    assert_eq!(e1.pad_class, e2.pad_class);
    assert_eq!(e1.ciphertext.len(), e2.ciphertext.len());
}

#[test]
fn block_envelope_encode_decode_roundtrip() {
    let k = Secret32([4u8; 32]);
    let ctx = sample_ctx();
    let object = ObjectId::from_bytes([5u8; 32]);
    let env = seal_block_random(&k, &ctx, &object, 2, 4, b"payload").unwrap();
    let bytes = env.encode();
    let env2 = BlockEnvelope::decode(&bytes, lim()).unwrap();
    assert_eq!(env, env2);
    assert_eq!(open_block(&k, &ctx, &env2).unwrap(), b"payload");

    // The key commitment is the last entry, and required.
    let mut without = bytes[..bytes.len() - 35].to_vec();
    without[0] -= 1;
    assert!(matches!(
        BlockEnvelope::decode(&without, lim()),
        Err(Error::Schema("missing key commitment"))
    ));
}

#[test]
fn commit_sign_verify_and_id_stable() {
    let author = SecretSigningKey::from_seed([3u8; 32]);
    let mut commit = Commit {
        repo: RepoId::from_bytes([1u8; 32]),
        branch: BranchId::from_bytes([2u8; 32]),
        epoch: Epoch(7),
        parents: vec![CommitId::from_bytes([8u8; 32])],
        author: AuthorKeyId::from_bytes([0u8; 32]),
        clock: 42,
        crdt_kind: "sparq-crdt-delta/1".to_string(),
        operations: vec![ObjectRoot::from_bytes([5u8; 32])],
        snapshot: None,
        author_sig: None,
    };
    commit.sign(&author);
    commit.verify().unwrap();
    assert_eq!(commit.author.as_bytes(), &author.public().to_bytes());

    // Seal into a root block and check CommitId = SHA-256(canonical envelope).
    let k = Secret32([4u8; 32]);
    let ctx = BlockContext {
        repo: commit.repo,
        branch: commit.branch,
        epoch: commit.epoch,
        kind: ObjectKind::Commit,
    };
    let object = ObjectId::from_bytes([9u8; 32]);
    let env = seal_block(&k, &ctx, &object,
                         &sparq_e2ee_ng::ids::BlockId::from_bytes([10u8; 32]),
                         0, 1, [11u8; AEAD_NONCE_LEN], &commit.encode()).unwrap();
    assert_eq!(env.commit_id(), env.commit_id());

    // Decode the plaintext back and re-verify.
    let pt = open_block(&k, &ctx, &env).unwrap();
    let commit2 = Commit::decode(&pt, lim()).unwrap();
    assert_eq!(commit, commit2);
    commit2.verify().unwrap();
}

// --- #4260: the parent list is a canonical set ------------------------------

fn two_parent_commit(parents: Vec<CommitId>) -> Commit {
    Commit {
        repo: RepoId::from_bytes([1u8; 32]),
        branch: BranchId::from_bytes([2u8; 32]),
        epoch: Epoch(7),
        parents,
        author: AuthorKeyId::from_bytes([0u8; 32]),
        clock: 42,
        crdt_kind: "sparq-crdt-delta/1".to_string(),
        operations: vec![ObjectRoot::from_bytes([5u8; 32])],
        snapshot: None,
        author_sig: None,
    }
}

/// Replace every occurrence of the 32-byte `from` run in `bytes` with `to`.
fn splice32(bytes: &mut [u8], from: [u8; 32], to: [u8; 32]) {
    let mut i = 0;
    while i + 32 <= bytes.len() {
        if bytes[i..i + 32] == from {
            bytes[i..i + 32].copy_from_slice(&to);
            i += 32;
        } else {
            i += 1;
        }
    }
}

#[test]
fn commit_decode_rejects_reordered_parents() {
    let (lo, hi) = ([0x11u8; 32], [0x22u8; 32]);
    let canonical = two_parent_commit(vec![CommitId::from_bytes(lo), CommitId::from_bytes(hi)]);
    let mut bytes = canonical.encode();
    Commit::decode(&bytes, lim()).unwrap();
    // Swap the two parents on the wire: same logical commit, different bytes.
    splice32(&mut bytes, lo, [0xEEu8; 32]);
    splice32(&mut bytes, hi, lo);
    splice32(&mut bytes, [0xEEu8; 32], hi);
    assert!(matches!(Commit::decode(&bytes, lim()), Err(Error::NonCanonical(_))));
}

#[test]
fn commit_decode_rejects_duplicate_parents() {
    let (lo, hi) = ([0x11u8; 32], [0x22u8; 32]);
    let canonical = two_parent_commit(vec![CommitId::from_bytes(lo), CommitId::from_bytes(hi)]);
    let mut bytes = canonical.encode();
    splice32(&mut bytes, hi, lo);
    assert!(matches!(Commit::decode(&bytes, lim()), Err(Error::NonCanonical(_))));
}

#[test]
fn commit_encode_canonicalizes_parent_set() {
    let (a, b) = (CommitId::from_bytes([0x11u8; 32]), CommitId::from_bytes([0x22u8; 32]));
    let canonical = two_parent_commit(vec![a, b]);
    let author = SecretSigningKey::from_seed([3u8; 32]);
    // Reordered and duplicated in memory: one logical commit, one encoding.
    for parents in [vec![b, a], vec![a, b, a], vec![b, b, a, a]] {
        let mut c = two_parent_commit(parents);
        assert_eq!(c.encode(), canonical.encode());
        assert_eq!(c.signing_bytes(), canonical.signing_bytes());
        c.sign(&author);
        c.verify().unwrap();
        let decoded = Commit::decode(&c.encode(), lim()).unwrap();
        assert_eq!(decoded.parents, vec![a, b]);
        assert_eq!(decoded.encode(), c.encode());
        decoded.verify().unwrap();
    }
}

// ============================================================================
// Epoch transitions
// ============================================================================

#[test]
fn epoch_transition_sign_verify() {
    let admin = SecretSigningKey::from_seed([1u8; 32]);
    let mut t = EpochTransition {
        repo: RepoId::from_bytes([1u8; 32]),
        branch: BranchId::from_bytes([2u8; 32]),
        old_epoch: Epoch(7),
        new_epoch: Epoch(8),
        old_topic: TopicId::from_bytes([3u8; 32]),
        new_topic: TopicId::from_bytes([4u8; 32]),
        new_publishers: vec![SecretSigningKey::from_seed([2u8; 32]).public().to_bytes()],
        history_policy: HistoryPolicy::ForwardOnly,
        new_read_secret_digest: ReadSecretDigest([0xD1; 32]),
        admin_sig: None,
    };
    let k_read = Secret32([10u8; 32]);
    assert!(matches!(t.sign(&admin, &k_read), Err(Error::Integrity(_))));
    assert_eq!(t.admin_sig, None);
    t.new_read_secret_digest = read_secret_digest(&k_read, &t.repo, &t.branch, t.old_epoch);
    assert!(matches!(t.sign(&admin, &k_read), Err(Error::Integrity(_))), "old epoch");
    t.new_read_secret_digest = read_secret_digest(&k_read, &t.repo, &t.branch, t.new_epoch);
    t.sign(&admin, &k_read).unwrap();
    t.verify(&admin.public()).unwrap();

    let bytes = t.encode();
    let t2 = EpochTransition::decode(&bytes, lim()).unwrap();
    assert_eq!(t, t2);
    t2.verify(&admin.public()).unwrap();
}

#[test]
fn epoch_transition_must_increase() {
    let admin = SecretSigningKey::from_seed([1u8; 32]);
    let mut t = EpochTransition {
        repo: RepoId::from_bytes([1u8; 32]),
        branch: BranchId::from_bytes([2u8; 32]),
        old_epoch: Epoch(8),
        new_epoch: Epoch(8), // not strictly increasing
        old_topic: TopicId::from_bytes([3u8; 32]),
        new_topic: TopicId::from_bytes([4u8; 32]),
        new_publishers: vec![],
        history_policy: HistoryPolicy::HistoryRekeyed,
        new_read_secret_digest: ReadSecretDigest([0xD1; 32]),
        admin_sig: None,
    };
    assert!(matches!(t.sign(&admin, &Secret32([10u8; 32])), Err(Error::Schema(_))));
}

#[test]
fn epoch_transition_names_the_new_read_secret() {
    let (repo, branch) = (RepoId::from_bytes([1u8; 32]), BranchId::from_bytes([2u8; 32]));
    let (old, new) = (Secret32([9u8; 32]), Secret32([10u8; 32]));
    let mut t = EpochTransition {
        repo,
        branch,
        old_epoch: Epoch(7),
        new_epoch: Epoch(8),
        old_topic: TopicId::from_bytes([3u8; 32]),
        new_topic: TopicId::from_bytes([4u8; 32]),
        new_publishers: vec![],
        history_policy: HistoryPolicy::ForwardOnly,
        new_read_secret_digest: read_secret_digest(&new, &repo, &branch, Epoch(8)),
        admin_sig: None,
    };
    let expected = admin().public();
    assert!(matches!(t.verify_read_secret(&expected, &new), Err(Error::Schema(_))), "unsigned");
    t.sign(&admin(), &new).unwrap();
    t.verify_read_secret(&expected, &new).unwrap();
    assert!(matches!(t.verify_read_secret(&expected, &old), Err(Error::Integrity(_))));
    let other = SecretSigningKey::from_seed([8u8; 32]).public();
    assert!(matches!(t.verify_read_secret(&other, &new), Err(Error::BadSignature)));

    // It is the digest for the new epoch, and it is signed.
    let mut at_old = t.clone();
    at_old.new_read_secret_digest = read_secret_digest(&new, &repo, &branch, Epoch(7));
    assert!(matches!(at_old.verify_read_secret(&expected, &new), Err(Error::BadSignature)));
    at_old.admin_sig = Some(admin().sign(&at_old.signing_bytes()));
    assert!(matches!(at_old.verify_read_secret(&expected, &new), Err(Error::Integrity(_))));

    // The field is the last entry of the record (2 + 32 + 1 bytes) and required.
    let bytes = t.encode();
    assert_eq!(EpochTransition::decode(&bytes, lim()).unwrap(), t);
    assert!(!bytes.windows(32).any(|w| w == new.expose()));
    let mut without = bytes[..bytes.len() - 35].to_vec();
    without[0] -= 1;
    assert!(matches!(
        EpochTransition::decode(&without, lim()),
        Err(Error::Schema("missing read-secret digest"))
    ));
}
