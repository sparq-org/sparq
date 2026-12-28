//! Issuer-asserted complete date column, table and predicate pages.
//! The canonical graph is private. Always reconstruct all projections on import.
use crate::{comparison_key, key_class, Error, Fr};
use ark_ff::PrimeField;
use oxrdf::{Literal, NamedNode, Term};
use sha2::{Digest, Sha256};
use sparq_canon::{canonicalize_nquads_bounded, CanonicalizationLimits};
use sparq_zk::{poseidon2::hash, sig};

mod checks;
pub mod directory;
pub mod link;
pub mod reference;
pub mod registry;
pub mod table;
pub mod text;
pub use checks::{
    entries_digest, parse_multikey, time_code, url_id, Entry, ProofTimes, Purpose, MAX_ENTRIES,
    STATUS_DOMAIN,
};

pub const SUITE: &str = "schnorr-poseidon2-columns-v3";
/// Fixed schema for the complete licence projection, separate from the suite.
pub const SCHEMA: u64 = u64::from_be_bytes(*b"LICENCE3");
pub const LICENCE: &str = "https://licensing.example/vocab#DrivingLicence";
pub const DATE: &str = "https://schema.org/birthDate";
pub const CAPACITY: usize = 64;
/// Larger issuer-enforced profile, selected independently of the wallet.
pub const WIDE_SCHEMA: u64 = u64::from_be_bytes(*b"LICWIDE3");
/// Wide credentials with signed, aligned name reference components.
pub const REFERENCE_SCHEMA: u64 = u64::from_be_bytes(*b"IRIPATH2");
/// Wide credentials with complete, position-aligned UTF-8 and unary name columns.
pub const TEXT_SCHEMA: u64 = u64::from_be_bytes(*b"TEXTMAP1");
/// Wide credentials with two ground payment observations per indexed
/// account, amount, p and q predicate. Quantities have fixed-point
/// values and signed dictionary order keys.
pub const NUMERIC_SCHEMA: u64 = u64::from_be_bytes(*b"NUMERIC4");
/// Wide profile with bounded subject groups and residual predicate groups.
pub const INDEXED_SCHEMA: u64 = u64::from_be_bytes(*b"INDEXED3");
pub const WIDE_CAPACITY: usize = 256;
pub const WIDE_TEXT_BYTES: usize = 128;
pub const WIDE_IRI_BYTES: usize = 256;
pub const MESSAGE: u64 = u64::from_be_bytes(*b"EXACTMS5");
pub const COLUMN: u64 = u64::from_be_bytes(*b"EXACTBD1");
pub fn capacity(schema: u64) -> Option<usize> {
    match schema {
        SCHEMA => Some(CAPACITY),
        TEXT_SCHEMA if char::UNICODE_VERSION != text::UNICODE_VERSION => None,
        WIDE_SCHEMA | NUMERIC_SCHEMA | INDEXED_SCHEMA | TEXT_SCHEMA | REFERENCE_SCHEMA => {
            Some(WIDE_CAPACITY)
        }
        _ => None,
    }
}
const INVALID: Error = Error("outside column credential profile");
const LIMITS: CanonicalizationLimits = CanonicalizationLimits {
    max_quads: WIDE_CAPACITY,
    max_input_bytes: 524288,
    max_output_bytes: 524288,
    max_hndq_calls: 4000,
    max_permutation_steps: 20000,
};

/// Private holder material. The method, purpose and absent optional sections
/// have a single encoding under this suite.
#[derive(Clone)]
pub struct Credential {
    pub schema: u64,
    pub document: String,
    pub method: String,
    pub key: sig::PublicKey,
    pub salt: [u8; 32],
    pub times: ProofTimes,
    pub signature: sig::Signature,
}

/// Signed projection in canonical triple order. The header covers the suite,
/// assertion configuration, graph, dictionary, residual partition and root.
#[derive(Clone)]
pub struct Opening {
    pub table: table::Table,
    pub schema: u64,
    pub issuer: String,
    pub count: usize,
    pub header: [Fr; 2],
    pub graph_digest: [Fr; 2],
    /// validFrom, validUntil, proof created, proof expires.
    pub times: [Option<i64>; 4],
    pub holder: Option<sig::PublicKey>,
    pub entries: Vec<Entry>,
    pub dates: [u32; WIDE_CAPACITY],
    /// Unique date on the sole credential subject, zero if either is ambiguous or absent.
    pub subject_date: u32,
}

pub fn limbs(bytes: &[u8; 32]) -> [Fr; 2] {
    [
        Fr::from_be_bytes_mod_order(&bytes[..16]),
        Fr::from_be_bytes_mod_order(&bytes[16..]),
    ]
}

/// The signed header and the public statement use the same lossless digest.
pub fn schema_digest(credential_type: &str) -> [Fr; 2] {
    limbs(&type_hash(credential_type))
}

fn type_hash(credential_type: &str) -> [u8; 32] {
    let mut h = Sha256::new_with_prefix(b"EXACTTY1");
    h.update(SCHEMA.to_be_bytes());
    frame(&mut h, credential_type.as_bytes());
    h.finalize().into()
}

fn frame(h: &mut Sha256, bytes: &[u8]) {
    h.update((bytes.len() as u64).to_be_bytes());
    h.update(bytes);
}

/// Identity part of the authorization tuple. Public key coordinates follow separately.
pub fn identity(issuer: &str, method: &str) -> Result<[Fr; 2], Error> {
    let mut h = Sha256::new_with_prefix(b"EXACTID1");
    for iri in [issuer, method] {
        NamedNode::new(iri).map_err(|_| INVALID)?;
        frame(&mut h, iri.as_bytes());
    }
    Ok(limbs(&h.finalize().into()))
}

pub fn date_code(l: &Literal) -> Result<u32, Error> {
    let b = l.value().as_bytes();
    if l.datatype().as_str() != "http://www.w3.org/2001/XMLSchema#date"
        || b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || !b
            .iter()
            .enumerate()
            .all(|(i, c)| matches!(i, 4 | 7) || c.is_ascii_digit())
        || &b[..4] == b"0000"
        || comparison_key(l)[0] != key_class::DATE
    {
        return Err(INVALID);
    }
    Ok(b.iter()
        .filter(|c| c.is_ascii_digit())
        .fold(0, |v, c| v * 10 + u32::from(c - b'0')))
}

/// A holder key in the encoding of one suite.
type ParseHolder = fn(&str) -> Result<sig::PublicKey, Error>;

fn project(document: &str, times: ProofTimes, suite: &str, schema: u64) -> Result<Opening, Error> {
    let holder: ParseHolder = if suite == registry::SUITE {
        registry::parse_holder
    } else {
        parse_multikey
    };
    let cap = capacity(schema).ok_or(INVALID)?;
    let rows = oxttl::NQuadsParser::new()
        .for_slice(document.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| INVALID)?;
    let mut roots = rows.iter().filter(|q| q.predicate.as_str()=="http://www.w3.org/1999/02/22-rdf-syntax-ns#type"
        && matches!(&q.object,Term::NamedNode(n) if n.as_str()=="https://www.w3.org/2018/credentials#VerifiableCredential"));
    let root = &roots.next().ok_or(INVALID)?.subject;
    let licence = rows.iter().any(|q| {
        &q.subject == root
            && q.predicate.as_str() == "http://www.w3.org/1999/02/22-rdf-syntax-ns#type"
            && matches!(&q.object,Term::NamedNode(n) if n.as_str()==LICENCE)
    });
    if !licence || roots.next().is_some() || rows.len() > cap {
        return Err(INVALID);
    }
    let mut issuer = None;
    let mut subject = false;
    // A registry column writes a row without a date as a code after every
    // date, so no cutoff admits it. The other suites write zero.
    let undated = if suite == registry::SUITE {
        registry::UNDATED
    } else {
        0
    };
    let mut dates = [undated; WIDE_CAPACITY];
    let mut residual = Sha256::new_with_prefix(b"EXACTRS1");
    let mut dictionary = std::collections::BTreeSet::new();
    for (i, q) in rows.iter().enumerate() {
        if !q.graph_name.is_default_graph()
            || matches!(&q.object, Term::Triple(_))
            || matches!(&q.object,Term::Literal(l) if l.direction().is_some())
        {
            return Err(INVALID);
        }
        dictionary.extend([
            q.subject.to_string(),
            q.predicate.to_string(),
            q.object.to_string(),
        ]);
        match q.predicate.as_str() {
            "https://w3id.org/sparq/vcq#verifiedIssuer" => return Err(INVALID),
            "https://www.w3.org/2018/credentials#issuer" => {
                let Term::NamedNode(n) = &q.object else {
                    return Err(INVALID);
                };
                if &q.subject != root || issuer.replace(n.as_str().to_string()).is_some() {
                    return Err(INVALID);
                }
            }
            "https://www.w3.org/2018/credentials#credentialSubject" if &q.subject == root => {
                if matches!(q.object, Term::Literal(_)) {
                    return Err(INVALID);
                }
                subject = true;
            }
            DATE => {
                let Term::Literal(l) = &q.object else {
                    return Err(INVALID);
                };
                dates[i] = date_code(l)?;
                continue;
            }
            _ => {}
        }
        residual.update([i as u8]);
        frame(&mut residual, q.to_string().as_bytes());
    }
    if !subject {
        return Err(INVALID);
    }
    // This is a separate issuer assertion. The general date column
    // continues to include unrelated people in the same document.
    let mut subjects = rows.iter().filter(|q| {
        &q.subject == root
            && q.predicate.as_str() == "https://www.w3.org/2018/credentials#credentialSubject"
    });
    let driver = &subjects.next().ok_or(INVALID)?.object;
    let mut births = rows
        .iter()
        .zip(dates)
        .filter_map(|(q, d)| (d != undated && Term::from(q.subject.clone()) == *driver).then_some(d));
    let first = births.next().unwrap_or_default();
    let subject_date = if subjects.next().is_none() && births.next().is_none() {
        first
    } else {
        0
    };
    let mut h = Sha256::new_with_prefix(if suite == SUITE {
        b"EXACTHD1"
    } else {
        b"LINKHDR1"
    });
    frame(&mut h, suite.as_bytes());
    h.update(type_hash(LICENCE));
    frame(&mut h, b"assertionMethod/checked-envelope");
    frame(&mut h, root.to_string().as_bytes());
    h.update(Sha256::digest(document));
    h.update(residual.finalize());
    for term in dictionary {
        frame(&mut h, term.as_bytes())
    }
    let mut opening = Opening {
        table: table::Table::new(&rows, schema, holder, suite == registry::SUITE)?,
        graph_digest: limbs(&Sha256::digest(document).into()),
        times: [None; 4],
        holder: None,
        entries: vec![],
        schema,
        issuer: issuer.ok_or(INVALID)?,
        count: rows.len(),
        header: limbs(&h.finalize().into()),
        dates,
        subject_date,
    };
    checks::project(&rows, root, times, holder, &mut opening)?;
    Ok(opening)
}

impl Opening {
    /// The opaque signed digest when the plan reads RDF pages.
    pub fn date_digest(&self) -> Fr {
        let mut column = vec![Fr::from(COLUMN)];
        for block in self.dates[..capacity(self.schema).unwrap_or(0)].chunks(7) {
            column.push((0..7).fold(Fr::from(0), |v, i| {
                v * Fr::from(1u64 << 32) + Fr::from(block.get(i).copied().unwrap_or(0))
            }));
        }
        hash(&column)
    }
    pub fn message(&self, method: &str, key: sig::PublicKey, salt: &[u8; 32]) -> Result<Fr, Error> {
        self.digest(method, &[key.0.x, key.0.y], salt, MESSAGE)
    }
    fn digest(
        &self,
        method: &str,
        key: &[Fr],
        salt: &[u8; 32],
        domain: u64,
    ) -> Result<Fr, Error> {
        let [a, b] = identity(&self.issuer, method)?;
        let [s, t] = limbs(salt);
        let [d, e] = self.header;
        let [type_hi, type_lo] = schema_digest(LICENCE);
        let [x, y] = self.holder.map_or([Fr::from(0); 2], |k| [k.0.x, k.0.y]);
        let [from, until, created, expires] = self.times.map(time_code);
        let mut message = vec![
            Fr::from(domain),
            Fr::from(self.schema),
            type_hi,
            type_lo,
            a,
            b,
        ];
        message.extend(key);
        message.extend([
            s,
            t,
            d,
            e,
            Fr::from(self.count as u64),
            self.date_digest(),
            self.graph_digest[0],
            self.graph_digest[1],
            from,
            until,
            created,
            expires,
            x,
            y,
            entries_digest(&self.entries),
            Fr::from(self.subject_date),
        ]);
        message.extend(self.table.signed_roots(self.schema));
        Ok(hash(&message))
    }
}

/// Supply an independent, uniformly random issuance salt for each credential.
pub fn issue(
    input: &str,
    method: &str,
    key: &sig::SecretKey,
    salt: [u8; 32],
) -> Result<Credential, Error> {
    issue_with_times(input, method, key, salt, ProofTimes::default())
}

pub fn issue_with_times(
    input: &str,
    method: &str,
    key: &sig::SecretKey,
    salt: [u8; 32],
    times: ProofTimes,
) -> Result<Credential, Error> {
    issue_for(SCHEMA, input, method, key, salt, times)
}

/// Select the issuer profile explicitly. Neither issuance nor opening
/// infers a larger profile by inspecting document size.
pub fn issue_for(
    schema: u64,
    input: &str,
    method: &str,
    key: &sig::SecretKey,
    salt: [u8; 32],
    times: ProofTimes,
) -> Result<Credential, Error> {
    let document = canonicalize_nquads_bounded(input, &LIMITS).map_err(|_| INVALID)?;
    let pk = key.public_key();
    if !pk.is_prime_order() {
        return Err(INVALID);
    }
    let message = project(&document, times, SUITE, schema)?.message(method, pk, &salt)?;
    Ok(Credential {
        schema,
        document,
        method: method.into(),
        key: pk,
        salt,
        times,
        signature: sig::columns::sign(key, &message),
    })
}

pub fn open(c: &Credential) -> Result<Opening, Error> {
    if capacity(c.schema).is_none()
        || !c.key.is_prime_order()
        || canonicalize_nquads_bounded(&c.document, &LIMITS).map_err(|_| INVALID)? != c.document
    {
        return Err(INVALID);
    }
    let o = project(&c.document, c.times, SUITE, c.schema)?;
    let m = o.message(&c.method, c.key, &c.salt)?;
    if !sig::columns::verify(&c.key, &m, &c.signature) {
        return Err(INVALID);
    }
    Ok(o)
}

/// Materialize Definition 1 locally, for general evaluation and comparison.
/// The exact ASK circuit fuses this merge with existential reduction. It can
/// ignore copies of an equal triple because OR is idempotent.
pub fn dataset(
    credentials: &[&Credential],
    request: &[u8; 32],
    entry: &str,
) -> Result<oxrdf::Dataset, Error> {
    use oxrdf::{BlankNode, GraphName, NamedOrBlankNode, Quad};
    let mut dataset = oxrdf::Dataset::new();
    let mut ids = vec![];
    let mut scope = Sha256::new_with_prefix(b"EXACTGN1");
    scope.update(request);
    frame(&mut scope, entry.as_bytes());
    let prefix = format!("{:x}", scope.finalize());
    for (i, c) in credentials.iter().enumerate() {
        let o = open(c)?;
        let id = (o.issuer.clone(), o.graph_digest);
        if ids.contains(&id) {
            return Err(INVALID);
        }
        ids.push(id);
        let graph = BlankNode::new(format!("g{prefix}_{i}")).map_err(|_| INVALID)?;
        let scoped = |b: &BlankNode| {
            BlankNode::new(format!("b{prefix}_{i}_{}", b.as_str())).map_err(|_| INVALID)
        };
        for q in oxttl::NQuadsParser::new().for_slice(c.document.as_bytes()) {
            let mut q = q.map_err(|_| INVALID)?;
            if let NamedOrBlankNode::BlankNode(b) = &q.subject {
                q.subject = scoped(b)?.into();
            }
            if let Term::BlankNode(b) = &q.object {
                q.object = scoped(b)?.into();
            }
            dataset.insert(&q);
            q.graph_name = GraphName::BlankNode(graph.clone());
            dataset.insert(&q);
        }
        dataset.insert(&Quad::new(
            graph,
            NamedNode::new_unchecked("https://w3id.org/sparq/vcq#verifiedIssuer"),
            NamedNode::new_unchecked(o.issuer),
            NamedNode::new_unchecked("https://w3id.org/sparq/vcq#verifiedIssuers"),
        ));
    }
    Ok(dataset)
}

#[cfg(test)]
mod projection_tests {
    use super::*;

    #[test]
    fn canonical_projection_checks_wide_terms_before_signature_verification() {
        let vc = "https://www.w3.org/2018/credentials#";
        let rdf_type = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        let header=format!("<urn:c> <{rdf_type}> <{vc}VerifiableCredential> .\n<urn:c> <{rdf_type}> <{LICENCE}> .\n<urn:c> <{vc}issuer> <urn:i> .\n<urn:c> <{vc}credentialSubject> <urn:s> .\n");
        for schema in [
            WIDE_SCHEMA,
            NUMERIC_SCHEMA,
            INDEXED_SCHEMA,
            TEXT_SCHEMA,
            REFERENCE_SCHEMA,
        ] {
            let check = |triple: String, accept: bool| {
                let doc =
                    canonicalize_nquads_bounded(&format!("{header}{triple} .\n"), &LIMITS).unwrap();
                assert_eq!(
                    project(&doc, ProofTimes::default(), SUITE, schema).is_ok(),
                    accept,
                    "{schema} {triple}"
                );
            };
            for (n, ok) in [(256, true), (257, false)] {
                let iri = format!("<urn:{}>", "x".repeat(n - 4));
                for pos in 0..3 {
                    let mut triple = ["<urn:a>", "<urn:predicate>", "<urn:b>"];
                    triple[pos] = &iri;
                    check(triple.join(" "), ok);
                }
            }
            for (last, ok) in [("", true), ("!", false)] {
                check(
                    format!("<urn:a> <{}> \"{}{last}\"", table::NAME, "é".repeat(64)),
                    ok,
                );
            }
            for (end, ok) in [
                (".999+14:00", true),
                (".001-14:00", true),
                (".000", true),
                (".0001Z", false),
                (".000-14:01", false),
                (".999+14:01", false),
            ] {
                check(format!("<urn:s> <urn:when> \"2024-01-01T00:00:00{end}\"^^<http://www.w3.org/2001/XMLSchema#dateTime>"),ok);
            }
        }
    }
}
