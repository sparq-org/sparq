//! The default-off `aws-kms` key provider: AWS KMS `GenerateDataKey`, `Decrypt`
//! and, for a move to another key, `ReEncrypt` under an `EncryptionContext` of `{pod, scheme}`, signed with SigV4.

use std::{
    fmt,
    net::{IpAddr, Ipv6Addr},
    path::PathBuf,
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use aws_lc_rs::{digest, hmac};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use zeroize::Zeroizing;

use crate::{
    http::{self, Failure, HttpRequest, HttpTransport, ReqwestTransport, SecretJson},
    Error, KeyContext, KeyProvider, Result, SecretKey, WrappedKey,
};

/// The stable `provider_id` recorded in every wrapped key this provider issues.
pub const PROVIDER_ID: &str = "aws-kms";

const ALGORITHM: &str = "AWS4-HMAC-SHA256";
const SERVICE: &str = "kms";
const CONTENT_TYPE: &str = "application/x-amz-json-1.1";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
/// Refresh container credentials this far before they expire.
const CREDENTIAL_SKEW: u64 = 300;
/// The EKS Pod Identity agent's address on an IPv6 cluster.
const EKS_AGENT_IPV6: Ipv6Addr = Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x23);

/// Where the provider reads the workload identity's signing credentials.
///
/// Shared-config profiles, SSO, `AssumeRoleWithWebIdentity` and the EC2 instance
/// metadata service are not implemented: the deploy recipes grant the one KMS key
/// to a task or pod identity, which is delivered through the container credential
/// endpoint.
#[derive(Clone, PartialEq, Eq)]
pub enum AwsCredentialSource {
    /// `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` and optional `AWS_SESSION_TOKEN`.
    Environment,
    /// The ECS / EKS Pod Identity container credential endpoint, already resolved
    /// to an absolute URL, with an optional authorization token. A full URI read
    /// from the environment is accepted over plaintext HTTP only towards a
    /// loopback, link-local or EKS agent address, because the request carries
    /// that token.
    Container {
        /// Absolute credential URL.
        url: String,
        /// Source of the `authorization` header, when the runtime supplies one.
        token: Option<ContainerToken>,
    },
}

// The credential path and the token both identify the workload's credentials.
impl fmt::Debug for AwsCredentialSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Environment => "Environment",
            Self::Container { .. } => "Container([REDACTED])",
        })
    }
}

/// Where the container credential endpoint's `authorization` value comes from.
#[derive(Clone, PartialEq, Eq)]
pub enum ContainerToken {
    /// A fixed value, from `AWS_CONTAINER_AUTHORIZATION_TOKEN`.
    Value(String),
    /// A file read again on every credential fetch, from
    /// `AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE`. EKS Pod Identity projects a
    /// service-account token here and rotates it before it expires.
    File(PathBuf),
}

impl ContainerToken {
    fn read(&self) -> Result<String> {
        match self {
            Self::Value(token) => Ok(token.clone()),
            Self::File(path) => std::fs::read_to_string(path)
                .map(|token| token.trim().to_owned())
                .map_err(|_| Error::CredentialsUnavailable),
        }
    }
}

impl fmt::Debug for ContainerToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Value(_) => "Value([REDACTED])",
            Self::File(_) => "File([REDACTED])",
        })
    }
}

/// One set of SigV4 signing credentials.
#[derive(Clone)]
pub struct AwsCredentials {
    /// Access key identifier.
    pub access_key_id: String,
    /// Secret access key. Treated as key material: never logged.
    pub secret_access_key: Zeroizing<String>,
    /// Session token for temporary credentials.
    pub session_token: Option<String>,
}

impl fmt::Debug for AwsCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AwsCredentials([REDACTED])")
    }
}

/// Settings for [`AwsKmsKeyProvider`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AwsKmsOptions {
    /// Key ARN, key id or alias passed to KMS, and recorded as the wrapped key's
    /// `kek_id`. The spelling must stay stable: a wrapped key that names another
    /// spelling is refused before any KMS call. Prefer the key ARN: pointing an
    /// alias at a new key makes KMS refuse every data key the old one wrapped.
    pub key_id: String,
    /// The key being replaced, spelled as the stored records name it, or `None`.
    /// Its records stay readable and [`KeyProvider::rewrap`] moves them to `key_id`;
    /// it wraps nothing new. KMS re-encrypts within one region only.
    pub previous_key_id: Option<String>,
    /// Signing region.
    pub region: String,
    /// Service endpoint, defaulting to the regional public KMS endpoint in the
    /// `amazonaws.com` domain. A key in another partition's domain, such as
    /// `arn:aws-cn:`, needs an explicit endpoint.
    pub endpoint: String,
    /// Per-request timeout for both transports. One key operation, with its retries,
    /// ends within twice this.
    pub timeout: Duration,
}

impl AwsKmsOptions {
    /// Settings for a key in the public regional endpoint of `region`.
    pub fn new(key_id: impl Into<String>, region: impl Into<String>) -> Self {
        let region = region.into();
        Self {
            key_id: key_id.into(),
            previous_key_id: None,
            endpoint: format!("https://kms.{}.amazonaws.com", region),
            region,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Check the endpoint without contacting it: a scheme, a host and an optional
    /// port, over HTTPS unless the host is loopback. Anything else is refused with
    /// [`Error::InvalidEndpoint`].
    pub fn validate(&self) -> Result<()> {
        http::validate_endpoint(&self.endpoint)
    }

    /// Read the region out of `arn:<partition>:kms:<region>:…`, if the key is an ARN.
    pub fn region_from_key_arn(key_id: &str) -> Option<&str> {
        let mut parts = key_id.split(':');
        (parts.next()? == "arn").then_some(())?;
        parts.next()?;
        (parts.next()? == "kms").then_some(())?;
        let region = parts.next()?;
        (!region.is_empty()).then_some(region)
    }
}

/// An AWS KMS key provider: `GenerateDataKey` and `Decrypt` under a KMS
/// `EncryptionContext` of `{pod, scheme}`.
///
/// The encryption context is KMS's additional authenticated data, so a wrapped
/// key generated for one pod cannot be decrypted under another pod's context.
/// The recorded key id is also sent on `Decrypt`, so KMS refuses a wrapped key
/// that names a different key even when the caller's identity could decrypt it.
///
/// A wrapped key records `provider_id` `aws-kms`, the configured key id as
/// `kek_id`, and the `CiphertextBlob` KMS returned as its opaque payload. `unwrap`
/// refuses another provider id with [`Error::WrongProvider`] and any key id that is
/// neither the configured nor the previous one with [`Error::WrongKek`], both before
/// any request is sent.
///
/// KMS keeps the earlier material of a rotated key and chooses it by itself, so
/// `rewrap` only authenticates a record that already names `key_id`. A record under
/// the previous key goes through `ReEncrypt`, which never shows the data key to this
/// process, and is returned only once `Decrypt` accepts it under the new key.
pub struct AwsKmsKeyProvider {
    options: AwsKmsOptions,
    source: AwsCredentialSource,
    service: Box<dyn HttpTransport>,
    metadata: Box<dyn HttpTransport>,
    cached: Mutex<Option<(AwsCredentials, u64)>>,
    clock: Option<u64>,
}

impl fmt::Debug for AwsKmsKeyProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AwsKmsKeyProvider([REDACTED])")
    }
}

impl AwsKmsKeyProvider {
    /// Build a provider over the default `reqwest` transports.
    ///
    /// The credential source is read from the process environment: static
    /// credentials when `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` are both
    /// set, otherwise the container credential endpoint named by
    /// `AWS_CONTAINER_CREDENTIALS_RELATIVE_URI` or, without that, by
    /// `AWS_CONTAINER_CREDENTIALS_FULL_URI`. Absent both, construction fails
    /// with [`Error::CredentialsUnavailable`].
    pub fn from_env(options: AwsKmsOptions) -> Result<Self> {
        let source = credential_source_from_env(|key| std::env::var(key).ok())?;
        let timeout = options.timeout;
        Self::with_transports(
            options,
            source,
            Box::new(ReqwestTransport::service(timeout)?),
            Box::new(ReqwestTransport::metadata(timeout)?),
        )
    }

    /// Build a provider over caller-supplied transports, for a deployment that
    /// routes KMS through its own client, and for offline contract tests. The
    /// options must pass [`AwsKmsOptions::validate`].
    pub fn with_transports(
        options: AwsKmsOptions,
        source: AwsCredentialSource,
        service: Box<dyn HttpTransport>,
        metadata: Box<dyn HttpTransport>,
    ) -> Result<Self> {
        options.validate()?;
        Ok(Self {
            options,
            source,
            service,
            metadata,
            cached: Mutex::new(None),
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

    async fn credentials(&self) -> std::result::Result<AwsCredentials, Failure> {
        if let AwsCredentialSource::Environment = &self.source {
            return Ok(environment_credentials(|key| std::env::var(key).ok())?);
        }
        let now = self.now()?;
        if let Some((credentials, expiry)) = self.cached.lock().ok().and_then(|slot| slot.clone()) {
            if expiry > now.saturating_add(CREDENTIAL_SKEW) {
                return Ok(credentials);
            }
        }
        let AwsCredentialSource::Container { url, token } = &self.source else {
            return Err(Error::CredentialsUnavailable.into());
        };
        let mut headers = vec![("accept".into(), "application/json".into())];
        if let Some(token) = token {
            headers.push(("authorization".into(), token.read()?));
        }
        let response = self
            .metadata
            .send(HttpRequest {
                method: "GET",
                url: url.clone(),
                headers,
                body: Zeroizing::default(),
            })
            .await
            .map_err(|_| Failure::Transient(Error::CredentialsUnavailable))?;
        let json = SecretJson::parse(&response.body);
        if response.status != 200 {
            let code = json.as_ref().ok().and_then(|json| json.text("code"));
            http::log_refusal(PROVIDER_ID, "credentials", response.status, code);
            return Err(Failure::from_status(
                response.status,
                Error::CredentialsUnavailable,
            ));
        }
        let json = json.map_err(|_| Error::CredentialsUnavailable)?;
        let field = |name: &str| json.text(name).map(str::to_owned);
        let access_key_id = field("AccessKeyId").ok_or(Error::CredentialsUnavailable)?;
        let secret_access_key = field("SecretAccessKey").ok_or(Error::CredentialsUnavailable)?;
        let credentials = AwsCredentials {
            access_key_id,
            secret_access_key: Zeroizing::new(secret_access_key),
            session_token: field("Token"),
        };
        // A credential set with no readable expiry is used once and never cached.
        if let Some(expiry) = field("Expiration").as_deref().and_then(parse_rfc3339) {
            if let Ok(mut cached) = self.cached.lock() {
                *cached = Some((credentials.clone(), expiry));
            }
        }
        Ok(credentials)
    }

    async fn call(&self, target: &str, payload: Vec<u8>) -> Result<SecretJson> {
        http::with_retries(self.options.timeout, || self.call_once(target, &payload)).await
    }

    /// One try, signed afresh because a signature is only valid for a few minutes.
    async fn call_once(
        &self,
        target: &str,
        payload: &[u8],
    ) -> std::result::Result<SecretJson, Failure> {
        let credentials = self.credentials().await?;
        let payload = payload.to_vec();
        let request = sign(&self.options, &credentials, target, payload, self.now()?)?;
        let response = self
            .service
            .send(request)
            .await
            .map_err(Failure::Transient)?;
        if response.status != 200 {
            return Err(kms_error(target, response.status, &response.body));
        }
        Ok(SecretJson::parse(&response.body)?)
    }

    fn encryption_context(context: &KeyContext) -> serde_json::Value {
        serde_json::json!({ "pod": context.pod, "scheme": context.scheme })
    }

    fn data_key(json: &SecretJson) -> Result<SecretKey> {
        let encoded = json.text("Plaintext").ok_or(Error::ProviderUnavailable)?;
        let plaintext = http::decode(&BASE64, encoded)?;
        let mut key = SecretKey::from_bytes([0; 32]);
        if plaintext.len() != 32 {
            return Err(Error::MalformedInput);
        }
        key.0.copy_from_slice(&plaintext);
        Ok(key)
    }

    /// The opaque blob of an answer, recorded under the configured key.
    fn wrapped(&self, json: &SecretJson) -> Result<WrappedKey> {
        let blob = json
            .text("CiphertextBlob")
            .ok_or(Error::ProviderUnavailable)?;
        let bytes = BASE64
            .decode(blob)
            .map_err(|_| Error::ProviderUnavailable)?;
        if bytes.is_empty() {
            return Err(Error::MalformedInput);
        }
        Ok(WrappedKey {
            provider_id: PROVIDER_ID.to_owned(),
            kek_id: self.options.key_id.clone(),
            bytes,
        })
    }
}

#[async_trait]
impl KeyProvider for AwsKmsKeyProvider {
    fn id(&self) -> &str {
        PROVIDER_ID
    }

    async fn generate_data_key(&self, context: &KeyContext) -> Result<(SecretKey, WrappedKey)> {
        let payload = serde_json::to_vec(&serde_json::json!({
            "KeyId": self.options.key_id,
            "KeySpec": "AES_256",
            "EncryptionContext": Self::encryption_context(context),
        }))
        .map_err(|_| Error::ProviderUnavailable)?;
        let json = self.call("TrentService.GenerateDataKey", payload).await?;
        let wrapped = self.wrapped(&json)?;
        Ok((Self::data_key(&json)?, wrapped))
    }

    fn check_kek(&self, wrapped: &WrappedKey) -> Result<()> {
        if wrapped.provider_id != PROVIDER_ID {
            return Err(Error::WrongProvider);
        }
        if wrapped.kek_id != self.options.key_id
            && Some(&wrapped.kek_id) != self.options.previous_key_id.as_ref()
        {
            return Err(Error::WrongKek);
        }
        Ok(())
    }

    async fn rewrap(&self, wrapped: &WrappedKey, context: &KeyContext) -> Result<WrappedKey> {
        self.check_kek(wrapped)?;
        if wrapped.kek_id == self.options.key_id {
            self.unwrap(wrapped, context).await?;
            return Ok(wrapped.clone());
        }
        if wrapped.bytes.is_empty() {
            return Err(Error::MalformedInput);
        }
        let payload = serde_json::to_vec(&serde_json::json!({
            "CiphertextBlob": BASE64.encode(&wrapped.bytes),
            "SourceKeyId": wrapped.kek_id,
            "SourceEncryptionAlgorithm": "SYMMETRIC_DEFAULT",
            "SourceEncryptionContext": Self::encryption_context(context),
            "DestinationKeyId": self.options.key_id,
            "DestinationEncryptionAlgorithm": "SYMMETRIC_DEFAULT",
            "DestinationEncryptionContext": Self::encryption_context(context),
        }))
        .map_err(|_| Error::ProviderUnavailable)?;
        let json = self.call("TrentService.ReEncrypt", payload).await?;
        let moved = self.wrapped(&json)?;
        // The caller replaces the only record of this key, so it must be readable.
        self.unwrap(&moved, context).await?;
        Ok(moved)
    }

    async fn unwrap(&self, wrapped: &WrappedKey, context: &KeyContext) -> Result<SecretKey> {
        self.check_kek(wrapped)?;
        if wrapped.bytes.is_empty() {
            return Err(Error::MalformedInput);
        }
        let payload = serde_json::to_vec(&serde_json::json!({
            "KeyId": wrapped.kek_id,
            "CiphertextBlob": BASE64.encode(&wrapped.bytes),
            "EncryptionAlgorithm": "SYMMETRIC_DEFAULT",
            "EncryptionContext": Self::encryption_context(context),
        }))
        .map_err(|_| Error::ProviderUnavailable)?;
        let json = self.call("TrentService.Decrypt", payload).await?;
        Self::data_key(&json)
    }
}

/// Read the credential source from an environment lookup.
pub(crate) fn credential_source_from_env(
    mut var: impl FnMut(&str) -> Option<String>,
) -> Result<AwsCredentialSource> {
    let present = |value: Option<String>| value.filter(|value| !value.trim().is_empty());
    if present(var("AWS_ACCESS_KEY_ID")).is_some()
        && present(var("AWS_SECRET_ACCESS_KEY")).is_some()
    {
        return Ok(AwsCredentialSource::Environment);
    }
    let token = match present(var("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE")) {
        Some(path) => Some(ContainerToken::File(path.into())),
        None => present(var("AWS_CONTAINER_AUTHORIZATION_TOKEN")).map(ContainerToken::Value),
    };
    // Refuse at boot rather than on the first fetch; the value itself is not kept.
    token.as_ref().map(ContainerToken::read).transpose()?;
    // AWS's tools use the full URI only if there is no relative one.
    let url = present(var("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI"))
        .map(|path| format!("http://169.254.170.2{}", path))
        .or_else(|| present(var("AWS_CONTAINER_CREDENTIALS_FULL_URI")))
        .filter(|url| full_uri_is_trusted(url))
        .ok_or(Error::CredentialsUnavailable)?;
    Ok(AwsCredentialSource::Container { url, token })
}

/// A container-credential URI carries the authorization token, so plaintext
/// HTTP is accepted only towards the loopback, link-local and EKS-specific IPv6
/// addresses the ECS and EKS Pod Identity agents listen on. Any other host must
/// use HTTPS.
fn full_uri_is_trusted(url: &str) -> bool {
    let Some(url) = http::parse_origin(url) else {
        return false;
    };
    let agent = |address| match address {
        IpAddr::V4(address) => address.is_loopback() || address.is_link_local(),
        IpAddr::V6(address) => address.is_loopback() || address == EKS_AGENT_IPV6,
    };
    url.scheme() == "https" || (url.scheme() == "http" && http::host_is(&url, agent))
}

fn environment_credentials(mut var: impl FnMut(&str) -> Option<String>) -> Result<AwsCredentials> {
    let access_key_id = var("AWS_ACCESS_KEY_ID").ok_or(Error::CredentialsUnavailable)?;
    let secret_access_key = var("AWS_SECRET_ACCESS_KEY").ok_or(Error::CredentialsUnavailable)?;
    Ok(AwsCredentials {
        access_key_id,
        secret_access_key: Zeroizing::new(secret_access_key),
        session_token: var("AWS_SESSION_TOKEN").filter(|value| !value.trim().is_empty()),
    })
}

/// KMS rejects a wrapped key whose encryption context or ciphertext does not
/// match with `InvalidCiphertextException`, an authentication failure, and one
/// wrapped under another key with `IncorrectKeyException`, which is what a
/// repointed alias produces. Everything else is an availability or policy fault
/// and must not be reported as a tampering signal.
/// KMS reports throttling as a 400, so its code decides that a retry can help.
fn kms_error(target: &str, status: u16, body: &[u8]) -> Failure {
    let json = SecretJson::parse(body).ok();
    let kind = json
        .as_ref()
        .and_then(|json| json.text("__type"))
        .map(|kind| kind.rsplit('#').next().unwrap_or(kind));
    let operation = target.rsplit('.').next().unwrap_or(target);
    http::log_refusal(PROVIDER_ID, operation, status, kind);
    match (status, kind) {
        (400, Some("InvalidCiphertextException")) => Failure::Final(Error::AuthenticationFailed),
        (400, Some("IncorrectKeyException")) => Failure::Final(Error::WrongKek),
        (400, Some("ThrottlingException")) => Failure::Transient(Error::ProviderUnavailable),
        _ => Failure::from_status(status, Error::ProviderUnavailable),
    }
}

/// Build the signed SigV4 request for one KMS JSON operation.
fn sign(
    options: &AwsKmsOptions,
    credentials: &AwsCredentials,
    target: &str,
    payload: Vec<u8>,
    now: u64,
) -> Result<HttpRequest> {
    let host = options
        .endpoint
        .split_once("://")
        .map(|(_, rest)| rest.split('/').next().unwrap_or(rest))
        .ok_or(Error::ProviderUnavailable)?
        .to_owned();
    let (date, timestamp) = amz_date(now)?;
    let payload_hash = hex(digest::digest(&digest::SHA256, &payload).as_ref());
    let mut headers = vec![
        ("content-type".to_owned(), CONTENT_TYPE.to_owned()),
        ("host".to_owned(), host),
        ("x-amz-content-sha256".to_owned(), payload_hash.clone()),
        ("x-amz-date".to_owned(), timestamp.clone()),
    ];
    if let Some(token) = &credentials.session_token {
        headers.push(("x-amz-security-token".to_owned(), token.clone()));
    }
    headers.push(("x-amz-target".to_owned(), target.to_owned()));
    headers.sort_by(|a, b| a.0.cmp(&b.0));
    let signed_headers = headers
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>()
        .join(";");
    let canonical_headers = headers
        .iter()
        .map(|(name, value)| format!("{}:{}\n", name, value.trim()))
        .collect::<String>();
    // KMS is a single-resource JSON endpoint: the canonical path is "/" and the
    // canonical query string is empty for every operation this provider issues.
    let canonical_request = format!(
        "POST\n/\n\n{}\n{}\n{}",
        canonical_headers, signed_headers, payload_hash
    );
    let scope = format!("{}/{}/{}/aws4_request", date, options.region, SERVICE);
    let string_to_sign = format!(
        "{}\n{}\n{}\n{}",
        ALGORITHM,
        timestamp,
        scope,
        hex(digest::digest(&digest::SHA256, canonical_request.as_bytes()).as_ref())
    );
    let signature = hex(signing_key(credentials, &date, &options.region, &string_to_sign).as_ref());
    headers.push((
        "authorization".to_owned(),
        format!(
            "{} Credential={}/{}, SignedHeaders={}, Signature={}",
            ALGORITHM, credentials.access_key_id, scope, signed_headers, signature
        ),
    ));
    Ok(HttpRequest {
        method: "POST",
        url: options.endpoint.clone(),
        headers,
        body: Zeroizing::new(payload),
    })
}

fn signing_key(
    credentials: &AwsCredentials,
    date: &str,
    region: &str,
    string_to_sign: &str,
) -> hmac::Tag {
    let secret = credentials.secret_access_key.as_str();
    // Sized up front so that appending the secret does not reallocate.
    let mut seed = Zeroizing::new(String::with_capacity(4 + secret.len()));
    seed.push_str("AWS4");
    seed.push_str(secret);
    let step = |key: &[u8], data: &[u8]| {
        hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), data)
            .as_ref()
            .to_vec()
    };
    let date_key = Zeroizing::new(step(seed.as_bytes(), date.as_bytes()));
    let region_key = Zeroizing::new(step(&date_key, region.as_bytes()));
    let service_key = Zeroizing::new(step(&region_key, SERVICE.as_bytes()));
    let request_key = Zeroizing::new(step(&service_key, b"aws4_request"));
    hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, &request_key),
        string_to_sign.as_bytes(),
    )
}

/// Render `YYYYMMDD` and `YYYYMMDDTHHMMSSZ` from a Unix timestamp, so the signer
/// needs no calendar dependency.
fn amz_date(now: u64) -> Result<(String, String)> {
    let days = i64::try_from(now / 86_400).map_err(|_| Error::ProviderUnavailable)?;
    let seconds = now % 86_400;
    // Days-to-civil, in the public-domain formulation by Howard Hinnant.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let date = format!("{:04}{:02}{:02}", year, month, day);
    let timestamp = format!(
        "{}T{:02}{:02}{:02}Z",
        date,
        seconds / 3600,
        (seconds / 60) % 60,
        seconds % 60
    );
    Ok((date, timestamp))
}

/// Parse the `YYYY-MM-DDTHH:MM:SSZ` expiry the credential endpoints return.
/// Unparseable values disable caching rather than extending a credential, so a
/// value carrying a numeric UTC offset is refused rather than read as UTC, and so
/// is a date that doesn't exist.
fn parse_rfc3339(value: &str) -> Option<u64> {
    if !value.ends_with('Z') {
        return None;
    }
    let number = |range: std::ops::Range<usize>| value.get(range)?.parse::<i64>().ok();
    let year = number(0..4)?;
    let month = number(5..7)?;
    let day = number(8..10)?;
    let hour = number(11..13)?;
    let minute = number(14..16)?;
    let second = number(17..19)?;
    // Civil-to-days, the inverse of the formulation used above.
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let time = u64::try_from(days * 86_400 + hour * 3600 + minute * 60 + second).ok()?;
    // Written out again, it must be the same: a time that doesn't exist, such as one on
    // 30 February, was read as a later one.
    let mut digits = value.get(..19)?.replace(['-', ':'], "");
    digits.push('Z');
    (amz_date(time).ok()?.1 == digits).then_some(time)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{:02x}", byte)).collect()
}

#[cfg(test)]
mod tests;
