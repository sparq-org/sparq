//! An issuer for tests, demonstrations and applications that sign their own data.
use crate::{thrown, wire, JsResult, Result};
use sha2::{Digest as _, Sha256};
use sparq_merkle_suite::columns::{
    registry::{self, Registry, SigningKey},
    ProofTimes,
};
use sparq_zk_exact::{Error, Issuer, IssuerKey};
use wasm_bindgen::prelude::*;
use zeroize::Zeroizing;

/// Sign each document as a credential and list all of them in one new registry.
///
/// `schema` is a tag such as `LICENCE3`, `method` the IRI of the verification method, and `seed`
/// the 32 secret bytes of the ML-DSA key. A document is N-Triples in the
/// [profile of signed tables](https://github.com/sparq-org/sparq/blob/main/skills/merkle-credentials/SKILL.md#signed-tables),
/// and all of them name the same issuer. Returns JSON with the member `issuers` for both parties and,
/// in the order of the documents, `credentials` with a `credential` and a `registration` for
/// `Wallet.importCredential`. All three are JSON texts.
///
/// The same arguments give the same credentials.
#[wasm_bindgen(js_name = issueCredentials)]
pub fn issue_credentials(
    schema: &str,
    method: &str,
    seed: Vec<u8>,
    documents: Vec<String>,
) -> JsResult<String> {
    let seed = Zeroizing::new(seed);
    issue(schema, method, &seed, &documents).map_err(thrown)
}

fn signing_key(seed: &[u8]) -> Result<SigningKey> {
    let seed = Zeroizing::new(wire::digest(seed)?);
    Ok(SigningKey::from_seed(*seed))
}

fn issue(schema: &str, method: &str, seed: &[u8], documents: &[String]) -> Result<String> {
    let schema = wire::schema(schema)?;
    let secret = signing_key(seed)?;
    let mut leaves = vec![];
    let mut credentials = vec![];
    let mut issuer: Option<String> = None;
    for document in documents {
        let (credential, message) = registry::issue(
            schema,
            document,
            method,
            &secret,
            salt(seed, document),
            ProofTimes::default(),
        )
        .map_err(|_| Error::Credential)?;
        let (opening, _) = registry::open(&credential).map_err(|_| Error::Credential)?;
        if *issuer.get_or_insert_with(|| opening.issuer.clone()) != opening.issuer {
            return Err(Error::Issuer);
        }
        leaves.push(message);
        credentials.push(credential);
    }
    let iri = issuer.ok_or(Error::Credential)?;
    // The registry refuses a document that occurs twice.
    let registry = Registry::new(leaves.clone()).map_err(|_| Error::Credential)?;
    let root = registry.sign(&secret, method, schema, 1);
    let credentials = credentials
        .iter()
        .zip(leaves)
        .map(|(credential, leaf)| {
            let membership = registry.membership(leaf).ok_or(Error::Credential)?;
            Ok(serde_json::json!({
                "credential": wire::encode_credential(credential),
                "registration": wire::encode_registration(&root, &membership),
            }))
        })
        .collect::<Result<Vec<_>>>()?;
    let issuers = wire::encode_issuers(&[Issuer {
        schema,
        iri,
        method: method.into(),
        key: IssuerKey::Registry {
            key: secret.public_key(),
            root,
        },
    }])?;
    Ok(serde_json::json!({ "issuers": issuers, "credentials": credentials }).to_string())
}

/// A salt is secret and differs between credentials. Whoever knows the seed can sign anything
/// anyway, so the salt may follow from it.
fn salt(seed: &[u8], document: &str) -> [u8; 32] {
    Sha256::new_with_prefix(b"sparq/exact-whir/js-issuer/salt/v1")
        .chain_update(seed)
        .chain_update(Sha256::digest(document))
        .finalize()
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use sparq_zk_exact::Imported;

    const SEED: [u8; 32] = [5; 32];

    fn document(name: &str, issuer: &str) -> String {
        format!(
            r#"<urn:{name}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
<urn:{name}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://licensing.example/vocab#DrivingLicence> .
<urn:{name}> <https://www.w3.org/2018/credentials#issuer> <{issuer}> .
<urn:{name}> <https://www.w3.org/2018/credentials#credentialSubject> <urn:subject:{name}> .
<urn:subject:{name}> <urn:height> "180"^^<http://www.w3.org/2001/XMLSchema#integer> .
"#
        )
    }

    fn call(seed: &[u8], documents: &[String]) -> Result<String> {
        issue("LICENCE3", "urn:key:1", seed, documents)
    }

    #[test]
    fn a_wallet_imports_every_credential_of_the_list() {
        let documents = ["a", "b", "c", "d", "e"].map(|name| document(name, "urn:issuer"));
        let issued = call(&SEED, &documents).unwrap();
        assert_eq!(issued, call(&SEED, &documents).unwrap());
        let issued: Value = serde_json::from_str(&issued).unwrap();
        let issuers = wire::decode_issuers(issued["issuers"].as_str().unwrap()).unwrap();
        let [Issuer {
            iri,
            method,
            key: IssuerKey::Registry { key, root },
            ..
        }] = &issuers[..]
        else {
            panic!("one registry issuer");
        };
        assert_eq!(
            (&**iri, &**method, root.size),
            ("urn:issuer", "urn:key:1", 5)
        );
        let credentials = issued["credentials"].as_array().unwrap();
        assert_eq!(credentials.len(), documents.len());
        let mut salts = std::collections::HashSet::new();
        for (row, document) in credentials.iter().zip(&documents) {
            let credential = wire::decode_credential(row["credential"].as_str().unwrap()).unwrap();
            let registration = row["registration"].as_str().unwrap();
            let (listed, membership) =
                wire::decode_registration(registration, &credential).unwrap();
            // The wallet gets the canonical form, which orders the lines.
            assert!(document.lines().all(|l| credential.document.contains(l)));
            assert!(credential.key == *key, "another key");
            assert_eq!(&listed, root);
            Imported::import_registry(&credential, &listed, &membership).unwrap();
            assert!(salts.insert(credential.salt), "a salt occurs twice");
        }
    }

    #[test]
    fn another_seed_gives_another_key_and_other_salts() {
        let documents = [document("a", "urn:issuer")];
        let [first, second] = [SEED, [6; 32]].map(|seed| {
            let issued: Value = serde_json::from_str(&call(&seed, &documents).unwrap()).unwrap();
            let credential = issued["credentials"][0]["credential"].as_str().unwrap();
            wire::decode_credential(credential).unwrap()
        });
        assert_ne!(first.key, second.key);
        assert_ne!(first.salt, second.salt);
    }

    #[test]
    fn unusable_input_is_refused() {
        let a = document("a", "urn:issuer");
        let list = std::slice::from_ref(&a);
        assert_eq!(call(&SEED[1..], list), Err(Error::Encoding));
        assert_eq!(
            issue("SHORT", "urn:key:1", &SEED, list),
            Err(Error::Encoding)
        );
        assert_eq!(
            issue("UNKNOWN1", "urn:key:1", &SEED, list),
            Err(Error::Credential)
        );
        assert_eq!(call(&SEED, &[]), Err(Error::Credential));
        assert_eq!(call(&SEED, &["not RDF".into()]), Err(Error::Credential));
        assert_eq!(call(&SEED, &[a.clone(), a.clone()]), Err(Error::Credential));
        let other = document("b", "urn:issuer:2");
        assert_eq!(call(&SEED, &[a, other]), Err(Error::Issuer));
    }
}
