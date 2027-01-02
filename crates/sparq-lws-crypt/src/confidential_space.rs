//! Release of a Cloud KMS key to a workload in Google's Confidential Space, with the features
//! `attested` and `gcp-kms`.
//!
//! The launcher of the virtual machine keeps a signed token in a file of the container. It says
//! which image runs, and on what hardware. The Security Token Service exchanges it for a
//! short-lived credential if the workload identity provider accepts it, and Cloud KMS takes that
//! credential if a binding of the key names the digest of the image. No service account of the
//! operator is involved.

use std::{fmt, fs::File, io::Read as _, path::PathBuf, sync::Arc};

use async_trait::async_trait;
use zeroize::Zeroizing;

use crate::{
    attested::{AttestedRelease, Evidence, EvidenceRequest, EvidenceSource, Grant},
    gcp_kms::{bearer_token, is_resource, GcpKmsKeyProvider, GcpKmsOptions, PROVIDER_ID},
    http::{self, Failure, HttpRequest, HttpTransport, ReqwestTransport, SecretJson},
    Error, KeyContext, KeyProvider, Result,
};

const TOKEN_FILE: &str = "/run/container_launcher/attestation_verifier_claims_token";
/// The audience of the launcher's default token.
const AUDIENCE: &str = "https://sts.googleapis.com";
const EXCHANGE: &str = "https://sts.googleapis.com/v1/token";
/// Longer than any token that the launcher writes.
const MAX_TOKEN_BYTES: u64 = 64 * 1024;

/// The default attestation token of Confidential Space. The launcher writes it to a file and
/// replaces it about once an hour.
///
/// Its audience is Google's Security Token Service. It carries no nonce and no key of the
/// request, because the launcher asks for it by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LauncherToken {
    file: PathBuf,
}

impl LauncherToken {
    /// Read the token from another file than the launcher's.
    pub fn from_file(file: impl Into<PathBuf>) -> Self {
        Self { file: file.into() }
    }
}

impl Default for LauncherToken {
    fn default() -> Self {
        Self::from_file(TOKEN_FILE)
    }
}

#[async_trait]
impl EvidenceSource for LauncherToken {
    async fn evidence(&self, request: &EvidenceRequest) -> Result<Evidence> {
        if request.audience.as_deref() != Some(AUDIENCE) || request.public_key.is_some() {
            return Err(Error::AttestationUnavailable);
        }
        // A small file in memory, so this does not hold up the runtime.
        let mut token = Zeroizing::new(Vec::new());
        File::open(&self.file)
            .and_then(|file| file.take(MAX_TOKEN_BYTES).read_to_end(&mut token))
            .map_err(|_| Error::AttestationUnavailable)?;
        Ok(Evidence::new(token))
    }
}

/// Exchanges the attestation token of Confidential Space for the use of a Cloud KMS key.
///
/// Every grant is tried out: a data key is wrapped and unwrapped for a context of its own. The
/// token exchange alone does not show that the key's policy allows this image. So a digest that
/// is not allowed stops startup with [`Error::ReleaseDenied`], and one that was withdrawn stops
/// the next renewal.
///
/// The provider's id is that of [`GcpKmsKeyProvider`], so attestation can be turned on for
/// existing records. Give the workload no other way to the key, and see that nobody else has one.
pub struct ConfidentialSpaceRelease {
    options: GcpKmsOptions,
    identity_provider: String,
    evidence: Box<dyn EvidenceSource>,
    service: Arc<dyn HttpTransport>,
}

impl fmt::Debug for ConfidentialSpaceRelease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ConfidentialSpaceRelease([REDACTED])")
    }
}

impl ConfidentialSpaceRelease {
    /// Use the launcher's token and the default transport. `identity_provider` is
    /// `projects/<number>/locations/global/workloadIdentityPools/<pool>/providers/<name>`; any
    /// other form is refused with [`Error::InvalidKeyName`].
    pub fn new(options: GcpKmsOptions, identity_provider: impl Into<String>) -> Result<Self> {
        let service = Arc::new(ReqwestTransport::service(options.timeout)?);
        Self::with_parts(
            options,
            identity_provider,
            Box::new(LauncherToken::default()),
            service,
        )
    }

    /// Use another source of evidence or another transport. The transport must end TLS in this
    /// process, because tokens and data keys pass through it.
    pub fn with_parts(
        options: GcpKmsOptions,
        identity_provider: impl Into<String>,
        evidence: Box<dyn EvidenceSource>,
        service: Arc<dyn HttpTransport>,
    ) -> Result<Self> {
        options.validate()?;
        let identity_provider = identity_provider.into();
        let collections = [
            "projects",
            "locations",
            "workloadIdentityPools",
            "providers",
        ];
        if !is_resource(&identity_provider, &collections) {
            return Err(Error::InvalidKeyName);
        }
        Ok(Self {
            options,
            identity_provider,
            evidence,
            service,
        })
    }

    /// The body of a token exchange. It holds a bearer credential.
    fn exchange(&self, token: &Evidence) -> Result<Zeroizing<Vec<u8>>> {
        let token = token.as_bytes().trim_ascii();
        // A signed JWT, so nothing needs escaping.
        let word = |byte: &u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.');
        if token.is_empty() || !token.iter().all(word) {
            return Err(Error::AttestationUnavailable);
        }
        let head = format!(
            concat!(
                r#"{{"grantType":"urn:ietf:params:oauth:grant-type:token-exchange","#,
                r#""requestedTokenType":"urn:ietf:params:oauth:token-type:access_token","#,
                r#""scope":"https://www.googleapis.com/auth/cloud-platform","#,
                r#""audience":"//iam.googleapis.com/{}","#,
                r#""subjectTokenType":"urn:ietf:params:oauth:token-type:jwt","#,
                r#""subjectToken":""#,
            ),
            self.identity_provider
        );
        let mut body = Zeroizing::new(Vec::with_capacity(head.len() + token.len() + 2));
        body.extend_from_slice(head.as_bytes());
        body.extend_from_slice(token);
        body.extend_from_slice(br#""}"#);
        Ok(body)
    }
}

#[async_trait]
impl AttestedRelease for ConfidentialSpaceRelease {
    type Provider = GcpKmsKeyProvider;

    fn id(&self) -> &str {
        PROVIDER_ID
    }

    async fn establish(&self) -> Result<Grant<GcpKmsKeyProvider>> {
        let mut request = EvidenceRequest::new()?;
        request.audience = Some(AUDIENCE.to_owned());
        let body = self.exchange(&self.evidence.evidence(&request).await?)?;
        let (token, lifetime) = http::with_retries(self.options.timeout, || async {
            let response = self
                .service
                .send(HttpRequest {
                    method: "POST",
                    url: EXCHANGE.to_owned(),
                    headers: vec![("content-type".to_owned(), "application/json".to_owned())],
                    body: body.clone(),
                })
                .await
                .map_err(Failure::Transient)?;
            if response.status != 200 {
                let json = SecretJson::parse(&response.body).ok();
                let code = json.as_ref().and_then(|json| json.text("error"));
                http::log_refusal(PROVIDER_ID, "token exchange", response.status, code);
                return Err(
                    match Failure::from_status(response.status, Error::ReleaseDenied) {
                        Failure::Transient(_) => Failure::Transient(Error::ProviderUnavailable),
                        denied => denied,
                    },
                );
            }
            Ok(bearer_token(&response.body).ok_or(Error::ProviderUnavailable)?)
        })
        .await?;
        let provider = GcpKmsKeyProvider::released(
            self.options.clone(),
            Arc::new(token),
            self.service.clone(),
        )?;
        let context = KeyContext {
            pod: String::new(),
            scheme: "release-check".to_owned(),
        };
        let (_, wrapped) = provider.generate_data_key(&context).await?;
        provider.unwrap(&wrapped, &context).await?;
        Ok(Grant {
            provider: Arc::new(provider),
            lifetime,
        })
    }
}

#[cfg(test)]
mod tests;
