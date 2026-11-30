use crate::{hex, AnyResult};
use oxrdf::{Literal, NamedNode, Term};
use serde_json::{json, Value};
use sparq_merkle_suite::{poseidon, Fr};
use sparq_zk::{field::field_to_be_bytes_32, sig};
use sparq_zk_query::{
    answer::Answer,
    capacity::{Bounds, OpeningProfile},
    credential::{self, Credential, SuiteEncoder},
    envelope_policy::{self, AcceptedSnapshots, HolderBinding, PolicyInput, TrustMember},
    interp, lower,
    plan::{EnvelopeFeatures, Plan},
    plan_closed,
    witness::{CredentialEvidence, EnvelopeWitness, HolderWitness, StatusWitness},
    Error,
};
use std::{fs, path::Path};

const TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const CRED: &str = "https://www.w3.org/2018/credentials#";
const STATUS: &str = "https://www.w3.org/ns/credentials/status#";
const BANK: &str = "https://bank.example/vocab#";
const BANK_ISSUER: &str = "https://bank.example/issuers/1";
const BANK_METHOD: &str = "https://bank.example/issuers/1#key-1";
const BANK_CREATED: &str = "2026-09-01T00:00:00Z";
const SOLID_INSTANT: &str = "2026-11-13T00:00:00Z";
const RECYCLED: [&str; 3] = [
    "urn:fictional:recycled-content:tier",
    "urn:fictional:recycled-content:tier-2",
    "urn:fictional:recycled-content:tier-3",
];

pub(super) struct Case {
    pub id: String,
    pub query_id: String,
    pub query: String,
    pub variant: &'static str,
    pub bounds: Bounds,
    pub slots: Option<Vec<u32>>,
    pub table_rows: Option<Vec<u32>>,
    pub profile: OpeningProfile,
    pub features: EnvelopeFeatures,
    pub catalogue_hash: Option<String>,
    kind: Kind,
}

enum Kind {
    Payment,
    N0(Vec<String>, u8),
    Solid(&'static str),
    Consumer(&'static str),
    Degree,
    Scaling { closed: bool },
}

pub(super) struct Fixture {
    pub credentials: Vec<Credential>,
    pub policy: PolicyInput,
    pub expected: Option<Answer>,
    pub engine_answer: Option<Answer>,
    holder: Option<sig::SecretKey>,
    status: Vec<CredentialEvidence>,
}

impl Fixture {
    fn empty() -> Self {
        Self {
            credentials: vec![],
            policy: PolicyInput::default(),
            expected: None,
            engine_answer: None,
            holder: None,
            status: vec![],
        }
    }

    pub fn evidence(&self, digest: &[u8; 32]) -> EnvelopeWitness {
        EnvelopeWitness {
            holders: self
                .holder
                .iter()
                .map(|key| HolderWitness {
                    key: key.public_key(),
                    signature: sig::sign_deterministic(
                        key,
                        &envelope_policy::holder_message(digest),
                    ),
                })
                .collect(),
            credentials: self.status.clone(),
        }
    }

    pub fn evaluate(&self, plan: &Plan) -> Result<Answer, Error> {
        let dataset = credential::assemble_issuer_dataset(
            &self.credentials,
            &self.policy.trust_members,
            [7; 32],
        )?;
        let trace = interp::evaluate_dataset(plan, &dataset, &SuiteEncoder)?;
        let mut vocabulary = vec![NamedNode::new_unchecked(credential::VERIFIED_ISSUER).into()];
        for credential in &self.credentials {
            for quad in
                oxttl::NQuadsParser::new().for_slice(credential.credential.document.as_bytes())
            {
                let q = quad.map_err(|error| Error::Invalid(error.to_string()))?;
                vocabulary.extend([q.subject.into(), q.predicate.into(), q.object]);
            }
        }
        Answer::release(&trace.result, plan, &vocabulary, &SuiteEncoder)
    }

    fn check_bounds(&self, plan: &Plan) -> Result<(), Error> {
        let counts: Vec<_> = self
            .credentials
            .iter()
            .map(|credential| credential.credential.count as usize)
            .collect();
        plan.bounds().check_credentials(&counts)?;
        if counts
            .iter()
            .zip(plan.credential_quad_bounds())
            .any(|(&count, slot)| count > slot as usize)
        {
            return Err(Error::Capacity("credential quad slot".into()));
        }
        for (index, credential) in self.credentials.iter().enumerate() {
            credential.cells_with_profile(index as u32, plan.opening_profile())?;
        }
        Ok(())
    }
}

impl Case {
    pub fn issue(&self) -> AnyResult<Fixture> {
        match &self.kind {
            Kind::Payment => payment_fixture(self),
            Kind::N0(sources, index) => n0_fixture(sources, *index),
            Kind::Solid(target) => solid_fixture(target, false),
            Kind::Consumer(target) => solid_fixture(target, true),
            Kind::Degree => degree_fixture(&self.id),
            Kind::Scaling { closed } => scaling_fixture(self, *closed),
        }
    }

    fn plan(&self, bounds: Bounds, profile: OpeningProfile) -> Result<Plan, Error> {
        let mut plan = lower::lower(&self.query, bounds)?
            .with_opening_profile(profile)
            .with_envelope_features(self.features);
        if let Some(rows) = &self.table_rows {
            if matches!(self.kind, Kind::Solid("1b" | "2"))
                && *rows != plan_closed::exists_row_bounds(&plan, 4, bounds.rows_per_table)
            {
                return Err(Error::Invalid(
                    "catalogue table bounds differ from closed-body bounds".into(),
                ));
            }
            plan = plan_closed::with_row_bounds(plan, bounds, rows)?;
        }
        if let Some(slots) = &self.slots {
            plan = plan.with_credential_quad_bounds(slots)?;
        }
        Ok(plan)
    }

    pub fn admit(&self, fixture: &Fixture, record: &mut Value) -> Result<(Plan, Answer), Error> {
        let (mut bounds, profile) = if matches!(self.kind, Kind::Payment) {
            let mut bounds = self.bounds;
            bounds.quads_per_credential = fixture
                .credentials
                .iter()
                .map(|credential| credential.credential.count)
                .max()
                .ok_or_else(|| Error::Invalid("payment credentials missing".into()))?;
            bounds.quads_per_credential = bounds.capacity()?.quads_per_credential;
            record["quads_per_credential"] = json!(bounds.quads_per_credential);
            record["credential_quad_bounds"] = json!(vec![
                bounds.quads_per_credential;
                bounds.credentials as usize
            ]);
            let mut selected = None;
            let mut refused = vec![];
            for profile in [
                OpeningProfile::Solid,
                OpeningProfile::LongObjects,
                OpeningProfile::Extended,
            ] {
                let result = fixture
                    .credentials
                    .iter()
                    .enumerate()
                    .try_for_each(|(i, c)| c.cells_with_profile(i as u32, profile).map(|_| ()));
                match result {
                    Ok(()) => {
                        selected = Some(profile);
                        break;
                    }
                    Err(error) => refused
                        .push(json!({"opening_profile":profile.name(),"reason":error.to_string()})),
                }
            }
            record["opening_profile_refusals"] = json!(refused);
            (
                bounds,
                selected.ok_or_else(|| {
                    Error::Capacity("no opening profile admits the payment fixture".into())
                })?,
            )
        } else {
            (self.bounds, self.profile)
        };
        record["opening_profile"] = json!(profile.name());
        if !matches!(self.kind, Kind::Payment) {
            let plan = self.plan(bounds, profile)?;
            fixture.check_bounds(&plan)?;
            let actual = fixture.evaluate(&plan)?;
            return Ok((plan, actual));
        }

        let mut refusals = vec![];
        let mut previous = 0;
        for rows in 1.. {
            bounds.rows_per_table = rows;
            let Ok(capacity) = bounds.capacity() else {
                break;
            };
            if capacity.rows_per_table == previous {
                continue;
            }
            previous = capacity.rows_per_table;
            let bucket = Bounds {
                rows_per_table: previous,
                ..bounds
            };
            record["rows_per_table"] = json!(previous);
            let result = self.plan(bucket, profile).and_then(|plan| {
                fixture.check_bounds(&plan)?;
                Ok((fixture.evaluate(&plan)?, plan))
            });
            match result {
                Ok((actual, plan)) => {
                    record["row_bucket_refusals"] = json!(refusals);
                    return Ok((plan, actual));
                }
                Err(error @ Error::Capacity(_)) => {
                    refusals.push(json!({"rows_per_table":previous,"reason":error.to_string()}));
                }
                Err(error) => return Err(error),
            }
        }
        record["row_bucket_refusals"] = json!(refusals);
        Err(Error::Capacity(
            "no row bucket admits the payment query".into(),
        ))
    }
}

pub(super) fn running(root: &Path) -> AnyResult<Vec<Case>> {
    let query_dir = root.join("zk/sparql-evaluator/fixtures/paper");
    let mut cases = Vec::new();
    for (id, query_id, file, variant) in [
        ("q1-false", "q1", "q1-ask-payment-returned", "settled"),
        ("q1-true", "q1", "q1-ask-payment-returned", "returned"),
        ("q2", "q2", "q2-select-bag-amounts", "settled"),
        ("q4", "q4", "q4-numeric-filter", "settled"),
        ("q3-refusal", "q3", "q3-construct-amounts", "settled"),
        ("q5-refusal", "q5", "q5-string-filter", "settled"),
        (
            "q1-false-envelope",
            "q1",
            "q1-ask-payment-returned",
            "settled",
        ),
    ] {
        let query = fs::read_to_string(query_dir.join(format!("{file}.rq")))?;
        let envelope = id.ends_with("-envelope");
        for credentials in if envelope { &[1][..] } else { &[1, 2, 4] } {
            cases.push(Case {
                id: format!("{id}-n{credentials}"),
                query_id: query_id.into(),
                query: query.clone(),
                variant,
                bounds: Bounds {
                    credentials: *credentials,
                    quads_per_credential: 1,
                    rows_per_table: 1,
                },
                slots: None,
                table_rows: None,
                profile: OpeningProfile::Solid,
                features: EnvelopeFeatures {
                    status: envelope,
                    validity: envelope,
                    freshness: envelope,
                    holder: false,
                },
                catalogue_hash: None,
                kind: Kind::Payment,
            });
        }
    }
    Ok(cases)
}

pub(super) fn catalogue(root: &Path, suite: &str) -> AnyResult<Vec<Case>> {
    let package = root.join("js/zk-query");
    let catalogue: Value =
        serde_json::from_slice(&fs::read(package.join("assets/catalogue.json"))?)?;
    let n0: Vec<Value> = serde_json::from_slice(&fs::read(package.join("test/fixtures/n0.json"))?)?;
    let targets = [
        ("target-insurance-1a", "1a"),
        ("target-insurance-1b", "1b"),
        ("target-trial", "2"),
        ("target-recycled-min", "3"),
        ("target-recycled-sum", "3-sum"),
        ("target-recycled-having", "3-having"),
    ];
    let mut cases = vec![];
    for entry in catalogue["entries"].as_array().ok_or("catalogue entries")? {
        let example = &entry["example"];
        let name = example["name"].as_str().ok_or("catalogue example name")?;
        let kind = if suite == "solid-targets" {
            let Some((_, target)) = targets.iter().find(|(label, _)| *label == name) else {
                continue;
            };
            Kind::Solid(target)
        } else if suite == "catalogue-consumer" {
            match name {
                "consumer-insurance-count" => Kind::Consumer("1a"),
                "consumer-insurance-absence" => Kind::Consumer("1b"),
                "consumer-trial" => Kind::Consumer("2"),
                "consumer-recycled-min" => Kind::Consumer("3"),
                name if name.starts_with("consumer-degree") => Kind::Degree,
                _ => continue,
            }
        } else if entry["wasmProving"] == true {
            if name == "authenticated-smoke" {
                Kind::N0(vec![root_quads("urn:vc", "urn:issuer")], 0)
            } else {
                let (index, sample) = n0
                    .iter()
                    .enumerate()
                    .find(|(_, sample)| sample["name"] == name)
                    .ok_or_else(|| format!("missing N0 fixture for {name}"))?;
                let sources: Vec<String> = serde_json::from_value(sample["sources"].clone())?;
                Kind::N0(sources, u8::try_from(index + 1)?)
            }
        } else {
            continue;
        };
        let bounds = &example["bounds"];
        let envelope = &example["envelope"];
        let read = |key: &str| -> AnyResult<u32> {
            Ok(u32::try_from(
                bounds[key]
                    .as_u64()
                    .ok_or_else(|| format!("missing {key}"))?,
            )?)
        };
        cases.push(Case {
            id: name.into(),
            query_id: name.into(),
            query: example["query"].as_str().ok_or("catalogue query")?.into(),
            variant: "honest",
            bounds: Bounds {
                credentials: read("credentials")?,
                quads_per_credential: read("quadsPerCredential")?,
                rows_per_table: read("rowsPerTable")?,
            },
            slots: serde_json::from_value(example["credentialQuadBounds"].clone())?,
            table_rows: serde_json::from_value(envelope["tableRowBounds"].clone())?,
            profile: match envelope["openingProfile"].as_str() {
                None | Some("solid") => OpeningProfile::Solid,
                Some("long-objects") => OpeningProfile::LongObjects,
                Some("extended") => OpeningProfile::Extended,
                Some(other) => return Err(format!("unexpected opening profile {other}").into()),
            },
            features: EnvelopeFeatures {
                holder: envelope["holder"] == true,
                status: envelope["status"] == true,
                validity: envelope["validity"] == true,
                freshness: envelope["freshness"] == true,
            },
            catalogue_hash: Some(
                entry["planHash"]
                    .as_str()
                    .ok_or("catalogue plan hash")?
                    .into(),
            ),
            kind,
        });
    }
    Ok(cases)
}

pub(super) fn scaling(creds: &[u32], quads: &[u32], rows: &[u32]) -> Vec<Case> {
    let mut cases = vec![];
    for (id, query, closed) in [
        (
            "join-filter",
            "SELECT ?s ?v WHERE { ?s <urn:ex:p> ?v . ?s <urn:ex:q> ?w FILTER(?v > 10) }",
            false,
        ),
        (
            "not-exists",
            "ASK { ?s a <urn:ex:Item> FILTER NOT EXISTS { ?s <urn:ex:flag> ?f } }",
            true,
        ),
    ] {
        for &credentials in creds {
            for &quads_per_credential in quads {
                for &rows_per_table in rows {
                    cases.push(Case {
                        id: format!(
                            "{id}-c{credentials}-q{quads_per_credential}-r{rows_per_table}"
                        ),
                        query_id: id.into(),
                        query: query.into(),
                        variant: "synthetic",
                        bounds: Bounds {
                            credentials,
                            quads_per_credential,
                            rows_per_table,
                        },
                        slots: None,
                        table_rows: None,
                        profile: OpeningProfile::Solid,
                        features: EnvelopeFeatures::default(),
                        catalogue_hash: None,
                        kind: Kind::Scaling { closed },
                    });
                }
            }
        }
    }
    cases
}

fn root_quads(vc: &str, issuer: &str) -> String {
    format!("<{vc}> <{TYPE}> <{CRED}VerifiableCredential> .\n<{vc}> <{CRED}issuer> <{issuer}> .\n")
}

fn typed(s: &str, p: &str, value: &str, datatype: &str) -> String {
    format!("<{s}> <{p}> \"{value}\"^^<{XSD}{datatype}> .\n")
}

fn iri(value: &str) -> Term {
    NamedNode::new_unchecked(value).into()
}

fn literal(value: &str, datatype: &str) -> Term {
    Literal::new_typed_literal(value, NamedNode::new_unchecked(format!("{XSD}{datatype}"))).into()
}

fn select(vars: &[&str], rows: impl IntoIterator<Item = Vec<Term>>) -> Answer {
    Answer::Select {
        variables: vars.iter().map(|s| (*s).into()).collect(),
        rows: rows
            .into_iter()
            .map(|r| r.into_iter().map(Some).collect())
            .collect(),
    }
}

pub(super) fn answer_json(answer: &Answer) -> Value {
    match answer {
        Answer::Ask(value) => json!({"boolean":value}),
        Answer::Select { variables, rows } => json!({
            "variables":variables,
            "rows":rows.iter().map(|row| row.iter().map(|t| t.as_ref().map(ToString::to_string)).collect::<Vec<_>>()).collect::<Vec<_>>(),
        }),
    }
}

pub(super) fn same_answer(actual: &Answer, expected: &Answer, ordered: bool) -> bool {
    if let (
        Answer::Select {
            variables: left,
            rows: a,
        },
        Answer::Select {
            variables: right,
            rows: b,
        },
    ) = (actual, expected)
    {
        let mut a = a.clone();
        let mut b = b.clone();
        if !ordered {
            a.sort_by_cached_key(|row| {
                row.iter()
                    .map(|term| term.as_ref().map(ToString::to_string))
                    .collect::<Vec<_>>()
            });
            b.sort_by_cached_key(|row| {
                row.iter()
                    .map(|term| term.as_ref().map(ToString::to_string))
                    .collect::<Vec<_>>()
            });
        }
        left == right && a == b
    } else {
        actual == expected
    }
}

fn engine_answer(query: &str, credentials: &[Credential]) -> AnyResult<Answer> {
    let mut document = String::new();
    for (slot, credential) in credentials.iter().enumerate() {
        document.push_str(&credential.credential.document);
        let issuer = credential.trust_member()?.issuer;
        document.push_str(&format!(
            "<urn:spq:oracle:credential:{slot}> <{}> {issuer} .\n",
            credential::VERIFIED_ISSUER
        ));
    }
    let graph = sparq_core::Graph::load_dataset(&document, "nquads")?;
    if query.trim_start().starts_with("ASK") || query.contains("\nASK") {
        return Ok(Answer::Ask(sparq_engine::ask(&graph, query)?));
    }
    let result = sparq_engine::query(&graph, query)?;
    Ok(Answer::Select {
        variables: result.vars.iter().map(|v| v.as_str().into()).collect(),
        rows: result.rows,
    })
}

fn trust(issuer: &str, method: &str, key: &sig::SecretKey) -> TrustMember {
    TrustMember {
        issuer: NamedNode::new_unchecked(issuer),
        verification_method: NamedNode::new_unchecked(method),
        key: key.public_key(),
    }
}

fn proof_config(method: &str, created: Option<&str>) -> String {
    let mut config = format!(
        "<urn:proof> <https://w3id.org/security#cryptosuite> \"schnorr-poseidon2-merkle-2026\" .\n\
         <urn:proof> <https://w3id.org/security#verificationMethod> <{method}> .\n"
    );
    if let Some(created) = created {
        config += &typed(
            "urn:proof",
            "http://purl.org/dc/terms/created",
            created,
            "dateTime",
        );
    }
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

fn payment_iri(index: u32, month: &str) -> String {
    let segment = if index == 0 {
        String::new()
    } else {
        format!("{index}/")
    };
    format!("https://bank.example/payments/{segment}2026-{month}")
}

fn payment_fixture(case: &Case) -> AnyResult<Fixture> {
    let mut fixture = Fixture::empty();
    let key = sig::SecretKey::from_seed(19);
    fixture
        .policy
        .trust_members
        .push(trust(BANK_ISSUER, BANK_METHOD, &key));
    let n = case.bounds.credentials;
    for i in 0..n {
        let (vc, subject) = if i == 0 {
            (
                "urn:uuid:7d1c2b4e-6f0a-4c39-9a51-2b8e3f4d5a60".to_owned(),
                "did:example:abcdefgh".to_owned(),
            )
        } else {
            (
                format!("urn:vc:payments{i}"),
                format!("did:example:customer{i}"),
            )
        };
        let mut document = root_quads(&vc, BANK_ISSUER);
        document += &format!("<{vc}> <{TYPE}> <{BANK}PaymentHistoryCredential> .\n<{vc}> <{CRED}credentialSubject> <{subject}> .\n");
        document += &typed(&vc, &format!("{CRED}validFrom"), BANK_CREATED, "dateTime");
        for (month, amount) in [("06", "1250.00"), ("07", "1250.00"), ("08", "1310.50")] {
            let payment = payment_iri(i, month);
            let status = if i == 0 && month == "08" && case.variant == "returned" {
                "Returned"
            } else {
                "Settled"
            };
            document += &format!("<{subject}> <{BANK}payment> <{payment}> .\n<{payment}> <{TYPE}> <{BANK}Payment> .\n<{payment}> <{BANK}paymentStatus> <{BANK}{status}> .\n");
            document += &typed(&payment, &format!("{BANK}amount"), amount, "decimal");
        }
        if case.features.status {
            document += &typed(
                &vc,
                &format!("{CRED}validUntil"),
                "2030-01-01T00:00:00Z",
                "dateTime",
            );
            document += &status_quads(&vc, "urn:list:bank");
        }
        fixture.credentials.push(issued(
            poseidon::issue(
                &document,
                &proof_config(BANK_METHOD, Some(BANK_CREATED)),
                &key,
                Fr::from(101 + u64::from(i)),
            )?,
            &key,
        ));
    }
    if case.features.status {
        fixture.add_status(&["urn:list:bank".into()], BANK_CREATED)?;
    }
    fixture.expected = match case.query_id.as_str() {
        "q1" => Some(Answer::Ask(case.variant == "returned")),
        "q2" => Some(select(
            &["amount"],
            (0..n).flat_map(|_| {
                ["1250.00", "1250.00", "1310.50"].map(|v| vec![literal(v, "decimal")])
            }),
        )),
        "q4" => Some(select(
            &["p"],
            (0..n).map(|i| vec![iri(&payment_iri(i, "08"))]),
        )),
        _ => None,
    };
    Ok(fixture)
}

fn n0_fixture(sources: &[String], index: u8) -> AnyResult<Fixture> {
    let mut fixture = Fixture::empty();
    let key = poseidon::keypair_from_seed(&[0; 32]);
    fixture
        .policy
        .trust_members
        .push(trust("urn:issuer", "urn:method", &key));
    let config = proof_config("urn:method", None).replace("<urn:proof>", "_:proof");
    for (slot, source) in sources.iter().enumerate() {
        let seed = [index + u8::try_from(slot)? + 1; 32];
        fixture.credentials.push(issued(
            poseidon::issue_deterministic(source, &config, &key, &seed)?,
            &key,
        ));
    }
    Ok(fixture)
}

fn scaling_fixture(case: &Case, closed: bool) -> AnyResult<Fixture> {
    let mut fixture = Fixture::empty();
    let key = sig::SecretKey::from_seed(19);
    fixture
        .policy
        .trust_members
        .push(trust("urn:issuer", "urn:method", &key));
    let Bounds {
        credentials,
        quads_per_credential,
        rows_per_table,
    } = case.bounds;
    case.bounds.capacity()?;
    if quads_per_credential < 4 {
        return Err("scaling needs room for the credential root and query facts".into());
    }
    let mut remaining = rows_per_table;
    let mut matches = vec![];
    for slot in 0..credentials {
        let vc = format!("urn:vc:scale:{slot}");
        let mut document = root_quads(&vc, "urn:issuer");
        let count = remaining.min((quads_per_credential - 2) / 2);
        remaining -= count;
        let mut used = 2;
        for i in 0..count {
            let s = format!("urn:ex:subject:{slot}:{i}");
            if closed {
                document += &format!("<{s}> <{TYPE}> <urn:ex:Item> .\n");
                used += 1;
                if slot != 0 || i != 0 {
                    document += &format!("<{s}> <urn:ex:flag> <urn:ex:set> .\n");
                    used += 1;
                }
            } else {
                document += &typed(&s, "urn:ex:p", "11", "integer");
                document += &format!("<{s}> <urn:ex:q> <urn:ex:w> .\n");
                used += 2;
                matches.push(vec![iri(&s), literal("11", "integer")]);
            }
        }
        for i in used..quads_per_credential {
            document += &format!("<{vc}> <urn:ex:padding> <urn:ex:pad:{i}> .\n");
        }
        let credential = poseidon::issue(
            &document,
            &proof_config("urn:method", None),
            &key,
            Fr::from(101 + u64::from(slot)),
        )?;
        if credential.count != quads_per_credential {
            return Err("scaling fixture does not fill its quad bound".into());
        }
        fixture.credentials.push(issued(credential, &key));
    }
    fixture.expected = Some(if closed {
        Answer::Ask(true)
    } else {
        select(&["s", "v"], matches)
    });
    Ok(fixture)
}

fn solid_facts(target: &str) -> Vec<(&'static str, String)> {
    let subject = "urn:subject";
    let integer = |p, v| typed(subject, p, v, "integer");
    let date = |p, v| typed(subject, p, v, "date");
    match target {
        "1a" | "1b" => vec![
            (
                "urn:fictional:insurance-quote:licensing",
                integer("urn:claim:licence.years", "5") + &integer("urn:claim:licence.points", "3"),
            ),
            (
                "urn:fictional:insurance-quote:claims-register",
                if target == "1a" {
                    integer("urn:claim:claims.five-year-count", "0")
                        + &typed(
                            subject,
                            "urn:claim:claims.five-year-complete",
                            "true",
                            "boolean",
                        )
                } else {
                    date("https://w3id.org/jeswr/awp#periodStart", "2021-11-13")
                        + &date("https://w3id.org/jeswr/awp#periodEnd", "2026-11-13")
                },
            ),
        ],
        "2" => {
            let mut facts = integer("urn:claim:trial.age", "18");
            facts += "<urn:subject> <urn:claim:trial.diagnosis> \"condition-a\" .\n";
            facts += &date("https://w3id.org/jeswr/awp#periodStart", "2026-11-01");
            facts += &date("https://w3id.org/jeswr/awp#periodEnd", "2026-11-13");
            for i in 0..32 {
                facts +=
                    &format!("<urn:subject> <urn:claim:trial.medications> \"allowed-{i}\" .\n");
            }
            vec![("urn:fictional:trial-eligibility:practice", facts)]
        }
        _ => {
            let (property, values) = if target == "3" {
                (
                    "urn:claim:material.recycled-fraction",
                    ["0.30", "0.40", "0.50"],
                )
            } else {
                (
                    "urn:claim:material.recycled-mass",
                    ["200.0", "180.0", "150.0"],
                )
            };
            RECYCLED
                .into_iter()
                .zip(values)
                .map(|(issuer, value)| {
                    (
                        issuer,
                        typed(
                            "urn:fictional:recycled-content:lot",
                            property,
                            value,
                            "decimal",
                        ),
                    )
                })
                .collect()
        }
    }
}

fn status_quads(vc: &str, list: &str) -> String {
    format!(
        "<{vc}> <{CRED}credentialStatus> <urn:entry> .\n\
         <urn:entry> <{TYPE}> <{STATUS}BitstringStatusListEntry> .\n\
         <urn:entry> <{STATUS}statusListCredential> <{list}> .\n\
         <urn:entry> <{STATUS}statusPurpose> \"revocation\" .\n\
         <urn:entry> <{STATUS}statusListIndex> \"0\" .\n"
    )
}

fn solid_fixture(target: &str, consumer: bool) -> AnyResult<Fixture> {
    let mut fixture = Fixture::empty();
    if !target.starts_with('3') {
        fixture.holder = Some(sig::SecretKey::from_seed(23));
        fixture.policy.holder_binding = Some(HolderBinding { issuers: None });
    }
    let mut lists = vec![];
    for (slot, (issuer, mut facts)) in solid_facts(target).into_iter().enumerate() {
        if consumer && target == "2" {
            facts = facts
                .lines()
                .filter(|line| !line.contains("<https://w3id.org/jeswr/awp#period"))
                .flat_map(|line| [line, "\n"])
                .collect();
            facts += &typed(
                "urn:subject",
                "urn:claim:trial.medication-complete",
                "true",
                "boolean",
            );
        }
        let key = sig::SecretKey::from_seed(19 + slot as u64);
        let method = format!("urn:method:{slot}");
        let list = format!("urn:list:{slot}");
        let mut source = root_quads("urn:credential", issuer) + &facts;
        source += &format!("<urn:credential> <{CRED}credentialSubject> <urn:subject> .\n");
        source += &typed(
            "urn:credential",
            &format!("{CRED}validFrom"),
            "2020-01-01T00:00:00Z",
            "dateTime",
        );
        source += &typed(
            "urn:credential",
            &format!("{CRED}validUntil"),
            "2030-01-01T00:00:00Z",
            "dateTime",
        );
        source += &status_quads("urn:credential", &list);
        if let Some(holder) = &fixture.holder {
            let multikey = sparq_merkle_suite::metadata::multikey(&holder.public_key())?;
            source += &format!(
                "<urn:subject> <{CRED}confidenceMethod> <urn:holder:key> .\n\
                 <urn:holder:key> <{TYPE}> <https://w3id.org/security#Multikey> .\n\
                 <urn:holder:key> <https://w3id.org/security#publicKeyMultibase> \"{multikey}\" .\n"
            );
        }
        let credential = poseidon::issue(
            &source,
            &proof_config(&method, Some(SOLID_INSTANT)),
            &key,
            Fr::from(101 + slot as u64),
        )?;
        fixture.credentials.push(issued(credential, &key));
        fixture
            .policy
            .trust_members
            .push(trust(issuer, &method, &key));
        lists.push(list);
    }
    fixture.add_status(&lists, SOLID_INSTANT)?;
    let (var, term) = if target == "3-having" {
        ("lot", iri("urn:fictional:recycled-content:lot"))
    } else {
        ("result", Literal::from(true).into())
    };
    fixture.expected = Some(select(&[var], [vec![term]]));
    Ok(fixture)
}

fn degree_fixture(name: &str) -> AnyResult<Fixture> {
    let mut fixture = Fixture::empty();
    let issuer = "urn:fictional:degree-recognition:university";
    let key = poseidon::keypair_from_seed(&[0x40; 32]);
    let value = if name.contains("-typed") {
        literal("2", "integer")
    } else {
        Literal::new_simple_literal("BSc").into()
    };
    let source = root_quads("urn:vc", issuer)
        + &format!("<urn:subject> <urn:claim:degree.level> {value} .\n");
    let config = proof_config("urn:method", None).replace("<urn:proof>", "_:proof");
    fixture.credentials.push(issued(
        poseidon::issue_deterministic(&source, &config, &key, &[0x60; 32])?,
        &key,
    ));
    fixture
        .policy
        .trust_members
        .push(trust(issuer, "urn:method", &key));
    fixture.expected = Some(if name.ends_with("-hidden") {
        select(&["subject"], [vec![iri("urn:subject")]])
    } else {
        select(&["value"], [vec![value]])
    });
    Ok(fixture)
}

impl Fixture {
    fn add_status(&mut self, lists: &[String], instant: &str) -> AnyResult<()> {
        const DEPTH: u32 = 32;
        let mut root = envelope_policy::status_leaf(false);
        let mut empty = Fr::from(0u64);
        let mut path = vec![];
        for _ in 0..DEPTH {
            path.push(field_to_be_bytes_32(&empty));
            root = sparq_zk::poseidon2::hash(&[root, empty]);
            empty = sparq_zk::poseidon2::hash(&[empty, empty]);
        }
        let root = field_to_be_bytes_32(&root);
        let purpose = poseidon::term_cell(&Literal::new_simple_literal("revocation").into(), 0)?;
        let digests = lists
            .iter()
            .map(|list| {
                let list = poseidon::term_cell(&iri(list), 0)?;
                Ok(envelope_policy::snapshot_digest(
                    field_to_be_bytes_32(&list.enc),
                    field_to_be_bytes_32(&purpose.enc),
                    1,
                    DEPTH,
                    root,
                )?)
            })
            .collect::<AnyResult<Vec<_>>>()?;
        for (credential, digest) in self.credentials.iter().zip(&digests) {
            let mut quad_index = None;
            for (index, quad) in oxttl::NQuadsParser::new()
                .for_slice(credential.credential.document.as_bytes())
                .enumerate()
            {
                if quad?.predicate.as_str() == format!("{CRED}credentialStatus") {
                    quad_index = Some(index);
                    break;
                }
            }
            let (_, accepted_index, accepted_siblings) =
                envelope_policy::canonical_set_membership(&digests, *digest)?;
            self.status.push(CredentialEvidence {
                holder_slot: 0,
                statuses: vec![StatusWitness {
                    quad_index: quad_index.ok_or("missing signed credential status")?,
                    bit_len: 1,
                    depth: DEPTH,
                    root,
                    accepted_index,
                    accepted_siblings,
                    bit: false,
                    path_index: 0,
                    path: path.clone(),
                }],
            });
        }
        self.policy.accepted_snapshots = Some(AcceptedSnapshots {
            digests,
            allow_missing: false,
        });
        let milliseconds = chrono::DateTime::parse_from_rfc3339(instant)?.timestamp_millis();
        self.policy.validity_time = Some(u64::try_from(milliseconds)?);
        self.policy.earliest_created = self.policy.validity_time;
        Ok(())
    }

    pub fn check_engine(&mut self, case: &Case) -> AnyResult<()> {
        match case.kind {
            Kind::N0(..) => self.expected = Some(engine_answer(&case.query, &self.credentials)?),
            Kind::Payment | Kind::Scaling { .. } if self.expected.is_some() => {
                self.engine_answer = Some(engine_answer(&case.query, &self.credentials)?);
            }
            _ => {}
        }
        Ok(())
    }
}

pub(super) fn check_catalogue(case: &Case, plan: &Plan) -> AnyResult<()> {
    if let Some(expected) = &case.catalogue_hash {
        if hex(&plan.hash()) != *expected {
            return Err(format!("prepared plan differs from catalogue pin {expected}").into());
        }
    }
    Ok(())
}
