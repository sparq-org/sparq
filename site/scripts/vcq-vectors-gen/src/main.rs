//! Computes, with the repository's own code, the values that the vector files in
//! site/public/ns/vcq/vectors/ publish for Appendix A of zk-merkle-cryptosuite (A.1 to A.5)
//! and Appendix A of zk-term-encodings (A.1 Poseidon2, A.2 comparison keys).
//! Inputs are the ones the specifications state; nothing here is a fixture of its own.
//! Emits the inputs alongside the computed values so the checker can compare both.
use ed25519_dalek::{Signer, SigningKey};
use oxrdf::{Literal, NamedNode, Quad};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sparq_merkle_suite::{
    comparison_key, mldsa, poseidon as p, sha256 as s, sha256_salted as salted, Fr,
};
use sparq_zk::{field::field_to_hex, poseidon2};

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
/// RFC 8032 section 7.1 TEST 1 secret key (the key the specification names), as in
/// crates/sparq-merkle-suite/tests/sha_parity.rs `vector_key`.
const TEST1_SECRET: &str = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn unhex<const N: usize>(text: &str) -> [u8; N] {
    std::array::from_fn(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).unwrap())
}
fn quad(text: &str) -> Quad {
    oxttl::NQuadsParser::new()
        .for_slice(text.as_bytes())
        .next()
        .unwrap()
        .unwrap()
}
fn typed(text: &str, dt: &str) -> Literal {
    Literal::new_typed_literal(text, NamedNode::new(format!("{XSD}{dt}")).unwrap())
}
fn multibase_z(bytes: &[u8]) -> String {
    format!("z{}", sparq_core::baseenc::base58btc_encode(bytes))
}

fn main() {
    let key = SigningKey::from_bytes(&unhex::<32>(TEST1_SECRET));
    let public = key.verifying_key().to_bytes();
    let mut multikey = vec![0xed, 0x01];
    multikey.extend_from_slice(&public);
    let salt = [7u8; 32];
    let config = [9u8; 32];
    let mut out = json!({
        "ed25519_public_key": hex(&public),
        "ed25519_multikey": multibase_z(&multikey),
        "multibase_00_00_01": multibase_z(&[0, 0, 1]),
    });
    let signing_inputs = json!({
        "signingKey": {"description": "RFC 8032 section 7.1 TEST 1", "secretKey": TEST1_SECRET},
        "publicKey": out["ed25519_public_key"],
        "publicKeyMultibase": out["ed25519_multikey"],
        "treeSalt": hex(&salt),
    });

    // MRK A.1, eddsa-sha256-merkle-2026.
    let decimal =
        r#"_:c14n0 <http://ex/balance> "1250.50"^^<http://www.w3.org/2001/XMLSchema#decimal> ."#;
    let name = r#"<urn:vc:1> <http://ex/name> "Alice"@en ."#;
    let a = quad(decimal);
    let leaf_a = s::leaf(&a).unwrap();
    let mut leaves = [leaf_a, s::leaf(&quad(name)).unwrap()];
    leaves.sort();
    let root = s::root(&leaves).unwrap();
    let n = leaves.len() as u32;
    let message = s::signed_message(&salt, n, &root, &config);
    let signature = key.sign(&message).to_bytes();
    let mut proof = signature.to_vec();
    proof.extend_from_slice(&salt);
    let mut input = signing_inputs.clone();
    input["member"] = json!(s::EDDSA_SHA256_MERKLE_2026);
    input["quads"] = json!([decimal, name]);
    input["n"] = json!(n);
    input["configurationDigest"] = json!(hex(&config));
    out["mrk_a1_input"] = input;
    out["mrk_a1_quad_hash"] = json!(hex(&leaf_a));
    out["mrk_a1_root"] = json!(hex(&root));
    out["mrk_a1_signed_message"] = json!(hex(&message));
    out["mrk_a1_signature"] = json!(hex(&signature));
    out["mrk_a1_proof_value"] = json!(multibase_z(&proof));

    // MRK A.2, eddsa-sha256-merkle-salted-2026.
    let lines = [
        r#"<urn:s> <urn:p> "2000-02-29"^^<http://www.w3.org/2001/XMLSchema#date> ."#,
        r#"<urn:s> <urn:p> "café"@fr ."#,
        r#"<urn:s> <urn:p> "+0255"^^<http://www.w3.org/2001/XMLSchema#unsignedByte> <urn:g> ."#,
    ];
    let hashes = lines.map(|l| salted::quad_hash(&quad(l)).unwrap());
    let salted_root = salted::root(&hashes, &salt).expect("listed lines are in quad-hash order");
    let line =
        "<urn:p> <https://w3id.org/security#cryptosuite> \"eddsa-sha256-merkle-salted-2026\" .\n";
    let digest: [u8; 32] = Sha256::digest(line.as_bytes()).into();
    let salted_message = salted::signed_message(&salt, hashes.len() as u32, &salted_root, &digest);
    let mut input = signing_inputs;
    input["member"] = json!(salted::EDDSA_SHA256_MERKLE_SALTED_2026);
    input["quads"] = json!(lines);
    input["configurationLine"] = json!(line);
    out["mrk_a2_input"] = input;
    out["mrk_a2_listed_order_is_quad_hash_order"] = json!(hashes.is_sorted());
    out["mrk_a2_quad_hashes"] = json!(hashes.map(|h| hex(&h)));
    out["mrk_a2_leaf_salt_0"] = json!(hex(&salted::leaf_salt(&salt, 0)));
    out["mrk_a2_leaves"] = hashes
        .iter()
        .enumerate()
        .map(|(i, h)| json!(hex(&salted::leaf(h, &salt, i as u32))))
        .collect();
    out["mrk_a2_root"] = json!(hex(&salted_root));
    out["mrk_a2_config_line_sha256"] = json!(hex(&digest));
    out["mrk_a2_signed_message"] = json!(hex(&salted_message));
    out["mrk_a2_signature"] = json!(hex(&key.sign(&salted_message).to_bytes()));

    // MRK A.3 and A.4 share all scalar inputs except the quad count.
    let sigma = 7u64;
    let meta = 0u64;
    let pq = p::quad_hash(&a).unwrap();
    let proot = p::root(&[pq], Fr::from(sigma)).unwrap();
    let n = 1;
    out["mrk_a3_input"] = json!({
        "member": p::SCHNORR_POSEIDON2_MERKLE_2026, "quads": [decimal],
        "sigma": sigma, "n": n, "configurationDigest": hex(&config), "meta": meta,
    });
    out["mrk_a3_suite_value"] = json!(field_to_hex(&p::suite_id()));
    out["mrk_a3_quad_hash"] = json!(field_to_hex(&pq));
    out["mrk_a3_root"] = json!(field_to_hex(&proot));
    out["mrk_a3_signed_message"] = json!(field_to_hex(&p::signed_message(
        Fr::from(sigma),
        n,
        proot,
        &config,
        Fr::from(meta)
    )));
    indexed_vector(&mut out, sigma, &config, meta);
    mldsa_vector(&mut out, decimal, proot, sigma, &config);

    // ENC A.1, Poseidon2.
    let state = [0u64; 4];
    let zero = poseidon2::permutation(&state.map(Fr::from));
    let dg = p::default_graph();
    out["enc_a1_input"] = json!({
        "permutationInput": state.map(|x| format!("{x:#x}")), "term": "default-graph marker",
    });
    out["enc_a1_pi_zero"] = json!(zero.map(|f| field_to_hex(&f)));
    out["enc_a1_default_graph_identity"] = json!(field_to_hex(&dg.identity));
    out["enc_a1_default_graph_enc"] = json!(field_to_hex(&dg.enc));

    // ENC A.2, base profile and extended profile with the legacy timezone reading.
    let literals = [
        ("1970-01-01", "date"),
        ("1970-01-01Z", "date"),
        ("255", "unsignedByte"),
        ("256", "unsignedByte"),
        ("2000-02-29T00:00:00Z05:30", "dateTime"),
        ("2001-02-29T00:00:00Z05:30", "dateTime"),
        ("1970-01-01Z05:30", "date"),
    ];
    out["enc_a2_keys"] = literals
        .iter()
        .map(|(text, dt)| {
            let l = typed(text, dt);
            json!({
                "literal": text, "datatype": l.datatype().as_str(),
                "base": hex(&s::comparison_key(&l)), "extended_legacy": hex(&comparison_key(&l)),
            })
        })
        .collect();
    println!("{out:#}");
}

// MRK A.5, mldsa44-poseidon2-merkle-2026, over the tree of A.3.
fn mldsa_vector(out: &mut Value, line: &str, root: Fr, sigma: u64, config: &[u8; 32]) {
    use ml_dsa::signature::Signer;
    let (seed, method, n) = ([3u8; 32], "urn:method", 1);
    let signer = mldsa::signing_key(seed);
    let key = mldsa::public_key(&signer);
    let options = format!(
        "_:proof <https://w3id.org/security#cryptosuite> \"{}\" .\n\
         _:proof <https://w3id.org/security#verificationMethod> <{method}> .\n",
        mldsa::MLDSA44_POSEIDON2_MERKLE_2026
    );
    let meta = mldsa::metadata(&options, &key).unwrap();
    let message = mldsa::signed_message(Fr::from(sigma), n, root, config, meta.digest);
    let input = mldsa::signing_input(message);
    let signature: ml_dsa::Signature<ml_dsa::MlDsa44> = signer.sign(&input);
    let signature = signature.encode();
    assert!(mldsa::verify_message(&key, message, &signature));
    out["mrk_a5_input"] = json!({
        "member": mldsa::MLDSA44_POSEIDON2_MERKLE_2026, "signingKeySeed": hex(&seed),
        "verificationMethod": method, "quads": [line], "sigma": sigma, "n": n,
        "configurationDigest": hex(config),
    });
    out["mrk_a5_expected"] = json!({
        "rawKeySha256": hex(&Sha256::digest(key)),
        "keyDigest": field_to_hex(&mldsa::key_digest(&key)),
        "publicKeyMultibase": mldsa::multikey(&key),
        "keyWord": field_to_hex(&mldsa::key_word(&key)),
        "keyHash": field_to_hex(&mldsa::key_cell(&key).unwrap().enc),
        "meta": field_to_hex(&meta.digest),
        "suiteValue": field_to_hex(&mldsa::suite_id()),
        "root": field_to_hex(&root),
        "signedMessage": field_to_hex(&message),
        "signingInput": hex(&input),
        "signatureSha256": hex(&Sha256::digest(signature)),
    });
}

fn indexed_vector(out: &mut Value, sigma: u64, config: &[u8; 32], meta: u64) {
    let member = "schnorr-poseidon2-merkle-pos-2026";
    let lines = [
        "<urn:vc:1> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .",
        r#"<urn:s> <urn:p> "18"^^<http://www.w3.org/2001/XMLSchema#integer> ."#,
        r#"<urn:s> <urn:p> "19"^^<http://www.w3.org/2001/XMLSchema#integer> ."#,
        "<urn:vc:1> <https://www.w3.org/2018/credentials#issuer> <urn:I> .",
        "<urn:vc:1> <https://www.w3.org/2018/credentials#credentialSubject> <urn:s> .",
    ];
    let n = lines.len() as u32;
    out["mrk_a4_input"] = json!({
        "member": member, "quads": lines, "sigma": sigma, "n": n,
        "configurationDigest": hex(config), "meta": meta,
    });
    let quads = lines.map(quad);
    let keys = quads.each_ref().map(|q| {
        let [s, p, o, g] = p::quad_cells(q, 0).unwrap();
        (p.identity, o.key, o.identity, s.identity, g.identity)
    });
    assert!(keys.windows(2).all(|pair| pair[0] < pair[1]));
    let hashes = quads.each_ref().map(|q| p::quad_hash(q).unwrap());
    let mut order: Vec<_> = (0..hashes.len()).collect();
    order.sort_by_key(|&i| hashes[i]);
    let primary: Vec<_> = order.iter().map(|&i| hashes[i]).collect();
    let salt = Fr::from(sigma);
    let root0 = p::root(&primary, salt).unwrap();

    // MRK-53 applies MRK-21 padding and parents in index order. p::root
    // requires increasing quad hashes, which only holds in primary order.
    let mut row: Vec<_> = hashes
        .iter()
        .enumerate()
        .map(|(j, &h)| p::leaf(h, salt, j as u32))
        .collect();
    row.resize(row.len().next_power_of_two(), Fr::from(0u64));
    while row.len() > 1 {
        row = row
            .chunks_exact(2)
            .map(|pair| poseidon2::hash(&[Fr::from(p::NODE_DOMAIN), pair[0], pair[1]]))
            .collect();
    }
    let root1 = row[0];
    let issuer = p::resource_digest(&quads[3].object).unwrap();
    let inner = poseidon2::hash(&[root0, root1, issuer]);
    let suite = p::hash_bytes(p::SUITE_DOMAIN, member.as_bytes());
    let message = p::message_for_suite(suite, salt, n, inner, config, Fr::from(meta));
    let index_keys = keys.map(|(id, key, ..)| {
        json!({
            "predicateIdentity": field_to_hex(&id), "comparisonKey": hex(&p::field_bytes(key)[1..]),
        })
    });
    out["mrk_a4_expected"] = json!({
        "indexKeys": index_keys, "primaryOrder": order,
        "quadHashes": primary.iter().map(field_to_hex).collect::<Vec<_>>(),
        "suiteValue": field_to_hex(&suite), "root0": field_to_hex(&root0),
        "root1": field_to_hex(&root1), "issuerDigest": field_to_hex(&issuer),
        "innerDigest": field_to_hex(&inner), "signedMessage": field_to_hex(&message),
    });
}
