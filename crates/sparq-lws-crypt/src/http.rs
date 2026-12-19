//! The HTTP seam the cloud key providers issue their requests through.
//!
//! It exists so a contract test can replay recorded responses, and so a
//! deployment can route key operations through its own client, without either
//! provider depending on a vendor SDK.

use std::{fmt, time::Duration};

use async_trait::async_trait;

use crate::{Error, Result};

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
    /// Request body; empty for `GET` and `PUT` token requests.
    pub body: Vec<u8>,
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

// Headers carry request signatures and bearer tokens, and a body can carry wrapped
// key material. Only the routing fields are ever printable.
impl fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpRequest")
            .field("method", &self.method)
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

/// One response from a cloud key-management or instance-metadata endpoint.
#[derive(Clone, PartialEq, Eq)]
pub struct HttpResponse {
    /// HTTP status code.
    pub status: u16,
    /// Response body bytes.
    pub body: Vec<u8>,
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
/// error that could echo an endpoint or credential back to a caller.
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

/// The default [`HttpTransport`], backed by the workspace `reqwest` client.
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
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
        let method = reqwest::Method::from_bytes(request.method.as_bytes())
            .map_err(|_| Error::ProviderUnavailable)?;
        let mut builder = self.client.request(method, &request.url);
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        // Errors here would otherwise render the URL, which can name the vault,
        // the key and the identity endpoint.
        let response = builder
            .body(request.body)
            .send()
            .await
            .map_err(|_| Error::ProviderUnavailable)?;
        let status = response.status().as_u16();
        let body = response
            .bytes()
            .await
            .map_err(|_| Error::ProviderUnavailable)?;
        Ok(HttpResponse {
            status,
            body: body.to_vec(),
        })
    }
}
