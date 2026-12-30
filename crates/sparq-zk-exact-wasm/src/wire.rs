//! JSON forms of the inputs that have no carrier of their own: the verifier's
//! request template, resolved issuers, and the holder's wallet material.
//!
//! Binary values are multibase `u` (base64url without padding), field elements
//! are canonical big-endian, and a schema is its eight-character tag. Unknown
//! and duplicate members are refused. These are local files of one party. The
//! request and the presentation keep the carriers of `sparq-zk-exact`.
use crate::Result;
use ark_bn254::Fr;
use ark_ff::PrimeField;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use sparq_merkle_suite::{
    columns::{registry, ProofTimes},
    poseidon::field_bytes,
};
use sparq_zk_exact::{
    service::Acceptance, Checks, Condition, Digest, Error, Evidence, Issuer, IssuerKey, Pseudonym,
    Request, ResourceReport, SignedSnapshot, SignedStatus, StatusList, StatusPolicy, TrustList,
    WidthEncoding,
};

pub(crate) fn mb(bytes: &[u8]) -> String {
    format!("u{}", URL_SAFE_NO_PAD.encode(bytes))
}

fn raw(text: &str) -> Result<Vec<u8>> {
    // The decoder refuses padding and non-zero trailing bits.
    URL_SAFE_NO_PAD
        .decode(text.strip_prefix('u').ok_or(Error::Encoding)?)
        .map_err(|_| Error::Encoding)
}

pub(crate) fn digest(bytes: &[u8]) -> Result<Digest> {
    bytes.try_into().map_err(|_| Error::Encoding)
}

fn digest_text(text: &str) -> Result<Digest> {
    digest(&raw(text)?)
}

fn field(text: &str) -> Result<Fr> {
    let bytes = digest_text(text)?;
    let value = Fr::from_be_bytes_mod_order(&bytes);
    if field_bytes(value) != bytes {
        return Err(Error::Encoding);
    }
    Ok(value)
}

pub(crate) fn schema(tag: &str) -> Result<u64> {
    let bytes: [u8; 8] = tag.as_bytes().try_into().map_err(|_| Error::Encoding)?;
    Ok(u64::from_be_bytes(bytes))
}

fn schema_tag(schema: u64) -> String {
    String::from_utf8_lossy(&schema.to_be_bytes()).into_owned()
}

fn parse<T: DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_str(text).map_err(|_| Error::Encoding)
}

fn print(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("string-keyed JSON")
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RootWire {
    epoch: u64,
    size: u32,
    root: String,
    signature: String,
}

impl RootWire {
    fn new(root: &registry::Root) -> Self {
        Self {
            epoch: root.epoch,
            size: root.size,
            root: mb(&field_bytes(root.root)),
            signature: mb(&root.signature),
        }
    }
    fn decode(&self, schema: u64, method: &str) -> Result<registry::Root> {
        Ok(registry::Root {
            method: method.into(),
            schema,
            epoch: self.epoch,
            size: self.size,
            root: field(&self.root)?,
            signature: raw(&self.signature)?,
        })
    }
}

fn key(text: &str) -> Result<registry::Key> {
    Ok(registry::Key(
        raw(text)?.try_into().map_err(|_| Error::Encoding)?,
    ))
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct IssuerWire {
    schema: String,
    issuer: String,
    method: String,
    key: String,
    registry: RootWire,
}

fn issuer_list(rows: &[IssuerWire]) -> Result<Vec<Issuer>> {
    rows.iter()
        .map(|row| {
            let schema = schema(&row.schema)?;
            Ok(Issuer {
                schema,
                iri: row.issuer.clone(),
                method: row.method.clone(),
                key: IssuerKey::Registry {
                    key: key(&row.key)?,
                    root: row.registry.decode(schema, &row.method)?,
                },
            })
        })
        .collect()
}

/// Encode registry issuers with their current signed roots.
pub fn encode_issuers(issuers: &[Issuer]) -> Result<String> {
    let rows = issuers
        .iter()
        .map(|issuer| match &issuer.key {
            IssuerKey::Registry { key, root } => Ok(IssuerWire {
                schema: schema_tag(issuer.schema),
                issuer: issuer.iri.clone(),
                method: issuer.method.clone(),
                key: mb(key.bytes()),
                registry: RootWire::new(root),
            }),
            _ => Err(Error::Issuer),
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(print(&rows))
}

/// Decode what [`encode_issuers`] writes. Creating or reading a request
/// checks the root signatures.
pub fn decode_issuers(text: &str) -> Result<Vec<Issuer>> {
    issuer_list(&parse::<Vec<_>>(text)?)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CredentialWire {
    schema: String,
    document: String,
    method: String,
    key: String,
    salt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    created: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires: Option<i64>,
    signature: String,
}

/// Encode an issued credential for its holder. The text is private: it holds
/// the claims and the salt that hides them.
pub fn encode_credential(c: &registry::Credential) -> String {
    print(&CredentialWire {
        schema: schema_tag(c.schema),
        document: c.document.clone(),
        method: c.method.clone(),
        key: mb(c.key.bytes()),
        salt: mb(&c.salt),
        created: c.times.created,
        expires: c.times.expires,
        signature: mb(&c.signature),
    })
}

/// Decode what [`encode_credential`] writes, without authenticating it.
/// `Imported::import_registry` does that.
pub fn decode_credential(text: &str) -> Result<registry::Credential> {
    let c: CredentialWire = parse(text)?;
    Ok(registry::Credential {
        schema: schema(&c.schema)?,
        document: c.document,
        method: c.method,
        key: key(&c.key)?,
        salt: digest_text(&c.salt)?,
        times: ProofTimes {
            created: c.created,
            expires: c.expires,
        },
        signature: raw(&c.signature)?,
    })
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RegistrationWire {
    registry: RootWire,
    index: u32,
    siblings: Vec<[String; 3]>,
}

/// Encode one credential's place under one signed root. The issuer hands out
/// a new one for each epoch. It is private: it identifies the credential.
pub fn encode_registration(root: &registry::Root, m: &registry::Membership) -> String {
    print(&RegistrationWire {
        registry: RootWire::new(root),
        index: m.index,
        siblings: m
            .siblings
            .iter()
            .map(|level| level.map(|v| mb(&field_bytes(v))))
            .collect(),
    })
}

/// Decode what [`encode_registration`] writes, for the credential it belongs to.
pub fn decode_registration(
    text: &str,
    credential: &registry::Credential,
) -> Result<(registry::Root, registry::Membership)> {
    let wire: RegistrationWire = parse(text)?;
    let siblings = wire
        .siblings
        .iter()
        .map(|[a, b, c]| Ok([field(a)?, field(b)?, field(c)?]))
        .collect::<Result<Vec<_>>>()?;
    Ok((
        wire.registry
            .decode(credential.schema, &credential.method)?,
        registry::Membership {
            index: wire.index,
            siblings: siblings.try_into().map_err(|_| Error::Encoding)?,
        },
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TrustListWire {
    url: String,
    content: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StatusWire {
    accepted: Vec<String>,
    allow_missing: bool,
}

/// The exact text that the issuer signed, and the issuer's zero-based position.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SummaryWire {
    issuer: usize,
    summary: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SignedStatusWire {
    max_age_seconds: u32,
    lists: Vec<SummaryWire>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PseudonymWire {
    label: String,
    uses: u8,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChecksWire {
    validity_time: Option<i64>,
    earliest_created: Option<i64>,
    holder_binding: Option<Vec<String>>,
    status: Option<StatusWire>,
    signed_status: Option<SignedStatusWire>,
    pseudonym: Option<PseudonymWire>,
    conditions: Option<Vec<String>>,
}

fn signed_status(wire: &SignedStatusWire, issuers: &[Issuer]) -> Result<SignedStatus> {
    let read = |list: &SummaryWire| {
        let issuer = issuers.get(list.issuer).ok_or(Error::Issuer)?;
        Ok(StatusList {
            issuer: list.issuer,
            snapshot: SignedSnapshot::read(issuer, list.summary.as_bytes())?,
        })
    };
    Ok(SignedStatus {
        max_age_seconds: wire.max_age_seconds,
        lists: wire.lists.iter().map(read).collect::<Result<_>>()?,
    })
}

fn conditions(names: &[String]) -> Result<Vec<Condition>> {
    let read = |name: &String| Condition::parse(name).ok_or(Error::Encoding);
    names.iter().map(read).collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TemplateWire {
    query: String,
    domain: String,
    from: u64,
    until: u64,
    max_bytes: u32,
    max_results: u32,
    min_credentials: u8,
    max_credentials: u8,
    allowed_types: Vec<String>,
    issuers: Option<Vec<IssuerWire>>,
    trust_list: Option<TrustListWire>,
    checks: Option<ChecksWire>,
    input_commitment: Option<String>,
}

/// Decode a verifier's request template. Creating the request fills in the
/// challenge, the verification key and the digest.
pub fn decode_template(text: &str) -> Result<Request> {
    let t: TemplateWire = parse(text)?;
    let (issuers, trust_list) = match (&t.issuers, t.trust_list) {
        (Some(rows), None) => (issuer_list(rows)?, None),
        (None, Some(list)) => {
            let list = trust_list(list.url, raw(&list.content)?);
            (list.resolve()?, Some(list))
        }
        _ => return Err(Error::Issuer),
    };
    let checks = t.checks.unwrap_or_default();
    let signed_status = checks
        .signed_status
        .map(|s| signed_status(&s, &issuers))
        .transpose()?;
    Ok(Request {
        digest: [0; 32],
        domain: t.domain,
        challenge: [0; 32],
        from: t.from,
        until: t.until,
        max_bytes: t.max_bytes,
        max_results: t.max_results,
        min_credentials: t.min_credentials,
        max_credentials: t.max_credentials,
        verification_key: [0; 32],
        allowed_types: t.allowed_types,
        issuers,
        trust_list,
        checks: Checks {
            pseudonym: checks.pseudonym.map(|p| Pseudonym {
                label: p.label,
                uses: p.uses,
            }),
            signed_status,
            conditions: conditions(&checks.conditions.unwrap_or_default())?,
            validity_time: checks.validity_time,
            earliest_created: checks.earliest_created,
            holder_binding: checks.holder_binding,
            status: checks
                .status
                .map(|s| {
                    Ok::<_, Error>(StatusPolicy {
                        accepted: s
                            .accepted
                            .iter()
                            .map(|d| digest_text(d))
                            .collect::<Result<_>>()?,
                        allow_missing: s.allow_missing,
                    })
                })
                .transpose()?,
        },
        input_commitment: t.input_commitment.as_deref().map(digest_text).transpose()?,
        query: t.query,
    })
}

fn trust_list(url: String, content: Vec<u8>) -> TrustList {
    use sha2::{Digest as _, Sha256};
    TrustList {
        url,
        digest: Sha256::digest(&content).into(),
        content,
    }
}

fn names(conditions: &[Condition]) -> Value {
    conditions.iter().map(|c| c.as_str()).collect()
}

fn answer(
    answer: bool,
    select: &Option<sparq_zk_exact::Select>,
    graph: &Option<sparq_zk_exact::Construct>,
    conditions: &[Condition],
    pseudonym: &Option<Digest>,
) -> Value {
    let mut out = json!({ "answer": answer });
    if !conditions.is_empty() {
        out["conditions"] = names(conditions);
    }
    if let Some(value) = pseudonym {
        out["pseudonym"] = mb(value).into();
    }
    if let Some(select) = select {
        out["select"] = select.json();
    }
    if let Some(graph) = graph {
        out["graph"] = graph.json();
    }
    out
}

/// An accepted answer, with the conditions that it depends on.
pub fn acceptance(a: &Acceptance) -> String {
    let mut out = answer(a.answer, &a.select, &a.graph, &a.conditions, &a.pseudonym);
    out["session"] = mb(&a.session).into();
    out.to_string()
}

/// What the presentation would disclose, for the holder's decision.
pub fn evidence(e: &Evidence) -> String {
    answer(e.answer, &e.select, &e.graph, &e.conditions, &e.pseudonym).to_string()
}

pub(crate) fn report(r: &ResourceReport) -> String {
    json!({
        "firstFailure": r.first_failure,
        "conditions": names(&r.conditions),
        "ordinaryFailure": r.ordinary_failure,
        "encodedBytes": r.encoded_bytes,
        "resultRows": r.result_rows,
        "blankLabels": r.blank_labels,
        "schema": schema_tag(r.schema),
        "slots": r.slots,
        "triplesPerSlot": r.triples_per_slot,
        "lexicalBytes": r.lexical_bytes,
        "iriBytes": r.iri_bytes,
        "pathEdges": r.path_edges,
        "publicProjection": r.public_projection,
        "publicTail": r.public_tail,
        "work": r.work,
        "comparisonBits": r.comparison_bits,
        "steps": r.steps.iter().map(|s| json!({
            "operator": s.operator,
            "physicalRows": s.physical_rows,
            "liveRows": s.live_rows,
            "variables": s.variables,
        })).collect::<Vec<_>>(),
        "expressions": r.expressions.iter().map(|w| json!({
            "encoding": match w.encoding {
                WidthEncoding::Term => "term",
                WidthEncoding::SignedIdentity => "signedIdentity",
                WidthEncoding::Product => "product",
            },
            // Up to 128 bits, so it does not fit a JavaScript number.
            "magnitudeScaled": w.magnitude_scaled.to_string(),
            "fractionalDigits": w.fractional_digits,
            "lexicalBytes": w.lexical_bytes,
            "iriBytes": w.iri_bytes,
        })).collect::<Vec<_>>(),
    })
    .to_string()
}
