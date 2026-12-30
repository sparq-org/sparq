//! The trust-graph fixture shared by `trust_graph.rs` and `trust_odrl_compose.rs`: a
//! government-signed `<Jesse> schema:age N` credential, the Control-gated policy trusting
//! that issuer for ages, the `.acr` rule turning an age over 18 into a read of
//! [`RESOURCE_X`], and a pod where only Alice reads statically.
#![allow(dead_code)] // each test binary uses part of it

use oxrdf::{Literal, NamedNode, NamedOrBlankNode, Term, Triple};
use sparq_core::Graph;
use sparq_solid::{Mode, PodStore, Session};
use sparq_trust::admit::PresentedCredential;
use sparq_trust::policy::{parse_policy, ControlGate, TrustRule};
use sparq_trust::vocab;
use sparq_zk::commit::commit_triples;
use sparq_zk::encode::salt_from_bytes;
use sparq_zk::sig::{public_key_to_hex, PublicKey, SecretKey};

pub const JESSE: &str = "https://jesse.ex/card#me";
pub const ALICE: &str = "https://alice.ex/card#me";
pub const GOV_ISSUER: &str = "https://gov.example/issuer";
pub const SCHEMA_AGE: &str = "http://schema.org/age";
pub const RESOURCE_X: &str = "https://pod.ex/resourceX";
pub const RESOURCE_Y: &str = "https://pod.ex/resourceY";
pub const POD: &str = "https://pod.ex/";
pub const NOW: i64 = 1_700_000_000;
pub const DAY: i64 = 86_400;
const SALT: [u8; 32] = [9u8; 32];

pub const ACR_ABAC_RULE: &str = r#"@prefix schema: <http://schema.org/> .
@prefix math:   <http://www.w3.org/2000/10/swap/math#> .
@prefix auth:   <https://sparq.dev/ns/auth#> .
{ ?x schema:age ?y . ?y math:greaterThan 18 } => { ?x auth:read <https://pod.ex/resourceX> } .
"#;

pub fn iri(s: &str) -> NamedNode {
    NamedNode::new(s).unwrap()
}

/// Two private resources, and an `.acl` granting Alice (NOT Jesse) Read — so the baseline
/// auth view is well-formed but gives Jesse nothing without the trust admission.
pub fn pod_nquads() -> String {
    format!(
        "<{RESOURCE_X}#it> <https://ex.dev/ns#title> \"x\" <{RESOURCE_X}> .\n\
         <{RESOURCE_Y}#it> <https://ex.dev/ns#title> \"y\" <{RESOURCE_Y}> .\n\
         <https://pod.ex/.acl#a> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/.acl> .\n\
         <https://pod.ex/.acl#a> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/> <https://pod.ex/.acl> .\n\
         <https://pod.ex/.acl#a> <http://www.w3.org/ns/auth/acl#agent> <{ALICE}> <https://pod.ex/.acl> .\n\
         <https://pod.ex/.acl#a> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/.acl> .\n"
    )
}

/// The WAC-materialized pod.
pub fn wac_store() -> PodStore {
    let mut store = PodStore::new(Graph::load_dataset(&pod_nquads(), "nquads").unwrap());
    store.materialize_wac().unwrap();
    store
}

pub fn gov_key() -> (SecretKey, PublicKey) {
    let sk = SecretKey::from_seed(0xABCDEF);
    let pk = sk.public_key();
    (sk, pk)
}

/// `<Jesse> schema:age value`, signed by `sk` and issued a day before [`NOW`].
pub fn signed_cred(sk: &SecretKey, value: &str) -> PresentedCredential {
    let graph = vec![Triple::new(
        NamedOrBlankNode::NamedNode(iri(JESSE)),
        iri(SCHEMA_AGE),
        Term::Literal(Literal::new_typed_literal(
            value,
            iri("http://www.w3.org/2001/XMLSchema#integer"),
        )),
    )];
    let commitment = commit_triples(&graph, salt_from_bytes(&SALT)).unwrap();
    PresentedCredential {
        graph,
        issuer_signature_hex: sk.sign_commitment(&commitment.commitment),
        salt: SALT,
        issued_at_unix_secs: NOW - DAY,
        revoked: false,
    }
}

/// One rule trusting `issuer` (signing with `key`) for ages, on `scope`, for `fresh`.
pub fn age_rules(issuer: &str, key: &PublicKey, scope: &str, fresh: &str) -> Vec<TrustRule> {
    let rule = NamedOrBlankNode::NamedNode(iri("https://pod.ex/.acr#trustrule"));
    let triple = |p: &str, o: Term| Triple::new(rule.clone(), iri(p), o);
    let policy = vec![
        triple(vocab::RDF_TYPE, Term::NamedNode(iri(vocab::TRUST_RULE))),
        triple(vocab::SOURCE, Term::NamedNode(iri(issuer))),
        triple(
            vocab::ISSUER_KEY,
            Term::Literal(Literal::new_simple_literal(public_key_to_hex(key))),
        ),
        triple(vocab::FOR_PREDICATE, Term::NamedNode(iri(SCHEMA_AGE))),
        triple(vocab::SCOPE, Term::NamedNode(iri(scope))),
        triple(vocab::FRESH_WITHIN, Term::Literal(Literal::new_simple_literal(fresh))),
    ];
    parse_policy(&policy, ControlGate::assert_control_gated()).unwrap()
}

/// [`age_rules`] on [`RESOURCE_X`] for thirty days.
pub fn gov_age_rules(issuer: &str, key: &PublicKey) -> Vec<TrustRule> {
    age_rules(issuer, key, RESOURCE_X, "P30D")
}

/// `now` as an `xsd:dateTime` lexical, for a per-request `Session.now`.
pub fn at(secs: i64) -> String {
    sparq_core::civil::format_utc(secs)
}

/// A session of `agent` at `now`.
pub fn session<'a>(agent: &'a str, now: &'a str) -> Session<'a> {
    Session { agent: Some(agent), client: None, issuer: None, now: Some(now) }
}

pub fn reads(store: &PodStore, agent: &str, resource: &str, now: i64) -> bool {
    let now = at(now);
    let s = session(agent, &now);
    let listed = store.accessible(&s, Mode::Read).iter().any(|n| n.as_str() == resource);
    // The set and the point decision are two entry points over one view.
    assert_eq!(listed, store.decide(&s, resource, Mode::Read).allow, "{agent} {resource}");
    listed
}
