//! Credential-suite adapter. Authentication and term encodings have one source.

use crate::{
    interp::{Cell, CellSource, CredentialCells, Dataset, EncodeTerm, Word},
    Error,
};
use oxrdf::{GraphName, NamedNode, Quad, Term};
use sha2::{Digest, Sha256};
use sparq_merkle_suite::{poseidon as suite, Fr};
use sparq_zk::{
    field::{field_from_hex_str_strict, field_to_be_bytes_32},
    sig,
};
use std::collections::BTreeSet;

/// The initial issuer registry uses the shared membership relation.
pub const ISSUER_DEPTH: u32 = 4;
/// Maximum object lexical backing across credential profiles.
pub const LEXICAL_CAPACITY: usize = crate::capacity::OpeningProfile::Wide.limits().object as usize;
/// Maximum resource lexical backing across credential profiles.
pub const RESOURCE_CAPACITY: usize =
    crate::capacity::OpeningProfile::Wide.limits().resource as usize;
/// Maximum credential scalar lexical backing. The actual key check
/// uses the selected opening profile's object bound.
pub const SCALAR_CAPACITY: usize = LEXICAL_CAPACITY;
/// Datatype and language backing of compact objects and credential metadata.
pub const DATATYPE_CAPACITY: usize = 41;
pub const LANGUAGE_CAPACITY: usize = 1;
/// Creation time witness backing capacity.
pub const CREATION_CAPACITY: usize = 32;
/// Reserved method-generated issuer assertion predicate.
pub const VERIFIED_ISSUER: &str = "https://w3id.org/sparq/vcq#verifiedIssuer";
/// Named graph reserved for method-derived issuer assertions.
pub const VERIFIED_ISSUERS: &str = "https://w3id.org/sparq/vcq#verifiedIssuers";
pub(crate) const DATASET_DOMAIN: &[u8; 16] = b"NQ/SUITE/V1\0\0\0\0\0";

/// Fixed suite encoding for request parameters and released RDF terms.
pub struct SuiteEncoder;
impl EncodeTerm for SuiteEncoder {
    fn encode(&self, term: &Term) -> Result<Cell, Error> {
        let mut c = opened_term(term, 0)?;
        if let Term::Literal(l) = term {
            if c.key_class != 0 && crate::temporal::comparison_key(l)[0] == 0 {
                c.key_class = 0;
                c.key = Default::default();
            }
        }
        Ok(c)
    }
}
fn opened_term(term: &Term, scope: u32) -> Result<Cell, Error> {
    let mut c = cell(suite::term_cell(term, scope).map_err(suite_error)?);
    c.opening = crate::interp::Lexical::new(term);
    Ok(c)
}
fn cell(c: suite::TermCell) -> Cell {
    Cell {
        bound: c.bound,
        kind: c.kind,
        enc: table_identity(&c),
        key_class: c.key_class,
        key: suite::field_bytes(c.key),
        dt: suite::field_bytes(c.dt),
        lang: suite::field_bytes(c.lang),
        scope: c.credential,
        opening: Default::default(),
    }
}
// One conversion is shared by source cells, request parameters and released RDF.
fn table_identity(cell: &suite::TermCell) -> Word {
    suite::field_bytes(cell.identity)
}
pub(crate) fn suite_error(e: sparq_merkle_suite::Error) -> Error {
    Error::Invalid(e.to_string())
}

/// Complete suite credential and its private issuer-set membership witness.
#[derive(Clone, Debug)]
pub struct Credential {
    pub credential: suite::Credential,
    pub issuer: sig::PublicKey,
    pub issuer_index: u64,
    pub issuer_siblings: Vec<Fr>,
}
impl Credential {
    /// Enforce verifier-selected opening bounds without selecting a profile from data.
    pub fn cells_with_profile(
        &self,
        credential_index: u32,
        profile: crate::capacity::OpeningProfile,
    ) -> Result<CredentialCells, Error> {
        if profile.ecdsa_bounds().is_some() {
            return Err(Error::Invalid("credential suite mismatch".into()));
        }
        require_one_member([self.suite(), profile.suite()])?;
        let cells = self.cells(credential_index)?;
        check_profile(&self.quads()?, &self.metadata()?, profile)?;
        Ok(cells)
    }
    pub(crate) fn suite(&self) -> &'static str {
        if self.is_indexed() {
            crate::request::INDEXED_SUITE
        } else {
            crate::request::SUITE
        }
    }

    pub(crate) fn is_indexed(&self) -> bool {
        sparq_merkle_suite::indexed::matches(&self.credential.proof_config)
    }
    fn verify(&self) -> bool {
        if self.is_indexed() {
            sparq_merkle_suite::indexed::verify(&self.credential, &self.issuer)
        } else {
            suite::verify(&self.credential, &self.issuer)
        }
    }
    /// Verify before generating a witness; the circuit independently checks it.
    pub fn cells(&self, credential_index: u32) -> Result<CredentialCells, Error> {
        if !self.verify() {
            return Err(Error::Invalid(
                "credential suite signature or opening".into(),
            ));
        }
        if self.issuer_siblings.len() > ISSUER_DEPTH as usize
            || self.issuer_index >= (1u64 << self.issuer_siblings.len())
        {
            return Err(Error::Invalid("issuer membership shape".into()));
        }
        let quads = self.quads()?;
        let source = if self.is_indexed() {
            let content =
                crate::credential_content::content_value_of(&quads, self.credential.count)?;
            CellSource::Indexed(credential_issuer(&quads)?, content.digest()?)
        } else {
            CellSource::Poseidon
        };
        let mut cells = open_cells(quads, credential_index)?;
        cells.source = source;
        Ok(cells)
    }
    pub(crate) fn quads(&self) -> Result<Vec<Quad>, Error> {
        oxttl::NQuadsParser::new()
            .for_slice(self.credential.document.as_bytes())
            .map(|q| q.map_err(|e| Error::Invalid(e.to_string())))
            .collect()
    }
    pub fn metadata(&self) -> Result<sparq_merkle_suite::metadata::Metadata, Error> {
        let read = if self.is_indexed() {
            sparq_merkle_suite::indexed::metadata
        } else {
            sparq_merkle_suite::metadata::from_configuration
        };
        read(&self.credential.proof_config, &self.issuer).map_err(suite_error)
    }
    pub fn signed_message(&self) -> Result<Fr, Error> {
        if self.is_indexed() {
            return sparq_merkle_suite::indexed::signed_message(&self.credential, &self.issuer)
                .map_err(suite_error);
        }
        let config: [u8; 32] = Sha256::digest(self.credential.proof_config.as_bytes()).into();
        Ok(suite::signed_message(
            self.credential.salt,
            self.credential.count,
            self.credential.root,
            &config,
            self.metadata()?.digest,
        ))
    }
    pub(crate) fn vc_subject(&self) -> Result<oxrdf::NamedOrBlankNode, Error> {
        vc_subject(&self.quads()?)
    }
    pub(crate) fn property(
        &self,
        subject: &oxrdf::NamedOrBlankNode,
        predicate: &str,
    ) -> Result<Option<Term>, Error> {
        property(&self.quads()?, subject, predicate)
    }

    /// Derive the signed issuer, verification method and verifying key.
    pub fn trust_member(&self) -> Result<crate::envelope_policy::TrustMember, Error> {
        #[cfg(test)]
        TRUST_MEMBER_CHECKS.set(TRUST_MEMBER_CHECKS.get() + 1);
        if !self.verify() {
            return Err(Error::Invalid(
                "credential suite signature or opening".into(),
            ));
        }
        let issuer = credential_issuer(&self.quads()?)?;
        let Some(Term::NamedNode(method)) = self.metadata()?.verification_method else {
            return Err(Error::Invalid("credential verification method".into()));
        };
        Ok(crate::envelope_policy::TrustMember {
            issuer,
            verification_method: method,
            key: self.issuer,
        })
    }
    /// Canonical authorization path from the verifier's complete trust members.
    pub fn authorization_path(
        &self,
        trust_members: &[crate::envelope_policy::TrustMember],
    ) -> Result<(crate::envelope_policy::CanonicalSet, u32, Vec<Word>), Error> {
        Self::authorization_path_for_member(&self.trust_member()?, trust_members, self.suite_id())
    }

    /// The member identifier that this credential's trust leaf carries.
    fn suite_id(&self) -> Fr {
        if self.is_indexed() {
            sparq_merkle_suite::indexed::suite_id()
        } else {
            sparq_merkle_suite::poseidon::suite_id()
        }
    }

    pub(crate) fn authorize(
        &self,
        member: &crate::envelope_policy::TrustMember,
        trust_members: &[crate::envelope_policy::TrustMember],
    ) -> Result<(crate::envelope_policy::CanonicalSet, u32, Vec<Word>), Error> {
        Self::authorization_path_for_member(member, trust_members, self.suite_id())
    }

    fn authorization_path_for_member(
        member: &crate::envelope_policy::TrustMember,
        trust_members: &[crate::envelope_policy::TrustMember],
        suite_id: Fr,
    ) -> Result<(crate::envelope_policy::CanonicalSet, u32, Vec<Word>), Error> {
        use crate::envelope_policy::{canonical_set_membership, member_digest};
        if !trust_members.iter().any(|m| {
            m.issuer == member.issuer
                && m.verification_method == member.verification_method
                && m.key == member.key
        }) {
            return Err(Error::Invalid("issuer authorization set".into()));
        }
        let leaves = trust_members
            .iter()
            .map(|m| member_digest(m, suite_id))
            .collect::<Result<Vec<_>, _>>()?;
        let result = canonical_set_membership(&leaves, member_digest(member, suite_id)?)?;
        if result.0.depth > ISSUER_DEPTH {
            return Err(Error::Capacity("issuer set depth".into()));
        }
        Ok(result)
    }
    pub fn issuer_root(&self) -> Result<Word, Error> {
        let mut node =
            sig::key_set_leaf(&self.issuer).ok_or_else(|| Error::Invalid("issuer key".into()))?;
        if self.issuer_siblings.len() != ISSUER_DEPTH as usize
            || self.issuer_index >= (1 << ISSUER_DEPTH)
        {
            return Err(Error::Invalid("issuer membership shape".into()));
        }
        for (i, sibling) in self.issuer_siblings.iter().enumerate() {
            node = if (self.issuer_index >> i) & 1 == 0 {
                sparq_zk::poseidon2::hash(&[node, *sibling])
            } else {
                sparq_zk::poseidon2::hash(&[*sibling, node])
            };
        }
        Ok(field_to_be_bytes_32(&node))
    }
    /// Fold the canonical trust-member path at the verifier's public depth.
    pub fn canonical_issuer_root(&self, depth: u32) -> Result<Word, Error> {
        self.canonical_issuer(depth).map(|(root, _)| root)
    }

    pub(crate) fn canonical_issuer(&self, depth: u32) -> Result<(Word, oxrdf::NamedNode), Error> {
        if depth > ISSUER_DEPTH
            || self.issuer_siblings.len() != depth as usize
            || self.issuer_index >= (1u64 << depth)
        {
            return Err(Error::Invalid("issuer membership shape".into()));
        }
        let member = self.trust_member()?;
        let mut node = field(crate::envelope_policy::member_digest(
            &member,
            self.suite_id(),
        )?)?;
        for (i, sibling) in self.issuer_siblings.iter().enumerate() {
            node = if (self.issuer_index >> i) & 1 == 0 {
                sparq_zk::poseidon2::hash(&[node, *sibling])
            } else {
                sparq_zk::poseidon2::hash(&[*sibling, node])
            };
        }
        Ok((field_to_be_bytes_32(&node), member.issuer))
    }
}

/// Opening-profile lexical bounds, shared by every suite member.
pub(crate) fn check_profile(
    quads: &[Quad],
    metadata: &sparq_merkle_suite::metadata::Metadata,
    profile: crate::capacity::OpeningProfile,
) -> Result<(), Error> {
    let limits = crate::plan_reads::operand_limits(profile.limits());
    for quad in quads {
        if let Term::Literal(l) = &quad.object {
            if l.datatype().as_str().len() > limits.datatype as usize
                || l.language().unwrap_or("").len() > limits.language as usize
            {
                return Err(Error::Capacity("opening profile literal bytes".into()));
            }
        }
        if lexical_len(&quad.subject.clone().into())? > limits.resource as usize
            || quad.predicate.as_str().len() > limits.resource as usize
            || lexical_len(&quad.object)? > limits.object as usize
        {
            return Err(Error::Capacity("opening profile lexical bytes".into()));
        }
    }
    if metadata
        .created
        .as_ref()
        .map(lexical_len)
        .transpose()?
        .is_some_and(|n| n > limits.created as usize)
        || metadata
            .verification_method
            .as_ref()
            .map(lexical_len)
            .transpose()?
            .is_some_and(|n| n > limits.method as usize)
    {
        return Err(Error::Capacity("opening profile metadata bytes".into()));
    }
    Ok(())
}

pub(crate) fn quad_terms(quad: &Quad) -> [Term; 3] {
    [
        quad.subject.clone().into(),
        quad.predicate.clone().into(),
        quad.object.clone(),
    ]
}

// All suites use a default graph and keep the signed spellings for
// private lexical reads and RDF result resolution.
pub(crate) fn opened_row(terms: &[Term; 3], scope: u32) -> Result<[Cell; 4], Error> {
    let mut row = [Cell::default(); 4];
    for (i, term) in terms.iter().enumerate() {
        row[i] = opened_term(term, scope)?;
    }
    Ok(row)
}

/// Suite cells of verified credential quads, shared by every suite member.
pub(crate) fn open_cells(
    credential_quads: Vec<Quad>,
    credential_index: u32,
) -> Result<CredentialCells, Error> {
    let scope = credential_index
        .checked_add(1)
        .ok_or_else(|| Error::Capacity("credential scope".into()))?;
    let mut quads = vec![];
    for quad in credential_quads {
        if quad.predicate.as_str() == VERIFIED_ISSUER {
            return Err(Error::Excluded(
                "credential verifiedIssuer assertion".into(),
            ));
        }
        if quad.graph_name != GraphName::DefaultGraph {
            return Err(Error::Unsupported("credential named graph".into()));
        }
        let terms = quad_terms(&quad);
        for (position, term) in terms.iter().enumerate() {
            let capacity = if position < 2 {
                RESOURCE_CAPACITY
            } else {
                LEXICAL_CAPACITY
            };
            if lexical_len(term)? > capacity {
                return Err(Error::Capacity("opened lexical bytes".into()));
            }
        }
        quads.push(opened_row(&terms, scope)?);
    }
    Ok(CredentialCells {
        quads,
        source: CellSource::Poseidon,
    })
}

pub(crate) fn vc_subject(quads: &[Quad]) -> Result<oxrdf::NamedOrBlankNode, Error> {
    let mut roots = quads.iter().filter(|q| {
        q.predicate == oxrdf::vocab::rdf::TYPE
            && q.object
                == Term::NamedNode(oxrdf::NamedNode::new_unchecked(
                    "https://www.w3.org/2018/credentials#VerifiableCredential",
                ))
    });
    match (roots.next(), roots.next()) {
        (Some(root), None) => Ok(root.subject.clone()),
        _ => Err(Error::Invalid("credential root cardinality".into())),
    }
}

pub(crate) fn property(
    quads: &[Quad],
    subject: &oxrdf::NamedOrBlankNode,
    predicate: &str,
) -> Result<Option<Term>, Error> {
    let mut values = quads
        .iter()
        .filter(|q| &q.subject == subject && q.predicate.as_str() == predicate);
    match (values.next(), values.next()) {
        (value, None) => Ok(value.map(|q| q.object.clone())),
        _ => Err(Error::Invalid("property cardinality".into())),
    }
}

pub(crate) fn credential_issuer(quads: &[Quad]) -> Result<oxrdf::NamedNode, Error> {
    let subject = vc_subject(quads)?;
    if quads.iter().any(|q| !q.graph_name.is_default_graph()) {
        return Err(Error::Unsupported("credential named graph".into()));
    }
    if quads
        .iter()
        .any(|q| q.predicate.as_str() == VERIFIED_ISSUER)
    {
        return Err(Error::Excluded(
            "credential verifiedIssuer assertion".into(),
        ));
    }
    // Whole coverage permits several subjects. Only the root can supply them.
    if !quads.iter().any(|q| {
        q.subject == subject
            && q.predicate.as_str() == "https://www.w3.org/2018/credentials#credentialSubject"
    }) {
        return Err(Error::Invalid(
            "credentialSubject absent on credential root".into(),
        ));
    }
    match property(
        quads,
        &subject,
        "https://www.w3.org/2018/credentials#issuer",
    ) {
        Ok(Some(Term::NamedNode(issuer))) => Ok(issuer),
        _ => Err(Error::Invalid(
            "credential issuer cardinality or kind".into(),
        )),
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static TRUST_MEMBER_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn lexical_len(term: &Term) -> Result<usize, Error> {
    match term {
        Term::NamedNode(n) => Ok(n.as_str().len()),
        Term::BlankNode(n) => Ok(n.as_str().len()),
        Term::Literal(l) => Ok(l.value().len()),
        Term::Triple(_) => Err(Error::Excluded("triple term".into())),
    }
}

/// Presentation-local graph identity from the suite's shared constructor.
pub fn credential_graph(request_digest: Word, index: u32) -> Result<Cell, Error> {
    let request = [
        u128::from_be_bytes(request_digest[..16].try_into().unwrap()),
        u128::from_be_bytes(request_digest[16..].try_into().unwrap()),
    ];
    Ok(cell(
        sparq_merkle_suite::metadata::graph_name(request, index).map_err(suite_error)?,
    ))
}

/// This method uses the one-member option in MRK-35.
pub(crate) fn require_one_member<T: Eq>(members: impl IntoIterator<Item = T>) -> Result<(), Error> {
    let mut members = members.into_iter();
    if members
        .next()
        .is_some_and(|first| members.any(|member| member != first))
    {
        return Err(Error::Invalid("credential opening suite".into()));
    }
    Ok(())
}

pub(crate) fn check_graph_sources(cells: &[CredentialCells]) -> Result<(), Error> {
    require_one_member(cells.iter().map(|c| std::mem::discriminant(&c.source)))?;
    let mut seen = CredentialIdentities::default();
    for cell in cells {
        if let CellSource::Indexed(issuer, content) = &cell.source {
            seen.insert(issuer.clone(), *content)?;
        }
    }
    Ok(())
}

/// Assemble credential graph views and the reserved issuer graph.
/// The envelope supplies issuer cells authenticated against the stored trust set.
pub fn assemble_dataset(
    credentials: &[CredentialCells],
    issuers: &[Cell],
    request_digest: Word,
) -> Result<Dataset, Error> {
    check_graph_sources(credentials)?;
    if credentials.len() != issuers.len() {
        return Err(Error::Invalid("verified issuer count".into()));
    }
    let predicate =
        SuiteEncoder.encode(&oxrdf::NamedNode::new_unchecked(VERIFIED_ISSUER).into())?;
    let issuer_graph =
        SuiteEncoder.encode(&oxrdf::NamedNode::new_unchecked(VERIFIED_ISSUERS).into())?;
    let mut quads = vec![];
    let mut counts = vec![];
    for (i, (credential, issuer)) in credentials.iter().zip(issuers).enumerate() {
        issuer.validate()?;
        if !issuer.bound || issuer.kind != 1 {
            return Err(Error::Invalid("verified issuer is an IRI".into()));
        }
        let graph = credential_graph(
            request_digest,
            u32::try_from(i).map_err(|_| Error::Capacity("credential scope".into()))?,
        )?;
        counts.push(credential.quads.len());
        for quad in &credential.quads {
            for cell in quad {
                cell.validate()?;
            }
            if quad[3].bound {
                return Err(Error::Unsupported("credential named graph".into()));
            }
            if quad[1].enc == predicate.enc {
                return Err(Error::Excluded(
                    "credential verifiedIssuer assertion".into(),
                ));
            }
            if quad[..3].iter().any(|c| !c.bound) || quad[0].kind == 3 || quad[1].kind != 1 {
                return Err(Error::Invalid("RDF triple positions".into()));
            }
            if quad[..3]
                .iter()
                .any(|c| c.kind == 2 && c.scope != graph.scope)
            {
                return Err(Error::Invalid("credential blank-node scope".into()));
            }
            quads.push([quad[0], quad[1], quad[2], graph]);
        }
        quads.push([graph, predicate, *issuer, issuer_graph]);
    }
    Ok(Dataset {
        quads,
        counts,
        graph_request: Some(request_digest),
        issuer_graph: Some(issuer_graph),
        vocabulary: vec![],
    })
}

/// Check the requested credential limit before comparing credential content.
pub(crate) fn messages_for_plan(
    plan: &crate::plan::Plan,
    credentials: &[Credential],
) -> Result<Vec<Word>, Error> {
    plan.check_final_shape()?;
    if credentials.len() > plan.bounds().credentials as usize {
        return Err(Error::Capacity("credential dataset".into()));
    }
    crate::indexed::check_admission(plan, credentials)?;
    checked_messages(credentials)
}

/// One input suite per plan, so every pair compares values of one suite. A
/// slot is identified by the issuer IRI of its authenticated credential root
/// and its unsalted content word: the digest of the content value for the
/// Poseidon2 Merkle suite, SHA-256 of the canonical document for ecdsa-rdfc.
#[derive(Default)]
pub(crate) struct CredentialIdentities(BTreeSet<(NamedNode, Word)>);

impl CredentialIdentities {
    pub(crate) fn insert(&mut self, issuer: NamedNode, content: Word) -> Result<(), Error> {
        if !self.0.insert((issuer, content)) {
            return Err(Error::DuplicateCredential);
        }
        Ok(())
    }
}

/// VCQ-DAT-5 compares the root issuer and the complete graph. Signature,
/// proof configuration, salt and presentation-local graph names are irrelevant.
pub(crate) fn distinct_credentials(credentials: &[Credential]) -> Result<(), Error> {
    if credentials.len() < 2 {
        return Ok(());
    }
    require_one_member(credentials.iter().map(Credential::suite))?;
    let mut seen = CredentialIdentities::default();
    for credential in credentials {
        seen.insert(
            credential_issuer(&credential.quads()?)?,
            crate::credential_content::content_value(credential)?.digest()?,
        )?;
    }
    Ok(())
}

/// The commitment still covers the salted messages in holder order.
pub(crate) fn checked_messages(credentials: &[Credential]) -> Result<Vec<Word>, Error> {
    distinct_credentials(credentials)?;
    signed_messages(credentials)
}

/// Assemble graph views from signed credentials and verifier-selected trust members.
/// This host helper checks issuer identity, verification method and signing key.
/// Other envelope conditions belong to their respective policy consumers.
pub fn assemble_issuer_dataset(
    credentials: &[Credential],
    trust_members: &[crate::envelope_policy::TrustMember],
    request_digest: Word,
) -> Result<Dataset, Error> {
    use crate::envelope_policy::{canonical_set_root, trust_member_digest};
    let members = trust_members
        .iter()
        .map(trust_member_digest)
        .collect::<Result<Vec<_>, _>>()?;
    canonical_set_root(&members)?;
    distinct_credentials(credentials)?;
    let mut opened = Vec::with_capacity(credentials.len());
    let mut issuers = Vec::with_capacity(credentials.len());
    for (index, credential) in credentials.iter().enumerate() {
        let index = u32::try_from(index).map_err(|_| Error::Capacity("credential scope".into()))?;
        opened.push(credential.cells(index)?);
        let member = credential.trust_member()?;
        credential.authorize(&member, trust_members)?;
        issuers.push(SuiteEncoder.encode(&Term::NamedNode(member.issuer))?);
    }
    let mut dataset = assemble_dataset(&opened, &issuers, request_digest)?;
    dataset.vocabulary = crate::lexical::vocabulary(credentials.iter().map(|c| c.quads()))?;
    Ok(dataset)
}

/// Salted commitment to the ordered suite messages. This low-level encoding
/// does not admit credentials or assign graphs.
pub fn dataset_commitment(credentials: &[Credential], salt: Word) -> Result<Word, Error> {
    dataset_commitment_with(credentials, salt, Default::default())
}

/// Salted commitment in the given configuration. This low-level encoding does
/// not admit credentials or assign graphs.
pub fn dataset_commitment_with(
    credentials: &[Credential],
    salt: Word,
    hash: crate::plan::CommitmentHash,
) -> Result<Word, Error> {
    hash.commit(&signed_messages(credentials)?, salt)
}

fn signed_messages(credentials: &[Credential]) -> Result<Vec<Word>, Error> {
    credentials
        .iter()
        .map(|c| c.signed_message().map(suite::field_bytes))
        .collect()
}

/// Leading domain of the Poseidon2 dataset commitment, in the suite's tag style.
pub const POSEIDON2_DATASET_DOMAIN: u64 = u64::from_be_bytes(*b"NQP2DSET");

/// `P(domain, salt mod r, m_0, ..., m_{n-1})` over canonical message words.
/// The sponge length separates message counts; the domain separates every other use.
pub(crate) fn poseidon2_commitment(messages: &[Word], salt: Word) -> Result<Word, Error> {
    let [hi, lo] =
        [&salt[..16], &salt[16..]].map(|b| Fr::from(u128::from_be_bytes(b.try_into().unwrap())));
    let mut inputs = vec![
        Fr::from(POSEIDON2_DATASET_DOMAIN),
        hi * Fr::from(1u128 << 64) * Fr::from(1u128 << 64) + lo,
    ];
    for &message in messages {
        inputs.push(field(message)?);
    }
    Ok(suite::field_bytes(sparq_zk::poseidon2::hash(&inputs)))
}

pub(crate) fn commit_messages(messages: &[Word], salt: Word) -> Word {
    let mut hash = Sha256::new();
    hash.update(DATASET_DOMAIN);
    hash.update(salt);
    for message in messages {
        hash.update(message);
    }
    hash.finalize().into()
}

pub(crate) fn field(word: Word) -> Result<Fr, Error> {
    let text = word.iter().map(|b| format!("{b:02x}")).collect::<String>();
    field_from_hex_str_strict(&text).ok_or_else(|| Error::Invalid("noncanonical field word".into()))
}
