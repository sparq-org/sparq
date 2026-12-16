//! Computes, with the repository's own code, the values that the vector files in
//! site/public/ns/vcq/vectors/ publish for Appendix A of zk-merkle-cryptosuite (A.1 to A.3)
//! and Appendix A of zk-term-encodings (A.1 Poseidon2, A.2 comparison keys).
//! Inputs are the ones the specifications state; nothing here is a fixture of its own.
//! Prints one JSON object (keys sorted as written) on standard output.
use ed25519_dalek::{Signer, SigningKey};
use oxrdf::{Literal, NamedNode, Quad};
use sha2::{Digest, Sha256};
use sparq_merkle_suite::{comparison_key, poseidon as p, sha256 as s, sha256_salted as salted, Fr};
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
fn q(text: &str) -> String {
    format!("{text:?}")
}
fn list(items: &[String]) -> String {
    format!("[{}]", items.join(", "))
}

fn main() {
    let key = SigningKey::from_bytes(&unhex::<32>(TEST1_SECRET));
    let public = key.verifying_key().to_bytes();
    let mut multikey = vec![0xed, 0x01];
    multikey.extend_from_slice(&public);
    let mut out: Vec<(String, String)> = Vec::new();
    let mut put = |k: &str, v: String| out.push((k.to_string(), v));

    put("ed25519_public_key", q(&hex(&public)));
    put("ed25519_multikey", q(&multibase_z(&multikey)));
    put("multibase_00_00_01", q(&multibase_z(&[0, 0, 1])));

    // MRK A.1, eddsa-sha256-merkle-2026.
    let a = quad("_:c14n0 <http://ex/balance> \"1250.50\"^^<http://www.w3.org/2001/XMLSchema#decimal> .");
    let b = quad("<urn:vc:1> <http://ex/name> \"Alice\"@en .");
    let leaf_a = s::leaf(&a).unwrap();
    let mut leaves = [leaf_a, s::leaf(&b).unwrap()];
    leaves.sort();
    let root = s::root(&leaves).unwrap();
    let message = s::signed_message(&[7; 32], 2, &root, &[9; 32]);
    let signature = key.sign(&message).to_bytes();
    let mut proof = signature.to_vec();
    proof.extend_from_slice(&[7; 32]);
    put("mrk_a1_quad_hash", q(&hex(&leaf_a)));
    put("mrk_a1_root", q(&hex(&root)));
    put("mrk_a1_signed_message", q(&hex(&message)));
    put("mrk_a1_signature", q(&hex(&signature)));
    put("mrk_a1_proof_value", q(&multibase_z(&proof)));

    // MRK A.2, eddsa-sha256-merkle-salted-2026.
    let lines = [
        "<urn:s> <urn:p> \"2000-02-29\"^^<http://www.w3.org/2001/XMLSchema#date> .",
        "<urn:s> <urn:p> \"café\"@fr .",
        "<urn:s> <urn:p> \"+0255\"^^<http://www.w3.org/2001/XMLSchema#unsignedByte> <urn:g> .",
    ];
    let hashes: Vec<[u8; 32]> = lines.iter().map(|l| salted::quad_hash(&quad(l)).unwrap()).collect();
    let mut sorted = hashes.clone();
    sorted.sort();
    let salt = [7u8; 32];
    let salted_root = salted::root(&hashes, &salt).expect("listed lines are in quad-hash order");
    let line = "<urn:p> <https://w3id.org/security#cryptosuite> \"eddsa-sha256-merkle-salted-2026\" .\n";
    let digest: [u8; 32] = Sha256::digest(line.as_bytes()).into();
    let salted_message = salted::signed_message(&salt, 3, &salted_root, &digest);
    put("mrk_a2_listed_order_is_quad_hash_order", (hashes == sorted).to_string());
    put("mrk_a2_quad_hashes", list(&hashes.iter().map(|h| q(&hex(h))).collect::<Vec<_>>()));
    put("mrk_a2_leaf_salt_0", q(&hex(&salted::leaf_salt(&salt, 0))));
    put(
        "mrk_a2_leaves",
        list(&hashes
            .iter()
            .enumerate()
            .map(|(i, h)| q(&hex(&salted::leaf(h, &salt, i as u32))))
            .collect::<Vec<_>>()),
    );
    put("mrk_a2_root", q(&hex(&salted_root)));
    put("mrk_a2_config_line_sha256", q(&hex(&digest)));
    put("mrk_a2_signed_message", q(&hex(&salted_message)));
    put("mrk_a2_signature", q(&hex(&key.sign(&salted_message).to_bytes())));

    // MRK A.3, schnorr-poseidon2-merkle-2026.
    let pq = p::quad_hash(&a).unwrap();
    let proot = p::root(&[pq], Fr::from(7u64)).unwrap();
    put("mrk_a3_suite_value", q(&field_to_hex(&p::suite_id())));
    put("mrk_a3_quad_hash", q(&field_to_hex(&pq)));
    put("mrk_a3_root", q(&field_to_hex(&proot)));
    put(
        "mrk_a3_signed_message",
        q(&field_to_hex(&p::signed_message(Fr::from(7u64), 1, proot, &[9; 32], Fr::from(0u64)))),
    );

    // ENC A.1, Poseidon2.
    let zero = poseidon2::permutation(&[Fr::from(0u64); 4]);
    put("enc_a1_pi_zero", list(&zero.iter().map(|f| q(&field_to_hex(f))).collect::<Vec<_>>()));
    let dg = p::default_graph();
    put("enc_a1_default_graph_identity", q(&field_to_hex(&dg.identity)));
    put("enc_a1_default_graph_enc", q(&field_to_hex(&dg.enc)));

    // ENC A.2, comparison keys. `base` is the eddsa-sha256-merkle-2026 dispatch
    // (sha256::comparison_key); `extended_legacy` is keys::comparison_key, the extended
    // profile with the legacy timezone reading (schnorr-poseidon2-merkle-2026).
    let literals = [
        ("1970-01-01", "date"),
        ("1970-01-01Z", "date"),
        ("255", "unsignedByte"),
        ("256", "unsignedByte"),
        ("2000-02-29T00:00:00Z05:30", "dateTime"),
        ("2001-02-29T00:00:00Z05:30", "dateTime"),
        ("1970-01-01Z05:30", "date"),
    ];
    let keys: Vec<String> = literals
        .iter()
        .map(|(text, dt)| {
            let l = typed(text, dt);
            format!(
                "{{\"literal\": {}, \"datatype\": {}, \"base\": {}, \"extended_legacy\": {}}}",
                q(text),
                q(&format!("{XSD}{dt}")),
                q(&hex(&s::comparison_key(&l))),
                q(&hex(&comparison_key(&l)))
            )
        })
        .collect();
    put("enc_a2_keys", list(&keys));

    println!("{{");
    let n = out.len();
    for (i, (k, v)) in out.into_iter().enumerate() {
        println!("  {}: {}{}", q(&k), v, if i + 1 < n { "," } else { "" });
    }
    println!("}}");
}
