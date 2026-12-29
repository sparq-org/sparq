//! Bench data for the answer methods: the Q1–Q5 payment-history credentials
//! of `sparq-vcq-disclosed` (the data the disclosed, TEE and zkVM drivers
//! use), one issuer per credential, issued under each method's suite.
//! Public test data only; keys are generated per run.

use oxrdf::Triple;
use p256::elliptic_curve::Generate;
use sparq_vcq_disclosed::fixtures as paper;
use sparq_zk_answers::*;

pub const AUDIENCE: &str = "https://lender.example/";

const DECIMAL: &str = "<http://www.w3.org/2001/XMLSchema#decimal>";
const INTEGER: &str = "<http://www.w3.org/2001/XMLSchema#integer>";
const PREFIX: &str = "PREFIX bank: <https://bank.example/vocab#>\n";

/// The answer methods this driver measures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// `full-disclosure:v4` with `eddsa-rdfc-2022`.
    Full,
    /// `selective-disclosure:v1` with `ecdsa-sd-2023`.
    EcdsaSd,
    /// `selective-disclosure:v1` with `bbs-2023` (baseline).
    Bbs,
    /// `zkrdf:v1` with `zkrdf-bbs-sha256-v1`.
    ZkRdf,
}

impl Method {
    pub const ALL: [Method; 4] = [Method::Full, Method::EcdsaSd, Method::Bbs, Method::ZkRdf];

    /// Name accepted by the driver's method filter.
    pub fn name(self) -> &'static str {
        match self {
            Method::Full => "full",
            Method::EcdsaSd => "ecdsa-sd",
            Method::Bbs => "bbs",
            Method::ZkRdf => "zkrdf",
        }
    }

    pub fn proof_method(self) -> &'static dyn ProofMethod {
        match self {
            Method::Full => &FullDisclosure,
            Method::EcdsaSd => &SelectiveDisclosure,
            Method::Bbs => &SelectiveDisclosureBbs,
            Method::ZkRdf => &ZkRdf,
        }
    }
}

/// How amounts are typed in the credentials.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Amounts {
    /// As issued in the paper's credential: `xsd:decimal`.
    Decimal,
    /// The same values truncated to `xsd:integer`, which zkRDF range proofs admit.
    Integer,
}

/// One measured query. `equivalent_of` names the Q1–Q5 query that a
/// positive ASK form stands in for, for methods that refuse the original.
pub struct BenchQuery {
    pub id: &'static str,
    pub text: String,
    pub equivalent_of: Option<&'static str>,
    pub amounts: Amounts,
}

/// Q1–Q5 verbatim, then the nearest positive-ASK forms that open-world
/// methods admit.
pub fn queries() -> Vec<BenchQuery> {
    let mut out: Vec<_> = paper::QUERIES
        .iter()
        .map(|q| BenchQuery {
            id: q.id,
            text: q.text.to_owned(),
            equivalent_of: None,
            amounts: Amounts::Decimal,
        })
        .collect();
    let mut add = |id, body: &str, of, amounts| {
        out.push(BenchQuery {
            id,
            text: format!("{PREFIX}{body}\n"),
            equivalent_of: Some(of),
            amounts,
        })
    };
    // Q1 asks for absence, which no positive evidence shows. Same BGP shape
    // with the constant of a status that occurs.
    add(
        "Q1-pos",
        "ASK { ?p a bank:Payment ; bank:paymentStatus bank:Settled }",
        "Q1",
        Amounts::Decimal,
    );
    // The WHERE clause of Q2 (and of Q3) as an existence question.
    add(
        "Q2-ask",
        "ASK { ?p a bank:Payment ; bank:amount ?amount }",
        "Q2",
        Amounts::Decimal,
    );
    add(
        "Q4-ask",
        "ASK { ?p bank:amount ?amount FILTER(?amount > 1300.00) }",
        "Q4",
        Amounts::Decimal,
    );
    add(
        "Q4-ask-int",
        "ASK { ?p bank:amount ?amount FILTER(?amount > 1300) }",
        "Q4",
        Amounts::Integer,
    );
    // Q5's STRSTARTS prefix selects exactly this payment IRI.
    add(
        "Q5-ask",
        "ASK { <https://bank.example/payments/2026-07> a bank:Payment }",
        "Q5",
        Amounts::Decimal,
    );
    out
}

/// Issuer of credential `index`: the paper's issuer for index 0, then one
/// further issuer per credential (`bbs-2023` and zkRDF admit at most one
/// credential per issuer in a presentation).
pub fn issuer_iri(index: usize) -> String {
    if index == 0 {
        paper::ISSUER.to_owned()
    } else {
        format!("https://bank.example/issuers/{}", index + 1)
    }
}

/// N-Triples of credential `index`: [`paper::document`] with its issuer
/// replaced by [`issuer_iri`] and, for [`Amounts::Integer`], each amount
/// truncated to an `xsd:integer`.
pub fn document(index: usize, amounts: Amounts) -> String {
    let issuer = format!("<{}> .", paper::ISSUER);
    let mut text = paper::document(index);
    assert_eq!(text.matches(&issuer).count(), 1, "one issuer statement");
    text = text.replace(&issuer, &format!("<{}> .", issuer_iri(index)));
    if amounts == Amounts::Integer {
        for (from, to) in [("1250.00", "1250"), ("1310.50", "1310")] {
            text = text.replace(
                &format!("\"{from}\"^^{DECIMAL}"),
                &format!("\"{to}\"^^{INTEGER}"),
            );
        }
    }
    text
}

/// The input dataset of n credentials, as text and as parsed triples.
pub struct Dataset {
    pub texts: Vec<String>,
    pub triples: Vec<Vec<Triple>>,
}

impl Dataset {
    pub fn new(n: usize, amounts: Amounts) -> Self {
        Self::from_texts((0..n).map(|i| document(i, amounts)).collect())
    }

    /// A dataset of the given N-Triples documents, one credential each.
    pub fn from_texts(texts: Vec<String>) -> Self {
        let triples = texts
            .iter()
            .map(|text| {
                oxttl::NTriplesParser::new()
                    .for_slice(text.as_bytes())
                    .collect::<Result<Vec<_>, _>>()
                    .expect("fixture parses")
            })
            .collect();
        Self { texts, triples }
    }
}

/// One signing key per issuer and suite.
pub struct Issuers {
    iris: Vec<String>,
    ed25519: Vec<sparq_vc::SigningKey>,
    p256: Vec<p256::ecdsa::SigningKey>,
    bbs2023: Vec<sparq_zkrdf::bbs::SecretKey>,
    zkrdf: Vec<sparq_zkrdf::bbs::SecretKey>,
}

impl Issuers {
    pub fn generate(n: usize) -> Self {
        Self::for_iris((0..n).map(issuer_iri).collect())
    }

    /// One issuer per IRI; credential `i` is signed by the issuer `iris[i]`.
    pub fn for_iris(iris: Vec<String>) -> Self {
        let n = iris.len();
        Self {
            iris,
            ed25519: (0..n).map(|_| sparq_vc::SigningKey::generate()).collect(),
            p256: (0..n)
                .map(|_| p256::ecdsa::SigningKey::generate())
                .collect(),
            bbs2023: (0..n)
                .map(|_| sparq_zkrdf::bbs::SecretKey::generate())
                .collect(),
            zkrdf: (0..n)
                .map(|_| sparq_zkrdf::bbs::SecretKey::generate())
                .collect(),
        }
    }

    fn vm(&self, index: usize, suffix: &str) -> String {
        format!("{}#{suffix}", self.iris[index])
    }

    /// The verifier's key table for `method`: one entry per issuer.
    pub fn keys(&self, method: Method) -> Vec<IssuerKey> {
        self.keys_for(method, sparq_zkrdf::Profile::Ask)
    }

    pub fn keys_for(&self, method: Method, profile: sparq_zkrdf::Profile) -> Vec<IssuerKey> {
        let key = match profile {
            sparq_zkrdf::Profile::Ask => Key::Bbs,
            sparq_zkrdf::Profile::AskV3 => Key::BbsAskV3,
            sparq_zkrdf::Profile::Matches => Key::BbsMatches,
            sparq_zkrdf::Profile::TypedMatches => Key::BbsTypedMatches,
            sparq_zkrdf::Profile::CompactMatches => Key::BbsCompactMatches,
        };
        let entry = |i: usize, suffix: &str, key: Key| IssuerKey {
            issuer: self.iris[i].clone(),
            verification_method: self.vm(i, suffix),
            key,
        };
        match method {
            Method::Full => self
                .ed25519
                .iter()
                .enumerate()
                .map(|(i, k)| entry(i, "ed", Key::Ed25519(k.verifying_key().to_bytes())))
                .collect(),
            Method::EcdsaSd => self
                .p256
                .iter()
                .enumerate()
                .map(|(i, k)| {
                    let point = k.verifying_key().to_sec1_point(true);
                    let compressed = point.as_bytes().try_into().expect("33 bytes");
                    entry(i, "sd", Key::P256(compressed))
                })
                .collect(),
            Method::Bbs => self
                .bbs2023
                .iter()
                .enumerate()
                .map(|(i, k)| entry(i, "bbs-2023", Key::Bbs2023(k.public_key())))
                .collect(),
            Method::ZkRdf => self
                .zkrdf
                .iter()
                .enumerate()
                .map(|(i, k)| entry(i, "zkrdf", key(k.public_key())))
                .collect(),
        }
    }

    /// Issuer step: every issuer signs its one credential under `method`'s suite.
    pub fn issue(&self, method: Method, data: &Dataset) -> Wallet {
        self.issue_for(method, data, sparq_zkrdf::Profile::Ask)
    }

    pub fn issue_for(
        &self,
        method: Method,
        data: &Dataset,
        profile: sparq_zkrdf::Profile,
    ) -> Wallet {
        let mut wallet = Wallet::default();
        for i in 0..data.texts.len() {
            let doc = &data.triples[i];
            match method {
                Method::Full => wallet
                    .ed25519
                    .push(sign_ed25519(doc, &self.vm(i, "ed"), &self.ed25519[i]).expect("signs")),
                Method::EcdsaSd => wallet
                    .selective
                    .push(sd::issue(doc, &self.vm(i, "sd"), None, &self.p256[i]).expect("issues")),
                Method::Bbs => wallet.bbs.push(
                    sd::issue_bbs(doc, &self.vm(i, "bbs-2023"), None, &self.bbs2023[i])
                        .expect("issues"),
                ),
                Method::ZkRdf => wallet.zkrdf.push(
                    profile
                        .issue(&self.zkrdf[i], &data.texts[i])
                        .expect("issues"),
                ),
            }
        }
        wallet
    }
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock after 1970")
        .as_secs()
}

/// A request offering only `method`, valid for an hour, with result and
/// presentation limits that no fixture reaches.
pub fn request(query: &str, keys: &[IssuerKey], method: Method) -> Request {
    let mut challenge = [0; 32];
    rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut challenge);
    let start = now();
    let declaration = method.proof_method().declaration();
    Request {
        query: query.into(),
        keys: keys.to_vec(),
        modes: vec![declaration.mode],
        methods: vec![declaration],
        challenge,
        audience: AUDIENCE.into(),
        valid_from: start,
        valid_until: start + 3600,
        max_result_size: 1000,
        max_presentation_bytes: 1 << 24,
        commitment: None,
        required_checks: vec![],
    }
}

/// One in-memory challenge store per verification.
#[derive(Default)]
pub struct Store(std::sync::Mutex<std::collections::HashSet<Digest>>);

impl ChallengeStore for Store {
    fn consume(&self, c: &Challenge32) -> Result<ChallengeOutcome, ChallengeStoreError> {
        Ok(
            if self.0.lock().expect("unpoisoned").insert(*c.as_bytes()) {
                ChallengeOutcome::Fresh
            } else {
                ChallengeOutcome::AlreadyConsumed
            },
        )
    }
}

pub fn options() -> Options<'static> {
    Options {
        now: &now,
        salt: None,
    }
}

/// Number of credentials or views the presentation's proof carries.
pub fn credentials_in_proof(p: &AnswerPresentation) -> usize {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(p.proof.strip_prefix('u').expect("multibase"))
        .expect("base64url");
    let json: serde_json::Value = serde_json::from_slice(&bytes).expect("JSON proof");
    json.pointer("/dataset/credentials")
        .or_else(|| json.get("view"))
        .and_then(|v| v.as_array())
        .map_or(0, Vec::len)
}
