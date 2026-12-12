//! Scoped payment presentations shared with the pinned guest comparison.
use super::AnyResult;
use oxrdf::{Literal, NamedNode};
use serde_json::{json, Value};
use sparq_merkle_suite::{poseidon, Fr};
use sparq_zk::sig;
use sparq_zk_query::{
    capacity::Bounds,
    credential::Credential,
    envelope_policy::{PolicyInput, TrustMember},
};

const TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const CRED: &str = "https://www.w3.org/2018/credentials#";
const BANK: &str = "https://bank.example/vocab#";
const BANK_ISSUER: &str = "https://bank.example/issuers/1";
const BANK_METHOD: &str = "https://bank.example/issuers/1#key-1";
const BANK_CREATED: &str = "2026-09-01T00:00:00Z";

fn root_quads(vc: &str, issuer: &str) -> String {
    format!("<{vc}> <{TYPE}> <{CRED}VerifiableCredential> .\n<{vc}> <{CRED}issuer> <{issuer}> .\n")
}

fn typed(s: &str, p: &str, value: &str, datatype: &str) -> String {
    format!("<{s}> <{p}> \"{value}\"^^<{XSD}{datatype}> .\n")
}

fn trust(issuer: &str, method: &str, key: &sig::SecretKey) -> TrustMember {
    TrustMember {
        issuer: NamedNode::new_unchecked(issuer),
        verification_method: NamedNode::new_unchecked(method),
        key: key.public_key(),
    }
}

fn proof_config(method: &str) -> String {
    let mut config = format!(
        "<urn:proof> <https://w3id.org/security#cryptosuite> \"schnorr-poseidon2-merkle-2026\" .\n\
         <urn:proof> <https://w3id.org/security#verificationMethod> <{method}> .\n"
    );
    config += &typed(
        "urn:proof",
        "http://purl.org/dc/terms/created",
        BANK_CREATED,
        "dateTime",
    );
    config
}

fn issued(credential: poseidon::Credential, key: &sig::SecretKey) -> Credential {
    Credential {
        credential,
        issuer: key.public_key(),
        issuer_index: 0,
        issuer_siblings: vec![],
    }
}

const OTHER_ISSUER: &str = "https://otherbank.example/issuers/1";
const OTHER_METHOD: &str = "https://otherbank.example/issuers/1#key-1";
const HOLDER: &str = "did:example:abcdefgh";
const PERIOD_START: &str = "2026-06-01";
const PERIOD_END: &str = "2026-08-31";

/// All presentations for a query share these public bounds.
pub(super) const BOUNDS: Bounds = Bounds {
    credentials: 2,
    quads_per_credential: 32,
    rows_per_table: 8,
};

fn queries() -> [(&'static str, String); 2] {
    let p = format!(
        "PREFIX bank: <{BANK}>\nPREFIX vcq: <https://w3id.org/sparq/vcq#>\nPREFIX xsd: <{XSD}>\n"
    );
    let verified = format!("?g vcq:verifiedIssuer <{BANK_ISSUER}> .");
    let verified = format!("GRAPH <https://w3id.org/sparq/vcq#verifiedIssuers> {{ {verified} }}");
    let record = format!(
        "  {verified}\n  GRAPH ?g {{ ?s bank:account <{HOLDER}> ; bank:completeness bank:AllPayments ; bank:periodStart ?start ; bank:periodEnd ?end . }}\n  FILTER(?start <= \"{PERIOD_START}\"^^xsd:date && ?end >= \"{PERIOD_END}\"^^xsd:date)\n"
    );
    let returned = format!(
        "GRAPH ?g {{ ?s bank:payment ?q . ?q bank:paymentStatus bank:Returned ; bank:paymentDate ?d . }} FILTER(?d >= \"{PERIOD_START}\"^^xsd:date && ?d <= \"{PERIOD_END}\"^^xsd:date)"
    );
    [
        // ASK requires a complete bank record covering the request with
        // no returned payment in that period inside the same record.
        (
            "e2-q1",
            format!("{p}ASK {{\n{record}  FILTER NOT EXISTS {{ {returned} }}\n}}\n"),
        ),
        // One solution per qualifying record with whether it shows a return, so
        // "no qualifying record" (no rows) differs from "a returned payment".
        (
            "e2-q1-select",
            format!(
                "{p}SELECT ?start ?end ?returned WHERE {{\n{record}  BIND(EXISTS {{ {returned} }} AS ?returned)\n}}\n"
            ),
        ),
    ]
}

struct ScopedRecord {
    signer_is_bank: bool,
    claimed_issuer: &'static str,
    account: &'static str,
    complete: bool,
    start: &'static str,
    end: &'static str,
    /// The payment on the date in `returned` has status Returned.
    payments: Vec<String>,
    returned: Option<&'static str>,
}

#[derive(Clone, Copy)]
struct Rec {
    signer_is_bank: bool,
    claimed_issuer: &'static str,
    account: &'static str,
    complete: bool,
}

const BANK_REC: Rec = Rec {
    signer_is_bank: true,
    claimed_issuer: BANK_ISSUER,
    account: HOLDER,
    complete: true,
};

impl Rec {
    fn record(
        self,
        (start, end): (&'static str, &'static str),
        payments: &[&str],
        returned: Option<&'static str>,
    ) -> ScopedRecord {
        ScopedRecord {
            signer_is_bank: self.signer_is_bank,
            claimed_issuer: self.claimed_issuer,
            account: self.account,
            complete: self.complete,
            start,
            end,
            payments: payments.iter().map(|d| (*d).to_owned()).collect(),
            returned,
        }
    }
}

const SUMMER: (&str, &str) = (PERIOD_START, PERIOD_END);
const WIDE: (&str, &str) = ("2026-05-01", "2026-09-30");
const SUMMER_DATES: [&str; 3] = ["2026-06-15", "2026-07-15", "2026-08-14"];
const WIDE_DATES: [&str; 3] = ["2026-06-15", "2026-08-14", "2026-09-15"];

type Expected = (bool, Vec<(&'static str, &'static str, bool)>);

/// Each control pairs the input records with expected ASK and SELECT answers.
fn scoped_controls() -> Vec<(&'static str, Vec<ScopedRecord>, Expected)> {
    let other_bank = Rec {
        signer_is_bank: false,
        claimed_issuer: OTHER_ISSUER,
        ..BANK_REC
    };
    vec![
        (
            "covering-clean",
            vec![BANK_REC.record(SUMMER, &SUMMER_DATES, None)],
            (true, vec![(PERIOD_START, PERIOD_END, false)]),
        ),
        (
            "covering-returned",
            vec![BANK_REC.record(SUMMER, &SUMMER_DATES, Some("2026-08-14"))],
            (false, vec![(PERIOD_START, PERIOD_END, true)]),
        ),
        (
            "return-outside-period",
            vec![BANK_REC.record(
                WIDE,
                &["2026-05-15", "2026-07-15", "2026-08-14"],
                Some("2026-05-15"),
            )],
            (true, vec![("2026-05-01", "2026-09-30", false)]),
        ),
        // The only credential is another bank's record of another account.
        (
            "no-bank-record",
            vec![Rec {
                account: "did:example:customer1",
                ..other_bank
            }
            .record(SUMMER, &SUMMER_DATES, None)],
            (false, vec![]),
        ),
        // Only an earlier clean record is supplied.
        (
            "stale-record",
            vec![BANK_REC.record(
                ("2026-03-01", "2026-05-31"),
                &["2026-03-13", "2026-04-15", "2026-05-15"],
                None,
            )],
            (false, vec![]),
        ),
        (
            "wrong-period",
            vec![BANK_REC.record(
                ("2026-07-01", "2026-09-30"),
                &["2026-07-15", "2026-08-14", "2026-09-15"],
                None,
            )],
            (false, vec![]),
        ),
        (
            "wrong-account",
            vec![Rec {
                account: "did:example:customer1",
                ..BANK_REC
            }
            .record(SUMMER, &SUMMER_DATES, None)],
            (false, vec![]),
        ),
        (
            "no-completeness-statement",
            vec![Rec {
                complete: false,
                ..BANK_REC
            }
            .record(SUMMER, &SUMMER_DATES, None)],
            (false, vec![]),
        ),
        (
            "wrong-issuer",
            vec![other_bank.record(SUMMER, &SUMMER_DATES, None)],
            (false, vec![]),
        ),
        // Another trusted issuer signs a record that claims the bank as issuer.
        (
            "forged-issuer-claim",
            vec![Rec {
                claimed_issuer: BANK_ISSUER,
                ..other_bank
            }
            .record(SUMMER, &SUMMER_DATES, None)],
            (false, vec![]),
        ),
        (
            "overlap-both",
            vec![
                BANK_REC.record(SUMMER, &SUMMER_DATES, None),
                BANK_REC.record(WIDE, &WIDE_DATES, Some("2026-08-14")),
            ],
            (
                true,
                vec![
                    (PERIOD_START, PERIOD_END, false),
                    ("2026-05-01", "2026-09-30", true),
                ],
            ),
        ),
        (
            "overlap-returned-only",
            vec![BANK_REC.record(WIDE, &WIDE_DATES, Some("2026-08-14"))],
            (false, vec![("2026-05-01", "2026-09-30", true)]),
        ),
    ]
}

fn scoped_document(index: usize, rec: &ScopedRecord) -> String {
    let vc = format!("urn:uuid:5b0e6c1a-2f3d-4e8b-9c7a-{index:012}");
    let statement = format!("https://bank.example/records/{index}");
    let mut document = root_quads(&vc, rec.claimed_issuer);
    document += &format!(
        "<{vc}> <{TYPE}> <{BANK}PaymentRecordCredential> .\n<{vc}> <{CRED}credentialSubject> <{statement}> .\n"
    );
    document += &typed(&vc, &format!("{CRED}validFrom"), BANK_CREATED, "dateTime");
    document += &format!("<{statement}> <{BANK}account> <{}> .\n", rec.account);
    if rec.complete {
        document += &format!("<{statement}> <{BANK}completeness> <{BANK}AllPayments> .\n");
    }
    document += &typed(&statement, &format!("{BANK}periodStart"), rec.start, "date");
    document += &typed(&statement, &format!("{BANK}periodEnd"), rec.end, "date");
    for (n, date) in rec.payments.iter().enumerate() {
        let payment = format!("https://bank.example/payments/{index}/{n}");
        let status = if rec.returned == Some(date.as_str()) {
            "Returned"
        } else {
            "Settled"
        };
        document += &format!(
            "<{statement}> <{BANK}payment> <{payment}> .\n<{payment}> <{TYPE}> <{BANK}Payment> .\n<{payment}> <{BANK}paymentStatus> <{BANK}{status}> .\n"
        );
        document += &typed(&payment, &format!("{BANK}paymentDate"), date, "date");
    }
    document
}

pub(super) struct Fixture {
    pub query: String,
    pub credentials: Vec<Credential>,
    pub policy: PolicyInput,
    pub expected: Value,
}

pub(super) fn fixture(id: &str) -> AnyResult<Fixture> {
    let (kind, query) = queries()
        .into_iter()
        .rev()
        .find(|(prefix, _)| id.starts_with(prefix))
        .ok_or("unknown query")?;
    let (_, records, (ask, rows)) = scoped_controls()
        .into_iter()
        .find(|(name, _, _)| id == format!("{kind}-{name}-n2"))
        .ok_or("unknown payment control")?;
    let expected = if kind == "e2-q1" {
        json!(ask)
    } else {
        let date = |s: &str| {
            Literal::new_typed_literal(s, NamedNode::new_unchecked(format!("{XSD}date")))
                .to_string()
        };
        json!({"variables":["start","end","returned"],"rows":rows.into_iter().map(|(a,b,r)|[date(a),date(b),Literal::from(r).to_string()]).collect::<Vec<_>>()})
    };
    let mut fixture = Fixture {
        query,
        expected,
        credentials: vec![],
        policy: PolicyInput::default(),
    };
    let bank = sig::SecretKey::from_seed(19);
    let other = sig::SecretKey::from_seed(29);
    fixture
        .policy
        .trust_members
        .push(trust(BANK_ISSUER, BANK_METHOD, &bank));
    fixture
        .policy
        .trust_members
        .push(trust(OTHER_ISSUER, OTHER_METHOD, &other));
    for (index, rec) in records.iter().enumerate() {
        let (key, method) = if rec.signer_is_bank {
            (&bank, BANK_METHOD)
        } else {
            (&other, OTHER_METHOD)
        };
        let credential = poseidon::issue(
            &scoped_document(index, rec),
            &proof_config(method),
            key,
            Fr::from(301 + index as u64),
        )?;
        fixture.credentials.push(issued(credential, key));
    }
    Ok(fixture)
}
