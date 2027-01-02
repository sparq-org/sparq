//! The default-off `gcp-kms` key provider: Google Cloud KMS `encrypt` and `decrypt` over a
//! service account or, with `attested`, over a credential that was released against evidence.

use std::{
    fmt,
    io::Write as _,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use async_trait::async_trait;
use aws_lc_rs::{constant_time, rand};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use tokio::time::Instant;
use zeroize::Zeroizing;

use crate::{
    http::{self, Failure, HttpRequest, HttpTransport, ReqwestTransport, SecretJson},
    Error, KeyContext, KeyProvider, Result, SecretKey, WrappedKey,
};

/// The stable `provider_id` recorded in every wrapped key this provider issues.
pub const PROVIDER_ID: &str = "gcp-kms";

const SERVICE: &str = "https://cloudkms.googleapis.com/v1/";
const METADATA_TOKEN: &str =
    "http://metadata.google.internal/computeMetadata/v1/instance/service-accounts/default/token";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
/// Ask the metadata server for another token when the last one ends this soon. It gives out the
/// same one until about then.
const TOKEN_MARGIN: Duration = Duration::from_secs(240);
const ENCRYPT: &str = "encrypt";
const DECRYPT: &str = "decrypt";

/// Settings for [`GcpKmsKeyProvider`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GcpKmsOptions {
    /// The symmetric key:
    /// `projects/<project>/locations/<location>/keyRings/<ring>/cryptoKeys/<name>`. Data keys
    /// are wrapped by its primary version, which each wrapped key names.
    pub key_name: String,
    /// The key being replaced, in the same form, or `None`. Its records stay readable and
    /// [`KeyProvider::rewrap`] moves them to `key_name`; it wraps nothing new.
    pub previous_key_name: Option<String>,
    /// Per-request timeout for both transports. One key operation, with its retries, ends
    /// within twice this.
    pub timeout: Duration,
}

impl GcpKmsOptions {
    /// Settings for `key_name`.
    pub fn new(key_name: impl Into<String>) -> Self {
        Self {
            key_name: key_name.into(),
            previous_key_name: None,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Check the key names without contacting the service. Any other form is refused with
    /// [`Error::InvalidKeyName`].
    pub fn validate(&self) -> Result<()> {
        let collections = ["projects", "locations", "keyRings", "cryptoKeys"];
        std::iter::once(&self.key_name)
            .chain(&self.previous_key_name)
            .all(|name| is_resource(name, &collections))
            .then_some(())
            .ok_or(Error::InvalidKeyName)
    }
}

/// Where the bearer token of a request comes from.
enum Credential {
    /// The metadata server, for the service account of a virtual machine or a GKE workload.
    Metadata {
        transport: Box<dyn HttpTransport>,
        token: Mutex<Option<(Arc<Zeroizing<String>>, Instant)>>,
    },
    /// One token, for as long as this provider is used.
    #[cfg(feature = "attested")]
    Released(Arc<Zeroizing<String>>),
}

/// A Google Cloud KMS key provider.
///
/// Cloud KMS has no call that makes a data key. So the provider makes one in this process and
/// wraps it with `encrypt`. The exact [`KeyContext::to_bytes`] is the additional authenticated
/// data of both calls, so a wrapped key opens only under the pod and scheme it was issued for,
/// and only somebody who may use the key can make one that opens.
///
/// A wrapped key records `provider_id` `gcp-kms`, the name of the key version the service used
/// as `kek_id`, and the ciphertext as the service returned it. `unwrap` refuses another provider
/// id with [`Error::WrongProvider`], and a key id that is not a version of the configured or
/// previous key with [`Error::WrongKek`].
///
/// A new primary version applies to new data keys at once and leaves older records under their
/// own version. `rewrap` unwraps a data key and wraps it again, so the record names the version
/// that is primary now. It returns the new record only once that gives the same data key back,
/// and the old one if nothing changed.
///
/// Each answer is compared with the checksums that the service sends. A mismatch is tried again
/// like a lost connection, so a data key that was damaged on the way is never used.
pub struct GcpKmsKeyProvider {
    options: GcpKmsOptions,
    credential: Credential,
    service: Arc<dyn HttpTransport>,
}

impl fmt::Debug for GcpKmsKeyProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GcpKmsKeyProvider([REDACTED])")
    }
}

impl GcpKmsKeyProvider {
    /// Build a provider over the default `reqwest` transports, for the service account that the
    /// metadata server names.
    pub fn new(options: GcpKmsOptions) -> Result<Self> {
        let timeout = options.timeout;
        Self::with_transports(
            options,
            Arc::new(ReqwestTransport::service(timeout)?),
            Box::new(ReqwestTransport::metadata(timeout)?),
        )
    }

    /// Build a provider over caller-supplied transports, for a deployment that routes Cloud KMS
    /// through its own client, and for offline contract tests.
    pub fn with_transports(
        options: GcpKmsOptions,
        service: Arc<dyn HttpTransport>,
        metadata: Box<dyn HttpTransport>,
    ) -> Result<Self> {
        let credential = Credential::Metadata {
            transport: metadata,
            token: Mutex::default(),
        };
        Self::build(options, credential, service)
    }

    /// A provider that uses `token` only.
    #[cfg(feature = "attested")]
    pub(crate) fn released(
        options: GcpKmsOptions,
        token: Arc<Zeroizing<String>>,
        service: Arc<dyn HttpTransport>,
    ) -> Result<Self> {
        Self::build(options, Credential::Released(token), service)
    }

    fn build(
        options: GcpKmsOptions,
        credential: Credential,
        service: Arc<dyn HttpTransport>,
    ) -> Result<Self> {
        options.validate()?;
        Ok(Self {
            options,
            credential,
            service,
        })
    }

    /// The configured key that issued a record.
    fn key_for(&self, wrapped: &WrappedKey) -> Result<&str> {
        if wrapped.provider_id != PROVIDER_ID {
            return Err(Error::WrongProvider);
        }
        std::iter::once(&self.options.key_name)
            .chain(&self.options.previous_key_name)
            .find(|key| is_version_of(&wrapped.kek_id, key))
            .map(String::as_str)
            .ok_or(Error::WrongKek)
    }

    /// Wrap a data key for `context` under the primary version of the active key.
    async fn wrap(&self, key: &SecretKey, context: &KeyContext) -> Result<WrappedKey> {
        let context = context.to_bytes()?;
        self.call(&self.options.key_name, ENCRYPT, || {
            let sums = (crc32c(key.as_bytes()), crc32c(&context));
            let body = body(&[
                ("plaintext", Value::Bytes(key.as_bytes())),
                ("plaintextCrc32c", Value::Checksum(sums.0)),
                ("additionalAuthenticatedData", Value::Bytes(&context)),
                ("additionalAuthenticatedDataCrc32c", Value::Checksum(sums.1)),
            ]);
            (body, |answer: &SecretJson| self.wrapped(answer))
        })
        .await
    }

    /// Read the answer to `encrypt`.
    fn wrapped(&self, answer: &SecretJson) -> std::result::Result<WrappedKey, Failure> {
        let version = answer.text("name").ok_or(Error::ProviderUnavailable)?;
        // A wrong answer must not install a key id that this provider would later trust.
        if !is_version_of(version, &self.options.key_name) {
            return Err(Error::WrongKek.into());
        }
        let verified = [
            "verifiedPlaintextCrc32c",
            "verifiedAdditionalAuthenticatedDataCrc32c",
        ]
        .iter()
        .all(|field| answer.get(field).and_then(|value| value.as_bool()) == Some(true));
        if !verified {
            return Err(Failure::Transient(Error::ProviderUnavailable));
        }
        let ciphertext = checked(answer, "ciphertext", "ciphertextCrc32c")?;
        if ciphertext.is_empty() {
            return Err(Error::MalformedInput.into());
        }
        Ok(WrappedKey {
            provider_id: PROVIDER_ID.to_owned(),
            kek_id: version.to_owned(),
            bytes: ciphertext.to_vec(),
        })
    }

    /// One operation on `key`, with retries. `request` gives the body and reads the answer.
    async fn call<T, R>(
        &self,
        key: &str,
        operation: &'static str,
        request: impl Fn() -> (Zeroizing<Vec<u8>>, R),
    ) -> Result<T>
    where
        R: FnOnce(&SecretJson) -> std::result::Result<T, Failure>,
    {
        http::with_retries(self.options.timeout, || async {
            let (body, read) = request();
            read(&self.call_once(key, operation, body).await?)
        })
        .await
    }

    async fn call_once(
        &self,
        key: &str,
        operation: &'static str,
        body: Zeroizing<Vec<u8>>,
    ) -> std::result::Result<SecretJson, Failure> {
        let token = self.token().await?;
        let response = self
            .service
            .send(HttpRequest {
                method: "POST",
                url: format!("{SERVICE}{key}:{operation}"),
                headers: vec![
                    ("authorization".to_owned(), format!("Bearer {}", token.as_str())),
                    ("content-type".to_owned(), "application/json".to_owned()),
                ],
                body,
            })
            .await
            .map_err(Failure::Transient)?;
        let json = SecretJson::parse(&response.body);
        if response.status != 200 {
            let code = json
                .as_ref()
                .ok()
                .and_then(|json| json.get("error")?.get("status")?.as_str());
            http::log_refusal(PROVIDER_ID, operation, response.status, code);
            return Err(match (response.status, code) {
                // Another context or a changed ciphertext. A disabled key version is a 400 too,
                // but with another code, and must not be reported as tampering.
                (400, Some("INVALID_ARGUMENT")) if operation == DECRYPT => {
                    Error::AuthenticationFailed.into()
                }
                (401 | 403, _) => self.credential.refused().into(),
                (status, _) => Failure::from_status(status, Error::ProviderUnavailable),
            });
        }
        Ok(json?)
    }

    async fn token(&self) -> std::result::Result<Arc<Zeroizing<String>>, Failure> {
        let (transport, cache) = match &self.credential {
            #[cfg(feature = "attested")]
            Credential::Released(token) => return Ok(token.clone()),
            Credential::Metadata { transport, token } => (transport, token),
        };
        let asked = Instant::now();
        let cached = cache.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some((token, _)) = cached.filter(|(_, ends)| *ends > asked + TOKEN_MARGIN) {
            return Ok(token);
        }
        let response = transport
            .send(HttpRequest {
                method: "GET",
                url: METADATA_TOKEN.to_owned(),
                headers: vec![("metadata-flavor".to_owned(), "Google".to_owned())],
                body: Zeroizing::default(),
            })
            .await
            .map_err(|_| Failure::Transient(Error::CredentialsUnavailable))?;
        if response.status != 200 {
            http::log_refusal(PROVIDER_ID, "token", response.status, None);
            return Err(Failure::from_status(
                response.status,
                Error::CredentialsUnavailable,
            ));
        }
        let (token, lifetime) =
            bearer_token(&response.body).ok_or(Error::CredentialsUnavailable)?;
        let token = Arc::new(token);
        if let Some(ends) = asked.checked_add(lifetime) {
            *cache.lock().unwrap_or_else(PoisonError::into_inner) = Some((token.clone(), ends));
        }
        Ok(token)
    }
}

impl Credential {
    /// What it means that Cloud KMS refuses this credential.
    fn refused(&self) -> Error {
        match self {
            Self::Metadata { .. } => Error::ProviderUnavailable,
            #[cfg(feature = "attested")]
            Self::Released(_) => Error::ReleaseDenied,
        }
    }
}

#[async_trait]
impl KeyProvider for GcpKmsKeyProvider {
    fn id(&self) -> &str {
        PROVIDER_ID
    }

    async fn generate_data_key(&self, context: &KeyContext) -> Result<(SecretKey, WrappedKey)> {
        let mut key = SecretKey::from_bytes([0; 32]);
        rand::fill(key.0.as_mut()).map_err(|_| Error::ProviderUnavailable)?;
        let wrapped = self.wrap(&key, context).await?;
        Ok((key, wrapped))
    }

    async fn unwrap(&self, wrapped: &WrappedKey, context: &KeyContext) -> Result<SecretKey> {
        let key = self.key_for(wrapped)?;
        if wrapped.bytes.is_empty() {
            return Err(Error::MalformedInput);
        }
        let context = context.to_bytes()?;
        // The service finds the version in the ciphertext and takes only the key in the URL.
        self.call(key, DECRYPT, || {
            let body = body(&[
                ("ciphertext", Value::Bytes(&wrapped.bytes)),
                ("additionalAuthenticatedData", Value::Bytes(&context)),
            ]);
            (body, |answer: &SecretJson| {
                let plaintext = checked(answer, "plaintext", "plaintextCrc32c")?;
                if plaintext.len() != 32 {
                    return Err(Error::MalformedInput.into());
                }
                let mut key = SecretKey::from_bytes([0; 32]);
                key.0.copy_from_slice(&plaintext);
                Ok(key)
            })
        })
        .await
    }

    fn check_kek(&self, wrapped: &WrappedKey) -> Result<()> {
        self.key_for(wrapped).map(|_| ())
    }

    async fn rewrap(&self, wrapped: &WrappedKey, context: &KeyContext) -> Result<WrappedKey> {
        let key = self.unwrap(wrapped, context).await?;
        // Only the service knows which version is primary, so the answer decides.
        let new = self.wrap(&key, context).await?;
        if new.kek_id == wrapped.kek_id {
            return Ok(wrapped.clone());
        }
        // The caller replaces the only record of this key, so it must be readable.
        let reread = self.unwrap(&new, context).await?;
        constant_time::verify_slices_are_equal(reread.as_bytes(), key.as_bytes())
            .map_err(|_| Error::AuthenticationFailed)?;
        Ok(new)
    }
}

/// Read a token answer. Its lifetime is relative, so this machine's clock does not matter.
pub(crate) fn bearer_token(answer: &[u8]) -> Option<(Zeroizing<String>, Duration)> {
    let json = SecretJson::parse(answer).ok()?;
    let token = json
        .text("access_token")
        .filter(|token| !token.is_empty())?;
    let seconds = json.get("expires_in")?.as_u64()?;
    Some((
        Zeroizing::new(token.to_owned()),
        Duration::from_secs(seconds),
    ))
}

/// Whether `name` is `<collection>/<id>/…` for exactly these collections. It becomes the path
/// of a request, so an id has no separator, escape, query or dot segment.
pub(crate) fn is_resource(name: &str, collections: &[&str]) -> bool {
    let mut parts = name.split('/');
    collections.iter().all(|collection| {
        parts.next() == Some(*collection)
            && parts.next().is_some_and(|id| {
                id.starts_with(|first: char| first.is_ascii_alphanumeric())
                    && id.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':')
                    })
            })
    }) && parts.next().is_none()
}

/// Whether `name` is a version of `key`. Versions are numbered.
fn is_version_of(name: &str, key: &str) -> bool {
    name.strip_prefix(key)
        .and_then(|rest| rest.strip_prefix("/cryptoKeyVersions/"))
        .is_some_and(|version| {
            !version.is_empty() && version.bytes().all(|byte| byte.is_ascii_digit())
        })
}

/// A value of a request to the service.
enum Value<'a> {
    Bytes(&'a [u8]),
    /// A 64-bit number, which this JSON has as a string.
    Checksum(u32),
}

/// Encode one request. A value can be a data key, so the body is sized up front and is the only
/// buffer that holds it. Nothing needs escaping.
fn body(fields: &[(&str, Value<'_>)]) -> Zeroizing<Vec<u8>> {
    let length = |value: &Value<'_>| match value {
        Value::Bytes(bytes) => bytes.len().div_ceil(3) * 4,
        Value::Checksum(_) => 10,
    };
    let sizes = fields
        .iter()
        .map(|(name, value)| name.len() + length(value));
    let mut body = Zeroizing::new(Vec::with_capacity(
        sizes.map(|size| size + 6).sum::<usize>() + 2,
    ));
    for (name, value) in fields {
        let before = if body.is_empty() { b"{\"" } else { b",\"" };
        body.extend_from_slice(before);
        body.extend_from_slice(name.as_bytes());
        body.extend_from_slice(b"\":\"");
        match value {
            Value::Bytes(bytes) => {
                let start = body.len();
                body.resize(start + length(value), 0);
                BASE64
                    .encode_slice(bytes, &mut body[start..])
                    .expect("padded base64 has this length");
            }
            Value::Checksum(sum) => write!(*body, "{sum}").expect("a vector takes every write"),
        }
        body.push(b'"');
    }
    body.push(b'}');
    body
}

/// The decoded bytes in `field` if they have the checksum in `sum`.
fn checked(
    answer: &SecretJson,
    field: &str,
    sum: &str,
) -> std::result::Result<Zeroizing<Vec<u8>>, Failure> {
    let text = answer.text(field).ok_or(Error::ProviderUnavailable)?;
    let bytes = http::decode(&BASE64, text)?;
    let sum = answer.text(sum).and_then(|sum| sum.parse().ok());
    if sum != Some(crc32c(&bytes)) {
        return Err(Failure::Transient(Error::ProviderUnavailable));
    }
    Ok(bytes)
}

/// CRC-32C (Castagnoli). The inputs are short.
fn crc32c(bytes: &[u8]) -> u32 {
    let shift = |sum: u32, _| (sum >> 1) ^ (0x82f6_3b78 & (sum & 1).wrapping_neg());
    !bytes.iter().fold(u32::MAX, |sum, byte| {
        (0..8).fold(sum ^ u32::from(*byte), shift)
    })
}

#[cfg(test)]
pub(crate) mod tests;
