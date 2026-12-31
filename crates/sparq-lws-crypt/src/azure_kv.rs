//! The default-off `azure-kv` key provider: Azure Key Vault / Managed HSM
//! `wrapKey` and `unwrapKey` over a managed identity.

use std::{
    collections::HashMap,
    fmt,
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use aws_lc_rs::{constant_time, digest, rand};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as BASE64URL, Engine};
use zeroize::Zeroizing;

use crate::{
    http::{self, Failure, HttpRequest, HttpTransport, ReqwestTransport, SecretJson},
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
const WRAP: &str = "wrapkey";
const UNWRAP: &str = "unwrapkey";

/// The key-wrapping algorithms this provider accepts.
///
/// Both keep the data key confidential and make a genuine wrapped key usable only
/// under the pod and scheme it was issued for. They differ in who can create one:
///
/// - `A256KW` needs the secret key-encryption key to wrap, so a wrapped key that
///   unwraps was made by a holder of that key. Its integrity check is part of
///   the algorithm.
/// - `RSA-OAEP-256` is public-key encryption. Its padding check detects
///   corruption, but anyone who holds the RSA **public** key can wrap a data key
///   of their own choosing with a valid commitment. It does not authenticate a
///   wrapped key against someone who can also write the index.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WrapAlgorithm {
    /// `RSA-OAEP-256`, for a software or HSM-backed RSA key. Confidentiality and
    /// context binding only, as described above.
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
#[derive(Clone, PartialEq, Eq)]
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

// The identity header is the secret that authorizes a token request.
impl fmt::Debug for AzureIdentitySource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InstanceMetadata => "InstanceMetadata",
            Self::AppService { .. } => "AppService([REDACTED])",
        })
    }
}

/// Settings for [`AzureKeyVaultKeyProvider`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AzureKeyVaultOptions {
    /// `https://<vault-host>/keys/<name>`, with an optional trailing version.
    /// Only the vault host and key name are pinned: the exact version is read
    /// from the `wrapKey` response and recorded in the wrapped key, so a key
    /// rotation in the vault leaves older wrapped keys unwrappable.
    pub key_url: String,
    /// The key being replaced, in the same form, or `None`. It may be in another vault
    /// or Managed HSM. Its records stay readable and [`KeyProvider::rewrap`] moves them
    /// to `key_url`; it wraps nothing new.
    pub previous_key_url: Option<String>,
    /// The wrapping algorithm used for new data keys.
    pub algorithm: WrapAlgorithm,
    /// Client id of a user-assigned managed identity. Left unset,
    /// [`AzureKeyVaultKeyProvider::from_env`] takes it from `AZURE_CLIENT_ID`.
    pub client_id: Option<String>,
    /// Per-request timeout for both transports. One key operation, with its retries,
    /// ends within twice this.
    pub timeout: Duration,
}

impl AzureKeyVaultOptions {
    /// Settings for `key_url`, wrapping new data keys with `algorithm`.
    pub fn new(key_url: impl Into<String>, algorithm: WrapAlgorithm) -> Self {
        Self {
            key_url: key_url.into(),
            previous_key_url: None,
            algorithm,
            client_id: None,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Check the key URLs without contacting a vault. Anything but
    /// `https://<vault-host>/keys/<name>[/<version>]` is refused with
    /// [`Error::InvalidEndpoint`].
    pub fn validate(&self) -> Result<()> {
        std::iter::once(&self.key_url)
            .chain(&self.previous_key_url)
            .try_for_each(|url| VaultKey::parse(url).map(|_| ()))
    }
}

/// One configured key: its request URL, the prefix of its versioned key ids, and the
/// token audience of the service that holds it.
struct VaultKey {
    url: String,
    prefix: String,
    resource: &'static str,
}

impl VaultKey {
    fn parse(key_url: &str) -> Result<Self> {
        let (prefix, host, url) = key_prefix(key_url)?;
        let resource = if host
            .trim_end_matches('.')
            .ends_with(".managedhsm.azure.net")
        {
            "https://managedhsm.azure.net"
        } else {
            "https://vault.azure.net"
        };
        Ok(Self {
            url,
            prefix,
            resource,
        })
    }

    /// Whether `key_id` is this vault and key followed by one version segment. The
    /// id becomes a request path, so a separator, dot segment, escape or query in
    /// it could reach another key or another operation.
    fn names(&self, key_id: &str) -> bool {
        key_id.strip_prefix(&self.prefix).is_some_and(is_version)
    }
}

/// An Azure Key Vault / Managed HSM key provider: `wrapKey` and `unwrapKey` over
/// a managed identity.
///
/// Key Vault's wrap operations take no additional authenticated data, so the pod
/// binding cannot ride on the vault call. Instead the provider wraps
/// `SHA-256(KeyContext::to_bytes()) || data key` as one 64-byte block and
/// verifies the commitment in constant time after unwrapping, so a wrapped key
/// this provider issued fails closed with [`Error::AuthenticationFailed`] under
/// any other pod or scheme.
///
/// The commitment is an unkeyed hash of public values, so on its own it does not
/// show who made a wrapped key. With `A256KW` the vault's integrity check does.
/// With `RSA-OAEP-256` nothing does: see [`WrapAlgorithm`].
///
/// A wrapped key records `provider_id` `azure-kv`, the versioned key id the vault
/// returned as `kek_id`, and `LP(alg) || LP(ciphertext)` as its payload, where `LP`
/// is a big-endian `u32` byte length followed by the bytes. `unwrap` refuses
/// another provider id with [`Error::WrongProvider`], a key id that is not the
/// configured or previous vault and key followed by one alphanumeric version with
/// [`Error::WrongKek`], and any algorithm outside [`WrapAlgorithm`] with
/// [`Error::MalformedInput`].
///
/// A new key version in the vault applies to new wraps at once and leaves older
/// records under their own version. `rewrap` unwraps a data key and wraps it again, so
/// the record names the version the vault uses now. It returns the new record only once
/// `unwrapKey` gives the same data key back, and the old one if nothing changed.
pub struct AzureKeyVaultKeyProvider {
    options: AzureKeyVaultOptions,
    active: VaultKey,
    previous: Option<VaultKey>,
    source: AzureIdentitySource,
    service: Box<dyn HttpTransport>,
    metadata: Box<dyn HttpTransport>,
    tokens: Mutex<HashMap<&'static str, (String, u64)>>,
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
    /// set and falling back to the instance metadata identity endpoint. A non-empty
    /// `AZURE_CLIENT_ID` names the user-assigned identity to use, unless
    /// `options.client_id` already does.
    pub fn from_env(mut options: AzureKeyVaultOptions) -> Result<Self> {
        let var = |key: &str| std::env::var(key).ok();
        let source = identity_source_from_env(var);
        options.client_id = options.client_id.or_else(|| client_id_from_env(var));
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
        options: AzureKeyVaultOptions,
        source: AzureIdentitySource,
        service: Box<dyn HttpTransport>,
        metadata: Box<dyn HttpTransport>,
    ) -> Result<Self> {
        let previous = options.previous_key_url.as_deref();
        Ok(Self {
            active: VaultKey::parse(&options.key_url)?,
            previous: previous.map(VaultKey::parse).transpose()?,
            options,
            source,
            service,
            metadata,
            tokens: Mutex::default(),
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

    /// The configured key that issued a record.
    fn key_for(&self, wrapped: &WrappedKey) -> Result<&VaultKey> {
        if wrapped.provider_id != PROVIDER_ID {
            return Err(Error::WrongProvider);
        }
        std::iter::once(&self.active)
            .chain(&self.previous)
            .find(|key| key.names(&wrapped.kek_id))
            .ok_or(Error::WrongKek)
    }

    /// Wrap a data key and its context commitment under the active key.
    async fn wrap(&self, key: &SecretKey, context: &KeyContext) -> Result<WrappedKey> {
        let mut block = Zeroizing::new([0; CONTEXT_COMMITMENT + 32]);
        block[..CONTEXT_COMMITMENT].copy_from_slice(&commitment(context)?);
        block[CONTEXT_COMMITMENT..].copy_from_slice(key.as_bytes());
        let algorithm = self.options.algorithm;
        let active = &self.active;
        let json = self
            .vault(active.resource, &active.url, WRAP, algorithm, &*block)
            .await?;
        let kid = json.text("kid").ok_or(Error::ProviderUnavailable)?;
        // Pin the answer to the configured vault and key: a redirected or spoofed
        // response must not install a key id this provider would later trust.
        if !active.names(kid) {
            return Err(Error::WrongKek);
        }
        let value = json.text("value").ok_or(Error::ProviderUnavailable)?;
        let ciphertext = BASE64URL
            .decode(value)
            .map_err(|_| Error::ProviderUnavailable)?;
        if ciphertext.is_empty() {
            return Err(Error::MalformedInput);
        }
        let mut bytes = Vec::new();
        wire::push_field(&mut bytes, algorithm.as_str().as_bytes())?;
        wire::push_field(&mut bytes, &ciphertext)?;
        Ok(WrappedKey {
            provider_id: PROVIDER_ID.to_owned(),
            kek_id: kid.to_owned(),
            bytes,
        })
    }

    async fn token(&self, resource: &'static str) -> std::result::Result<String, Failure> {
        let now = self.now()?;
        let cached = self
            .tokens
            .lock()
            .ok()
            .and_then(|tokens| tokens.get(resource).cloned());
        if let Some((token, expiry)) = cached {
            if expiry > now.saturating_add(TOKEN_SKEW) {
                return Ok(token);
            }
        }
        let mut url = match &self.source {
            AzureIdentitySource::InstanceMetadata => format!(
                "http://169.254.169.254/metadata/identity/oauth2/token?api-version=2018-02-01&resource={}",
                encode_query(resource)
            ),
            AzureIdentitySource::AppService { endpoint, .. } => format!(
                "{}?api-version=2019-08-01&resource={}",
                endpoint,
                encode_query(resource)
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
                body: Zeroizing::default(),
            })
            .await
            .map_err(|_| Failure::Transient(Error::CredentialsUnavailable))?;
        let json = SecretJson::parse(&response.body);
        if response.status != 200 {
            let code = json.as_ref().ok().and_then(|json| json.text("error"));
            http::log_refusal(PROVIDER_ID, "token", response.status, code);
            // The instance metadata service answers these two while it is updated.
            let updating = self.source == AzureIdentitySource::InstanceMetadata
                && matches!(response.status, 404 | 410);
            return Err(if updating {
                Failure::Transient(Error::CredentialsUnavailable)
            } else {
                Failure::from_status(response.status, Error::CredentialsUnavailable)
            });
        }
        let json = json.map_err(|_| Error::CredentialsUnavailable)?;
        let token = json
            .text("access_token")
            .filter(|value| !value.is_empty())
            .ok_or(Error::CredentialsUnavailable)?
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
        if let Ok(mut tokens) = self.tokens.lock() {
            tokens.insert(resource, (token.clone(), expiry));
        }
        Ok(token)
    }

    async fn vault(
        &self,
        resource: &'static str,
        key_url: &str,
        operation: &str,
        algorithm: WrapAlgorithm,
        value: &[u8],
    ) -> Result<SecretJson> {
        http::with_retries(self.options.timeout, || {
            self.vault_once(resource, key_url, operation, algorithm, value)
        })
        .await
    }

    async fn vault_once(
        &self,
        resource: &'static str,
        key_url: &str,
        operation: &str,
        algorithm: WrapAlgorithm,
        value: &[u8],
    ) -> std::result::Result<SecretJson, Failure> {
        let token = self.token(resource).await?;
        let response = self
            .service
            .send(HttpRequest {
                method: "POST",
                url: format!("{}/{}?api-version={}", key_url, operation, API_VERSION),
                headers: vec![
                    ("authorization".to_owned(), format!("Bearer {}", token)),
                    ("content-type".to_owned(), "application/json".to_owned()),
                    ("accept".to_owned(), "application/json".to_owned()),
                ],
                body: operation_body(algorithm, value)?,
            })
            .await
            .map_err(Failure::Transient)?;
        let json = SecretJson::parse(&response.body);
        if response.status != 200 {
            let code = json
                .as_ref()
                .ok()
                .and_then(|json| json.get("error")?.get("code")?.as_str());
            http::log_refusal(PROVIDER_ID, operation, response.status, code);
            // A vault that cannot decrypt the block answers 400. A 400 to `wrapkey`
            // is a configuration fault, such as an algorithm the key type does not
            // support; 401/403/404 and 429 are identity, policy or throttling
            // faults. None of those may be reported as a tampering signal.
            return Err(if response.status == 400 && operation == UNWRAP {
                Failure::Final(Error::AuthenticationFailed)
            } else {
                Failure::from_status(response.status, Error::ProviderUnavailable)
            });
        }
        Ok(json?)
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
        let wrapped = self.wrap(&key, context).await?;
        Ok((key, wrapped))
    }

    fn check_kek(&self, wrapped: &WrappedKey) -> Result<()> {
        self.key_for(wrapped).map(|_| ())
    }

    async fn rewrap(&self, wrapped: &WrappedKey, context: &KeyContext) -> Result<WrappedKey> {
        let key = self.unwrap(wrapped, context).await?;
        // Only the vault knows which version is current, so the answer decides.
        let new = self.wrap(&key, context).await?;
        if new.kek_id == wrapped.kek_id
            && wire::field(&mut new.bytes.as_slice())?
                == wire::field(&mut wrapped.bytes.as_slice())?
        {
            return Ok(wrapped.clone());
        }
        // The caller replaces the only record of this key, so it must be readable.
        let reread = self.unwrap(&new, context).await?;
        constant_time::verify_slices_are_equal(reread.as_bytes(), key.as_bytes())
            .map_err(|_| Error::AuthenticationFailed)?;
        Ok(new)
    }

    async fn unwrap(&self, wrapped: &WrappedKey, context: &KeyContext) -> Result<SecretKey> {
        let resource = self.key_for(wrapped)?.resource;
        let mut payload = wrapped.bytes.as_slice();
        let algorithm = WrapAlgorithm::parse(
            std::str::from_utf8(wire::field(&mut payload)?).map_err(|_| Error::MalformedInput)?,
        )?;
        let ciphertext = wire::field(&mut payload)?;
        if !payload.is_empty() || ciphertext.is_empty() {
            return Err(Error::MalformedInput);
        }
        let json = self
            .vault(resource, &wrapped.kek_id, UNWRAP, algorithm, ciphertext)
            .await?;
        let value = json.text("value").ok_or(Error::ProviderUnavailable)?;
        let block = http::decode(&BASE64URL, value)?;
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

/// Read the user-assigned identity's client id from an environment lookup.
pub(crate) fn client_id_from_env(var: impl FnOnce(&str) -> Option<String>) -> Option<String> {
    var("AZURE_CLIENT_ID")
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// Encode one wrap or unwrap request. The value can hold a plaintext data key, so
/// the body is sized up front and written in place; neither field needs escaping.
fn operation_body(algorithm: WrapAlgorithm, value: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let encoded = base64::encoded_len(value.len(), false).ok_or(Error::InputTooLong)?;
    let head = format!(r#"{{"alg":"{}","value":""#, algorithm.as_str());
    let mut body = Zeroizing::new(vec![0; head.len() + encoded + 2]);
    let (start, rest) = body.split_at_mut(head.len());
    let (middle, end) = rest.split_at_mut(encoded);
    start.copy_from_slice(head.as_bytes());
    BASE64URL
        .encode_slice(value, middle)
        .map_err(|_| Error::InputTooLong)?;
    end.copy_from_slice(br#""}"#);
    Ok(body)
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
/// every acceptable key id must carry, the vault host without its port, and the
/// request URL. Both URLs spell the host as the vault does: lowercase, with no
/// default port.
fn key_prefix(key_url: &str) -> Result<(String, String, String)> {
    split_key_url(key_url).ok_or(Error::InvalidEndpoint)
}

fn split_key_url(key_url: &str) -> Option<(String, String, String)> {
    let url = http::parse_origin(key_url)?;
    let mut parts = key_url.strip_prefix("https://")?.split('/');
    let authority = parts.next()?;
    let (keys, name, version) = (parts.next()?, parts.next()?, parts.next());
    // The raw text is checked, not the parsed URL: parsing resolves dot segments.
    let authority_is_plain = authority
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b':'));
    let name_is_plain = !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    if keys != "keys"
        || !authority_is_plain
        || !name_is_plain
        || version.is_some_and(|version| !is_version(version))
        || parts.next().is_some()
    {
        return None;
    }
    let host = url.host_str()?.to_owned();
    // Parsing has already dropped a default port.
    let port = url
        .port()
        .map_or_else(String::new, |port| format!(":{}", port));
    let key = format!("https://{}{}/keys/{}", host, port, name);
    let request = version.map_or_else(|| key.clone(), |version| format!("{}/{}", key, version));
    Some((format!("{}/", key), host, request))
}

/// A key version is one non-empty alphanumeric path segment.
fn is_version(version: &str) -> bool {
    !version.is_empty() && version.bytes().all(|byte| byte.is_ascii_alphanumeric())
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
