//! Experimental, externally unaudited issuer coverage for exact requests.
//!
//! V1 asserts that the agreed dataset includes all data needed to answer
//! this entire query within a verifier-defined scope. This includes every
//! match contributing to COUNT and every pattern under NOT EXISTS. Exact
//! request equality avoids inferring containment from predicate lists or
//! recognizing operators in query text. The issuer remains responsible for
//! the truth of that assertion. No completeness outside that scope follows.

use crate::service::{AcceptOnce, Acceptance, StoredRequest};
use crate::{Digest, Error, Result, VerifierKey};
use ed25519_dalek::{Signature, VerifyingKey};

/// Independently agreed identifiers for the registry, subject, claim set
/// and collection procedure. History is a half-open Unix seconds interval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScopeV1 {
    pub registry: Digest,
    pub subject: Digest,
    pub claim_set: Digest,
    pub collection: Digest,
    pub history_from: u64,
    pub history_until: u64,
}

/// Configure locally. The key must be authoritative for the whole scope,
/// including every contributing source in a multi-issuer request.
pub struct PolicyV1 {
    pub issuer_key: [u8; 32],
    pub scope: ScopeV1,
}

/// Detached Ed25519 signature. The signed scope and request are supplied
/// independently by the verifier. Validity uses half-open Unix seconds.
pub struct AssertionV1 {
    pub valid_from: u64,
    pub valid_until: u64,
    pub signature: [u8; 64],
}

/// Keep the basis for coverage alongside the ordinary service decision.
/// As with ordinary acceptance, inspect the answer before granting access.
pub struct AttestedV1 {
    pub acceptance: Acceptance,
    pub scope: ScopeV1,
    pub issuer_key: [u8; 32],
    pub commitment: Digest,
    pub request_digest: Digest,
}

impl PolicyV1 {
    /// Issuers must independently establish coverage of the agreed inputs
    /// for this query before signing these bytes. All fields following the
    /// version tag have fixed widths. The stored digest includes the entire
    /// query, method, profile, verifier pin, challenge and request policy.
    pub fn signing_bytes(
        &self,
        stored: &StoredRequest,
        valid_from: u64,
        valid_until: u64,
    ) -> Result<Vec<u8>> {
        self.message(stored.request(), valid_from, valid_until)
    }

    // Public callers must use a StoredRequest with a service-derived digest.
    fn message(&self, r: &crate::Request, valid_from: u64, valid_until: u64) -> Result<Vec<u8>> {
        let commitment = r.input_commitment.ok_or(Error::Commitment)?;
        let s = self.scope;
        if r.is_pq() || s.history_from >= s.history_until {
            return Err(Error::InvalidRequest);
        }
        // Require coverage throughout the service window so the existing
        // atomic clock/replay check is also the assertion time check.
        if valid_from > r.from || valid_until < r.until {
            return Err(Error::Window);
        }
        let mut bytes = b"urn:sparq:exact:query-completeness:ed25519:v1\0".to_vec();
        for id in [
            self.issuer_key,
            s.registry,
            s.subject,
            s.claim_set,
            s.collection,
            r.digest,
            commitment,
        ] {
            bytes.extend_from_slice(&id);
        }
        for time in [s.history_from, s.history_until, valid_from, valid_until] {
            bytes.extend_from_slice(&time.to_be_bytes());
        }
        Ok(bytes)
    }

    /// Require both the issuer assertion and normal proof acceptance.
    /// Check coverage first so missing coverage never consumes a challenge.
    pub fn verify(
        &self,
        stored: &StoredRequest,
        assertion: &AssertionV1,
        verifier: &VerifierKey,
        presentation: &[u8],
        domain: &str,
        store: &impl AcceptOnce,
    ) -> Result<AttestedV1> {
        let r = stored.request();
        let commitment = self.check(r, assertion)?;
        let acceptance = stored.verify(verifier, presentation, domain, store)?;
        Ok(AttestedV1 {
            acceptance,
            scope: self.scope,
            issuer_key: self.issuer_key,
            commitment,
            request_digest: r.digest,
        })
    }

    fn check(&self, r: &crate::Request, assertion: &AssertionV1) -> Result<Digest> {
        let bytes = self.message(r, assertion.valid_from, assertion.valid_until)?;
        VerifyingKey::from_bytes(&self.issuer_key)
            .map_err(|_| Error::Issuer)?
            .verify_strict(&bytes, &Signature::from_bytes(&assertion.signature))
            .map_err(|_| Error::Issuer)?;
        r.input_commitment.ok_or(Error::Commitment)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    pub(crate) fn fixture() -> (SigningKey, PolicyV1) {
        let key = SigningKey::from_bytes(&[7; 32]);
        let policy = PolicyV1 {
            issuer_key: key.verifying_key().to_bytes(),
            scope: ScopeV1 {
                registry: [1; 32],
                subject: [2; 32],
                claim_set: [3; 32],
                collection: [4; 32],
                history_from: 0,
                history_until: 1,
            },
        };
        (key, policy)
    }

    #[test]
    fn signed_coverage_requires_agreement_and_full_window() {
        let (issuer, policy) = fixture();
        let mut r = crate::tests::request([1; 32]);
        assert!(matches!(
            policy.message(&r, r.from, r.until),
            Err(Error::Commitment)
        ));
        r.input_commitment = Some([6; 32]);
        assert!(matches!(
            policy.message(&r, r.from, r.until - 1),
            Err(Error::Window)
        ));
        assert!(matches!(
            policy.message(&r, r.from + 1, r.until),
            Err(Error::Window)
        ));
        let message = policy.message(&r, r.from, r.until).unwrap();
        let assertion = AssertionV1 {
            valid_from: r.from,
            valid_until: r.until,
            signature: issuer.sign(&message).to_bytes(),
        };
        assert_eq!(policy.check(&r, &assertion).unwrap(), [6; 32]);
    }
}
