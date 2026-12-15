//! The default-off `azure-kv` key provider: Azure Key Vault / Managed HSM
//! `wrapKey` and `unwrapKey` over a managed identity.

use std::{
    fmt,
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use aws_lc_rs::{constant_time, digest, rand};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as BASE64URL, Engine};
use zeroize::Zeroizing;

use crate::{
    http::{HttpRequest, HttpTransport, ReqwestTransport},
    wire, Error, KeyContext, KeyProvider, Result, SecretKey, WrappedKey,
};

/// The stable `provider_id` recorded in every wrapped key this provider issues.
pub const PROVIDER_ID: &str = "azure-kv";

/// The Key Vault / Managed HSM data-plane API version this provider speaks.
pub const API_VERSION: &str = "7.4";

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
/// Refresh the managed-identity token this far before it expires.
const TOKEN_SKEW: u64 = 300;
const CONTEXT_COMMITMENT: usize = 32;

/// The key-wrapping algorithms this provider accepts.
///
/// Both carry integrity: RSA-OAEP-256 rejects a malformed padding block and
/// AES key wrap has its own integrity check, so the pod commitment sealed
/// alongside the data key cannot be altered without the key-encryption key.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WrapAlgorithm {
    /// `RSA-OAEP-256`, for a software or HSM-backed RSA key.
    RsaOaep256,
    /// `A256KW`, for a 256-bit AES key on Managed HSM.
    A256Kw,
}

impl WrapAlgorithm {
    /// The JOSE algorithm identifier sent in the request and recorded in the
    /// wrapped key, so a vault that later holds both key kinds stays readable.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RsaOaep256 => "RSA-OAEP-256",
            Self::A256Kw => "A256KW",
        }
    }

    /// Parse an accepted algorithm identifier. Any other value is refused, so a
    /// stored record cannot name an algorithm this provider has not vetted.
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "RSA-OAEP-256" => Ok(Self::RsaOaep256),
            "A256KW" => Ok(Self::A256Kw),
            _ => Err(Error::MalformedInput),
        }
    }
}

/// How the provider obtains a Key Vault data-plane access token.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum AzureIdentitySource {
    /// The Azure instance metadata identity endpoint (virtual machines, AKS).
    InstanceMetadata,
    /// The per-app identity endpoint and header (App Service, Container Apps,
    /// Azure Functions), already read from `IDENTITY_ENDPOINT`/`IDENTITY_HEADER`.
    AppService {
        /// Absolute token endpoint.
        endpoint: String,
        /// Value for the `x-identity-header` header.
        header: String,
    },
}

/// Settings for [`AzureKeyVaultKeyProvider`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AzureKeyVaultOptions {
    /// `https://<vault-host>/keys/<name>`, with an optional trailing version.
    /// Only the vault host and key name are pinned: the exact version is read
    /// from the `wrapKey` response and recorded in the wrapped key, so a key
    /// rotation in the vault leaves older wrapped keys unwrappable.
    pub key_url: String,
    /// The wrapping algorithm used for new data keys.
    pub algorithm: WrapAlgorithm,
    /// Optional user-assigned managed-identity client id.
    pub client_id: Option<String>,
    /// Per-request timeout for both transports.
    pub timeout: Duration,
}

impl AzureKeyVaultOptions {
    /// Settings for `key_url`, wrapping new data keys with `algorithm`.
    pub fn new(key_url: impl Into<String>, algorithm: WrapAlgorithm) -> Self {
        Self {
            key_url: key_url.into(),
            algorithm,
            client_id: None,
            timeout: DEFAULT_TIMEOUT,
        }
    }
}

/// An Azure Key Vault / Managed HSM key provider: `wrapKey` and `unwrapKey` over
/// a managed identity.
///
/// Key Vault's wrap operations take no additional authenticated data, so the pod
/// binding cannot ride on the vault call. Instead the provider wraps
/// `SHA-256(KeyContext::to_bytes()) || data key` as one 64-byte block and
/// verifies the commitment in constant time after unwrapping. Because both
/// accepted algorithms are integrity-protected, an attacker who cannot use the
/// vault key cannot substitute a commitment, and a data key presented under
/// another pod's context fails closed with [`Error::AuthenticationFailed`].
///
/// A wrapped key records `provider_id` `azure-kv`, the versioned key id the vault
/// returned as `kek_id`, and `LP(alg) || LP(ciphertext)` as its payload, where `LP`
/// is a big-endian `u32` byte length followed by the bytes. `unwrap` refuses
/// another provider id with [`Error::WrongProvider`], a key id outside the
/// configured vault and key — or one naming no version — with
/// [`Error::WrongKek`], and any algorithm outside [`WrapAlgorithm`] with
/// [`Error::MalformedInput`].
pub struct AzureKeyVaultKeyProvider {
    options: AzureKeyVaultOptions,
    prefix: String,
    resource: &'static str,
    source: AzureIdentitySource,
    service: Box<dyn HttpTransport>,
    metadata: Box<dyn HttpTransport>,
    token: Mutex<Option<(String, u64)>>,
    clock: Option<u64>,
}

impl fmt::Debug for AzureKeyVaultKeyProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AzureKeyVaultKeyProvider([REDACTED])")
    }
}

impl AzureKeyVaultKeyProvider {
    /// Build a provider over the default `reqwest` transports, reading the
    /// identity source from `IDENTITY_ENDPOINT`/`IDENTITY_HEADER` when both are
    /// set and falling back to the instance metadata identity endpoint.
    pub fn from_env(options: AzureKeyVaultOptions) -> Result<Self> {
        let source = identity_source_from_env(|key| std::env::var(key).ok());
        let timeout = options.timeout;
        Self::with_transports(
            options,
            source,
            Box::new(ReqwestTransport::service(timeout)?),
            Box::new(ReqwestTransport::metadata(timeout)?),
        )
    }

    /// Build a provider over caller-supplied transports, for a deployment that
    /// routes the vault through its own client, and for offline contract tests.
    pub fn with_transports(
        mut options: AzureKeyVaultOptions,
        source: AzureIdentitySource,
        service: Box<dyn HttpTransport>,
        metadata: Box<dyn HttpTransport>,
    ) -> Result<Self> {
        let (prefix, host, key_url) = key_prefix(&options.key_url)?;
        // The vault answers with a lowercase host, so request and compare with the
        // same spelling whatever case the configuration used.
        options.key_url = key_url;
        let resource = if host
            .trim_end_matches('.')
            .ends_with(".managedhsm.azure.net")
        {
            "https://managedhsm.azure.net"
        } else {
            "https://vault.azure.net"
        };
        Ok(Self {
            options,
            prefix,
            resource,
            source,
            service,
            metadata,
            token: Mutex::new(None),
            clock: None,
        })
    }

    #[cfg(test)]
    pub(crate) fn with_fixed_time(mut self, unix_seconds: u64) -> Self {
        self.clock = Some(unix_seconds);
        self
    }

    fn now(&self) -> Result<u64> {
        match self.clock {
            Some(fixed) => Ok(fixed),
            None => SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|since| since.as_secs())
                .map_err(|_| Error::ProviderUnavailable),
        }
    }

    async fn token(&self) -> Result<String> {
        let now = self.now()?;
        if let Some((token, expiry)) = self.token.lock().ok().and_then(|slot| slot.clone()) {
            if expiry > now.saturating_add(TOKEN_SKEW) {
                return Ok(token);
            }
        }
        let mut url = match &self.source {
            AzureIdentitySource::InstanceMetadata => format!(
                "http://169.254.169.254/metadata/identity/oauth2/token?api-version=2018-02-01&resource={}",
                encode_query(self.resource)
            ),
            AzureIdentitySource::AppService { endpoint, .. } => format!(
                "{}?api-version=2019-08-01&resource={}",
                endpoint,
                encode_query(self.resource)
            ),
        };
        if let Some(client_id) = &self.options.client_id {
            url.push_str("&client_id=");
            url.push_str(&encode_query(client_id));
        }
        let headers = match &self.source {
            AzureIdentitySource::InstanceMetadata => {
                vec![("metadata".to_owned(), "true".to_owned())]
            }
            AzureIdentitySource::AppService { header, .. } => {
                vec![("x-identity-header".to_owned(), header.clone())]
            }
        };
        let response = self
            .metadata
            .send(HttpRequest {
                method: "GET",
                url,
                headers,
                body: Vec::new(),
            })
            .await?;
        if response.status != 200 {
            return Err(Error::ProviderUnavailable);
        }
        let json: serde_json::Value =
            serde_json::from_slice(&response.body).map_err(|_| Error::ProviderUnavailable)?;
        let token = json
            .get("access_token")
            .and_then(|value| value.as_str())
            .filter(|value| !value.is_empty())
            .ok_or(Error::ProviderUnavailable)?
            .to_owned();
        // `expires_on` is a Unix timestamp, rendered as a string by the metadata
        // endpoint and as a number by some runtimes. An unreadable value is
        // treated as already expired, so the token is fetched again next time.
        let expiry = json
            .get("expires_on")
            .and_then(|value| {
                value
                    .as_u64()
                    .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
            })
            .unwrap_or(0);
        if let Ok(mut slot) = self.token.lock() {
            *slot = Some((token.clone(), expiry));
        }
        Ok(token)
    }

    async fn vault(&self, key_url: &str, operation: &str, body: Vec<u8>) -> Result<Vec<u8>> {
        let token = self.token().await?;
        let response = self
            .service
            .send(HttpRequest {
                method: "POST",
                url: format!(
                    "{}/{}?api-version={}",
                    key_url.trim_end_matches('/'),
                    operation,
                    API_VERSION
                ),
                headers: vec![
                    ("authorization".to_owned(), format!("Bearer {}", token)),
                    ("content-type".to_owned(), "application/json".to_owned()),
                    ("accept".to_owned(), "application/json".to_owned()),
                ],
                body,
            })
            .await?;
        if response.status != 200 {
            // A vault that cannot decrypt the block answers 400; 401/403/404 and
            // 429 are identity, policy or throttling faults, which must not be
            // reported as a tampering signal.
            return Err(if response.status == 400 {
                Error::AuthenticationFailed
            } else {
                Error::ProviderUnavailable
            });
        }
        Ok(response.body)
    }
}

#[async_trait]
impl KeyProvider for AzureKeyVaultKeyProvider {
    fn id(&self) -> &str {
        PROVIDER_ID
    }

    async fn generate_data_key(&self, context: &KeyContext) -> Result<(SecretKey, WrappedKey)> {
        let mut key = SecretKey::from_bytes([0; 32]);
        rand::fill(key.0.as_mut()).map_err(|_| Error::ProviderUnavailable)?;
        let mut block = Zeroizing::new(commitment(context)?.to_vec());
        block.extend_from_slice(key.as_bytes());
        let request = serde_json::to_vec(&serde_json::json!({
            "alg": self.options.algorithm.as_str(),
            "value": BASE64URL.encode(block.as_slice()),
        }))
        .map_err(|_| Error::ProviderUnavailable)?;
        let json: serde_json::Value =
            serde_json::from_slice(&self.vault(&self.options.key_url, "wrapkey", request).await?)
                .map_err(|_| Error::ProviderUnavailable)?;
        let kid = json
            .get("kid")
            .and_then(|value| value.as_str())
            .ok_or(Error::ProviderUnavailable)?;
        // Pin the answer to the configured vault and key: a redirected or spoofed
        // response must not install a key id this provider would later trust.
        if !kid.starts_with(&self.prefix) || kid.len() == self.prefix.len() {
            return Err(Error::WrongKek);
        }
        let value = json
            .get("value")
            .and_then(|value| value.as_str())
            .ok_or(Error::ProviderUnavailable)?;
        let ciphertext = BASE64URL
            .decode(value)
            .map_err(|_| Error::ProviderUnavailable)?;
        if ciphertext.is_empty() {
            return Err(Error::MalformedInput);
        }
        let mut bytes = Vec::new();
        wire::push_field(&mut bytes, self.options.algorithm.as_str().as_bytes())?;
        wire::push_field(&mut bytes, &ciphertext)?;
        Ok((
            key,
            WrappedKey {
                provider_id: PROVIDER_ID.to_owned(),
                kek_id: kid.to_owned(),
                bytes,
            },
        ))
    }

    async fn unwrap(&self, wrapped: &WrappedKey, context: &KeyContext) -> Result<SecretKey> {
        if wrapped.provider_id != PROVIDER_ID {
            return Err(Error::WrongProvider);
        }
        if !wrapped.kek_id.starts_with(&self.prefix) || wrapped.kek_id.len() == self.prefix.len() {
            return Err(Error::WrongKek);
        }
        let mut payload = wrapped.bytes.as_slice();
        let algorithm = WrapAlgorithm::parse(
            std::str::from_utf8(wire::field(&mut payload)?).map_err(|_| Error::MalformedInput)?,
        )?;
        let ciphertext = wire::field(&mut payload)?;
        if !payload.is_empty() || ciphertext.is_empty() {
            return Err(Error::MalformedInput);
        }
        let request = serde_json::to_vec(&serde_json::json!({
            "alg": algorithm.as_str(),
            "value": BASE64URL.encode(ciphertext),
        }))
        .map_err(|_| Error::ProviderUnavailable)?;
        let json: serde_json::Value =
            serde_json::from_slice(&self.vault(&wrapped.kek_id, "unwrapkey", request).await?)
                .map_err(|_| Error::ProviderUnavailable)?;
        let value = json
            .get("value")
            .and_then(|value| value.as_str())
            .ok_or(Error::ProviderUnavailable)?;
        let block = Zeroizing::new(
            BASE64URL
                .decode(value)
                .map_err(|_| Error::ProviderUnavailable)?,
        );
        if block.len() != CONTEXT_COMMITMENT + 32 {
            return Err(Error::MalformedInput);
        }
        constant_time::verify_slices_are_equal(&block[..CONTEXT_COMMITMENT], &commitment(context)?)
            .map_err(|_| Error::AuthenticationFailed)?;
        let mut key = SecretKey::from_bytes([0; 32]);
        key.0.copy_from_slice(&block[CONTEXT_COMMITMENT..]);
        Ok(key)
    }
}

/// Read the identity source from an environment lookup.
pub(crate) fn identity_source_from_env(
    mut var: impl FnMut(&str) -> Option<String>,
) -> AzureIdentitySource {
    let present = |value: Option<String>| value.filter(|value| !value.trim().is_empty());
    match (
        present(var("IDENTITY_ENDPOINT")),
        present(var("IDENTITY_HEADER")),
    ) {
        (Some(endpoint), Some(header)) => AzureIdentitySource::AppService { endpoint, header },
        _ => AzureIdentitySource::InstanceMetadata,
    }
}

/// Domain-separated commitment to the exact canonical key context.
fn commitment(context: &KeyContext) -> Result<[u8; CONTEXT_COMMITMENT]> {
    let mut hash = digest::Context::new(&digest::SHA256);
    hash.update(b"sparq-lws-crypt/azure-kv-context/v1\0");
    hash.update(&context.to_bytes()?);
    let mut out = [0; CONTEXT_COMMITMENT];
    out.copy_from_slice(hash.finish().as_ref());
    Ok(out)
}

/// Split `https://<host>/keys/<name>[/<version>]` into the `…/keys/<name>/` prefix
/// every acceptable key id must carry, the vault host, and the request URL with its
/// host lowercased.
fn key_prefix(key_url: &str) -> Result<(String, String, String)> {
    let rest = key_url
        .strip_prefix("https://")
        .ok_or(Error::MalformedInput)?;
    let (host, path) = rest.split_once('/').ok_or(Error::MalformedInput)?;
    if host.is_empty() || host.contains('@') {
        return Err(Error::MalformedInput);
    }
    let mut segments = path.split('/');
    if segments.next() != Some("keys") {
        return Err(Error::MalformedInput);
    }
    let name = segments.next().filter(|name| !name.is_empty());
    let name = name.ok_or(Error::MalformedInput)?;
    // At most one further segment (the version), and nothing else.
    if segments.next().is_some_and(|version| version.is_empty())
        || segments.next().is_some()
        || key_url.contains('?')
        || key_url.contains('#')
    {
        return Err(Error::MalformedInput);
    }
    let host = host.to_ascii_lowercase();
    let request = match path.split('/').nth(2).filter(|version| !version.is_empty()) {
        Some(version) => format!("https://{}/keys/{}/{}", host, name, version),
        None => format!("https://{}/keys/{}", host, name),
    };
    Ok((format!("https://{}/keys/{}/", host, name), host, request))
}

/// Percent-encode a query-parameter value, keeping the unreserved set.
fn encode_query(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{:02X}", byte),
        })
        .collect()
}

#[cfg(test)]
mod tests;
