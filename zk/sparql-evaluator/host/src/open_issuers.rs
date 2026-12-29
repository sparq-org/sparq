//! Open issuer policy for the research-grade, externally unaudited V5 host.
//! The guest verifies the same revealed relation over a disclosed key table.

use super::{AnswerPresentation, receipt_journal, verify_staged};
use crate::v3::CheckedFailure;
use crate::{AcceptedGuest, Error, Nonces, Presentation};
use sha2::{Digest, Sha256};
use sparq_proved_evaluator_model::{
    DatasetAuthority,
    authenticated_rdf::{
        self as auth, AuthorizedKey, Cryptosuite, Journal, Policy, Request, SignatureMode,
    },
    v3,
};

/// Verifier-owned V5 request accepting any signer subject to a local decision.
/// The holder supplies one table entry per distinct, used verification method.
#[derive(Clone, Debug)]
pub struct OpenIssuerRequest {
    pub query: String,
    pub authority: DatasetAuthority,
    pub evaluation: v3::Policy,
    pub cryptosuite: Cryptosuite,
    pub nonce: [u8; 32],
}

impl OpenIssuerRequest {
    /// Both parties independently construct this input to the unchanged V5 guest.
    /// The request digest binds the table and a domain-separated open-policy nonce.
    ///
    /// # Errors
    /// Rejects an empty nonce, unsupported query or invalid disclosure table.
    pub fn guest_request(&self, disclosed: &[AuthorizedKey]) -> Result<Request, Error> {
        if self.nonce == [0; 32]
            || disclosed.len() > auth::MAX_CREDENTIALS
            || disclosed.iter().any(|key| {
                key.public_key.len() != self.cryptosuite.key_bytes()
                    || key.issuer.len() > self.cryptosuite.iri_bytes()
                    || key.verification_method.len() > self.cryptosuite.iri_bytes()
            })
        {
            return Err(Error("invalid open issuer request"));
        }
        let mut policy = Policy::new(disclosed.to_vec())
            .with_cryptosuite(self.cryptosuite)
            .with_signature_mode(SignatureMode::Revealed);
        policy.evaluation = self.evaluation.clone();
        let request = Request {
            version: auth::VERSION,
            query: self.query.clone(),
            authority: self.authority.clone(),
            policy,
            nonce: Sha256::new()
                .chain_update(b"sparq:proved-evaluator:authenticated-rdf:open:v5\0")
                .chain_update(self.nonce)
                .finalize()
                .into(),
        };
        super::validate_expected(&request)?;
        Ok(request)
    }

    /// Check the receipt and all detached signatures before asking the verifier
    /// to accept the signers in journal order. Consume the original nonce last.
    ///
    /// # Errors
    /// Rejects invalid receipts, missing or unused disclosures, failed signatures,
    /// a negative decision, replay or a nonce-store error.
    pub fn verify_with_artifact(
        &self,
        answer: &AnswerPresentation,
        disclosed: &[AuthorizedKey],
        nonces: &mut impl Nonces,
        guest: &AcceptedGuest,
        accept: impl FnOnce(&[&AuthorizedKey]) -> bool,
    ) -> Result<Journal, Error> {
        self.verify(
            answer,
            disclosed,
            nonces,
            guest.image_id,
            accept,
            receipt_journal,
        )
    }

    fn verify(
        &self,
        answer: &AnswerPresentation,
        disclosed: &[AuthorizedKey],
        nonces: &mut impl Nonces,
        image_id: [u32; 8],
        accept: impl FnOnce(&[&AuthorizedKey]) -> bool,
        receipt: impl FnOnce(&Presentation, [u32; 8]) -> Result<Journal, Error>,
    ) -> Result<Journal, Error> {
        let expected = self.guest_request(disclosed)?;
        let signatures = answer
            .signatures
            .as_deref()
            .ok_or(Error("missing open signatures"))?;
        let check = |journal: &Journal| {
            auth::check_revealed_signatures(journal, &expected, signatures)
                .map_err(|_| Error("revealed issuer signature rejected"))?;
            let keys = journal
                .signed_messages
                .iter()
                .map(|message| {
                    disclosed
                        .iter()
                        .find(|key| key.verification_method == message.verification_method)
                        .ok_or(Error("missing open issuer"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            if disclosed.iter().any(|key| !keys.contains(&key)) {
                return Err(Error("unused open issuer"));
            }
            if !accept(&keys) {
                return Err(Error("open issuer decision rejected"));
            }
            Ok(())
        };
        // The relation uses the derived nonce. The application issued the original.
        struct OriginalNonce<'a, N>(&'a mut N, [u8; 32]);
        impl<N: Nonces> Nonces for OriginalNonce<'_, N> {
            fn consume(&mut self, _: [u8; 32]) -> Result<bool, Error> {
                self.0.consume(self.1)
            }
        }
        match verify_staged(
            &answer.presentation,
            &expected,
            &mut OriginalNonce(nonces, self.nonce),
            image_id,
            check,
            &mut (),
            receipt,
        ) {
            Ok((journal, ())) => Ok(journal),
            Err(CheckedFailure::Verification(error) | CheckedFailure::Check(error)) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authenticated_rdf::tests::fixture;

    #[test]
    fn open_issuers_require_bound_disclosures_and_decision_before_nonce_use() {
        let mut witness = fixture::witness(
            fixture::ASK_ISSUER,
            DatasetAuthority::HolderDeclared,
            [8; 32],
        );
        let disclosed = witness.request.policy.authorization.clone();
        let request = OpenIssuerRequest {
            query: witness.request.query.clone(),
            authority: witness.request.authority.clone(),
            evaluation: witness.request.policy.evaluation.clone(),
            cryptosuite: witness.request.policy.cryptosuite,
            nonce: witness.request.nonce,
        };
        witness.request.policy.signature_mode = SignatureMode::Revealed;
        let listed = auth::request_digest(&witness.request).unwrap();
        witness.request = request.guest_request(&disclosed).unwrap();
        let mut answer = AnswerPresentation {
            presentation: fixture::fake_receipt([0; 8], vec![]),
            signatures: Some(vec![std::mem::take(
                &mut witness.dataset.credentials[0].signature,
            )]),
        };
        let journal = auth::evaluate(&witness).unwrap();
        assert_ne!(journal.request_digest, listed);
        let mut nonces = fixture::CountingNonces::default();
        let guest = AcceptedGuest {
            artifact: Vec::new(),
            image_id: [0; 8],
        };
        assert!(
            request
                .verify_with_artifact(&answer, &disclosed, &mut nonces, &guest, |_| panic!(
                    "invalid receipt"
                ))
                .is_err()
        );
        let mut extra = disclosed.clone();
        let mut unused = extra[0].clone();
        unused.verification_method = fixture::OTHER_VM.into();
        extra.push(unused);
        witness.request = request.guest_request(&extra).unwrap();
        let extra_journal = auth::evaluate(&witness).unwrap();
        assert_eq!(
            request.verify(
                &answer,
                &extra,
                &mut nonces,
                [0; 8],
                |_| panic!("unused issuer"),
                |_, _| Ok(extra_journal)
            ),
            Err(Error("unused open issuer"))
        );
        let mut run =
            |answer: &AnswerPresentation, keys: &[AuthorizedKey], decision: Option<bool>| {
                request.verify(
                    answer,
                    keys,
                    &mut nonces,
                    [0; 8],
                    |used| {
                        assert_eq!(used, [&disclosed[0]]);
                        decision.expect("decision only after receipt binding and signature checks")
                    },
                    |_, _| Ok(journal.clone()),
                )
            };
        assert!(run(&answer, &[], None).is_err());
        let mut changed = disclosed.clone();
        changed[0].issuer = fixture::OTHER_ISSUER.into();
        assert!(run(&answer, &changed, None).is_err());
        let signatures = answer.signatures.take();
        assert!(run(&answer, &disclosed, None).is_err());
        answer.signatures = Some(vec![vec![0; 64]]);
        assert!(run(&answer, &disclosed, None).is_err());
        answer.signatures = signatures;
        assert_eq!(
            run(&answer, &disclosed, Some(false)),
            Err(Error("open issuer decision rejected"))
        );
        assert_eq!(run(&answer, &disclosed, Some(true)), Ok(journal));
        assert_eq!(nonces.calls, 1);
        assert!(!nonces.consume(request.nonce).unwrap());
    }
}
