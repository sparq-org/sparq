//! The HTTP seam the cloud key providers issue their requests through.
//!
//! It exists so a contract test can replay recorded responses, and so a
//! deployment can route key operations through its own client, without either
//! provider depending on a vendor SDK.

use std::{fmt, future::Future, time::Duration};

use async_trait::async_trait;
use aws_lc_rs::rand;
use base64::Engine;
use zeroize::{Zeroize, Zeroizing};

use crate::{Error, Result};

/// Largest response body read from any endpoint. Key-service and credential
/// answers are a few kilobytes, so anything longer is not one of them.
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
/// Tries of one key operation, counting the first.
const MAX_ATTEMPTS: u32 = 4;
/// Longest wait before the second try. It doubles for each later one.
const RETRY_DELAY: Duration = Duration::from_millis(200);

/// One request to a cloud key-management or instance-metadata endpoint.
///
/// Header names are lowercase so a provider can derive a canonical signing order
/// from this value directly.
#[derive(Clone, PartialEq, Eq)]
pub struct HttpRequest {
    /// Uppercase HTTP method.
    pub method: &'static str,
    /// Absolute request URL, including any query string.
    pub url: String,
    /// Lowercase header name and value pairs.
    pub headers: Vec<(String, String)>,
    /// Request body; empty for `GET`. It can hold a plaintext data key, so it is
    /// erased on drop.
    pub body: Zeroizing<Vec<u8>>,
}

impl HttpRequest {
    /// Borrow the first value of a header, matching the name case-insensitively.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

// Headers carry request signatures and bearer tokens, a body can carry key material,
// and a container credential path identifies its credentials. Only the method and the
// origin are ever printable.
impl fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpRequest")
            .field("method", &self.method)
            .field(
                "origin",
                &self.url.split('/').take(3).collect::<Vec<_>>().join("/"),
            )
            .finish_non_exhaustive()
    }
}

/// One response from a cloud key-management or instance-metadata endpoint.
#[derive(Clone, PartialEq, Eq)]
pub struct HttpResponse {
    /// HTTP status code.
    pub status: u16,
    /// Response body bytes. They can hold a plaintext data key or a credential, so
    /// they are erased on drop.
    pub body: Zeroizing<Vec<u8>>,
}

// A response body can contain a plaintext data key or an access token.
impl fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpResponse")
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

/// The transport the cloud key providers issue their requests through.
///
/// Implementations must not log request headers or bodies, and must surface
/// transport failures as [`Error::ProviderUnavailable`] rather than a typed
/// error that could echo an endpoint or credential back to a caller. They must
/// not follow redirects, which would forward the request to another host, and
/// should bound the response body they read.
#[async_trait]
pub trait HttpTransport: Send + Sync {
    /// Issue one request and read the complete response.
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse>;
}

#[async_trait]
impl<T: HttpTransport + ?Sized> HttpTransport for std::sync::Arc<T> {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
        (**self).send(request).await
    }
}

/// The default [`HttpTransport`], backed by the workspace `reqwest` client. It
/// returns a redirect as an ordinary non-success response and refuses a body
/// longer than 64 KiB.
pub struct ReqwestTransport {
    client: reqwest::Client,
}

impl ReqwestTransport {
    /// Build a transport for a cloud service endpoint. It honours the process
    /// proxy configuration, so a deployment can route key operations through an
    /// egress proxy or a private service endpoint.
    pub fn service(timeout: Duration) -> Result<Self> {
        Self::build(reqwest::Client::builder().timeout(timeout))
    }

    /// Build a transport for a link-local instance-metadata endpoint. Proxies are
    /// disabled: a proxied metadata request would leak the workload identity
    /// credential request to the proxy, or silently fail.
    pub fn metadata(timeout: Duration) -> Result<Self> {
        Self::build(reqwest::Client::builder().timeout(timeout).no_proxy())
    }

    fn build(builder: reqwest::ClientBuilder) -> Result<Self> {
        builder
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map(|client| Self { client })
            .map_err(|_| Error::ProviderUnavailable)
    }
}

impl fmt::Debug for ReqwestTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ReqwestTransport")
    }
}

#[async_trait]
impl HttpTransport for ReqwestTransport {
    async fn send(&self, mut request: HttpRequest) -> Result<HttpResponse> {
        let method = reqwest::Method::from_bytes(request.method.as_bytes())
            .map_err(|_| Error::ProviderUnavailable)?;
        let mut builder = self.client.request(method, &request.url);
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        // Errors here would otherwise render the URL, which can name the vault,
        // the key and the identity endpoint.
        let mut response = builder
            .body(std::mem::take(&mut *request.body))
            .send()
            .await
            .map_err(|error| transport_failure(&error))?;
        let status = response.status().as_u16();
        // Allocated at the cap up front: growing would leave unerased copies behind.
        let mut body = Zeroizing::new(Vec::with_capacity(MAX_RESPONSE_BYTES));
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| transport_failure(&error))?
        {
            if chunk.len() > MAX_RESPONSE_BYTES - body.len() {
                tracing::warn!("key service response exceeds the size limit");
                return Err(Error::ProviderUnavailable);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(HttpResponse { status, body })
    }
}

fn transport_failure(error: &reqwest::Error) -> Error {
    let reason = if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connect"
    } else {
        "transport"
    };
    tracing::warn!(reason, "key service request failed");
    Error::ProviderUnavailable
}

/// How one try of a key operation failed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    /// The service may answer the same request later.
    Transient(Error),
    /// Another try would get the same answer.
    Final(Error),
}

impl Failure {
    /// Classify a refusal by status: throttling, a request timeout and server errors
    /// pass, and every other status is an answer about the request itself.
    pub(crate) fn from_status(status: u16, error: Error) -> Self {
        match status {
            408 | 429 | 500..=599 => Self::Transient(error),
            _ => Self::Final(error),
        }
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Final(error)
    }
}

/// Run one key operation, trying again a few times after a transient failure. The
/// whole operation, waits included, ends within twice the per-request `timeout`.
pub(crate) async fn with_retries<T, F>(
    timeout: Duration,
    mut attempt: impl FnMut() -> F,
) -> Result<T>
where
    F: Future<Output = std::result::Result<T, Failure>>,
{
    let tries = async {
        let mut delay = RETRY_DELAY;
        for _ in 1..MAX_ATTEMPTS {
            match attempt().await {
                Ok(value) => return Ok(value),
                Err(Failure::Final(error)) => return Err(error),
                Err(Failure::Transient(_)) => tokio::time::sleep(jittered(delay)?).await,
            }
            delay *= 2;
        }
        attempt()
            .await
            .map_err(|(Failure::Transient(error) | Failure::Final(error))| error)
    };
    tokio::time::timeout(timeout.saturating_mul(2), tries)
        .await
        .unwrap_or_else(|_| {
            tracing::warn!("key operation exceeded its time limit");
            Err(Error::ProviderUnavailable)
        })
}

/// Between half of `delay` and all of it, so that servers throttled together do not
/// all return together.
fn jittered(delay: Duration) -> Result<Duration> {
    let mut byte = [0];
    rand::fill(&mut byte).map_err(|_| Error::ProviderUnavailable)?;
    Ok(delay / 2 + delay * u32::from(byte[0]) / 510)
}

/// Record why a key or credential endpoint refused a request. The status and the
/// service's error code are the only fields taken from the answer.
pub(crate) fn log_refusal(provider: &str, operation: &str, status: u16, code: Option<&str>) {
    let code = code.map_or("none", printable_code);
    tracing::warn!(
        provider,
        operation,
        status,
        code,
        "key service refused a request"
    );
}

/// Service error codes are short words. Anything else in that position is not
/// printed, so an endpoint cannot have a credential or key written to the log.
fn printable_code(code: &str) -> &str {
    let word = |byte: u8| byte.is_ascii_alphabetic() || byte == b'_';
    if !code.is_empty() && code.len() <= 64 && code.bytes().all(word) {
        code
    } else {
        "unrecognised"
    }
}

/// Check a key-service endpoint: an absolute URL holding only a scheme, a host and
/// an optional port. HTTPS is required unless the host is loopback, because a
/// response body can hold a plaintext data key.
#[cfg(feature = "aws-kms")]
pub(crate) fn validate_endpoint(endpoint: &str) -> Result<()> {
    let url = parse_origin(endpoint).ok_or(Error::InvalidEndpoint)?;
    let bare = url.path() == "/" && url.query().is_none() && url.fragment().is_none();
    let secure = url.scheme() == "https"
        || (url.scheme() == "http" && host_is(&url, |address| address.is_loopback()));
    (bare && secure).then_some(()).ok_or(Error::InvalidEndpoint)
}

/// Parse a URL as the client will, refusing user information. The host must follow
/// `://` directly: the parser would otherwise take it from the first path segment.
#[cfg(any(feature = "aws-kms", feature = "azure-kv"))]
pub(crate) fn parse_origin(text: &str) -> Option<reqwest::Url> {
    let (_, authority) = text.split_once("://")?;
    if authority.starts_with(['/', '\\']) {
        return None;
    }
    let url = reqwest::Url::parse(text).ok()?;
    let host = url.host_str().is_some_and(|host| !host.is_empty());
    (host && url.username().is_empty() && url.password().is_none()).then_some(url)
}

/// Whether the host is `localhost` or an IP address literal accepted by `address`.
#[cfg(feature = "aws-kms")]
pub(crate) fn host_is(url: &reqwest::Url, address: impl Fn(std::net::IpAddr) -> bool) -> bool {
    let host = url.host_str().unwrap_or_default();
    host == "localhost"
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse()
            .is_ok_and(address)
}

/// Decode base64 into a buffer that is erased on drop, including on failure.
pub(crate) fn decode(engine: &impl Engine, encoded: &str) -> Result<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(vec![0; base64::decoded_len_estimate(encoded.len())]);
    let length = engine
        .decode_slice(encoded, &mut bytes)
        .map_err(|_| Error::ProviderUnavailable)?;
    bytes.truncate(length);
    Ok(bytes)
}

/// A parsed response whose string values are erased on drop.
pub(crate) struct SecretJson(serde_json::Value);

impl SecretJson {
    pub(crate) fn parse(body: &[u8]) -> Result<Self> {
        serde_json::from_slice(body)
            .map(Self)
            .map_err(|_| Error::ProviderUnavailable)
    }

    pub(crate) fn get(&self, name: &str) -> Option<&serde_json::Value> {
        self.0.get(name)
    }

    pub(crate) fn text(&self, name: &str) -> Option<&str> {
        self.get(name)?.as_str()
    }
}

impl Drop for SecretJson {
    fn drop(&mut self) {
        erase(&mut self.0);
    }
}

fn erase(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::String(text) => text.zeroize(),
        serde_json::Value::Array(values) => values.iter_mut().for_each(erase),
        serde_json::Value::Object(fields) => fields.values_mut().for_each(erase),
        _ => {}
    }
}

#[cfg(test)]
pub(crate) mod tests;
