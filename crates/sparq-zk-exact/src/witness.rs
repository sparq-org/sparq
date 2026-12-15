use crate::{
    artifacts::TEMPLATE,
    relation::Relation,
    statement::{commit, Statement},
    Approved, Digest, Error, Plan, Request, Result, VerifierKey,
};
use ark_bn254::{Bn254, Fr};
use ark_ec::AffineRepr;
use ark_ed_on_bn254::{EdwardsAffine, Fr as Scalar};
use ark_ff::UniformRand;
use ark_groth16::{Groth16, Proof};
use ark_relations::gr1cs::{ConstraintSynthesizer, ConstraintSystem, SynthesisMode};
use ark_serialize::{CanonicalDeserialize, CanonicalSerialize};
use rand::rngs::OsRng;
use sparq_merkle_suite::columns::{self, Credential};

#[derive(Clone, Debug)]
pub struct Evidence {
    pub answer: bool,
    pub commitment: Digest,
    pub proof: Vec<u8>,
}

pub(crate) fn encode<T: CanonicalSerialize>(obj: &T) -> Vec<u8> {
    let mut out = vec![];
    obj.serialize_compressed(&mut out).expect("vector");
    out
}

fn decode<T: CanonicalDeserialize + CanonicalSerialize>(bytes: &[u8]) -> Result<T> {
    let obj = T::deserialize_compressed(bytes).map_err(|_| Error::Encoding)?;
    if encode(&obj) != bytes {
        return Err(Error::Encoding);
    }
    Ok(obj)
}

impl Relation {
    pub(crate) fn prepare(req: &Request, plan: Plan, c: &Credential) -> Result<Self> {
        let o = columns::open(c).map_err(|_| Error::Credential)?;
        let index = req
            .issuers
            .iter()
            .position(|k| {
                k.schema == o.schema && k.iri == o.issuer && k.method == c.method && k.key == c.key
            })
            .ok_or(Error::Issuer)?;
        let Plan::AnyBirthDateThrough(cutoff) = plan;
        let answer = o.dates.iter().any(|&d| d != 0 && d <= cutoff);
        let blinder = Scalar::rand(&mut OsRng);
        let msg = o
            .message(&c.method, c.key, &c.salt)
            .map_err(|_| Error::Credential)?;
        let statement = Statement::new(req, plan, answer, commit(msg, blinder));
        let sig = sparq_zk::sig::in_circuit_witness(&c.key, &msg, &c.signature)
            .ok_or(Error::Credential)?;
        Ok(Self {
            statement,
            selected: true,
            schema: o.schema,
            e: sig.e,
            quotient: sig.e_k,
            second: index == 1,
            salt: columns::limbs(&c.salt),
            header: o.header,
            count: o.count,
            dates: o.dates,
            issuer: c.key.0,
            nonce: c.signature.r,
            response: c.signature.s,
            blinder,
        })
    }

    pub(crate) fn assignment(self) -> Result<Vec<Fr>> {
        let cs = ConstraintSystem::new_ref();
        cs.set_mode(SynthesisMode::Prove {
            construct_matrices: false,
            generate_lc_assignments: true,
        });
        self.generate_constraints(cs.clone())?;
        let assignment = [cs.instance_assignment()?, cs.witness_assignment()?].concat();
        if assignment.len() != TEMPLATE.variables {
            return Err(Error::Plan);
        }
        Ok(assignment)
    }
}

impl Approved {
    /// Evidence only. The carrier must enforce consent, time, size and replay.
    pub fn prove(&self, req: &Request, c: &Credential) -> Result<Evidence> {
        self.prove_with_consent(req, c, |_, _| true)
    }

    pub(crate) fn prove_with_consent(
        &self,
        req: &Request,
        c: &Credential,
        consent: impl FnOnce(&Request, bool) -> bool,
    ) -> Result<Evidence> {
        let plan = req.admit(self.verifier.digest)?;
        let relation = Relation::prepare(req, plan, c)?;
        let answer = relation.statement.answer;
        if !consent(req, answer) {
            return Err(Error::Consent);
        }
        let commitment = encode(&relation.statement.commitment)
            .try_into()
            .map_err(|_| Error::Commitment)?;
        let assignment = relation.assignment()?;
        let m = &TEMPLATE.matrices;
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
        if e.proof.len() != 128 {
            return Err(Error::Encoding);
        }
        let k: EdwardsAffine = decode(&e.commitment)?;
        let proof: Proof<Bn254> = decode(&e.proof)?;
        if proof.a.is_zero() || proof.b.is_zero() || proof.c.is_zero() {
            return Err(Error::Proof);
        }
        let u = Statement::new(req, plan, e.answer, k).public();
        if !Groth16::<Bn254>::verify_proof(&self.prepared, &proof, &[u])? {
            return Err(Error::Proof);
        }
        Ok(())
    }
}
