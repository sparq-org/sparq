//! Reads documents over `http:` and `https:` for `LOAD`, with the address checks of `SERVICE`.

use crate::service::{allowlist_entry_permits, resolve_vetted, EgressRefusal};
use std::fmt;
use std::time::Duration;

/// Redirects followed for one document. The host of each is checked like the first.
const MAX_REDIRECTS: u32 = 5;

/// In the text of every refusal, to tell it from an address that does not answer.
const REFUSED: &str = "LOAD refused";

/// Why a document could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DocumentError {
    /// The caller does not allow the host, or its address.
    Refused(String),
    /// The document is longer than the caller allows.
    TooLarge(String),
    /// The time that the caller allows is over.
    TimedOut(String),
    /// No answer, an HTTP status other than 200 or 203, or a document that is not RDF.
    Failed(String),
}

impl fmt::Display for DocumentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Self::Refused(text)
        | Self::TooLarge(text)
        | Self::TimedOut(text)
        | Self::Failed(text)) = self;
        f.write_str(text)
    }
}

impl std::error::Error for DocumentError {}

/// A document, as it was received.
#[derive(Debug)]
pub struct Document {
    /// The body.
    pub text: String,
    /// The `Content-Type` header.
    pub content_type: Option<String>,
    /// The address that sent it, if a redirect led to another one.
    pub moved_to: Option<String>,
}

/// An HTTP client that reaches only the hosts that its caller allows. An entry has the syntax and
/// the meaning that it has for `SERVICE` (see [`allowlist_entry_permits`]).
#[derive(Debug)]
pub struct DocumentClient(ureq::Agent);

#[derive(Debug)]
struct Hosts {
    strict: bool,
    listed: Vec<String>,
}

impl ureq::unversioned::resolver::Resolver for Hosts {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        _config: &ureq::config::Config,
        _timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let listed = |host: &str, port| {
            self.listed
                .iter()
                .any(|e| allowlist_entry_permits(e, host, port))
        };
        resolve_vetted(uri, listed, self.strict, |refusal| match refusal {
            EgressRefusal::NoAuthority => format!("{REFUSED}: {uri} names no host"),
            EgressRefusal::NotAllowlisted { host } => {
                format!("{REFUSED}: the host {host:?} is not allowed")
            }
            EgressRefusal::PrivateOnly { host_port } => {
                format!("{REFUSED}: {host_port} has only private or internal addresses")
            }
        })
    }
}

impl DocumentClient {
    /// With `strict`, only the hosts in `listed` can be reached. Otherwise so can every other host
    /// with a public address.
    #[must_use]
    pub fn new(strict: bool, listed: &[String]) -> Self {
        let config = ureq::Agent::config_builder()
            .max_redirects(MAX_REDIRECTS)
            .user_agent(concat!("sparq-engine/", env!("CARGO_PKG_VERSION")))
            // A proxy would resolve the host itself, past the check of its address.
            .proxy(None)
            .build();
        let listed = listed
            .iter()
            .map(|entry| entry.to_ascii_lowercase())
            .collect();
        Self(ureq::Agent::with_parts(
            config,
            ureq::unversioned::transport::DefaultConnector::new(),
            Hosts { strict, listed },
        ))
    }

    /// Reads the document at `address`, which has at most `max_bytes` bytes, in at most `timeout`.
    ///
    /// # Errors
    /// Whatever [`DocumentError`] names.
    pub fn get(
        &self,
        address: &str,
        accept: &str,
        timeout: Duration,
        max_bytes: u64,
    ) -> Result<Document, DocumentError> {
        use ureq::ResponseExt;
        let failed = |error: ureq::Error| {
            let text = format!("LOAD <{address}>: {error}");
            match error {
                ureq::Error::Io(_) if text.contains(REFUSED) => DocumentError::Refused(text),
                ureq::Error::BodyExceedsLimit(_) => DocumentError::TooLarge(format!(
                    "LOAD <{address}>: longer than the limit of {max_bytes} bytes"
                )),
                ureq::Error::Timeout(_) => DocumentError::TimedOut(text),
                _ => DocumentError::Failed(text),
            }
        };
        let request = self.0.get(address).header("Accept", accept);
        let request = request.config().timeout_global(Some(timeout)).build();
        let asked = request.uri_ref().map(ToString::to_string);
        let mut response = request.call().map_err(failed)?;
        // Other answers have a part of the document, or something else (RFC 9110 §15.3). 203 is
        // for a document that a proxy changed.
        let status = response.status();
        if !matches!(status.as_u16(), 200 | 203) {
            return Err(DocumentError::Failed(format!(
                "LOAD <{address}>: the answer {status} is not the document"
            )));
        }
        let content_type = response.headers().get("content-type");
        let content_type = content_type.and_then(|value| Some(value.to_str().ok()?.to_owned()));
        let moved_to =
            Some(response.get_uri().to_string()).filter(|sent| asked.as_ref() != Some(sent));
        let body = response
            .body_mut()
            .with_config()
            .limit(max_bytes)
            .read_to_vec()
            .map_err(failed)?;
        let text = String::from_utf8(body).map_err(|_| {
            DocumentError::Failed(format!("LOAD <{address}>: the document is not UTF-8"))
        })?;
        Ok(Document {
            text,
            content_type,
            moved_to,
        })
    }
}
