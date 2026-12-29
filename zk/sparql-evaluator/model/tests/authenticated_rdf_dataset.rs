// Native V5 tests of the input dataset: credential graphs, the issuer graph and
// the default-graph merge. No guest, receipt or proof coverage.
#![cfg(feature = "authenticated-rdf")]
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use sparq_proved_evaluator_model::authenticated_rdf::{
    self as auth, AuthorizedKey, Cryptosuite, Journal, Policy, PrivateCredentials, Request,
    SignedCredential, Witness,
};
use sparq_proved_evaluator_model::{DatasetAuthority, Rejected, merkle_suite, v3};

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

// Adds a subject unless the claims name one.
fn document(id: &str, issuer: &str, claims: &str) -> String {
    let subject = if claims.contains("credentialSubject") {
        String::new()
    } else {
        subject(id, "did:example:holder")
    };
    format!(
        "<{id}> <{RDF_TYPE}> <{CRED}VerifiableCredential> .\n\
         {subject}<{id}> <{CRED}issuer> <{issuer}> .\n{claims}"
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

// The issuer signs the salted Merkle root of the document quads.
fn merkle_sign(document: &str, seed: u8) -> SignedCredential {
    let config =
        config(UNIVERSITY_VM).replace("eddsa-rdfc-2022", merkle_suite::EDDSA_SHA256_MERKLE_2026);
    let mut leaves: Vec<_> = oxttl::NQuadsParser::new()
        .for_slice(document.as_bytes())
        .map(|quad| {
            let quad = quad.unwrap();
            (merkle_suite::leaf(&quad).unwrap(), quad)
        })
        .collect();
    leaves.sort_by_key(|(leaf, _)| *leaf);
    let hashes: Vec<_> = leaves.iter().map(|(leaf, _)| *leaf).collect();
    let salt = [0x51; merkle_suite::SALT_BYTES];
    let message = merkle_suite::signed_message(
        &salt,
        hashes.len() as u32,
        &merkle_suite::root(&hashes).unwrap(),
        &Sha256::digest(sparq_canon::canonicalize_nquads(&config).unwrap()).into(),
    );
    SignedCredential {
        document: leaves
            .iter()
            .map(|(_, quad)| format!("{quad} .\n"))
            .collect(),
        proof_config: config,
        signature: [key(seed).sign(&message).to_bytes().as_slice(), &salt].concat(),
    }
}

fn run(query: &str, credentials: Vec<SignedCredential>) -> Result<Journal, Rejected> {
    run_with(query, credentials, Policy::new(table()))
}

fn run_with(
    query: &str,
    credentials: Vec<SignedCredential>,
    policy: Policy,
) -> Result<Journal, Rejected> {
    auth::evaluate(&Witness {
        request: Request {
            version: auth::VERSION,
            query: format!(
                "PREFIX cred: <{CRED}> PREFIX vcq: <{VCQ}> PREFIX ex: <http://ex/> {query}"
            ),
            authority: DatasetAuthority::HolderDeclared,
            policy,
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

fn is_blank(cell: &Option<String>) -> bool {
    cell.as_deref().is_some_and(|text| text.starts_with("_:"))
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
    // Their names are blank nodes, labelled as the canonical result labels any
    // blank node, and the two are distinct.
    assert!(graphs.iter().all(|row| is_blank(&row[0])));
    assert_ne!(graphs[0], graphs[1]);
    assert!(ask(
        "ASK { GRAPH ?g { ?vc a cred:VerifiableCredential } FILTER(isBLANK(?g)) }",
        vec![degree.clone(), other.clone()],
    ));
    // Every credential graph has exactly one issuer link, to its own issuer.
    let links = rows(
        "SELECT ?vc ?i WHERE { GRAPH ?g { ?vc a cred:VerifiableCredential } \
         GRAPH vcq:verifiedIssuers { ?g vcq:verifiedIssuer ?i } }",
        vec![degree.clone(), other.clone()],
    );
    let iri = |text: &str| Some(format!("<{text}>"));
    assert_eq!(
        links,
        vec![
            vec![iri("urn:vc:self"), iri(SELF_SERVICE)],
            vec![iri("urn:vc:university"), iri(UNIVERSITY)],
        ]
    );
    // `GRAPH ?g` ranges over the credential graphs and the issuer graph.
    assert_eq!(
        rows(
            "SELECT DISTINCT ?g WHERE { GRAPH ?g { ?s ?p ?o } }",
            vec![degree.clone(), other.clone()],
        )
        .iter()
        .filter(|row| !is_blank(&row[0]))
        .collect::<Vec<_>>(),
        vec![&vec![iri(&format!("{VCQ}verifiedIssuers"))]]
    );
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

#[test]
fn graph_names_are_not_nodes_of_a_credential() {
    // The Merkle suite signs the labels it is given, so these credentials use
    // the labels that name the credential graphs.
    let claims = |id: &str| {
        format!(
            "<{id}> <{CRED}credentialSubject> _:g0 .\n_:g0 <http://ex/knows> _:g1 .\n\
             _:g1 <http://ex/degree> \"PhD\" .\n"
        )
    };
    let credentials = || {
        vec![
            merkle_sign(&document("urn:vc:a", UNIVERSITY, &claims("urn:vc:a")), 1),
            merkle_sign(&document("urn:vc:b", UNIVERSITY, &claims("urn:vc:b")), 1),
        ]
    };
    let ask = |query: &str| {
        let policy = Policy::new(table()).with_cryptosuite(Cryptosuite::EddsaSha256Merkle2026);
        run_with(query, credentials(), policy).unwrap().result
    };
    let yes = v3::CanonicalResult::Ask(true);
    let no = v3::CanonicalResult::Ask(false);
    // Control: the credential nodes exist and are linked inside each graph.
    assert_eq!(
        ask("ASK { GRAPH ?g { ?a ex:knows ?b . ?b ex:degree ?d } }"),
        yes
    );
    for position in ["?g ?p ?o", "?s ?p ?g"] {
        assert_eq!(
            ask(&format!(
                "ASK {{ GRAPH ?g {{ ?vc a cred:VerifiableCredential }} {{ {position} }} }}"
            )),
            no
        );
    }
    assert_eq!(
        ask("ASK { ?s ex:knows ?x . GRAPH vcq:verifiedIssuers { ?x ?p ?i } }"),
        no
    );
    // The two credentials use equal labels and share no node.
    let rows = |query: &str| match ask(query) {
        v3::CanonicalResult::Select { rows, .. } => rows,
        other => panic!("expected a SELECT result, got {other:?}"),
    };
    assert_eq!(rows("SELECT DISTINCT ?s WHERE { ?s ex:knows ?o }").len(), 2);
    // One graph name keeps one label across the rows of a result.
    let mut names = rows("SELECT ?g WHERE { GRAPH ?g { ?s ex:knows|ex:degree ?o } }");
    assert_eq!(names.len(), 4);
    names.dedup();
    assert_eq!(names.len(), 2);
}

#[test]
fn issuer_graph_does_not_use_the_credential_capacity() {
    // Two credentials that fill the source capacity exactly.
    let full = |id: &str, n: usize| {
        let mut claims = subject(id, "did:example:holder");
        for i in 0..n - 3 {
            claims.push_str(&format!(
                "<did:example:holder> <http://ex/p> \"{id}{i}\" .\n"
            ));
        }
        claims
    };
    let capacity = auth::MAX_DOCUMENT_QUADS;
    assert_eq!(2 * capacity, auth::MAX_TOTAL_QUADS);
    let credentials = || {
        vec![
            university(&full("urn:vc:university", capacity)),
            self_service("urn:vc:self", &full("urn:vc:self", capacity)),
        ]
    };
    assert!(ask(
        "ASK { GRAPH vcq:verifiedIssuers { ?a ?p ?i } }",
        credentials()
    ));
    let mut policy = Policy::new(table());
    policy.evaluation.dataset.max_triples = auth::MAX_TOTAL_QUADS as u32 - 1;
    assert_eq!(
        run_with("ASK {}", credentials(), policy).unwrap_err(),
        Rejected("V5 source quad capacity")
    );
    let mut policy = Policy::new(table());
    policy.evaluation.dataset.max_named_graphs = 2;
    assert_eq!(
        run_with("ASK {}", credentials(), policy).unwrap_err(),
        Rejected("V5 named graph capacity")
    );
}

const ILL_TYPED: &str = "<urn:a> <http://ex/flag> \"abc\"^^<http://www.w3.org/2001/XMLSchema#boolean> .\n\
     <urn:b> <http://ex/flag> \"x\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n";

#[test]
fn an_ill_typed_literal_has_no_effective_boolean_value() {
    let term = |iri: &str| Some(format!("<{iri}>"));
    let claims = || vec![university(ILL_TYPED)];
    for filter in ["!?x", "?x", "?x && true", "!(?x && true)", "?x || false"] {
        let query = format!("SELECT ?s {{ ?s ex:flag ?x FILTER({filter}) }}");
        assert!(rows(&query, claims()).is_empty(), "{filter}");
    }
    // The other operand decides these despite the error.
    for filter in ["?x || true", "!(?x && false)"] {
        let query = format!("SELECT ?s {{ ?s ex:flag ?x FILTER({filter}) }}");
        assert_eq!(
            rows(&query, claims()),
            [[term("urn:a")], [term("urn:b")]],
            "{filter}"
        );
    }
    assert_eq!(
        rows("SELECT ?s ?b { ?s ex:flag ?x BIND(!?x AS ?b) }", claims()),
        [[term("urn:a"), None], [term("urn:b"), None]]
    );
    // Well-typed values keep theirs.
    assert_eq!(
        rows(
            "SELECT ?s { ?s ex:flag ?x FILTER(!?x) }",
            vec![university(
                "<urn:a> <http://ex/flag> \"0\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n\
                 <urn:b> <http://ex/flag> \"true\"^^<http://www.w3.org/2001/XMLSchema#boolean> .\n"
            )]
        ),
        [[term("urn:a")]]
    );
}

#[test]
fn a_version_announcement_must_name_sparql_1_2() {
    for (version, admitted) in [
        ("1.2", true),
        ("1.2-basic", false),
        ("1.1", false),
        ("2", false),
    ] {
        // run() prepends the prefixes; VERSION may follow them in a prologue.
        let query = format!("VERSION \"{version}\" ASK {{ ?s ex:flag ?x }}");
        assert_eq!(
            auth::check_query(&query.replace("ex:flag", "?p")).is_ok(),
            admitted,
            "{version}"
        );
        assert_eq!(
            run(&query, vec![university(ILL_TYPED)]).is_ok(),
            admitted,
            "{version}"
        );
    }
}

#[test]
fn minus_is_admitted_outside_exists_only() {
    let claims = "<urn:a> <http://ex/p> <urn:o> .\n<urn:b> <http://ex/p> <urn:o> .\n\
                  <urn:b> <http://ex/q> <urn:o> .\n";
    let prefix = "PREFIX ex: <http://ex/> ";
    let refused = Rejected("MINUS inside EXISTS is not admitted");
    for query in [
        "SELECT ?s { ?s ex:p ?o FILTER EXISTS { ?s ex:p ?m MINUS { ?s ex:q ?z } } }",
        "SELECT ?s { ?s ex:p ?o FILTER NOT EXISTS { ?s ex:p ?m MINUS { ?s ex:q ?z } } }",
        "ASK { ?s ex:p ?o FILTER(true && !EXISTS { { ?s ex:p ?m MINUS { ?s ex:q ?z } } UNION { ?s ex:q ?z } }) }",
        "ASK { ?s ex:p ?o FILTER EXISTS { { SELECT ?s { ?s ex:p ?m MINUS { ?s ex:q ?z } } } } }",
        "ASK { ?s ex:p ?o FILTER EXISTS { ?s ex:p ?m FILTER EXISTS { ?s ex:p ?n MINUS { ?s ex:q ?z } } } }",
        "SELECT (EXISTS { ?s ex:p ?m MINUS { ?s ex:q ?z } } AS ?e) { ?s ex:p ?o }",
        "SELECT ?s { ?s ex:p ?o } ORDER BY (EXISTS { ?s ex:p ?m MINUS { ?s ex:q ?z } })",
        "SELECT (COUNT(?o) AS ?n) { ?s ex:p ?o } HAVING (EXISTS { ?s ex:p ?m MINUS { ?s ex:q ?z } })",
        "ASK { ?s ex:p ?o OPTIONAL { ?s ex:q ?z FILTER EXISTS { ?s ex:p ?m MINUS { ?s ex:q ?o } } } }",
    ] {
        assert_eq!(
            run(query, vec![university(claims)]).unwrap_err(),
            refused,
            "{query}"
        );
        assert_eq!(
            auth::check_query(&format!("{prefix}{query}")).unwrap_err(),
            refused,
            "{query}"
        );
    }
    let a = [[Some("<urn:a>".to_owned())]];
    for query in [
        "SELECT ?s { ?s ex:p ?o MINUS { ?s ex:q ?z } }",
        "SELECT ?s { ?s ex:p ?o FILTER NOT EXISTS { ?s ex:q ?z } }",
        // EXISTS in the right operand of MINUS is not MINUS inside EXISTS.
        "SELECT ?s { ?s ex:p ?o MINUS { ?s ex:p ?m FILTER EXISTS { ?s ex:q ?z } } }",
    ] {
        assert_eq!(rows(query, vec![university(claims)]), a, "{query}");
        auth::check_query(&format!("{prefix}{query}")).unwrap();
    }
}

#[test]
fn exists_is_admitted_only_when_no_blank_node_can_reach_it() {
    let degree = || university("<did:example:holder> <http://ex/degree> \"PhD\" .\n");
    let refused = Rejected("V3 EXISTS blank-node correlation is not admitted");
    assert!(ask(
        "ASK { ?s ex:degree ?d FILTER NOT EXISTS { ?s ex:revoked ?r } }",
        vec![degree()]
    ));
    for query in [
        "ASK { GRAPH ?g { ?s ex:degree ?d } FILTER NOT EXISTS { ?g ex:revoked ?r } }",
        "ASK { { GRAPH vcq:verifiedIssuers { ?g ?p ?i } } FILTER EXISTS { ?g ?q ?r } }",
    ] {
        assert_eq!(run(query, vec![degree()]).unwrap_err(), refused, "{query}");
        // The refusal depends on the query alone, so admission makes it too.
        let query = format!("PREFIX vcq: <{VCQ}> PREFIX ex: <http://ex/> {query}");
        assert_eq!(
            auth::check_dataset_query(&query).unwrap_err(),
            Rejected("EXISTS with GRAPH is not admitted")
        );
        auth::check_query(&query).unwrap();
    }
    let blank = university(&format!(
        "<urn:vc:university> <{CRED}credentialSubject> _:s .\n_:s <http://ex/degree> \"PhD\" .\n"
    ));
    assert_eq!(
        run(
            "ASK { ?s ex:degree ?d FILTER NOT EXISTS { ?s ex:revoked ?r } }",
            vec![blank]
        )
        .unwrap_err(),
        refused
    );
    // MINUS joins on terms, so it states the same condition over graph names.
    assert!(ask(
        "ASK { GRAPH ?g { ?s ex:degree ?d } MINUS { GRAPH ?g { ?s ex:revoked ?r } } }",
        vec![degree()]
    ));
}

#[test]
fn concatenation_never_uses_a_dataset_label() {
    let refused = Rejected("GROUP_CONCAT over blank nodes is not admitted");
    let named = |id: &str, name: &str| {
        self_service(
            id,
            &format!(
                "{}<did:example:holder> <http://ex/name> \"{name}\" .\n\
                 <did:example:holder> <http://ex/address> _:a .\n",
                subject(id, "did:example:holder")
            ),
        )
    };
    let credentials = || vec![named("urn:vc:one", "a"), named("urn:vc:two", "b")];
    for query in [
        "SELECT (GROUP_CONCAT(?g) AS ?x) { GRAPH ?g { ?s ex:name ?n } }",
        "SELECT ?n (GROUP_CONCAT(DISTINCT ?g) AS ?x) { GRAPH ?g { ?s ex:name ?n } } GROUP BY ?n",
        "SELECT (GROUP_CONCAT(?g) AS ?x) { GRAPH vcq:verifiedIssuers { ?g vcq:verifiedIssuer ?i } }",
        "SELECT (GROUP_CONCAT(?a) AS ?x) { ?s ex:address ?a }",
        "SELECT (GROUP_CONCAT(?s) AS ?x) { ?s ex:name ?n }",
        "SELECT (GROUP_CONCAT(?o) AS ?x) { ?s ?p ?o }",
        "SELECT (GROUP_CONCAT(?a) AS ?x) { ?s ex:name/^ex:name/ex:address ?a }",
        "SELECT (GROUP_CONCAT(?b) AS ?x) { ?s ex:address ?a BIND(?a AS ?b) }",
        "SELECT ?n { ?s ex:name ?n } GROUP BY ?n HAVING (GROUP_CONCAT(?s) != \"\")",
    ] {
        assert_eq!(run(query, credentials()).unwrap_err(), refused, "{query}");
    }
    let literal = |text: &str| vec![vec![Some(format!("\"{text}\""))]];
    for (query, expected) in [
        (
            "SELECT (GROUP_CONCAT(DISTINCT ?n) AS ?x) { ?s ex:name ?n FILTER(?n = \"a\") }",
            "a",
        ),
        (
            "SELECT (GROUP_CONCAT(DISTINCT ?i) AS ?x) \
             { GRAPH vcq:verifiedIssuers { ?g vcq:verifiedIssuer ?i } }",
            SELF_SERVICE,
        ),
        (
            "SELECT (GROUP_CONCAT(DISTINCT ?p) AS ?x) { ?s ?p \"a\" }",
            "http://ex/name",
        ),
    ] {
        assert_eq!(rows(query, credentials()), literal(expected), "{query}");
    }
}

#[test]
fn merkle_credentials_meet_the_whole_credential_rules() {
    let policy = || Policy::new(table()).with_cryptosuite(Cryptosuite::EddsaSha256Merkle2026);
    let run = |document: &str| run_with("ASK {}", vec![merkle_sign(document, 1)], policy());
    let claim = |value: &str| {
        document(
            "urn:vc:a",
            UNIVERSITY,
            &format!("<did:example:holder> <http://ex/note> \"{value}\" .\n"),
        )
    };
    run(&claim("line\\nbreak\\r and \u{80}")).unwrap();
    for excluded in [
        "\\u0000", "\t", "\\u000B", "\\u000C", "\\u001F", "\u{7f}", "\u{fffe}", "\u{ffff}",
    ] {
        assert_eq!(
            run(&claim(excluded)).unwrap_err(),
            Rejected("Merkle literal contains an excluded code point"),
            "{excluded:?}"
        );
    }
    let no_subject = format!(
        "<urn:vc:a> <{RDF_TYPE}> <{CRED}VerifiableCredential> .\n<urn:vc:a> <{CRED}issuer> <{UNIVERSITY}> .\n"
    );
    assert_eq!(
        run(&no_subject).unwrap_err(),
        Rejected("credential must have a credentialSubject")
    );
}

#[test]
fn select_bag_orders_terms_before_assigning_result_labels() {
    let credential = university(
        "_:x <http://ex/p> \"A\"@EN .\n\
         _:y <http://ex/p> <urn:a> .\n\
         _:z <http://ex/p> _:x .\n",
    );
    let result = rows("SELECT ?v ?s { ?s ex:p ?v }", vec![credential]);
    let expected = [["_:b0", "_:b1"], ["<urn:a>", "_:b2"], ["\"A\"@en", "_:b0"]];
    assert_eq!(result, expected.map(|row| row.map(|v| Some(v.to_owned()))));
}

#[test]
fn outer_order_breaks_equal_keys_by_projection_before_slicing() {
    // The key is hidden. Re-sorting the sliced rows as a bag would put "a" first.
    let result = rows(
        r#"SELECT ?v { VALUES (?k ?v) { (1 "a") (2 "z") (2 "b") (3 "y") } }
           ORDER BY DESC(?k) LIMIT 2"#,
        vec![university("")],
    );
    assert_eq!(result, [[Some("\"y\"".into())], [Some("\"b\"".into())]]);
}

#[test]
fn implicit_timezone_is_utc_in_filters() {
    let query = r#"PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
        ASK { FILTER("2025-01-01T00:00:00"^^xsd:dateTime =
                     "2024-12-31T19:00:00-05:00"^^xsd:dateTime) }"#;
    assert!(ask(query, vec![university("")]));
}

#[test]
fn implicit_timezone_is_utc_in_order_by() {
    // The same instant with and without an offset ties, so ?v decides.
    let result = rows(
        r#"PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
           SELECT ?v { VALUES (?v ?when) {
               ("a" "2024-12-31T23:00:00-01:00"^^xsd:dateTime)
               ("b" "2025-01-01T00:00:00"^^xsd:dateTime)
           } } ORDER BY ?when ?v"#,
        vec![university("")],
    );
    assert_eq!(result, [[Some("\"a\"".into())], [Some("\"b\"".into())]]);
}

#[test]
fn tied_bag_rows_use_the_whole_table_but_not_the_credential_labels() {
    // Merkle signs the supplied labels. Both nodes have the same first
    // value, but only one appears again. Individual row labels cannot tell
    // them apart without looking at the third row.
    let credential = |left: &str, right: &str| {
        let claims = format!(
            "_:{left} <http://ex/p> \"a\" .\n\
             _:{right} <http://ex/p> \"a\" .\n\
             _:{left} <http://ex/p> \"z\" .\n"
        );
        merkle_sign(&document("urn:vc:m", UNIVERSITY, &claims), 1)
    };
    let first = credential("a", "b");
    let second = credential("b", "a");
    let policy = Policy::new(table()).with_cryptosuite(Cryptosuite::EddsaSha256Merkle2026);
    let bag = "SELECT ?v ?s { ?s ex:p ?v }";
    let select = |q, c, p| run_with(q, vec![c], p).map(|journal| journal.result);
    let a = select(bag, first.clone(), policy.clone()).unwrap();
    let b = select(bag, second.clone(), policy.clone()).unwrap();
    assert_eq!(a, b);
    let v3::CanonicalResult::Select { rows, .. } = a else {
        panic!("expected SELECT")
    };
    assert_eq!(rows[0], [Some("\"a\"".into()), Some("_:b0".into())]);
    assert_eq!(rows[1], [Some("\"a\"".into()), Some("_:b1".into())]);
    // The node that occurs only once has the lower place.
    assert_eq!(rows[2], [Some("\"z\"".into()), Some("_:b1".into())]);

    let mut limited = policy;
    limited.evaluation.canonicalization.max_quads = 1;
    for query in [bag, "SELECT ?s { ?s ex:p \"a\" }"] {
        for credential in [&first, &second] {
            select(query, credential.clone(), limited.clone()).unwrap();
        }
    }
    // Here each node occurs in both columns, so that only RDFC-1.0 separates
    // the rows.
    let pair = "SELECT ?s ?o { ?s ex:p \"z\" . ?o ex:p \"a\" }";
    select(pair, first.clone(), limited.clone()).unwrap();
    let mutual = "SELECT ?s ?o { ?s ex:p \"a\" . ?o ex:p \"a\" FILTER(!sameTerm(?s, ?o)) }";
    assert_eq!(
        select(mutual, first.clone(), limited.clone()),
        Err(Rejected("V3 encoded quad capacity"))
    );
    let ordered = "SELECT ?v ?s { ?s ex:p ?v } ORDER BY ?v";
    for (credential, repeated) in [(&first, "_:b0"), (&second, "_:b1")] {
        let result = select(ordered, credential.clone(), limited.clone()).unwrap();
        let mut short = limited.clone();
        short.evaluation.canonicalization.max_output_bytes =
            serde_json::to_vec(&result).unwrap().len() as u32 - 1;
        assert_eq!(
            select(ordered, credential.clone(), short),
            Err(Rejected("V3 serialized result byte capacity"))
        );
        let v3::CanonicalResult::Select { rows, .. } = result else {
            panic!("expected SELECT")
        };
        assert_eq!(rows[2][1].as_deref(), Some(repeated));
    }
    // Exact duplicates and rows distinguished by another cell need no RDFC.
    let no_tie = "SELECT ?s ?v { ?s ex:p \"z\" ; ex:p ?v . VALUES ?n { 1 2 } }";
    let result = select(no_tie, first.clone(), limited.clone()).unwrap();
    let bytes = serde_json::to_vec(&result).unwrap().len() as u32;
    limited.evaluation.canonicalization.max_output_bytes = bytes;
    assert_eq!(select(no_tie, first.clone(), limited.clone()), Ok(result));
    limited.evaluation.canonicalization.max_output_bytes -= 1;
    assert_eq!(
        select(no_tie, first, limited),
        Err(Rejected("V3 serialized result byte capacity"))
    );
}
