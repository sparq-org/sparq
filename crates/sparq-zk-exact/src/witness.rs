use crate::{
    relation::{Relation, Signature, Slot},
    statement::{commit, Statement},
    Approved, Digest, Error, IssuerKey, Plan, Request, Result, VerifierKey,
};
use ark_bn254::{Bn254, Fr};
use ark_ec::AffineRepr;
use ark_ed_on_bn254::{EdwardsAffine, Fr as Scalar};
use ark_ff::{BigInteger, PrimeField, UniformRand};
use ark_groth16::Proof;
use ark_relations::gr1cs::{ConstraintSynthesizer, ConstraintSystem, SynthesisMode};
use ark_serialize::{CanonicalDeserialize, CanonicalSerialize};
use rand::rngs::OsRng;
use sparq_merkle_suite::columns::{self, registry::HolderSecret, Credential};
use sparq_zk::sig;

/// Immutable private wallet entry. Only import can construct one. The source
/// graph is neither retained here nor reparsed during a presentation.
#[derive(Clone)]
pub struct Imported {
    opening: columns::Opening,
    method: String,
    key: IssuerKey,
    salt: [Fr; 2],
    pub(crate) message: Fr,
    date_digest: Fr,
    signature: Signature,
    native: Vec<u8>,
    membership: Option<columns::registry::Membership>,
    #[cfg(test)]
    pub(crate) source: Option<Source>,
}

/// Issuance inputs of a Baby Jubjub credential, kept by tests to re-issue
/// the same document under a registry issuer.
#[cfg(test)]
#[derive(Clone)]
pub(crate) struct Source {
    pub schema: u64,
    pub document: String,
    pub method: String,
    pub salt: [u8; 32],
    pub times: columns::ProofTimes,
    /// Whether the signed table no longer is that of the document.
    pub forged: bool,
}

impl Imported {
    pub fn import(c: &Credential) -> Result<Self> {
        let opening = columns::open(c).map_err(|_| Error::Credential)?;
        let message = opening
            .message(&c.method, c.key, &c.salt)
            .map_err(|_| Error::Credential)?;
        let challenge =
            sig::columns::witness(&c.key, &message, &c.signature).ok_or(Error::Credential)?;
        Ok(Self {
            date_digest: opening.date_digest(),
            opening,
            method: c.method.clone(),
            key: c.key.into(),
            salt: columns::limbs(&c.salt),
            message,
            signature: Signature {
                e: challenge.e,
                quotient: challenge.e_k,
                nonce: c.signature.r,
                response: c.signature.s,
            },
            native: vec![],
            membership: None,
            #[cfg(test)]
            source: Some(Source {
                schema: c.schema,
                document: c.document.clone(),
                method: c.method.clone(),
                salt: c.salt,
                times: c.times,
                forged: false,
            }),
        })
    }

    /// Importing a native credential grants no permission to disclose it.
    pub fn import_linkable(c: &columns::link::Credential) -> Result<Self> {
        let (opening, message) = columns::link::open(c).map_err(|_| Error::Credential)?;
        Ok(Self {
            date_digest: opening.date_digest(),
            opening,
            method: c.method.clone(),
            key: IssuerKey::Linkable(c.key.clone()),
            salt: columns::limbs(&c.salt),
            message,
            signature: Signature::default(),
            native: c.signature.clone(),
            membership: None,
            #[cfg(test)]
            source: None,
        })
    }

    /// Import a registry credential for one issuer-signed root that lists it.
    /// The holder checks the message signature, the path and the root signature.
    pub fn import_registry(
        c: &columns::registry::Credential,
        root: &columns::registry::Root,
        membership: &columns::registry::Membership,
    ) -> Result<Self> {
        let (opening, message) = columns::registry::open(c).map_err(|_| Error::Credential)?;
        if root.method != c.method
            || root.schema != c.schema
            || membership.index >= root.size
            || membership.root(message) != root.root
            || !c.key.verify_root(root)
        {
            return Err(Error::Credential);
        }
        Ok(Self {
            date_digest: opening.date_digest(),
            opening,
            method: c.method.clone(),
            key: IssuerKey::Registry {
                key: c.key.clone(),
                root: root.clone(),
            },
            salt: columns::limbs(&c.salt),
            message,
            signature: Signature::default(),
            native: vec![],
            membership: Some(membership.clone()),
            #[cfg(test)]
            source: None,
        })
    }

    fn repeats(&self, other: &Self) -> bool {
        let (a, b) = (&self.opening, &other.opening);
        a.issuer == b.issuer && a.graph_digest == b.graph_digest
    }

    /// The conditions on one credential that need no proof to refuse.
    pub(crate) fn fits(&self, checks: &crate::Checks) -> bool {
        let o = &self.opening;
        let [from, until, created, expires] = o.times;
        checks
            .earliest_created
            .is_none_or(|t| created.is_some_and(|v| v >= t))
            && checks.validity_time.is_none_or(|t| {
                from.or(created).is_some_and(|v| v <= t)
                    && until.is_none_or(|v| v >= t)
                    && expires.is_none_or(|v| v > t)
            })
            && checks
                .status
                .as_ref()
                .is_none_or(|p| p.allow_missing || !o.entries.is_empty())
    }

    pub(crate) fn message(&self) -> Fr {
        self.message
    }
}

#[cfg(test)]
impl Imported {
    pub(crate) fn table(&self) -> &columns::table::Table {
        &self.opening.table
    }
    pub(crate) fn entries(&self) -> &[columns::Entry] {
        &self.opening.entries
    }
    pub(crate) fn commits_to(&self, other: &Self) -> bool {
        self.message == other.message && self.table().roots == other.table().roots
    }
    /// Change the rows and keep the signature.
    pub(crate) fn alter(&mut self, edit: impl FnOnce(&mut columns::table::Table)) {
        edit(&mut self.opening.table);
    }
    /// Sign tables that no regular credential has.
    pub(crate) fn forge(
        &self,
        key: &sig::SecretKey,
        salt: [u8; 32],
        edit: impl FnOnce(&mut columns::table::Table),
    ) -> Self {
        let mut c = self.clone();
        if let Some(source) = &mut c.source {
            source.forged = true;
        }
        let table = &mut c.opening.table;
        edit(table);
        for (i, page) in table.pages.iter().enumerate() {
            let rows = page.iter().filter(|r| r[0] != Fr::from(0)).count();
            let mut words = [columns::table::TAG, i as u64, rows as u64]
                .map(Fr::from)
                .to_vec();
            words.extend(page.iter().flatten());
            words.extend(table.subject_keys[i].iter().flatten());
            words.extend(table.quantity_keys[i].iter().flatten());
            table.roots[i] = sparq_zk::poseidon2::hash(&words);
        }
        let pk = key.public_key();
        c.salt = columns::limbs(&salt);
        c.message = c.opening.message(&c.method, pk, &salt).unwrap();
        let signature = sig::columns::sign(key, &c.message);
        let challenge = sig::columns::witness(&pk, &c.message, &signature).unwrap();
        c.signature = Signature {
            e: challenge.e,
            quotient: challenge.e_k,
            nonce: signature.r,
            response: signature.s,
        };
        c
    }
    /// Give a registry credential the rows of the forged table of `other`, a
    /// credential for the same document, and return the message its issuer
    /// would sign. None if a registry row cannot say what the edit says.
    pub(crate) fn graft(&mut self, other: &Self, salt: &[u8; 32]) -> Option<Fr> {
        use columns::{registry, table};
        let IssuerKey::Registry { key, .. } = &self.key else {
            unreachable!("registry credential")
        };
        let (from, to) = (other.table(), &mut self.opening.table);
        for i in 0..to.pages.len() {
            for (new, old) in from.pages[i].iter().zip(&to.pages[i]) {
                // The page implies the predicate and the word of a
                // language-tagged object its tag, so neither can contradict
                // the other here. A used row has a subject and its kind.
                let kept = new[2] == old[2]
                    && (new[4] == old[4] || new[4] < Fr::from(registry::LANGUAGE))
                    && [table::IRI, table::BLANK].map(Fr::from).contains(&new[1])
                    && new[0] != Fr::from(0);
                if new != old && !kept {
                    return None;
                }
            }
            let same = from.pages[i] == to.pages[i]
                && from.subject_keys[i] == to.subject_keys[i]
                && from.quantity_keys[i] == to.quantity_keys[i];
            to.pages[i].clone_from(&from.pages[i]);
            to.subject_keys[i].clone_from(&from.subject_keys[i]);
            to.quantity_keys[i].clone_from(&from.quantity_keys[i]);
            let keys = to.subject_keys[i].iter().flatten();
            let keys = keys.chain(to.quantity_keys[i].iter().flatten());
            let root = registry::chain(&registry::page(i, &to.pages[i], keys));
            assert!(!same || root == to.roots[i], "page {i}");
            to.roots[i] = root;
        }
        self.message = registry::message(&self.opening, &self.method, key, salt).unwrap();
        Some(self.message)
    }
    /// Give a registry credential any rows and return the message its issuer
    /// would sign.
    pub(crate) fn odd(
        &mut self,
        salt: &[u8; 32],
        edit: impl FnOnce(&mut columns::table::Table),
    ) -> Fr {
        use columns::registry;
        let IssuerKey::Registry { key, .. } = &self.key else {
            unreachable!()
        };
        let to = &mut self.opening.table;
        edit(to);
        for i in 0..to.pages.len() {
            let keys = to.subject_keys[i].iter().flatten();
            let keys = keys.chain(to.quantity_keys[i].iter().flatten());
            to.roots[i] = registry::chain(&registry::page(i, &to.pages[i], keys));
        }
        self.message = registry::message(&self.opening, &self.method, key, salt).unwrap();
        self.message
    }
    /// Take the place of this credential's message in another registry.
    pub(crate) fn enlist(&mut self, list: &columns::registry::Registry, by: &IssuerKey) {
        self.membership = list.membership(self.message);
        self.key = by.clone();
    }
}

#[derive(Clone, Debug)]
pub struct Evidence {
    /// Public data conditions established by this answer.
    pub conditions: Vec<crate::Condition>,
    pub answer: bool,
    pub select: Option<crate::Select>,
    pub graph: Option<crate::Construct>,
    pub commitment: Digest,
    /// Canonical big-endian field element, only in pseudonym mode.
    pub pseudonym: Option<Digest>,
    pub proof: Vec<u8>,
}

pub(crate) fn encode<T: CanonicalSerialize>(obj: &T) -> Vec<u8> {
    let mut out = vec![];
    obj.serialize_compressed(&mut out).expect("vector");
    out
}

pub(crate) fn decode<T: CanonicalDeserialize + CanonicalSerialize>(bytes: &[u8]) -> Result<T> {
    let obj = T::deserialize_compressed(bytes).map_err(|_| Error::Encoding)?;
    if encode(&obj) != bytes {
        return Err(Error::Encoding);
    }
    Ok(obj)
}

/// Private agreement opening. Persist it only for explicit reuse of the same
/// ordered dataset. The blinder is canonical big-endian: a Baby Jubjub scalar,
/// or a field element for the post-quantum method.
#[derive(Clone)]
pub struct Agreement {
    pub commitment: Digest,
    blinder: zeroize::Zeroizing<Digest>,
}
impl Agreement {
    fn distinct(selection: &[&Imported]) -> Result<()> {
        let linkable = selection.first().is_some_and(|c| !c.native.is_empty());
        if selection.len() > crate::admission::slot_limit(linkable) {
            return Err(Error::Capacity);
        }
        for (i, c) in selection.iter().enumerate() {
            if selection[..i].iter().any(|p| p.repeats(c)) {
                return Err(Error::Credential);
            }
        }
        Ok(())
    }
    /// Post-quantum agreement: a hash commitment to the ordered registry
    /// messages, reusable only by the post-quantum method.
    pub fn create_pq(selection: &[&Imported]) -> Result<Self> {
        Self::distinct(selection)?;
        if selection.iter().any(|c| c.membership.is_none()) {
            return Err(Error::Credential);
        }
        let r = Fr::rand(&mut OsRng);
        let messages = selection.iter().map(|c| c.message).collect::<Vec<_>>();
        let digest = crate::statement::dataset(&messages, columns::registry::MESSAGE);
        let k = crate::pq::commit(digest, r);
        Ok(Self {
            commitment: crate::pq::encode_field(k),
            blinder: zeroize::Zeroizing::new(crate::pq::encode_field(r)),
        })
    }
    pub fn restore_pq(commitment: Digest, blinder: Digest) -> Result<Self> {
        crate::pq::decode_field(&commitment).map_err(|_| Error::Commitment)?;
        let value = Self {
            commitment,
            blinder: zeroize::Zeroizing::new(blinder),
        };
        value.field()?;
        Ok(value)
    }
    fn field(&self) -> Result<Fr> {
        crate::pq::decode_field(&self.blinder).map_err(|_| Error::Commitment)
    }
    pub fn create(selection: &[&Imported]) -> Result<Self> {
        Self::distinct(selection)?;
        if selection.iter().any(|c| c.membership.is_some()) {
            return Err(Error::Credential);
        }
        let r = Scalar::rand(&mut OsRng);
        let mut messages = selection.iter().map(|c| c.message).collect::<Vec<_>>();
        let domain = if selection.iter().any(|c| !c.native.is_empty()) {
            if selection.iter().any(|c| c.key != selection[0].key) {
                return Err(Error::Credential);
            }
            messages.sort_unstable();
            columns::link::MESSAGE
        } else {
            columns::MESSAGE
        };
        let commitment = encode(&commit(crate::statement::dataset(&messages, domain), r))
            .try_into()
            .map_err(|_| Error::Commitment)?;
        Ok(Self {
            commitment,
            blinder: zeroize::Zeroizing::new(
                r.into_bigint().to_bytes_be().try_into().expect("scalar"),
            ),
        })
    }
    pub fn opening(&self) -> &Digest {
        &self.blinder
    }
    pub fn restore(commitment: Digest, blinder: Digest) -> Result<Self> {
        let _ = decode::<EdwardsAffine>(&commitment)?;
        let value = Self {
            commitment,
            blinder: zeroize::Zeroizing::new(blinder),
        };
        value.scalar()?;
        Ok(value)
    }
    fn scalar(&self) -> Result<Scalar> {
        let r = Scalar::from_be_bytes_mod_order(self.blinder.as_slice());
        if r.into_bigint().to_bytes_be() != *self.blinder {
            return Err(Error::Commitment);
        }
        Ok(r)
    }
}

/// Local-only proof inputs. No key or snapshot lookup by the verifier.
#[derive(Default)]
pub struct Inputs<'a> {
    /// Allow proving the data conditions explicitly named in this request.
    pub allow_conditions: bool,
    /// Allow revealing stable issuer signatures and digests for this request.
    pub allow_linkable: bool,
    pub keys: &'a [sig::SecretKey],
    /// Required exactly for pseudonym requests. Keep the counter locally.
    pub choose_use: Option<&'a crate::ChooseUse<'a>>,
    pub snapshots: &'a [crate::Snapshot],
    pub agreement: Option<&'a Agreement>,
    /// Post-quantum holder secrets, kept apart from the discrete-log keys.
    pub holder_secrets: &'a [HolderSecret],
    /// Post-quantum method: refuse any listed registry root that attests
    /// fewer leaves than this. The default of zero refuses every request, so
    /// that each holder chooses a floor. The leaf count is the issuer's claim.
    pub min_registry: u32,
}

impl Inputs<'_> {
    pub(crate) fn allows(&self, req: &Request) -> bool {
        (req.link_key().is_none() || self.allow_linkable)
            && (req.checks.conditions.is_empty() || self.allow_conditions)
    }

    /// The secret of a holder value, for the pseudonym. Each method reads only
    /// the secrets of its own kind.
    fn secret(&self, holder: sig::PublicKey, pq: bool) -> Option<Fr> {
        if pq {
            let own = |k: &&HolderSecret| columns::registry::holder_key(k) == holder;
            return self
                .holder_secrets
                .iter()
                .find(own)
                .map(HolderSecret::value);
        }
        let key = self.keys.iter().find(|k| k.public_key() == holder)?;
        Fr::from_bigint(*zeroize::Zeroizing::new(key.0.into_bigint()))
    }
}
impl Slot {
    /// Open one credential into this blank slot.
    pub(crate) fn fill(
        &mut self,
        req: &Request,
        plan: &Plan,
        c: &Imported,
        inputs: &Inputs<'_>,
        signed: &mut Vec<sig::PublicKey>,
        answer: &mut bool,
    ) -> Result<()> {
        let o = &c.opening;
        self.selected = true;
        self.index = req
            .issuers
            .iter()
            .position(|k| {
                k.schema == o.schema && k.iri == o.issuer && k.method == c.method && k.key == c.key
            })
            .ok_or(Error::Issuer)?;
        self.subject_date = o.subject_date;
        if matches!(plan.view, crate::admission::View::Subject) {
            if o.subject_date == 0 {
                return Err(Error::Credential);
            }
            *answer = o.subject_date <= plan.cutoff;
            self.date_digest = c.date_digest;
            self.table = o.table.roots_only();
        } else if plan.program.is_some() {
            self.table = o.table.clone();
            self.date_digest = c.date_digest;
            self.authorization[7] = crate::statement::issuer_id(&o.issuer);
        } else {
            let hit = o
                .dates
                .iter()
                .fold(false, |acc, &d| acc | ((d != 0) & (d <= plan.cutoff)));
            *answer |= plan.accepts(&o.issuer) & (plan.issuer_only() | hit);
            self.table = o.table.roots_only();
            self.dates = o.dates;
        }
        self.schema = o.schema;
        self.salt = c.salt;
        self.header = o.header;
        self.graph = o.graph_digest;
        self.count = o.count;
        if let IssuerKey::Hidden(pk) = &c.key {
            self.issuer = pk.0;
            self.signature = c.signature.clone();
        }
        if let IssuerKey::Registry { .. } = &c.key {
            let m = c.membership.as_ref().ok_or(Error::Credential)?;
            self.registry_index = m.index;
            self.registry_path = m.siblings;
        }
        self.times = o.times.map(columns::time_code);
        if let Some(k) = o.holder {
            self.holder = [k.0.x, k.0.y];
        }
        if req.checks.binds(&o.issuer) && req.is_pq() {
            let pk = o.holder.ok_or(Error::Credential)?;
            if !signed.contains(&pk) {
                let key = inputs
                    .holder_secrets
                    .iter()
                    .find(|k| columns::registry::holder_key(k) == pk)
                    .ok_or(Error::Credential)?;
                self.holder_secret = key.value();
                signed.push(pk);
            }
        } else if req.checks.binds(&o.issuer) {
            let pk = o.holder.ok_or(Error::Credential)?;
            if !signed.contains(&pk) {
                let key = inputs
                    .keys
                    .iter()
                    .find(|k| k.public_key() == pk)
                    .ok_or(Error::Credential)?;
                let [hi, lo] = columns::limbs(&req.digest);
                let holder_message =
                    sparq_zk::poseidon2::hash(&[crate::statement::HOLDER.into(), hi, lo]);
                let sig = sig::columns_holder::sign(key, &holder_message);
                let challenge = sig::columns_holder::witness(&pk, &holder_message, &sig)
                    .ok_or(Error::Credential)?;
                self.signer = pk.0;
                self.binding = Signature {
                    e: challenge.e,
                    quotient: challenge.e_k,
                    nonce: sig.r,
                    response: sig.s,
                };
                signed.push(pk);
            }
        }
        if let Some(policy) = &req.checks.signed_status {
            policy.open(self, &o.entries, inputs.snapshots)?;
        } else if let Some(policy) = &req.checks.status {
            for (i, e) in o.entries.iter().enumerate() {
                self.entries[i] = Some(*e);
                self.paths[i] = inputs
                    .snapshots
                    .iter()
                    .filter(|s| policy.accepted.contains(&s.digest()))
                    .find_map(|s| s.path(e))
                    .ok_or(Error::Credential)?;
            }
        } else {
            self.status_digest = columns::entries_digest(&o.entries);
        }
        Ok(())
    }
}

impl Relation {
    #[cfg(test)]
    pub(crate) fn prepare(req: &Request, plan: &Plan, c: &Imported) -> Result<Self> {
        Self::select(req, plan, &[c], &Inputs::default())
    }

    pub(crate) fn select(
        req: &Request,
        plan: &Plan,
        selected: &[&Imported],
        inputs: &Inputs<'_>,
    ) -> Result<Self> {
        if selected.len() > req.max_credentials as usize {
            return Err(Error::Capacity);
        }
        let pq = req.is_pq();
        let pseudonym = match (&req.checks.pseudonym, inputs.choose_use) {
            (None, None) => Default::default(),
            (Some(policy), Some(choose)) => {
                let pk = selected
                    .first()
                    .and_then(|c| c.opening.holder)
                    .ok_or(Error::Credential)?;
                if selected.iter().any(|c| c.opening.holder != Some(pk)) {
                    return Err(Error::Credential);
                }
                let secret = inputs.secret(pk, pq).ok_or(Error::Credential)?;
                let index = choose(&req.domain, policy)
                    .filter(|i| *i < policy.uses)
                    .ok_or(Error::Refused)?;
                crate::pseudonym::Opening {
                    secret,
                    index: index.into(),
                }
            }
            _ => return Err(Error::Refused),
        };
        let mut slots = vec![Slot::blank(); req.max_credentials as usize];
        let mut answer = false;
        let mut signed = vec![];
        let mut messages = vec![];
        for (slot, c) in slots.iter_mut().zip(selected) {
            slot.fill(req, plan, c, inputs, &mut signed, &mut answer)?;
            messages.push(c.message);
        }
        if req.input_commitment != inputs.agreement.map(|a| a.commitment) {
            return Err(Error::Commitment);
        }
        let digest = crate::statement::dataset(&messages, req.shape_for(plan).message_domain());
        let mut blinder = Scalar::default();
        let mut pq_blinder = Fr::default();
        let mut commitment = Default::default();
        let mut pq_commitment = Fr::default();
        let bytes: Vec<u8> = if pq {
            pq_blinder = match inputs.agreement {
                None => Fr::rand(&mut OsRng),
                Some(a) => a.field()?,
            };
            pq_commitment = crate::pq::commit(digest, pq_blinder);
            crate::pq::encode_field(pq_commitment).to_vec()
        } else {
            blinder = match inputs.agreement {
                None => Scalar::rand(&mut OsRng),
                Some(a) => a.scalar()?,
            };
            commitment = commit(digest, blinder);
            encode(&commitment)
        };
        if req.input_commitment.is_some_and(|k| bytes != k) {
            return Err(Error::Commitment);
        }
        let release = if let Some(p) = &plan.program {
            let (value, release) = p.evaluate(&slots, digest, pq)?;
            answer = value;
            release
        } else {
            Default::default()
        };
        let mut statement = Statement::new(req, plan, answer, commitment, release);
        if let Some([hi, lo, _, n]) = &mut statement.pseudonym {
            *n = pseudonym.value([*hi, *lo], pq);
        }
        statement.pq_commitment = pq_commitment;
        if statement.shape.linkable {
            statement.bind_revealed(messages, &revealed_pairs(selected));
        }
        for slot in &mut slots[..selected.len()] {
            slot.authorization = statement.keys[slot.index];
        }
        let relation = Self {
            statement,
            slots,
            blinder,
            pseudonym,
            pq_blinder,
            agreed: None,
        };
        #[cfg(test)]
        if !pq {
            crate::tests::registry::parity(req, selected, inputs, &relation);
        }
        Ok(relation)
    }
    #[cfg(test)]
    pub(crate) fn assignment(self) -> Result<Vec<Fr>> {
        self.assign(crate::artifacts::TEMPLATE.variables)
    }
    #[cfg(test)]
    pub(crate) fn assign(self, variables: usize) -> Result<Vec<Fr>> {
        self.assign_with(variables, cfg!(feature = "fast-prover"))
    }
    pub(crate) fn assign_with(self, variables: usize, hints: bool) -> Result<Vec<Fr>> {
        let cs = self.assignment_cs(hints)?;
        #[cfg(test)]
        LAST_HINTS.set(Some(crate::r1cs::hints::hits(&cs.0)));
        // Borrow the slices directly. The reference-level accessors would
        // first clone both vectors, then concatenate those copies.
        let system = cs.0.borrow().ok_or(Error::Plan)?;
        let public = system.instance_assignment()?;
        let private = system.witness_assignment()?;
        if public.len() + private.len() != variables {
            return Err(Error::Plan);
        }
        Ok([public, private].concat())
    }
    /// The assignment and where each part of it begins.
    pub(crate) fn assign_parts(self) -> Result<(zeroize::Zeroizing<Vec<Fr>>, Parts)> {
        let cs = ConstraintSystem::new_ref();
        crate::joint::tape::watch(&cs);
        let cs = AssignmentCs(cs).synthesize(self, cfg!(feature = "fast-prover"))?;
        let parts = crate::joint::tape::marks(&cs.0).parts;
        let system = cs.0.borrow().ok_or(Error::Plan)?;
        let public = system.instance_assignment()?;
        let private = system.witness_assignment()?;
        Ok((zeroize::Zeroizing::new([public, private].concat()), parts))
    }
    fn assignment_cs(self, hints: bool) -> Result<AssignmentCs> {
        AssignmentCs(ConstraintSystem::new_ref()).synthesize(self, hints)
    }
}

type Parts = Vec<(usize, crate::joint::tape::Part)>;

// Own one assignment's scratch space, including on synthesis failure.
struct AssignmentCs(crate::r1cs::Cs);

impl AssignmentCs {
    fn synthesize(self, relation: impl ConstraintSynthesizer<Fr>, hints: bool) -> Result<Self> {
        self.0.set_mode(SynthesisMode::Prove {
            construct_matrices: false,
            generate_lc_assignments: true,
        });
        if hints {
            crate::r1cs::hints::enable(&self.0)?;
        }
        relation.generate_constraints(self.0.clone())?;
        Ok(self)
    }
}

impl Drop for AssignmentCs {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        if let Some(mut cs) = self.0.borrow_mut() {
            cs.assignments.instance_assignment.zeroize();
            cs.assignments.witness_assignment.zeroize();
            cs.assignments.lc_assignment.zeroize();
        }
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static LAST_HINTS: std::cell::Cell<Option<crate::r1cs::hints::Hits>> = const { std::cell::Cell::new(None) };
}

#[test]
fn failed_synthesis_clears_partial_assignments() {
    struct Failing;
    impl ConstraintSynthesizer<Fr> for Failing {
        fn generate_constraints(self, cs: crate::r1cs::Cs) -> ark_relations::gr1cs::Result<()> {
            let _ = cs.new_input_variable(|| Ok(Fr::from(2)))?;
            let private = cs.new_witness_variable(|| Ok(Fr::from(3)))?;
            // A unit coefficient would alias the witness without storing an LC.
            let _ = cs.new_lc(|| (Fr::from(2), private).into())?;
            let system = cs.borrow().unwrap();
            assert_eq!(
                system.assignments.instance_assignment.last(),
                Some(&Fr::from(2))
            );
            assert_eq!(
                system.assignments.witness_assignment.last(),
                Some(&Fr::from(3))
            );
            assert_eq!(system.assignments.lc_assignment.last(), Some(&Fr::from(6)));
            Err(ark_relations::gr1cs::SynthesisError::Unsatisfiable)
        }
    }
    let scratch = ConstraintSystem::new_ref();
    let result = AssignmentCs(scratch.clone()).synthesize(Failing, true);
    assert!(matches!(result, Err(Error::Proof)));
    let system = scratch.borrow().unwrap();
    assert!(system.assignments.instance_assignment.is_empty());
    assert!(system.assignments.witness_assignment.is_empty());
    assert!(system.assignments.lc_assignment.is_empty());
}

#[test]
fn hints_only_run_in_portable_assignment() {
    use crate::{
        admission::Shape,
        r1cs::hints,
        tests::{imported, request},
    };
    let setup = ConstraintSystem::new_ref();
    setup.set_mode(SynthesisMode::Setup);
    assert!(hints::enable(&setup).is_err());
    Relation::template(Shape::BASE)
        .generate_constraints(setup.clone())
        .unwrap();
    assert_eq!(hints::hits(&setup), hints::Hits::default());
    let r = request([1; 32]);
    let c = imported(1, &["2009-05-23"], false);
    let relation = Relation::prepare(&r, &r.admit(r.verification_key).unwrap(), &c).unwrap();
    let fast = relation.clone().assignment_cs(true).unwrap();
    let plain = relation.assignment_cs(false).unwrap();
    let h = hints::hits(&fast.0);
    assert!(h.sponge > 0, "{h:?}");
    assert_eq!(hints::hits(&plain.0), hints::Hits::default());
    assert_eq!(
        fast.0.borrow().unwrap().witness_assignment().unwrap(),
        plain.0.borrow().unwrap().witness_assignment().unwrap()
    );
    let scratch = fast.0.clone();
    drop(fast);
    let system = scratch.borrow().unwrap();
    assert!(system.assignments.instance_assignment.is_empty());
    assert!(system.assignments.witness_assignment.is_empty());
    assert!(system.assignments.lc_assignment.is_empty());
}

fn revealed_pairs(selected: &[&Imported]) -> Vec<u8> {
    let mut bytes = vec![];
    for c in selected {
        bytes.extend(sparq_merkle_suite::poseidon::field_bytes(c.message));
        bytes.extend(&c.native);
    }
    bytes
}

/// Check the same signed fields locally before running a prover.
pub(crate) fn precheck(req: &Request, selected: &[&Imported]) -> Result<()> {
    for (i, c) in selected.iter().enumerate() {
        if selected[..i].iter().any(|p| p.repeats(c)) || !c.fits(&req.checks) {
            return Err(Error::Credential);
        }
    }
    Ok(())
}

impl Approved {
    /// Local evidence only. Selection permits wallet access. Consent
    /// follows successful proving and self-verification. Use the scheduled
    /// presentation service for transport, time, size and replay checks.
    /// Keep [Error::TooManyRows] and [Error::OutsideConditions] local.
    /// Both precede consent and produce the same scheduled refusal.
    pub fn prove(
        &self,
        req: &Request,
        origin: &str,
        wallet: &[Imported],
        select: impl FnOnce(&Request) -> Option<usize>,
        consent: impl FnOnce(&Request, &Evidence) -> bool,
    ) -> Result<Evidence> {
        self.prove_many(
            req,
            origin,
            wallet,
            &Inputs::default(),
            |r| select(r).map(|i| vec![i]),
            consent,
        )
    }

    pub fn prove_many(
        &self,
        req: &Request,
        origin: &str,
        wallet: &[Imported],
        inputs: &Inputs<'_>,
        select: impl FnOnce(&Request) -> Option<Vec<usize>>,
        consent: impl FnOnce(&Request, &Evidence) -> bool,
    ) -> Result<Evidence> {
        let evidence = self.prepare_many(req, origin, wallet, inputs, select)?;
        if !consent(req, &evidence) {
            return Err(Error::Refused);
        }
        Ok(evidence)
    }

    pub(crate) fn prepare_many(
        &self,
        req: &Request,
        origin: &str,
        wallet: &[Imported],
        inputs: &Inputs<'_>,
        select: impl FnOnce(&Request) -> Option<Vec<usize>>,
    ) -> Result<Evidence> {
        if origin != req.domain {
            return Err(Error::Refused);
        }
        // Report a wrong public condition list even to a wallet that
        // has not opted in. No wallet access occurs before both checks.
        let plan = self.validated(req)?;
        if !inputs.allows(req) {
            return Err(Error::Refused);
        }
        let indices = select(req).ok_or(Error::Refused)?;
        if indices.len() < req.min_credentials as usize
            || indices.len() > req.max_credentials as usize
        {
            return Err(Error::Refused);
        }
        let mut selected = indices
            .iter()
            .map(|&i| wallet.get(i).ok_or(Error::Refused))
            .collect::<Result<Vec<_>>>()?;
        if req.link_key().is_some() {
            selected.sort_unstable_by_key(|c| c.message);
        }
        self.prove_selected(req, &plan, &selected, inputs)
            .map_err(|e| match e {
                Error::TooManyRows | Error::OutsideConditions(_) => e,
                _ => Error::Refused,
            })
    }

    fn prove_selected(
        &self,
        req: &Request,
        plan: &Plan,
        selected: &[&Imported],
        inputs: &Inputs<'_>,
    ) -> Result<Evidence> {
        precheck(req, selected)?;
        let relation = Relation::select(req, plan, selected, inputs)?;
        let answer = relation.statement.answer;
        let select = relation.statement.release.select.clone();
        let graph = relation.statement.release.graph.clone();
        let commitment = encode(&relation.statement.commitment)
            .try_into()
            .map_err(|_| Error::Commitment)?;
        let pseudonym = relation.statement.nullifier();
        let proof = self.prover.prove(self, relation)?;
        let mut proof = encode(&proof);
        if req.link_key().is_some() {
            proof.extend(revealed_pairs(selected));
        }
        let evidence = Evidence {
            conditions: plan.conditions().to_vec(),
            pseudonym,
            graph,
            select,
            answer,
            commitment,
            proof,
        };
        self.verifier.verify(req, &evidence)?;
        Ok(evidence)
    }
}

impl VerifierKey {
    /// Validate a canonical three-point proof against the stored statement.
    pub fn verify(&self, req: &Request, e: &Evidence) -> Result<()> {
        let plan = req.admit_for(self)?;
        if e.conditions != plan.conditions() {
            return Err(Error::NeededConditions(crate::ConditionSet::new(
                plan.conditions(),
            )));
        }
        if req.input_commitment.is_some_and(|k| e.commitment != k) {
            return Err(Error::Commitment);
        }
        if e.proof.len() != req.proof_len() {
            return Err(Error::Encoding);
        }
        let k: EdwardsAffine = decode(&e.commitment)?;
        let (proof, pairs) = e.proof.split_at(128);
        let proof: Proof<Bn254> = decode(proof)?;
        if proof.a.is_zero() || proof.b.is_zero() || proof.c.is_zero() {
            return Err(Error::Proof);
        }
        let release = if let Some(p) = &plan.program {
            p.checked(e.select.clone(), e.graph.clone())?
        } else if e.select.is_some() || e.graph.is_some() {
            return Err(Error::Encoding);
        } else {
            Default::default()
        };
        let mut statement = Statement::new(req, &plan, e.answer, k, release);
        statement.disclose(e.pseudonym.as_ref())?;
        if let Some(pk) = req.link_key() {
            let mut messages = vec![];
            for pair in pairs.chunks_exact(32 + pk.signature_bytes()) {
                let (digest, signature) = pair.split_at(32);
                let message = crate::status::field(digest.try_into().expect("digest width"))
                    .ok_or(Error::Encoding)?;
                if messages.last().is_some_and(|prev| *prev >= message)
                    || !pk.verify(message, signature)
                {
                    return Err(Error::Credential);
                }
                messages.push(message);
            }
            statement.bind_revealed(messages, pairs);
        }
        if !self.accepts(&proof, &statement.public())? {
            return Err(Error::Proof);
        }
        Ok(())
    }

    /// Check a proof against exactly the inputs that this key defines.
    pub(crate) fn accepts(&self, proof: &Proof<Bn254>, inputs: &[Fr]) -> Result<bool> {
        use ark_bn254::{G1Affine, G2Affine};
        use ark_ec::{pairing::Pairing, CurveGroup};
        let [constant, points @ ..] = self.prepared.vk.gamma_abc_g1.as_slice() else {
            return Err(Error::Key);
        };
        // Arkworks ignores the excess of either list.
        if points.len() != inputs.len() {
            return Err(Error::Plan);
        }
        // Public data only. Run the three Miller loops and the input sum in
        // parallel, then multiply and apply one final exponentiation.
        let p = &self.prepared;
        let miller = |a: G1Affine, b: ark_ec::bn::G2Prepared<ark_bn254::Config>| {
            Bn254::multi_miller_loop([a], [b]).0
        };
        let (ab, (c, sum)) = rayon::join(
            || miller(proof.a, G2Affine::from(proof.b).into()),
            || {
                rayon::join(
                    || miller(proof.c, p.delta_g2_neg_pc.clone()),
                    || -> Result<_> {
                        let sum = self.input_sum(inputs)? + constant;
                        Ok(miller(sum.into_affine(), p.gamma_g2_neg_pc.clone()))
                    },
                )
            },
        );
        let f = ark_ec::pairing::MillerLoopOutput(ab * c * sum?);
        let test = Bn254::final_exponentiation(f).ok_or(Error::Proof)?;
        Ok(test.0 == p.alpha_g1_beta_g2)
    }
}
