use crate::{
    relation::{Relation, Signature, Slot},
    statement::{commit, Statement},
    Approved, Digest, Error, Plan, Request, Result, VerifierKey,
};
use ark_bn254::{Bn254, Fr};
use ark_ec::AffineRepr;
use ark_ed_on_bn254::{EdwardsAffine, Fr as Scalar};
use ark_ff::{BigInteger, PrimeField, UniformRand};
use ark_groth16::{Groth16, Proof};
use ark_relations::gr1cs::{ConstraintSynthesizer, ConstraintSystem, SynthesisMode};
use ark_serialize::{CanonicalDeserialize, CanonicalSerialize};
use rand::rngs::OsRng;
use sparq_merkle_suite::columns::{self, Credential};
use sparq_zk::sig;

/// Immutable private wallet entry. Only import can construct one. The source
/// graph is neither retained here nor reparsed during a presentation.
#[derive(Clone)]
pub struct Imported {
    opening: columns::Opening,
    method: String,
    key: sig::PublicKey,
    salt: [Fr; 2],
    message: Fr,
    date_digest: Fr,
    signature: sig::Signature,
    challenge: sig::InCircuitSchnorrWitness,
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
            key: c.key,
            salt: columns::limbs(&c.salt),
            message,
            signature: c.signature,
            challenge,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Evidence {
    pub answer: bool,
    pub select: Option<crate::Select>,
    pub graph: Option<crate::Construct>,
    pub commitment: Digest,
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
/// ordered dataset. The scalar is canonical big-endian.
#[derive(Clone)]
pub struct Agreement {
    pub commitment: Digest,
    blinder: zeroize::Zeroizing<Digest>,
}
impl Agreement {
    pub fn create(selection: &[&Imported]) -> Result<Self> {
        if selection.len() > crate::admission::MAX_SLOTS {
            return Err(Error::Capacity);
        }
        for (i, c) in selection.iter().enumerate() {
            if selection[..i].iter().any(|p| {
                p.opening.issuer == c.opening.issuer
                    && p.opening.graph_digest == c.opening.graph_digest
            }) {
                return Err(Error::Credential);
            }
        }
        let r = Scalar::rand(&mut OsRng);
        let messages = selection.iter().map(|c| c.message).collect::<Vec<_>>();
        let commitment = encode(&commit(&messages, r))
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
    pub keys: &'a [sig::SecretKey],
    pub snapshots: &'a [crate::Snapshot],
    pub agreement: Option<&'a Agreement>,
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
        let mut slots = vec![Slot::blank(); req.max_credentials as usize];
        let mut answer = false;
        let [hi, lo] = columns::limbs(&req.digest);
        let holder_message = sparq_zk::poseidon2::hash(&[crate::statement::HOLDER.into(), hi, lo]);
        let mut signed = vec![];
        let mut messages = vec![];
        for (slot, c) in slots.iter_mut().zip(selected) {
            let o = &c.opening;
            slot.selected = true;
            slot.index = req
                .issuers
                .iter()
                .position(|k| {
                    k.schema == o.schema
                        && k.iri == o.issuer
                        && k.method == c.method
                        && k.key == c.key
                })
                .ok_or(Error::Issuer)?;
            messages.push(c.message);
            if plan.program.is_some() {
                slot.table = o.table.clone();
                slot.date_digest = c.date_digest;
                slot.authorization[7] = crate::statement::issuer_id(&o.issuer);
            } else {
                let hit = o
                    .dates
                    .iter()
                    .fold(false, |acc, &d| acc | ((d != 0) & (d <= plan.cutoff)));
                answer |= plan.accepts(&o.issuer) & (plan.issuer_only() | hit);
                slot.table.roots = o.table.roots;
                slot.dates = o.dates;
            }
            slot.schema = o.schema;
            slot.salt = c.salt;
            slot.header = o.header;
            slot.graph = o.graph_digest;
            slot.count = o.count;
            slot.issuer = c.key.0;
            slot.signature = Signature {
                e: c.challenge.e,
                quotient: c.challenge.e_k,
                nonce: c.signature.r,
                response: c.signature.s,
            };
            slot.times = o.times.map(columns::time_code);
            if let Some(k) = o.holder {
                slot.holder = [k.0.x, k.0.y];
            }
            if req.checks.binds(&o.issuer) {
                let pk = o.holder.ok_or(Error::Credential)?;
                if !signed.contains(&pk) {
                    let key = inputs
                        .keys
                        .iter()
                        .find(|k| k.public_key() == pk)
                        .ok_or(Error::Credential)?;
                    let sig = sig::columns::sign(key, &holder_message);
                    let challenge = sig::columns::witness(&pk, &holder_message, &sig)
                        .ok_or(Error::Credential)?;
                    slot.signer = pk.0;
                    slot.binding = Signature {
                        e: challenge.e,
                        quotient: challenge.e_k,
                        nonce: sig.r,
                        response: sig.s,
                    };
                    signed.push(pk);
                }
            }
            if let Some(policy) = &req.checks.status {
                for (i, e) in o.entries.iter().enumerate() {
                    slot.entries[i] = Some(*e);
                    slot.paths[i] = inputs
                        .snapshots
                        .iter()
                        .filter(|s| policy.accepted.contains(&s.digest()))
                        .find_map(|s| s.path(e))
                        .ok_or(Error::Credential)?;
                }
            } else {
                slot.status_digest = columns::entries_digest(&o.entries);
            }
        }
        let blinder = match (req.input_commitment, inputs.agreement) {
            (None, None) => Scalar::rand(&mut OsRng),
            (Some(k), Some(a)) if k == a.commitment => a.scalar()?,
            _ => return Err(Error::Commitment),
        };
        let commitment = commit(&messages, blinder);
        if req
            .input_commitment
            .is_some_and(|k| encode(&commitment) != k)
        {
            return Err(Error::Commitment);
        }
        let release = if let Some(p) = &plan.program {
            let (value, release) = p.evaluate(&slots)?;
            answer = value;
            release
        } else {
            Default::default()
        };
        let statement = Statement::new(req, plan, answer, commitment, release);
        for slot in &mut slots[..selected.len()] {
            slot.authorization = statement.keys[slot.index];
        }
        Ok(Self {
            statement,
            slots,
            blinder,
        })
    }
    #[cfg(test)]
    pub(crate) fn assignment(self) -> Result<Vec<Fr>> {
        self.assign(crate::artifacts::TEMPLATE.variables)
    }
    pub(crate) fn assign(self, variables: usize) -> Result<Vec<Fr>> {
        let cs = ConstraintSystem::new_ref();
        cs.set_mode(SynthesisMode::Prove {
            construct_matrices: false,
            generate_lc_assignments: true,
        });
        self.generate_constraints(cs.clone())?;
        let assignment = [cs.instance_assignment()?, cs.witness_assignment()?].concat();
        if assignment.len() != variables {
            return Err(Error::Plan);
        }
        Ok(assignment)
    }
}

impl Approved {
    /// Evidence only. Supply the authenticated peer origin independently.
    /// Consent authorizes either answer and selects one local wallet index.
    /// The carrier enforces time, byte bounds and replay protection.
    pub fn prove(
        &self,
        req: &Request,
        origin: &str,
        wallet: &[Imported],
        consent: impl FnOnce(&Request) -> Option<usize>,
    ) -> Result<Evidence> {
        self.prove_many(req, origin, wallet, &Inputs::default(), |r| {
            consent(r).map(|i| vec![i])
        })
    }

    pub fn prove_many(
        &self,
        req: &Request,
        origin: &str,
        wallet: &[Imported],
        inputs: &Inputs<'_>,
        consent: impl FnOnce(&Request) -> Option<Vec<usize>>,
    ) -> Result<Evidence> {
        if origin != req.domain || req.shape().map_err(|_| Error::Refused)? != self.verifier.shape {
            return Err(Error::Refused);
        }
        let plan = req.admit(self.digest()).map_err(|_| Error::Refused)?;
        let indices = consent(req).ok_or(Error::Refused)?;
        if indices.len() < req.min_credentials as usize
            || indices.len() > req.max_credentials as usize
        {
            return Err(Error::Refused);
        }
        let selected = indices
            .iter()
            .map(|&i| wallet.get(i).ok_or(Error::Refused))
            .collect::<Result<Vec<_>>>()?;
        self.prove_selected(req, &plan, &selected, inputs)
            .map_err(|_| Error::Refused)
    }

    fn prove_selected(
        &self,
        req: &Request,
        plan: &Plan,
        selected: &[&Imported],
        inputs: &Inputs<'_>,
    ) -> Result<Evidence> {
        // Check the same signed fields locally before running the prover.
        for (i, c) in selected.iter().enumerate() {
            let o = &c.opening;
            let [from, until, created, expires] = o.times;
            if selected[..i]
                .iter()
                .any(|p| p.opening.issuer == o.issuer && p.opening.graph_digest == o.graph_digest)
                || req
                    .checks
                    .earliest_created
                    .is_some_and(|t| created.is_none_or(|v| v < t))
                || req.checks.validity_time.is_some_and(|t| {
                    from.or(created).is_none_or(|v| v > t)
                        || until.is_some_and(|v| v < t)
                        || expires.is_some_and(|v| v <= t)
                })
                || req
                    .checks
                    .status
                    .as_ref()
                    .is_some_and(|p| !p.allow_missing && o.entries.is_empty())
            {
                return Err(Error::Credential);
            }
        }
        let relation = Relation::select(req, plan, selected, inputs)?;
        let answer = relation.statement.answer;
        let select = relation.statement.release.select.clone();
        let graph = relation.statement.release.graph.clone();
        let commitment = encode(&relation.statement.commitment)
            .try_into()
            .map_err(|_| Error::Commitment)?;
        let assignment = relation.assign(self.template.variables)?;
        let m = &self.template.matrices;
        let proof = Groth16::<Bn254>::create_proof_with_reduction_and_matrices(
            &self.pk,
            Fr::rand(&mut OsRng),
            Fr::rand(&mut OsRng),
            m,
            2,
            m[0].len(),
            &assignment,
        )?;
        let evidence = Evidence {
            graph,
            select,
            answer,
            commitment,
            proof: encode(&proof),
        };
        self.verifier.verify(req, &evidence)?;
        Ok(evidence)
    }
}

impl VerifierKey {
    /// Validate a canonical three-point proof against the stored statement.
    pub fn verify(&self, req: &Request, e: &Evidence) -> Result<()> {
        let plan = req.admit(self.digest)?;
        if req.shape_for(&plan) != self.shape {
            return Err(Error::Plan);
        }
        if req.input_commitment.is_some_and(|k| e.commitment != k) {
            return Err(Error::Commitment);
        }
        if e.proof.len() != 128 {
            return Err(Error::Encoding);
        }
        let k: EdwardsAffine = decode(&e.commitment)?;
        let proof: Proof<Bn254> = decode(&e.proof)?;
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
        let u = Statement::new(req, &plan, e.answer, k, release).public();
        if !Groth16::<Bn254>::verify_proof(&self.prepared, &proof, &[u])? {
            return Err(Error::Proof);
        }
        Ok(())
    }
}
