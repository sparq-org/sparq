use sparq_zkrdf::{
    bbs::SecretKey, issue, prove, verify, Error, IssuerKey, Presentation, QueryRequest,
};

fn main() -> Result<(), Error> {
    let registry = SecretKey::generate();
    let employer = SecretKey::generate();
    let credentials = [
        issue(
            &registry,
            r#"<urn:record:age> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
            <urn:record:age> <https://www.w3.org/2018/credentials#issuer> <urn:registry> .
            <urn:person:alice> <urn:age> "29"^^<http://www.w3.org/2001/XMLSchema#integer> ."#,
        )?,
        issue(
            &employer,
            r#"<urn:record:job> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
            <urn:record:job> <https://www.w3.org/2018/credentials#issuer> <urn:employer> .
            <urn:person:alice> <urn:worksFor> <urn:company> ."#,
        )?,
    ];
    let request = QueryRequest {
        profile: sparq_zkrdf::Profile::Ask,
        query: "ASK WHERE {
            ?person <urn:worksFor> <urn:company> .
            ?person <urn:age> ?age .
            FILTER (?age >= 18 && ?age < 65)
        }"
        .into(),
        trusted_issuers: vec![
            IssuerKey {
                issuer: "urn:employer".into(),
                verification_method: "urn:employer#bbs".into(),
                key: employer.public_key(),
            },
            IssuerKey {
                issuer: "urn:registry".into(),
                verification_method: "urn:registry#bbs".into(),
                key: registry.public_key(),
            },
        ],
        domain: "https://verifier.example".into(),
        challenge: [42; 32], // Example only. Supply fresh randomness per request.
        max_result_size: 10,
        max_presentation_bytes: 1_000_000,
    };
    let bytes = prove(&request, &credentials)?.encode()?;
    let presentation = Presentation::decode(&request, &bytes)?;
    verify(&request, &presentation)?;
    for graph in presentation.view {
        println!("Issuer {}", graph.issuer);
        for [s, p, o] in graph.statements.into_iter().flatten() {
            println!("  {s} {p} {o} .");
        }
    }
    println!("Result {:?}", presentation.result);
    Ok(())
}
