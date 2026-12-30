use crate::{hex, AnyResult};
use oxrdf::{GraphName, Literal, NamedNode, Term};
use serde_json::{json, Value};
use spargebra::{algebra::GraphPattern, Query, SparqlParser};
use sparq_core::Graph;
use sparq_engine::PreparedQuery;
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
use std::fmt::Write;
use std::{collections::HashMap, fs, path::Path};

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

#[derive(Clone)]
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

#[derive(Clone)]
enum Kind {
    Payment,
    N0(Vec<String>, u8),
    Solid(&'static str),
    Consumer(&'static str),
    Degree,
    Scaling { closed: bool },
    Scoped { control: usize },
}

#[derive(Clone)]
pub(super) struct Fixture {
    pub credentials: Vec<Credential>,
    pub policy: PolicyInput,
    pub expected: Option<Answer>,
    pub engine_answer: Option<Answer>,
    holder: Option<sig::SecretKey>,
    status: Vec<CredentialEvidence>,
    computed_terms: Vec<Term>,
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
            computed_terms: vec![],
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

    pub fn credential_details(&self, case: &Case, plan: Option<&Plan>) -> AnyResult<Vec<Value>> {
        let bounds = plan
            .map(Plan::credential_quad_bounds)
            .or_else(|| case.slots.clone());
        self.credentials.iter().enumerate().map(|(slot, credential)| {
            let member = credential.trust_member()?;
            let signer = self.policy.trust_members.iter().find(|trusted| {
                trusted.key == member.key && trusted.verification_method == member.verification_method
            });
            Ok(json!({
                "issuer": signer.map_or(member.issuer.as_str(), |trusted| trusted.issuer.as_str()),
                "claimed_issuer": member.issuer.as_str(),
                "quads_present": credential.credential.count,
                "quad_bound": if slot < case.bounds.credentials as usize {
                    bounds.as_ref().map_or(Some(case.bounds.quads_per_credential), |b| b.get(slot).copied())
                } else { None },
            }))
        }).collect()
    }

    fn evaluate(&self, plan: &Plan, record: &mut Value) -> Result<Answer, Error> {
        let dataset = credential::assemble_issuer_dataset(
            &self.credentials,
            &self.policy.trust_members,
            [7; 32],
        )?;
        let mut trace = interp::evaluate_dataset(plan, &dataset, &SuiteEncoder)?;
        let rows: Vec<_> = trace.tables.iter().map(|table| table.rows.len()).collect();
        record["peak_rows_per_table"] = json!(rows.iter().max());
        record["intermediate_rows"] = json!(rows);
        let vocabulary =
            sparq_zk_query::driver::release_vocabulary(&self.credentials, &self.computed_terms)?;
        trace.release(plan, &vocabulary, &SuiteEncoder)
    }

    pub fn computed_terms(&self) -> Vec<Term> {
        self.computed_terms.clone()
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
    pub fn scoped_probe_resource(&self) -> Option<&'static str> {
        if self.id.contains("-probe-records-") {
            Some("credentials")
        } else if self.id.contains("-probe-payments-") {
            Some("quads")
        } else if self.id.contains("-probe-rows-") {
            Some("rows")
        } else {
            None
        }
    }

    pub fn scoped_description(&self) -> AnyResult<&'static str> {
        let Kind::Scoped { control, .. } = self.kind else {
            return Err("expected an issuer-scoped case".into());
        };
        let (name, ..) = scoped_controls()
            .into_iter()
            .nth(control)
            .ok_or("unknown control")?;
        Ok(match name.as_str() {
            "covering-clean" => {
                "A covering bank record attests completeness and lists no returned payment."
            }
            "covering-returned" => {
                "A covering bank record lists a returned payment in the requested period."
            }
            "return-outside-period" => {
                "A covering bank record lists a return outside the requested period."
            }
            "no-bank-record" => "Only another bank's record of a different account is supplied.",
            "stale-record" => "An earlier clean record is supplied in place of a covering record.",
            "wrong-period" => "The bank record starts inside the requested period.",
            "wrong-account" => "A covering record is for a different account.",
            "no-completeness-statement" => "The bank record lacks the completeness statement.",
            "wrong-issuer" => "The covering record is issued by a different trusted bank.",
            "forged-issuer-claim" => {
                "A different trusted signer issues a credential claiming the bank as issuer."
            }
            "overlap-both" => "Two covering records overlap, and only one lists a return.",
            "overlap-returned-only" => {
                "Only the overlapping record that lists a return is supplied."
            }
            _ => match self.scoped_probe_resource() {
                Some("credentials") => "Supply one more credential than the request admits.",
                Some("quads") => {
                    "Increase payments in one credential to find the first quad-bound refusal."
                }
                Some("rows") => {
                    "Increase payments across two credentials to find the first table-row refusal."
                }
                _ => return Err(format!("missing description for {name}").into()),
            },
        })
    }

    pub fn issue(&self) -> AnyResult<Fixture> {
        match &self.kind {
            Kind::Payment => payment_fixture(self),
            Kind::N0(sources, index) => n0_fixture(&self.id, sources, *index),
            Kind::Solid(target) => solid_fixture(target, false),
            Kind::Consumer(target) => solid_fixture(target, true),
            Kind::Degree => degree_fixture(&self.id),
            Kind::Scaling { closed } => scaling_fixture(self, *closed),
            Kind::Scoped { control, .. } => scoped_fixture(self, *control),
        }
    }

    pub fn answer_check(&self, fixture: &Fixture) -> AnyResult<AnswerCheck> {
        let Query::Select {
            dataset,
            pattern,
            base_iri,
        } = SparqlParser::new().parse_query(&self.query)?
        else {
            return Ok(AnswerCheck::Exact);
        };

        // Inspect only the outer SELECT modifiers, leaving subqueries intact.
        let mut modifiers = &pattern;
        if let GraphPattern::Slice { inner, .. } = modifiers {
            modifiers = inner;
        }
        if let GraphPattern::Distinct { inner } | GraphPattern::Reduced { inner } = modifiers {
            modifiers = inner;
        }
        if let GraphPattern::Project { inner, .. } = modifiers {
            modifiers = inner;
        }
        if matches!(modifiers, GraphPattern::OrderBy { .. }) {
            return Ok(AnswerCheck::Exact);
        }

        let GraphPattern::Slice { inner, .. } = pattern else {
            return Ok(AnswerCheck::Unordered);
        };
        let unsliced = PreparedQuery::from(Query::Select {
            dataset,
            pattern: *inner,
            base_iri,
        });
        let result = sparq_engine::query_prepared(&fixture.engine_graph()?, &unsliced)?;
        Ok(AnswerCheck::UnorderedSliceSubset(result.rows))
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
        if matches!(self.kind, Kind::Scoped { .. }) {
            // Record why each smaller opening profile cannot carry these records.
            let mut refused = vec![];
            for smaller in [OpeningProfile::Solid, OpeningProfile::LongObjects] {
                if let Err(error) = fixture
                    .credentials
                    .iter()
                    .enumerate()
                    .try_for_each(|(i, c)| c.cells_with_profile(i as u32, smaller).map(|_| ()))
                {
                    refused
                        .push(json!({"opening_profile":smaller.name(),"reason":error.to_string()}));
                }
            }
            record["opening_profile_refusals"] = json!(refused);
        }
        if !matches!(self.kind, Kind::Payment) {
            let plan = self.plan(bounds, profile)?;
            fixture.check_bounds(&plan)?;
            let actual = fixture.evaluate(&plan, record)?;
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
                Ok((fixture.evaluate(&plan, record)?, plan))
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
        } else if entry["wasmProving"] == true
            && !["released-bindings", "bgp-poseidon2"].contains(&name)
        {
            // This suite covers the original N0 fixtures and the authenticated smoke case.
            if name == "authenticated-smoke" {
                Kind::N0(vec![root_quads("urn:vc", "urn:issuer", "urn:subject")], 0)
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
    let mut bounds = vec![];
    for &credentials in creds {
        for &quads_per_credential in quads {
            for &rows_per_table in rows {
                bounds.push((credentials, quads_per_credential, rows_per_table));
            }
        }
    }
    bounds.sort_unstable_by_key(|&(credentials, quads, rows)| {
        let product = u128::from(credentials) * u128::from(quads) * u128::from(rows);
        (product, credentials, quads, rows)
    });

    let templates = [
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
        (
            "sum",
            "SELECT (SUM(?v) AS ?total) WHERE { ?s <urn:ex:p> ?v }",
            false,
        ),
    ];
    let mut cases = vec![];
    for (credentials, quads_per_credential, rows_per_table) in bounds {
        for (id, query, closed) in templates {
            cases.push(Case {
                id: format!("{id}-c{credentials}-q{quads_per_credential}-r{rows_per_table}"),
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
    cases
}

pub(super) fn root_quads(vc: &str, issuer: &str, subject: &str) -> String {
    format!(
        "<{vc}> <{TYPE}> <{CRED}VerifiableCredential> .\n\
             <{vc}> <{CRED}issuer> <{issuer}> .\n\
             <{vc}> <{CRED}credentialSubject> <{subject}> .\n"
    )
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
        Answer::Construct { ntriples } => json!({"ntriples":ntriples}),
        Answer::Select { variables, rows } => json!({
            "variables":variables,
            "rows":rows.iter().map(|row| row.iter().map(|t| t.as_ref().map(ToString::to_string)).collect::<Vec<_>>()).collect::<Vec<_>>(),
        }),
    }
}

pub(super) enum AnswerCheck {
    Exact,
    Unordered,
    UnorderedSliceSubset(Vec<Vec<Option<Term>>>),
}

impl AnswerCheck {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Unordered => "unordered",
            Self::UnorderedSliceSubset(_) => "unordered-slice-subset",
        }
    }

    pub fn matches(&self, actual: &Answer, expected: &Answer) -> bool {
        match self {
            Self::Exact => actual == expected,
            Self::Unordered => same_unordered_answer(actual, expected),
            Self::UnorderedSliceSubset(unsliced) => slice_subset(actual, expected, unsliced),
        }
    }
}

fn same_unordered_answer(actual: &Answer, expected: &Answer) -> bool {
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
        let row_key = |row: &Vec<Option<Term>>| {
            row.iter()
                .map(|term| term.as_ref().map(ToString::to_string))
                .collect::<Vec<_>>()
        };
        a.sort_by_cached_key(row_key);
        b.sort_by_cached_key(row_key);
        left == right && a == b
    } else {
        actual == expected
    }
}

fn slice_subset(actual: &Answer, expected: &Answer, unsliced: &[Vec<Option<Term>>]) -> bool {
    let (
        Answer::Select { variables, rows },
        Answer::Select {
            variables: expected_variables,
            rows: expected_rows,
        },
    ) = (actual, expected)
    else {
        return false;
    };
    if variables != expected_variables || rows.len() != expected_rows.len() {
        return false;
    }

    let mut remaining = HashMap::new();
    for row in unsliced {
        *remaining.entry(row).or_insert(0) += 1;
    }
    rows.iter().all(|row| match remaining.get_mut(row) {
        Some(count) if *count > 0 => {
            *count -= 1;
            true
        }
        _ => false,
    })
}

/// Build the engine dataset from RDF independently of the plan interpreter.
/// The named graphs and the merge share the same per-credential blank-node scope.
pub(super) fn engine_graph<'a>(
    documents: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> AnyResult<Graph> {
    let mut dataset = String::new();
    for (slot, (document, issuer)) in documents.into_iter().enumerate() {
        let scoped = |term: Term| match term {
            Term::BlankNode(node) => Term::BlankNode(oxrdf::BlankNode::new_unchecked(format!(
                "c{slot}_{}",
                node.as_str()
            ))),
            other => other,
        };
        for quad in oxttl::NQuadsParser::new().for_slice(document.as_bytes()) {
            let quad = quad?;
            if !quad.graph_name.is_default_graph() {
                return Err("credential contains a named graph".into());
            }
            let (s, p, o) = (
                scoped(quad.subject.into()),
                quad.predicate,
                scoped(quad.object),
            );
            writeln!(dataset, "{s} {p} {o} .")?;
            writeln!(dataset, "{s} {p} {o} _:g{slot} .")?;
        }
        writeln!(
            dataset,
            "_:g{slot} <{}> {} <{}> .",
            credential::VERIFIED_ISSUER,
            NamedNode::new(issuer)?,
            credential::VERIFIED_ISSUERS
        )?;
    }
    Ok(Graph::load_dataset(&dataset, "nquads")?)
}

pub(super) fn engine_answer(query: &str, graph: &Graph) -> AnyResult<Answer> {
    let prepared = PreparedQuery::parse(query)?;
    match prepared.query() {
        Query::Ask { .. } => Ok(Answer::Ask(sparq_engine::ask(graph, query)?)),
        Query::Construct { .. } => {
            let quads = sparq_engine::construct_prepared(graph, &prepared)?
                .into_iter()
                .map(|triple| triple.in_graph(GraphName::DefaultGraph))
                .collect::<Vec<_>>();
            let ntriples =
                sparq_canon::canonicalize_quads_appendix_a_with::<sha2::Sha256>(&quads, None)?;
            Ok(Answer::Construct { ntriples })
        }
        Query::Select { .. } => {
            let result = sparq_engine::query_prepared(graph, &prepared)?;
            Ok(Answer::Select {
                variables: result.vars.iter().map(|v| v.as_str().into()).collect(),
                rows: result.rows,
            })
        }
        Query::Describe { .. } => Err("no DESCRIBE fixture".into()),
    }
}

fn trust(issuer: &str, method: &str, key: &sig::SecretKey) -> TrustMember {
    TrustMember {
        issuer: NamedNode::new_unchecked(issuer),
        verification_method: NamedNode::new_unchecked(method),
        key: key.public_key(),
    }
}

pub(super) fn proof_config(method: &str, created: Option<&str>) -> String {
    sparq_merkle_suite::configuration(
        poseidon::SCHNORR_POSEIDON2_MERKLE_2026,
        &NamedNode::new_unchecked(method),
        created,
    )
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
        let mut document = root_quads(&vc, BANK_ISSUER, &subject);
        document += &format!("<{vc}> <{TYPE}> <{BANK}PaymentHistoryCredential> .\n");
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
        "q3" => {
            // All terms are ground. RDFC orders these triples by payment IRI.
            let mut triples = Vec::new();
            for i in 0..n {
                for (month, amount) in [("06", "1250.00"), ("07", "1250.00"), ("08", "1310.50")] {
                    triples.push(format!(
                        "<{}> <{BANK}amount> \"{amount}\"^^<{XSD}decimal> .\n",
                        payment_iri(i, month)
                    ));
                }
            }
            triples.sort();
            Some(Answer::Construct {
                ntriples: triples.concat(),
            })
        }
        "q5" => Some(select(&["p"], [vec![iri(&payment_iri(0, "07"))]])),
        "q4" => Some(select(
            &["p"],
            (0..n).map(|i| vec![iri(&payment_iri(i, "08"))]),
        )),
        _ => None,
    };
    Ok(fixture)
}

fn n0_fixture(name: &str, sources: &[String], index: u8) -> AnyResult<Fixture> {
    let mut fixture = Fixture::empty();
    let key = poseidon::keypair_from_seed(&[0; 32]);
    fixture
        .policy
        .trust_members
        .push(trust("urn:issuer", "urn:method", &key));
    let config = proof_config("urn:method", None);
    for (slot, source) in sources.iter().enumerate() {
        let seed = [index + u8::try_from(slot)? + 1; 32];
        fixture.credentials.push(issued(
            poseidon::issue_deterministic(source, &config, &key, &seed)?,
            &key,
        ));
    }
    let a = iri("urn:a");
    let b = iri("urn:b");
    let p = iri("urn:p");
    let predicates = || {
        [
            iri(TYPE),
            iri(&format!("{CRED}credentialSubject")),
            iri(&format!("{CRED}issuer")),
            p.clone(),
        ]
    };
    fixture.expected = Some(match name {
        "authenticated-smoke" | "ask-true" => Answer::Ask(true),
        "ask-false" => Answer::Ask(false),
        "bgp" => select(
            &["s", "x"],
            [
                vec![a, literal("1", "integer")],
                vec![b, literal("2", "integer")],
            ],
        ),
        "join-one-credential" | "join-two-credentials" => select(&["s"], [vec![a], vec![b]]),
        "integer-range" | "date-range" | "membership" | "slice" => select(&["s"], [vec![a]]),
        "values" => select(&["s"], [vec![a.clone()], vec![a], vec![b]]),
        "projection-bag" => select(&["p"], predicates().into_iter().chain([p]).map(|t| vec![t])),
        "distinct" => select(&["p"], predicates().map(|t| vec![t])),
        _ => return Err(format!("no N0 expectation for {name}").into()),
    });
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
    if quads_per_credential < 5 {
        return Err(Error::Capacity(
            "scaling needs room for the credential root and query facts".into(),
        )
        .into());
    }
    let mut remaining = rows_per_table;
    let mut matches = vec![];
    for slot in 0..credentials {
        let vc = format!("urn:vc:scale:{slot}");
        let mut document = root_quads(&vc, "urn:issuer", "urn:subject");
        let count = remaining.min((quads_per_credential - 3) / 2);
        remaining -= count;
        let mut used = 3;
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
    } else if case.query_id == "sum" {
        let total = literal(&(11 * matches.len()).to_string(), "integer");
        fixture.computed_terms.push(total.clone());
        select(&["total"], [vec![total]])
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
        let mut source = root_quads("urn:credential", issuer, "urn:subject") + &facts;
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
    let source = root_quads("urn:vc", issuer, "urn:subject")
        + &format!("<urn:subject> <urn:claim:degree.level> {value} .\n");
    let config = proof_config("urn:method", None);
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
        self.engine_answer = Some(engine_answer(&case.query, &self.engine_graph()?)?);
        Ok(())
    }

    fn engine_graph(&self) -> AnyResult<Graph> {
        let documents = self
            .credentials
            .iter()
            .map(|credential| -> AnyResult<_> {
                let method = credential.trust_member()?.verification_method;
                let signer = self
                    .policy
                    .trust_members
                    .iter()
                    .find(|member| {
                        member.key == credential.issuer && member.verification_method == method
                    })
                    .ok_or("fixture signer missing from the issuer policy")?;
                Ok((
                    credential.credential.document.as_str(),
                    signer.issuer.as_str(),
                ))
            })
            .collect::<AnyResult<Vec<_>>>()?;
        engine_graph(documents)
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

// Issuer-scoped running example Q1 and its control cases. A named bank issuer,
// one account and a fixed period. Each credential is one record whose subject
// node carries the account, the covered period, the bank's completeness
// statement and the record's payments.
const OTHER_ISSUER: &str = "https://otherbank.example/issuers/1";
const OTHER_METHOD: &str = "https://otherbank.example/issuers/1#key-1";
const HOLDER: &str = "did:example:abcdefgh";
const PERIOD_START: &str = "2026-06-01";
const PERIOD_END: &str = "2026-08-31";

/// Public bounds shared by every control, so all controls of one query use one key.
pub(super) const SCOPED_BOUNDS: Bounds = Bounds {
    credentials: 2,
    quads_per_credential: 32,
    rows_per_table: 8,
};

/// Read issuers only from the reserved graph generated by the relation.
fn scoped_queries() -> [(&'static str, String); 3] {
    let p = format!(
        "PREFIX bank: <{BANK}>\nPREFIX vcq: <https://w3id.org/sparq/vcq#>\nPREFIX xsd: <{XSD}>\n"
    );
    let verified = format!(
        "GRAPH <{}> {{ ?g vcq:verifiedIssuer <{BANK_ISSUER}> . }}",
        credential::VERIFIED_ISSUERS
    );
    let record = format!(
        "  {verified}\n  GRAPH ?g {{ ?s bank:account <{HOLDER}> ; bank:completeness bank:AllPayments ; bank:periodStart ?start ; bank:periodEnd ?end . }}\n  FILTER(?start <= \"{PERIOD_START}\"^^xsd:date && ?end >= \"{PERIOD_END}\"^^xsd:date)\n"
    );
    let returned = format!(
        "GRAPH ?g {{ ?s bank:payment ?q . ?q bank:paymentStatus bank:Returned ; bank:paymentDate ?d . }} FILTER(?d >= \"{PERIOD_START}\"^^xsd:date && ?d <= \"{PERIOD_END}\"^^xsd:date)"
    );
    [
        // The favourable answer is true: a record of the account from the bank,
        // complete for a period covering the request, with no returned payment
        // in the period inside that same record.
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
        (
            "e2-q1-universal",
            format!("{p}ASK {{\n  FILTER EXISTS {{\n{record}  }}\n  FILTER NOT EXISTS {{\n{record}    {returned}\n  }}\n}}\n"),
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
    /// Payment dates; the one equal to `returned` has status Returned.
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

/// Controls: name, records, expected (Q1 answer, SELECT rows). The expectations
/// are the SPARQL answers over the input dataset; the harness also checks them
/// against sparq-engine and records the observed answer.
fn scoped_controls() -> Vec<(String, Vec<ScopedRecord>, Expected)> {
    let other_bank = Rec {
        signer_is_bank: false,
        claimed_issuer: OTHER_ISSUER,
        ..BANK_REC
    };
    let mut controls = vec![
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
        // No record of the bank: the only credential is another bank's record of
        // another account.
        (
            "no-bank-record",
            vec![Rec {
                account: "did:example:customer1",
                ..other_bank
            }
            .record(SUMMER, &SUMMER_DATES, None)],
            (false, vec![]),
        ),
        // The covering record is withheld; an earlier clean record is supplied.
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
    .into_iter()
    .map(|(name, records, expected)| (name.to_owned(), records, expected))
    .collect::<Vec<_>>();
    // Capacity probes: the first refused input at the shared public bounds.
    controls.push((
        "probe-records-3".to_owned(),
        (0..3)
            .map(|_| BANK_REC.record(SUMMER, &SUMMER_DATES, None))
            .collect(),
        (true, vec![(PERIOD_START, PERIOD_END, false); 3]),
    ));
    let dates = |k: usize| -> Vec<String> {
        (0..k)
            .map(|i| format!("2026-{:02}-{:02}", 6 + i % 3, 1 + i))
            .collect()
    };
    // Two records of k payments each fill the payment-scan table: 2k rows.
    for k in [4, 5] {
        let dates = dates(k);
        let refs: Vec<&str> = dates.iter().map(String::as_str).collect();
        controls.push((
            format!("probe-rows-2x{k}"),
            vec![
                BANK_REC.record(SUMMER, &refs, None),
                BANK_REC.record(SUMMER, &refs, None),
            ],
            (true, vec![(PERIOD_START, PERIOD_END, false); 2]),
        ));
    }
    for k in 4..=7 {
        let dates = dates(k);
        let refs: Vec<&str> = dates.iter().map(String::as_str).collect();
        controls.push((
            format!("probe-payments-{k}"),
            vec![BANK_REC.record(SUMMER, &refs, None)],
            (true, vec![(PERIOD_START, PERIOD_END, false)]),
        ));
    }
    controls
}

pub(super) fn scoped(probes: bool) -> Vec<Case> {
    let [ask, select, _] = scoped_queries();
    scoped_cases([ask, select], probes)
}

pub(super) fn universal() -> Vec<Case> {
    let [_, _, query] = scoped_queries();
    let mut cases = scoped_cases([query], false);
    cases.retain(|case| case.id.starts_with("e2-q1-universal-overlap-"));
    cases
}

fn scoped_cases(
    queries: impl IntoIterator<Item = (&'static str, String)>,
    probes: bool,
) -> Vec<Case> {
    let names: Vec<String> = scoped_controls()
        .into_iter()
        .map(|(name, ..)| name)
        .collect();
    let mut cases = vec![];
    for (query_id, query) in queries {
        for (index, name) in names.iter().enumerate() {
            if name.starts_with("probe-") != probes {
                continue;
            }
            cases.push(Case {
                id: format!("{query_id}-{name}-n{}", SCOPED_BOUNDS.credentials),
                query_id: query_id.into(),
                query: query.clone(),
                variant: "issuer-scoped-reserved-graph",
                bounds: SCOPED_BOUNDS,
                slots: None,
                table_rows: None,
                profile: OpeningProfile::Extended,
                features: EnvelopeFeatures::default(),
                catalogue_hash: None,
                kind: Kind::Scoped { control: index },
            });
        }
    }
    cases
}

fn scoped_document(index: usize, rec: &ScopedRecord) -> String {
    let vc = format!("urn:uuid:5b0e6c1a-2f3d-4e8b-9c7a-{index:012}");
    let statement = format!("https://bank.example/records/{index}");
    let mut document = root_quads(&vc, rec.claimed_issuer, &statement);
    document += &format!("<{vc}> <{TYPE}> <{BANK}PaymentRecordCredential> .\n");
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

fn scoped_fixture(case: &Case, control: usize) -> AnyResult<Fixture> {
    let (_, records, (ask, rows)) = scoped_controls()
        .into_iter()
        .nth(control)
        .ok_or("unknown issuer-scoped control")?;
    let bank = sig::SecretKey::from_seed(19);
    let other = sig::SecretKey::from_seed(29);
    let mut fixture = Fixture::empty();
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
            &proof_config(method, Some(BANK_CREATED)),
            key,
            Fr::from(301 + index as u64),
        )?;
        fixture.credentials.push(issued(credential, key));
    }
    fixture.expected = Some(match case.query_id.as_str() {
        "e2-q1" => Answer::Ask(ask),
        "e2-q1-universal" => Answer::Ask(!rows.is_empty() && rows.iter().all(|row| !row.2)),
        _ => select(
            &["start", "end", "returned"],
            rows.into_iter().map(|(start, end, returned)| {
                vec![
                    literal(start, "date"),
                    literal(end, "date"),
                    Literal::from(returned).into(),
                ]
            }),
        ),
    });
    Ok(fixture)
}
