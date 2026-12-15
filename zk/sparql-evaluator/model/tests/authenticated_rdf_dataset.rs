// Native V5 tests of the input dataset: credential graphs, the issuer graph and
// the default-graph merge. No guest, receipt or proof coverage.
#![cfg(feature = "authenticated-rdf")]
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use sparq_proved_evaluator_model::authenticated_rdf::{
    self as auth, AuthorizedKey, Journal, Policy, PrivateCredentials, Request, SignedCredential,
    Witness,
};
use sparq_proved_evaluator_model::{DatasetAuthority, Rejected, v3};

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const CRED: &str = "https://www.w3.org/2018/credentials#";
const SEC: &str = "https://w3id.org/security#";
const VCQ: &str = "https://w3id.org/sparq/vcq#";
const UNIVERSITY: &str = "https://university.example/";
const UNIVERSITY_VM: &str = "https://university.example/#key-1";
const SELF_SERVICE: &str = "https://self-attest.example/";
const SELF_SERVICE_VM: &str = "https://self-attest.example/#key-1";

// Deterministic synthetic test keys; never real secret material.
fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn table() -> Vec<AuthorizedKey> {
    vec![
        AuthorizedKey {
            issuer: UNIVERSITY.into(),
            verification_method: UNIVERSITY_VM.into(),
            public_key: key(1).verifying_key().to_bytes().to_vec(),
        },
        AuthorizedKey {
            issuer: SELF_SERVICE.into(),
            verification_method: SELF_SERVICE_VM.into(),
            public_key: key(2).verifying_key().to_bytes().to_vec(),
        },
    ]
}

fn config_with_subject(subject: &str, method: &str) -> String {
    format!(
        "{subject} <{RDF_TYPE}> <{SEC}DataIntegrityProof> .\n\
         {subject} <{SEC}cryptosuite> \"eddsa-rdfc-2022\"^^<{SEC}cryptosuiteString> .\n\
         {subject} <{SEC}verificationMethod> <{method}> .\n\
         {subject} <{SEC}proofPurpose> <{SEC}assertionMethod> .\n"
    )
}

fn config(method: &str) -> String {
    config_with_subject("_:proof", method)
}

fn document(id: &str, issuer: &str, claims: &str) -> String {
    format!(
        "<{id}> <{RDF_TYPE}> <{CRED}VerifiableCredential> .\n\
         <{id}> <{CRED}issuer> <{issuer}> .\n{claims}"
    )
}

// The issuer signs SHA-256(canonical config) || SHA-256(canonical document).
fn sign(document: &str, config: &str, seed: u8) -> SignedCredential {
    let c = Sha256::digest(sparq_canon::canonicalize_nquads(config).unwrap());
    let d = Sha256::digest(sparq_canon::canonicalize_nquads(document).unwrap());
    SignedCredential {
        document: document.into(),
        proof_config: config.into(),
        signature: key(seed)
            .sign(&[c.as_slice(), d.as_slice()].concat())
            .to_bytes()
            .to_vec(),
    }
}

fn university(claims: &str) -> SignedCredential {
    sign(
        &document("urn:vc:university", UNIVERSITY, claims),
        &config(UNIVERSITY_VM),
        1,
    )
}

fn self_service(id: &str, claims: &str) -> SignedCredential {
    sign(
        &document(id, SELF_SERVICE, claims),
        &config(SELF_SERVICE_VM),
        2,
    )
}

fn run(query: &str, credentials: Vec<SignedCredential>) -> Result<Journal, Rejected> {
    auth::evaluate(&Witness {
        request: Request {
            version: auth::VERSION,
            query: format!(
                "PREFIX cred: <{CRED}> PREFIX vcq: <{VCQ}> PREFIX ex: <http://ex/> {query}"
            ),
            authority: DatasetAuthority::HolderDeclared,
            policy: Policy::new(table()),
            nonce: [9; 32],
        },
        dataset: PrivateCredentials {
            credentials,
            salt: [17; 32],
        },
    })
}

fn ask(query: &str, credentials: Vec<SignedCredential>) -> bool {
    match run(query, credentials).unwrap().result {
        v3::CanonicalResult::Ask(answer) => answer,
        other => panic!("expected an ASK result, got {other:?}"),
    }
}

fn rows(query: &str, credentials: Vec<SignedCredential>) -> Vec<Vec<Option<String>>> {
    match run(query, credentials).unwrap().result {
        v3::CanonicalResult::Select { rows, .. } => rows,
        other => panic!("expected a SELECT result, got {other:?}"),
    }
}

fn subject(id: &str, subject: &str) -> String {
    format!("<{id}> <{CRED}credentialSubject> <{subject}> .\n")
}

// A pattern over the default graph reads the merge of all credential graphs.
const DEFAULT_GRAPH_QUERY: &str = "ASK { ?vc a cred:VerifiableCredential ; cred:issuer <https://university.example/> ; \
     cred:credentialSubject ?s . ?s ex:degree \"PhD\" }";

// The claim and the issuer statement must come from one credential graph, and
// the issuer graph must link that graph to the university.
const ATTRIBUTION_QUERY: &str = "ASK { GRAPH ?g { ?vc a cred:VerifiableCredential ; \
     cred:credentialSubject ?s . ?s ex:degree \"PhD\" } \
     GRAPH vcq:verifiedIssuers { ?g vcq:verifiedIssuer <https://university.example/> } }";

#[test]
fn claims_of_two_issuers_are_not_attributed_to_one() {
    // The university states only an enrolment.
    let enrolment = university(&format!(
        "{}<did:example:holder> <http://ex/enrolled> \"true\" .\n",
        subject("urn:vc:university", "did:example:holder")
    ));
    // Another listed issuer signs a degree claim about the same subject.
    let degree = self_service(
        "urn:vc:self",
        &format!(
            "{}<did:example:holder> <http://ex/degree> \"PhD\" .\n",
            subject("urn:vc:self", "did:example:holder")
        ),
    );
    assert!(!ask(DEFAULT_GRAPH_QUERY, vec![enrolment.clone()]));
    assert!(!ask(ATTRIBUTION_QUERY, vec![enrolment.clone()]));
    // The default graph is the RDF merge of the credential graphs, so a query
    // that spans it combines statements of both issuers.
    assert!(ask(
        DEFAULT_GRAPH_QUERY,
        vec![enrolment.clone(), degree.clone()]
    ));
    // A query over one credential graph and the issuer graph does not.
    assert!(!ask(ATTRIBUTION_QUERY, vec![enrolment, degree]));
}

#[test]
fn issuer_statements_inside_a_credential_are_not_issuer_links() {
    // Both credentials come from the self-service issuer. The second one states
    // that the first one was issued by the university.
    let first = self_service(
        "urn:vc:first",
        &subject("urn:vc:first", "did:example:holder"),
    );
    let second = self_service(
        "urn:vc:second",
        &format!(
            "{}<urn:vc:first> <{CRED}issuer> <{UNIVERSITY}> .\n\
             <urn:vc:first> <{CRED}credentialSubject> <did:example:holder> .\n\
             <did:example:holder> <http://ex/degree> \"PhD\" .\n",
            subject("urn:vc:second", "did:example:holder")
        ),
    );
    assert!(ask(
        DEFAULT_GRAPH_QUERY,
        vec![first.clone(), second.clone()]
    ));
    assert!(!ask(ATTRIBUTION_QUERY, vec![first.clone(), second.clone()]));
    // The issuer graph names only the issuer that signed each credential.
    let issuers = rows(
        "SELECT ?g ?i WHERE { GRAPH vcq:verifiedIssuers { ?g vcq:verifiedIssuer ?i } }",
        vec![first, second],
    );
    assert_eq!(issuers.len(), 2);
    let named = format!("<{SELF_SERVICE}>");
    assert!(
        issuers
            .iter()
            .all(|row| row[1].as_deref() == Some(named.as_str()))
    );
}

#[test]
fn a_claim_the_university_signed_is_attributed_to_it() {
    let degree = university(&format!(
        "{}<did:example:holder> <http://ex/degree> \"PhD\" .\n",
        subject("urn:vc:university", "did:example:holder")
    ));
    let other = self_service("urn:vc:self", &subject("urn:vc:self", "did:example:holder"));
    assert!(ask(ATTRIBUTION_QUERY, vec![degree.clone()]));
    assert!(ask(ATTRIBUTION_QUERY, vec![degree.clone(), other.clone()]));
    assert!(ask(DEFAULT_GRAPH_QUERY, vec![degree, other]));
}

#[test]
fn credential_graphs_can_be_named_and_enumerated() {
    let degree = university(&format!(
        "{}<did:example:holder> <http://ex/degree> \"PhD\" .\n",
        subject("urn:vc:university", "did:example:holder")
    ));
    let other = self_service("urn:vc:self", &subject("urn:vc:self", "did:example:holder"));
    let graphs = rows(
        "SELECT DISTINCT ?g WHERE { GRAPH ?g { ?vc a cred:VerifiableCredential } }",
        vec![degree.clone(), other.clone()],
    );
    assert_eq!(graphs.len(), 2);
    // Every credential graph has exactly one issuer link, and nothing else
    // in the dataset is a graph with a VerifiableCredential node.
    for row in &graphs {
        let name = row[0].clone().unwrap();
        let linked = rows(
            &format!(
                "SELECT ?i WHERE {{ GRAPH vcq:verifiedIssuers {{ {name} vcq:verifiedIssuer ?i }} }}"
            ),
            vec![degree.clone(), other.clone()],
        );
        assert_eq!(linked.len(), 1);
        // A query can name that graph directly.
        assert!(ask(
            &format!("ASK {{ GRAPH {name} {{ ?vc a cred:VerifiableCredential }} }}"),
            vec![degree.clone(), other.clone()],
        ));
    }
    // The issuer graph is not a credential graph.
    assert!(!ask(
        "ASK { GRAPH vcq:verifiedIssuers { ?vc a cred:VerifiableCredential } }",
        vec![degree.clone(), other.clone()],
    ));
    // Blank nodes stay apart across credential graphs and the default graph.
    let blank = |id: &str| {
        format!("<{id}> <{CRED}credentialSubject> _:s .\n_:s <http://ex/degree> \"PhD\" .\n")
    };
    let a = university(&blank("urn:vc:university"));
    let b = self_service("urn:vc:self", &blank("urn:vc:self"));
    assert_eq!(
        rows(
            "SELECT ?s WHERE { ?vc cred:credentialSubject ?s }",
            vec![a.clone(), b.clone()]
        )
        .len(),
        2
    );
    assert!(!ask(
        "ASK { GRAPH ?g1 { ?a cred:credentialSubject ?s } GRAPH ?g2 { ?b cred:credentialSubject ?s } FILTER (?g1 != ?g2) }",
        vec![a.clone(), b.clone()],
    ));
    // Within one credential, the default-graph node is the credential-graph node.
    assert!(ask(
        "ASK { ?vc cred:credentialSubject ?s . GRAPH ?g { ?s ex:degree \"PhD\" } }",
        vec![a, b],
    ));
}

#[test]
fn reserved_issuer_predicate_and_named_proof_node_are_refused() {
    let tagged = self_service(
        "urn:vc:tagged",
        &format!(
            "{}<urn:vc:tagged> <{VCQ}verifiedIssuer> <{UNIVERSITY}> .\n",
            subject("urn:vc:tagged", "did:example:holder")
        ),
    );
    assert_eq!(
        run("ASK {}", vec![tagged]).unwrap_err(),
        Rejected("verifiedIssuer is reserved for the verifier")
    );
    let named_proof = sign(
        &document(
            "urn:vc:iri",
            SELF_SERVICE,
            &subject("urn:vc:iri", "did:example:holder"),
        ),
        &config_with_subject("<urn:proof:1>", SELF_SERVICE_VM),
        2,
    );
    assert!(run("ASK {}", vec![named_proof]).is_err());
}

#[test]
fn duplicates_reject_and_shared_triples_collapse_in_the_default_graph() {
    let claims = "<did:example:holder> <http://ex/degree> \"PhD\" .\n";
    let one = || university(claims);
    assert_eq!(
        run("ASK {}", vec![one(), one()]).unwrap_err(),
        Rejected("duplicate authenticated credential document")
    );
    // The same document under another proof configuration is still a duplicate.
    let other_config = format!(
        "{}_:proof <http://purl.org/dc/terms/created> \"2024-01-01T00:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n",
        config(UNIVERSITY_VM)
    );
    let reissued = sign(
        &document("urn:vc:university", UNIVERSITY, claims),
        &other_config,
        1,
    );
    assert!(run("ASK {}", vec![one(), reissued]).is_err());
    // A ground triple that two credentials share is one triple of the default
    // graph and one triple of each credential graph.
    let two = self_service("urn:vc:self", claims);
    let count = |query: &str| rows(query, vec![one(), two.clone()]);
    let integer = |n: u8| {
        vec![vec![Some(format!(
            "\"{n}\"^^<http://www.w3.org/2001/XMLSchema#integer>"
        ))]]
    };
    assert_eq!(
        count("SELECT (COUNT(*) AS ?n) WHERE { <did:example:holder> ex:degree ?d }"),
        integer(1)
    );
    assert_eq!(
        count("SELECT (COUNT(*) AS ?n) WHERE { GRAPH ?g { <did:example:holder> ex:degree ?d } }"),
        integer(2)
    );
}
