//! An issuer for tests, demonstrations and applications that sign their own data.
use crate::{second, snapshot, thrown, wire, JsResult, Result};
use sha2::{Digest as _, Sha256};
use sparq_merkle_suite::columns::{
    registry::{self, Registry, SigningKey},
    ProofTimes,
};
use sparq_zk_exact::{Error, Issuer, IssuerKey, Snapshot};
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

/// Sign a summary of a decoded status list, which verifiers name in `checks.signedStatus`.
///
/// `issuers` holds the one issuer that signs, as [`issue_credentials`] returned it, and `seed` is the
/// seed of its credentials. The list has one purpose and at least 131072 entries. `as_of` and
/// `expires` are whole UTC seconds, and the summary no longer counts in the second `expires`.
#[wasm_bindgen(js_name = signStatusList)]
#[allow(clippy::too_many_arguments)]
pub fn sign_status_list(
    issuers: &str,
    seed: Vec<u8>,
    url: &str,
    purposes: Vec<String>,
    list: &[u8],
    bits: u32,
    #[wasm_bindgen(js_name = asOf)] as_of: f64,
    expires: f64,
) -> JsResult<String> {
    let seed = Zeroizing::new(seed);
    snapshot(url, &purposes, list, bits)
        .and_then(|list| sign_list(issuers, &seed, &list, as_of, expires))
        .map_err(thrown)
}

fn sign_list(issuers: &str, seed: &[u8], list: &Snapshot, from: f64, until: f64) -> Result<String> {
    let issuers = wire::decode_issuers(issuers)?;
    let [issuer] = &issuers[..] else {
        return Err(Error::Issuer);
    };
    let (Some(from), Some(until)) = (second(from), second(until)) else {
        return Err(Error::Encoding);
    };
    let summary = list.sign_registry(issuer, &signing_key(seed)?, from, until)?;
    String::from_utf8(summary.encode()).map_err(|_| Error::Encoding)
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
    use sparq_zk_exact::{Imported, SignedSnapshot};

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
    #[test]
    fn an_issuer_signs_its_status_list() {
        let issuers = |seed: &[u8], name: &str| {
            let issued = call(seed, &[document("a", name)]).unwrap();
            let issued: Value = serde_json::from_str(&issued).unwrap();
            issued["issuers"].as_str().unwrap().to_owned()
        };
        let list = |purposes: &[&str], bits: u32| {
            let purposes: Vec<_> = purposes.iter().map(|p| p.to_string()).collect();
            snapshot("https://list.example/1", &purposes, &[0; 1 << 14], bits).unwrap()
        };
        let (mine, revoked) = (issuers(&SEED, "urn:issuer"), list(&["revocation"], 1 << 17));
        let summary = sign_list(&mine, &SEED, &revoked, 5.0, 9.0).unwrap();
        let read = |issuers: &str| {
            let issuers = wire::decode_issuers(issuers).unwrap();
            SignedSnapshot::read(&issuers[0], summary.as_bytes())
        };
        let issuer = &wire::decode_issuers(&mine).unwrap()[0];
        let native = revoked.sign_registry(issuer, &signing_key(&SEED).unwrap(), 5, 9);
        assert_eq!(read(&mine), native);
        assert!(read(&issuers(&[6; 32], "urn:issuer")).is_err());

        let refuses = |issuers: &str, seed: &[u8], list: &Snapshot, from, until, error| {
            assert_eq!(sign_list(issuers, seed, list, from, until), Err(error));
        };
        refuses(&mine, &[6; 32], &revoked, 5.0, 9.0, Error::Issuer);
        refuses(&mine, &SEED[1..], &revoked, 5.0, 9.0, Error::Encoding);
        refuses(&mine, &SEED, &revoked, 5.5, 9.0, Error::Encoding);
        refuses(&mine, &SEED, &revoked, 5.0, f64::INFINITY, Error::Encoding);
        refuses(&mine, &SEED, &revoked, 9.0, 9.0, Error::Credential);
        let short = list(&["revocation"], (1 << 17) - 1);
        refuses(&mine, &SEED, &short, 5.0, 9.0, Error::Credential);
        let both = list(&["revocation", "suspension"], 1 << 17);
        refuses(&mine, &SEED, &both, 5.0, 9.0, Error::Credential);
        let one: Vec<Value> = serde_json::from_str(&mine).unwrap();
        let other: Vec<Value> = serde_json::from_str(&issuers(&SEED, "urn:issuer:2")).unwrap();
        let two = serde_json::to_string(&[one, other].concat()).unwrap();
        refuses(&two, &SEED, &revoked, 5.0, 9.0, Error::Issuer);
    }
}
