//! A native issuer's output in the crate's JSON forms.
#![allow(dead_code)]
use ark_bn254::Fr;
use serde_json::{json, Value};
use sparq_merkle_suite::columns::{
    self,
    registry::{self, Credential, HolderSecret, Membership, Registry, Root, SigningKey},
    ProofTimes, Purpose,
};
use sparq_zk_exact::{Issuer, IssuerKey, Snapshot};
use sparq_zk_exact_wasm::wire;

pub const DOMAIN: &str = "https://shop.example";
pub const SESSION: [u8; 32] = [3; 32];
pub const LIST: &str = "https://list.example/license";
pub const SEED: [u8; 32] = [9; 32];
/// Bits of the status list, of which only the first is set.
pub const BITS: u32 = 9;
pub const STATUS: [u8; 2] = [0b1000_0000, 0];
/// Bits of a list that is long enough to sign.
pub const SIGNED_BITS: u32 = Snapshot::MIN_SIGNED_BITS as u32;
const INSTANT: i64 = 1_767_225_600_000;
const METHOD: &str = "urn:key:1";
const QUERY: &str = r#"PREFIX schema: <https://schema.org/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
ASK { ?driver schema:birthDate ?dob . FILTER(?dob <= "2009-05-23"^^xsd:date) }"#;

pub fn document(checked: bool) -> String {
    let mut text = r#"<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://licensing.example/vocab#DrivingLicence> .
<urn:vc> <https://www.w3.org/2018/credentials#issuer> <urn:authority:1> .
<urn:vc> <https://www.w3.org/2018/credentials#credentialSubject> <urn:driver> .
<urn:driver> <https://schema.org/birthDate> "2009-05-23"^^<http://www.w3.org/2001/XMLSchema#date> .
"#
    .to_owned();
    if checked {
        let key = registry::holder_multikey(&HolderSecret::from_seed(SEED));
        text += &format!(
            r#"<urn:driver> <urn:payments:amount> "5"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:vc> <https://www.w3.org/2018/credentials#credentialStatus> _:s .
_:s <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/ns/credentials/status#BitstringStatusListEntry> .
_:s <https://www.w3.org/ns/credentials/status#statusListCredential> <{LIST}> .
_:s <https://www.w3.org/ns/credentials/status#statusListIndex> "3" .
_:s <https://www.w3.org/ns/credentials/status#statusPurpose> "revocation" .
_:s <https://www.w3.org/ns/credentials/status#statusSize> "1"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:driver> <https://www.w3.org/2018/credentials#confidenceMethod> _:m .
_:m <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://w3id.org/security#Multikey> .
_:m <https://w3id.org/security#publicKeyMultibase> "{key}"^^<https://w3id.org/security#multibase> .
"#
        );
    }
    text
}

pub struct Issued {
    pub credential: Credential,
    pub root: Root,
    pub membership: Membership,
    pub issuer: Issuer,
}

/// One credential in a registry of four. With `checked` it has a holder
/// commitment, a status entry and signed times.
pub fn issue(checked: bool) -> Issued {
    issue_for(columns::SCHEMA, checked)
}

pub fn issue_for(schema: u64, checked: bool) -> Issued {
    let secret = SigningKey::from_seed([1; 32]);
    let times = if checked {
        ProofTimes {
            created: Some(INSTANT - 1),
            expires: Some(INSTANT + 1),
        }
    } else {
        ProofTimes::default()
    };
    let (credential, message) =
        registry::issue(schema, &document(checked), METHOD, &secret, [1; 32], times).unwrap();
    let mut leaves: Vec<Fr> = (100..103u64).map(Fr::from).collect();
    leaves.push(message);
    let registry = Registry::new(leaves).unwrap();
    let root = registry.sign(&secret, METHOD, schema, 1);
    Issued {
        credential,
        membership: registry.membership(message).unwrap(),
        issuer: Issuer {
            schema,
            iri: "urn:authority:1".into(),
            method: METHOD.into(),
            key: IssuerKey::Registry {
                key: secret.public_key(),
                root: root.clone(),
            },
        },
        root,
    }
}

impl Issued {
    pub fn issuers(&self) -> String {
        wire::encode_issuers(std::slice::from_ref(&self.issuer)).unwrap()
    }
    pub fn credential(&self) -> String {
        wire::encode_credential(&self.credential)
    }
    pub fn registration(&self) -> String {
        wire::encode_registration(&self.root, &self.membership)
    }
    /// The issuer's signed summary of a decoded revocation list.
    pub fn summary(&self, list: &[u8]) -> String {
        let secret = SigningKey::from_seed([1; 32]);
        let list = Snapshot::new(LIST, &[Purpose::Revocation], list, SIGNED_BITS.into()).unwrap();
        let summary = list.sign_registry(&self.issuer, &secret, 1, 91).unwrap();
        String::from_utf8(summary.encode()).unwrap()
    }
    /// A template with a condition, a signed list and a pseudonym, for a
    /// format whose payment pages take long IRIs.
    pub fn scoped(&self, summary: &str) -> Value {
        let mut template = self.template();
        template["query"] = "SELECT ?s { ?s <urn:payments:amount> ?x } ORDER BY ?s LIMIT 1".into();
        template["maxCredentials"] = 2.into();
        template["checks"] = json!({
            "conditions": ["short-iri"],
            "signedStatus": {
                "maxAgeSeconds": 89,
                "lists": [{"issuer": 0, "summary": summary}],
            },
            "pseudonym": {"label": "vote-2027-03", "uses": 2},
        });
        template
    }
    pub fn template(&self) -> Value {
        json!({
            "query": QUERY, "domain": DOMAIN, "from": 1, "until": 90,
            "maxBytes": 1 << 20, "maxResults": 1, "minCredentials": 1, "maxCredentials": 1,
            "allowedTypes": [columns::LICENCE],
            "issuers": serde_json::from_str::<Value>(&self.issuers()).unwrap(),
        })
    }
}

/// Checks that need every private holder input.
pub fn checks(snapshot: &str) -> Value {
    json!({
        "validityTime": INSTANT,
        "holderBinding": [],
        "status": {"accepted": [snapshot], "allowMissing": false},
    })
}
