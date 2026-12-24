//! The routing set: a driving licence from a licensing authority and four
//! questions an online wine shop asks about its holder. Each question sits on
//! a different branch of the method-selection rule (an interval on a hidden
//! date, a ground ASK on an issuer-signed predicate claim, a whole-credential
//! export, and the value of one attribute), so that every proof method can be
//! compared on the case it is routed to. Public test data only.
//!
//! The licence has a fixed layout: every licence of this profile has the same
//! statements in the same canonical order, whatever the holder's values, so
//! statement counts and positions do not tell holders apart. The age-flag
//! variant adds one issuer-signed claim, `lic:ageOver18 true`.
//!
//! Signed with the RFC 8032 section 7.1 TEST 1 key, like the payment fixtures,
//! under the licensing authority's issuer IRI.

use sparq_proved_evaluator_model::DatasetAuthority;
use sparq_proved_evaluator_model::authenticated_rdf::{
    self as auth, AuthorizedKey, Policy, Request, SignedCredential,
};

use super::{Query, VERIFICATION_METHOD, sign};

/// Synthetic licensing authority.
pub const ISSUER: &str = "https://licensing.example/issuers/1";
/// The licence holder's subject identifier.
pub const SUBJECT: &str = "did:example:driver-7f3a2c";
/// The licence's credential identifier.
pub const CREDENTIAL: &str = "urn:uuid:3f0b8e2a-9c41-4d7e-b6a5-1c2d3e4f5a6b";
/// Name on the licence.
pub const NAME: &str = "Alex Example";
/// Birth date on the licence (`xsd:date`): on or before the cut-off, so the age
/// test is true.
pub const BIRTH_DATE: &str = "1990-04-12";

const NUMBER: &str = "EXAMP904120AB9";
const VALID_FROM: &str = "2026-01-01T00:00:00Z";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const CRED: &str = "https://www.w3.org/2018/credentials#";
const LIC: &str = "https://licensing.example/vocab#";
const SCHEMA: &str = "https://schema.org/";
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

/// Which issuance of the licence a query runs over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    /// Name, birth date, licence number and the credential envelope.
    Base,
    /// [`Variant::Base`] plus the issuer-signed claim `lic:ageOver18 true`.
    AgeFlag,
}

/// One routing-set query and the licence variant it is asked of.
#[derive(Clone, Copy, Debug)]
pub struct RoutingQuery {
    pub query: Query,
    /// The routing-set question this text belongs to (the two export forms
    /// share one).
    pub question: &'static str,
    pub variant: Variant,
}

/// The routing set. Ids: `age` is the paper's running example; `flag` is a
/// ground ASK of the issuer-signed claim; `flag-open` the same claim with the
/// subject as a variable (contrast: a variable reaches the shown statement);
/// `export-select` and `export-construct` ask for every statement of the
/// credential; `name` asks for one attribute value.
pub const QUERIES: [RoutingQuery; 6] = [
    RoutingQuery {
        query: Query {
            id: "age",
            text: "PREFIX schema: <https://schema.org/>\n\
                   PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>\n\
                   ASK { ?driver schema:birthDate ?dob . FILTER(?dob <= \"2009-05-23\"^^xsd:date) }\n",
        },
        question: "age",
        variant: Variant::Base,
    },
    RoutingQuery {
        query: Query {
            id: "flag",
            text: "PREFIX lic: <https://licensing.example/vocab#>\n\
                   ASK { <did:example:driver-7f3a2c> lic:ageOver18 true }\n",
        },
        question: "flag",
        variant: Variant::AgeFlag,
    },
    RoutingQuery {
        query: Query {
            id: "flag-open",
            text: "PREFIX lic: <https://licensing.example/vocab#>\n\
                   ASK { ?driver lic:ageOver18 true }\n",
        },
        question: "flag",
        variant: Variant::AgeFlag,
    },
    RoutingQuery {
        query: Query {
            id: "export-select",
            text: "SELECT * WHERE { ?s ?p ?o }\n",
        },
        question: "export",
        variant: Variant::Base,
    },
    RoutingQuery {
        query: Query {
            id: "export-construct",
            text: "CONSTRUCT WHERE { ?s ?p ?o }\n",
        },
        question: "export",
        variant: Variant::Base,
    },
    RoutingQuery {
        query: Query {
            id: "name",
            text: "PREFIX schema: <https://schema.org/>\n\
                   SELECT ?name WHERE { ?driver schema:name ?name }\n",
        },
        question: "name",
        variant: Variant::Base,
    },
];

fn iri(value: &str) -> String {
    format!("<{value}>")
}

fn line(subject: &str, predicate: &str, object: &str) -> String {
    format!("{} {} {object} .", iri(subject), iri(predicate))
}

fn typed(lexical: &str, datatype: &str) -> String {
    format!("\"{lexical}\"^^<{XSD}{datatype}>")
}

/// Canonical N-Quads of the licence: one statement per line, sorted, no blank
/// nodes, so it is its own RDFC-1.0 canonical form.
pub fn document(variant: Variant) -> String {
    let mut lines = vec![
        line(SUBJECT, &format!("{SCHEMA}name"), &format!("\"{NAME}\"")),
        line(
            SUBJECT,
            &format!("{SCHEMA}birthDate"),
            &typed(BIRTH_DATE, "date"),
        ),
        line(
            SUBJECT,
            &format!("{LIC}licenceNumber"),
            &format!("\"{NUMBER}\""),
        ),
        line(
            CREDENTIAL,
            RDF_TYPE,
            &iri(&format!("{CRED}VerifiableCredential")),
        ),
        line(CREDENTIAL, RDF_TYPE, &iri(&format!("{LIC}DrivingLicence"))),
        line(
            CREDENTIAL,
            &format!("{CRED}credentialSubject"),
            &iri(SUBJECT),
        ),
        line(CREDENTIAL, &format!("{CRED}issuer"), &iri(ISSUER)),
        line(
            CREDENTIAL,
            &format!("{CRED}validFrom"),
            &typed(VALID_FROM, "dateTime"),
        ),
    ];
    if variant == Variant::AgeFlag {
        lines.push(line(
            SUBJECT,
            &format!("{LIC}ageOver18"),
            &typed("true", "boolean"),
        ));
    }
    lines.sort_unstable();
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// The licence signed under `eddsa-rdfc-2022` with the TEST 1 key.
pub fn credential(variant: Variant) -> SignedCredential {
    sign(document(variant))
}

/// The verifier's one-entry key table: the licensing authority's key.
pub fn policy() -> Policy {
    Policy::new(vec![AuthorizedKey {
        issuer: ISSUER.to_owned(),
        verification_method: VERIFICATION_METHOD.to_owned(),
        public_key: super::signing_key().verifying_key().to_bytes().to_vec(),
    }])
}

/// A request for `query` over the licence, under `authority`.
pub fn request(query: &str, authority: DatasetAuthority, nonce: [u8; 32]) -> Request {
    Request {
        version: auth::VERSION,
        query: query.to_owned(),
        authority,
        policy: policy(),
        nonce,
    }
}

/// The base licence in VC v2 JSON-LD, with absolute IRIs for extension terms.
pub fn payload() -> String {
    serde_json::json!({
        "@context": ["https://www.w3.org/ns/credentials/v2"],
        "id": CREDENTIAL,
        "type": ["VerifiableCredential", format!("{LIC}DrivingLicence")],
        "validFrom": VALID_FROM,
        "issuer": ISSUER,
        "credentialSubject": {
            "id": SUBJECT,
            "name": NAME,
            (format!("{SCHEMA}birthDate")): {"@value": BIRTH_DATE, "@type": format!("{XSD}date")},
            (format!("{LIC}licenceNumber")): NUMBER,
        }
    })
    .to_string()
}
