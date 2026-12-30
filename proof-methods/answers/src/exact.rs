//! Local comparison carrier. The separate draft carrier lives in sparq-zk-exact.
use super::*;
use sparq_merkle_suite::columns;
use sparq_zk_exact as g16;

pub(super) mod conditions {
    use super::*;

    pub(crate) fn serialize<S: serde::Serializer>(
        list: &[g16::Condition],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(list.iter().map(|c| c.as_str()))
    }

    pub(crate) fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<g16::Condition>, D::Error> {
        use serde::de::Error;
        let names = Vec::<String>::deserialize(deserializer)?;
        if !(1..=4).contains(&names.len()) || names.windows(2).any(|w| w[0] >= w[1]) {
            return Err(D::Error::custom("noncanonical dataConditions"));
        }
        names
            .iter()
            .map(|s| {
                g16::Condition::parse(s).ok_or_else(|| D::Error::custom("unknown data condition"))
            })
            .collect()
    }
}

pub(super) fn parameter(list: &[g16::Condition]) -> Option<String> {
    (!list.is_empty())
        .then(|| serde_json::json!(list.iter().map(|c| c.as_str()).collect::<Vec<_>>()).to_string())
}

type Selection = dyn Fn(&g16::Request) -> Option<usize> + Send + Sync;
type Consent = dyn Fn(&g16::Request, &g16::Evidence) -> bool + Send + Sync;

pub struct ExactG16 {
    origin: String,
    select: Box<Selection>,
    consent: Box<Consent>,
    owner: g16::VerifierKey,
    holder: g16::Approved,
}

impl ExactG16 {
    /// Accept only holder-validated artifacts, pinned in the stored declaration.
    /// Bind the authenticated origin independently of the request. Selection
    /// authorizes local work. Consent sees only complete self-verified evidence.
    pub fn new(
        owner: g16::VerifierKey,
        holder: g16::Approved,
        origin: impl Into<String>,
        select: impl Fn(&g16::Request) -> Option<usize> + Send + Sync + 'static,
        consent: impl Fn(&g16::Request, &g16::Evidence) -> bool + Send + Sync + 'static,
    ) -> Outcome<Self> {
        if owner.digest() != holder.digest() {
            return Err(Rejection::Pin);
        }
        Ok(Self {
            owner,
            holder,
            origin: origin.into(),
            select: Box::new(select),
            consent: Box::new(consent),
        })
    }
    pub fn verifier(&self) -> &g16::VerifierKey {
        &self.owner
    }
    pub fn approved(&self) -> &g16::Approved {
        &self.holder
    }
    fn request(&self, r: &Request, digest: Digest) -> Outcome<g16::Request> {
        if r.methods.as_slice() != [self.declaration()] {
            return Err(Rejection::Method);
        }
        if !r.required_checks.is_empty() {
            return Err(Rejection::UnsupportedChecks);
        }
        if r.commitment.is_some() {
            return Err(Rejection::Commitment);
        }
        let issuers = r
            .keys
            .iter()
            .map(|k| match k.key {
                Key::Columns(key) => Ok(g16::Issuer {
                    schema: columns::SCHEMA,
                    iri: k.issuer.clone(),
                    method: k.verification_method.clone(),
                    key: key.into(),
                }),
                _ => Err(Rejection::Issuer),
            })
            .collect::<Outcome<Vec<_>>>()?;
        Ok(g16::Request {
            digest,
            domain: r.audience.clone(),
            challenge: r.challenge,
            from: r.valid_from,
            until: r.valid_until,
            max_bytes: r.max_presentation_bytes,
            max_results: r.max_result_size,
            allowed_types: vec![columns::LICENCE.into()],
            min_credentials: 1,
            max_credentials: 1,
            verification_key: self.owner.digest(),
            issuers,
            checks: g16::Checks {
                conditions: self.owner.conditions().to_vec(),
                ..Default::default()
            },
            trust_list: None,
            input_commitment: None,
            query: r.query.clone(),
        })
    }
}

fn reject(e: g16::Error) -> Rejection {
    match e {
        g16::Error::UnsupportedQuery => Rejection::UnsupportedQuery,
        g16::Error::UnsupportedChecks => Rejection::UnsupportedChecks,
        g16::Error::NeededConditions(list) => Rejection::NeededConditions(list),
        g16::Error::Credential => Rejection::Credential,
        g16::Error::Issuer => Rejection::Issuer,
        g16::Error::InvalidRequest => Rejection::InvalidRequest,
        g16::Error::Capacity => Rejection::Capacity,
        _ => Rejection::InvalidProof,
    }
}

impl ProofMethod for ExactG16 {
    fn declaration(&self) -> Declaration {
        let mut declaration = Declaration {
            iri: g16::METHOD,
            verification_key: self.owner.digest().to_vec(),
            parameters: BTreeMap::from([
                ("profile", g16::PROFILE.into()),
                ("answerCodec", "rdfc-v2".into()),
                ("schema", columns::LICENCE.into()),
                (
                    "allowedTypes",
                    serde_json::json!([columns::LICENCE]).to_string(),
                ),
                ("minCredentials", "1".into()),
                ("maxCredentials", "1".into()),
            ]),
            profile: QueryProfile::CredentialGraphs,
            result_kind: ResultKind::Exact,
            suite: columns::SUITE,
            mode: Mode::Hidden,
            disclosure: Disclosure::OnlyResult,
        };
        if let Some(list) = parameter(self.owner.conditions()) {
            declaration.parameters.insert("dataConditions", list);
            declaration.disclosure = Disclosure::ResultAndConditions;
        }
        declaration
    }
    fn make_evidence(
        &self,
        r: &Request,
        digest: Digest,
        wallet: &Wallet,
        _salt: Digest,
        now: &dyn Fn() -> u64,
    ) -> Outcome<Evidence> {
        let refuse = Rejection::Refused;
        let req = self.request(r, digest).map_err(|_| refuse)?;
        if !r.modes.contains(&Mode::Hidden) || r.digest() != Ok(digest) {
            return Err(refuse);
        }
        r.check_time(now()).map_err(|_| refuse)?;
        // Reserve the false ASK envelope before selection. The common carrier
        // checks the final size including any SELECT cells.
        let bound = envelope(
            r,
            digest,
            &self.declaration(),
            Evidence {
                result: Answer::Ask(false),
                conditions: req.checks.conditions.clone(),
                commitment: [0; 32],
                proof: vec![0; 128],
            },
        );
        if bound.encode().len() > r.max_presentation_bytes as usize {
            return Err(refuse);
        }
        let e = self
            .holder
            .prove_many(
                &req,
                &self.origin,
                &wallet.columns,
                &g16::Inputs {
                    allow_conditions: wallet.allow_conditions,
                    ..Default::default()
                },
                |req| (self.select)(req).map(|i| vec![i]),
                &self.consent,
            )
            .map_err(|_| refuse)?;
        r.check_time(now()).map_err(|_| refuse)?;
        Ok(Evidence {
            conditions: e.conditions,
            result: if let Some(g) = e.graph {
                Answer::Construct {
                    nquads: g.nquads().into(),
                }
            } else {
                match e.select {
                    None => Answer::Ask(e.answer),
                    Some(s) => Answer::Select {
                        variables: s.variables,
                        rows: s
                            .rows
                            .into_iter()
                            .map(|row| row.into_iter().map(|v| v.map(|t| t.to_string())).collect())
                            .collect(),
                    },
                }
            },
            commitment: e.commitment,
            proof: e.proof,
        })
    }
    fn check_evidence(
        &self,
        r: &Request,
        p: &AnswerPresentation,
        proof: &[u8],
        _now: &dyn Fn() -> u64,
    ) -> Outcome<()> {
        let mut graph = None;
        let (answer, select) = match &p.result {
            Answer::Construct { nquads } => {
                graph =
                    Some(g16::Construct::from_nquads(nquads).map_err(|_| Rejection::ResultForm)?);
                (!nquads.is_empty(), None)
            }
            Answer::Ask(b) => (*b, None),
            Answer::Select { variables, rows } => {
                let rows = rows
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|cell| {
                                cell.as_ref()
                                    .map(|s| {
                                        let t = s
                                            .parse::<oxrdf::Term>()
                                            .map_err(|_| Rejection::ResultForm)?;
                                        if t.to_string() != *s {
                                            return Err(Rejection::ResultForm);
                                        }
                                        Ok(t)
                                    })
                                    .transpose()
                            })
                            .collect()
                    })
                    .collect::<Outcome<Vec<_>>>()?;
                (
                    !rows.is_empty(),
                    Some(g16::Select {
                        variables: variables.clone(),
                        rows,
                    }),
                )
            }
        };
        self.owner
            .verify(
                &self.request(r, p.request_digest)?,
                &g16::Evidence {
                    pseudonym: None,
                    conditions: p.conditions.clone(),
                    answer,
                    select,
                    graph,
                    commitment: p.commitment,
                    proof: proof.to_vec(),
                },
            )
            .map_err(reject)
    }
}

// Fixed-width multibase for randomized bytes. Preserve the legacy carrier
// byte for byte for all other methods.
pub(super) fn encode(p: &AnswerPresentation) -> Vec<u8> {
    let mut wire = serde_json::to_value(p).expect("presentation");
    wire["commitment"] = multibase(&p.commitment).into();
    wire["request_digest"] = multibase(&p.request_digest).into();
    wire["challenge"] = multibase(&p.challenge).into();
    // Parsing compares the entire encoding. Keep the default key order
    // even when another dependency enables serde_json/preserve_order.
    wire.sort_all_objects();
    serde_json::to_vec(&wire).expect("presentation")
}
pub(super) fn parse(bytes: &[u8]) -> Outcome<AnswerPresentation> {
    let mut wire: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| Rejection::Malformed)?;
    for k in ["commitment", "request_digest", "challenge"] {
        wire[k] = decode(wire[k].as_str().ok_or(Rejection::Malformed)?)?.into();
    }
    let p = serde_json::from_value(wire).map_err(|_| Rejection::Malformed)?;
    if encode(&p) != bytes {
        return Err(Rejection::Malformed);
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_carrier_matches_sorted_json_bytes() {
        // Preserve array order, duplicate solutions and unbound cells. Only
        // object keys are sorted, including the fields inside Select.
        let p = AnswerPresentation {
            conditions: Vec::new(),
            method: g16::METHOD.into(),
            suite: columns::SUITE.into(),
            request_digest: [1; 32],
            challenge: [2; 32],
            audience: "urn:audience".into(),
            mode: Mode::Hidden,
            commitment: [3; 32],
            result_kind: ResultKind::Exact,
            result: Answer::Select {
                variables: vec!["z".into(), "a".into()],
                rows: ["<urn:b>", "<urn:b>", "<urn:a>"]
                    .into_iter()
                    .map(|term| vec![Some(term.into()), None])
                    .collect(),
            },
            proof: "uBA".into(),
        };
        let expected = concat!(
            r#"{"audience":"urn:audience","challenge":"uAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI","#,
            r#""commitment":"uAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwM","#,
            r#""method":"urn:sparq:vcq:method:exact-g16:v2","mode":"hidden","proof":"uBA","#,
            r#""request_digest":"uAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE","#,
            r#""result":{"Select":{"rows":[["<urn:b>",null],["<urn:b>",null],["<urn:a>",null]],"#,
            r#""variables":["z","a"]}},"result_kind":"exact","suite":"schnorr-poseidon2-columns-v3"}"#,
        );
        assert_eq!(p.encode(), expected.as_bytes());
        assert_eq!(parse(expected.as_bytes()), Ok(p));
        let value: serde_json::Value = serde_json::from_str(expected).unwrap();
        for bad in [
            expected.replace(r#""mode":"hidden","#, r#""mode":"hidden","mode":"hidden","#),
            expected.replace(
                r#""mode":"hidden","proof":"uBA""#,
                r#""proof":"uBA","mode":"hidden""#,
            ),
            expected
                .replace(r#""rows":"#, r#""variables":["z","a"],"rows":"#)
                .replace(r#","variables":["z","a"]}"#, "}"),
        ] {
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&bad).unwrap(),
                value
            );
            assert_eq!(parse(bad.as_bytes()), Err(Rejection::Malformed));
        }
    }
}
