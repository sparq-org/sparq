//! Requests to private sources, such as Solid pods.
//!
//! [`SignedHttp`] is a [`Transport`] and a [`Fetcher`], so one value signs the queries, the
//! discovery and the pattern probes. It holds one [`Storage`] for each place that the reader
//! has credentials for:
//!
//! ```no_run
//! use sparq_fedclient::discovery::discover;
//! use sparq_fedclient::{EgressGuard, SignedHttp, Storage, UNION_DEFAULT_GRAPH};
//!
//! # fn main() -> Result<(), String> {
//! # let (alice_token, bob_token) = ("a", "b");
//! let http = SignedHttp::from_guard(&EgressGuard::deny_private())
//!     .with_storage(
//!         Storage::new("https://pods.example/alice/")?
//!             .bearer(alice_token)
//!             .default_graph(UNION_DEFAULT_GRAPH),
//!     )
//!     .with_storage(Storage::new("https://pods.example/bob/")?.bearer(bob_token));
//! let source = http.endpoint("https://pods.example/alice/sparql");
//! let found = discover("https://pods.example/alice/sparql", &http)?;
//! # let _ = (source, found);
//! # Ok(())
//! # }
//! ```
//!
//! # Where credentials go
//!
//! - The URL that the caller asks for selects the storage, by scheme, host, port and path. A
//!   request outside every storage is sent without credentials. A Solid server then answers
//!   from the public data, so a forgotten storage gives fewer results and no error.
//! - A redirect inside the storage is followed and signed again. A redirect out of it is an
//!   error, also if it leads to another storage of the same reader. Else one source could make
//!   the client query another with the reader's rights.
//! - A request that starts without credentials gets none on a redirect.
//! - A storage has an `https` URL. Plain `http` is allowed for this machine only.
//!
//! This module doesn't get tokens. [`Storage::sign_with`] takes a function that is called for
//! each request, so it can renew a token or make a DPoP proof for the method and the URL.

use crate::discovery::Fetcher;
use crate::source::{EgressGuard, Endpoint, Transport};
use crate::ureq_egress::{Client, GuardedHttp};
use sparq_core::percent;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};
use ureq::http::{header, HeaderName, HeaderValue, Request, StatusCode, Uri};

/// The graph name with which a Solid or LWS server takes the union of all graphs that the
/// reader may read as the default graph. For [`Storage::default_graph`].
pub const UNION_DEFAULT_GRAPH: &str = "http://www.w3.org/ns/solid/sparql#union-default-graph";

const MAX_REDIRECTS: usize = 5;

type Sign = dyn Fn(&str, &str) -> Result<Vec<(String, String)>, String> + Send + Sync;

/// One place that the reader has credentials for: all URLs under a base URL.
#[derive(Clone)]
pub struct Storage {
    origin: Origin,
    /// Without a slash at the end.
    path: String,
    sign: Option<Arc<Sign>>,
    default_graph: Option<String>,
}

impl Storage {
    /// The storage at `base`, which holds `base` itself and everything below it:
    /// `https://pods.example/alice` holds `/alice/notes` and not `/alice2`. It has no
    /// credentials yet.
    pub fn new(base: &str) -> Result<Storage, String> {
        let refuse = |why| Err(format!("fedclient: {base:?} can't be a storage: {why}"));
        let Ok(uri) = base.parse::<Uri>() else {
            return refuse("it is no URL");
        };
        let Some(origin) = Origin::of(&uri) else {
            return refuse("it needs http or https, a host and no user name");
        };
        if uri.query().is_some() || climbs(uri.path()) {
            return refuse("it has a query or a dot segment");
        }
        if origin.scheme == "http" && !origin.is_this_machine() {
            return refuse("credentials need https");
        }
        Ok(Storage {
            origin,
            path: uri.path().trim_end_matches('/').to_owned(),
            sign: None,
            default_graph: None,
        })
    }

    /// Sends `token` as `Authorization: Bearer` with each request.
    pub fn bearer(self, token: &str) -> Storage {
        let value = format!("Bearer {token}");
        self.sign_with(move |_, _| Ok(vec![("Authorization".to_owned(), value.clone())]))
    }

    /// Adds the header fields that `sign` returns for the method and the full URL of each
    /// request. Its error ends the request, so it must not hold a secret.
    pub fn sign_with(
        mut self,
        sign: impl Fn(&str, &str) -> Result<Vec<(String, String)>, String> + Send + Sync + 'static,
    ) -> Storage {
        self.sign = Some(Arc::new(sign));
        self
    }

    /// Asks for `graph` as the default graph of every query, as `default-graph-uri`. A Solid
    /// server keeps each document in a graph of its own, so without this a pattern outside
    /// `GRAPH` matches nothing. See [`UNION_DEFAULT_GRAPH`].
    pub fn default_graph(mut self, graph: impl Into<String>) -> Storage {
        self.default_graph = Some(graph.into());
        self
    }

    fn holds(&self, uri: &Uri) -> bool {
        Origin::of(uri).as_ref() == Some(&self.origin)
            && uri
                .path()
                .strip_prefix(&self.path)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            && !climbs(uri.path())
    }

    fn headers(&self, method: &str, uri: &Uri) -> Result<Vec<(HeaderName, HeaderValue)>, String> {
        let Some(sign) = &self.sign else {
            return Ok(Vec::new());
        };
        sign(method, &uri.to_string())?
            .into_iter()
            .map(|(name, value)| {
                let field = HeaderName::from_bytes(name.as_bytes())
                    .ok()
                    .zip(HeaderValue::from_str(&value).ok());
                // Without the value, which can be a token.
                let (name, mut value) =
                    field.ok_or_else(|| format!("the header field {name:?} is invalid"))?;
                value.set_sensitive(true);
                Ok((name, value))
            })
            .collect()
    }
}

/// Shows the place, not the credentials.
impl fmt::Debug for Storage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Storage")
            .field("origin", &self.origin)
            .field("path", &self.path)
            .field("signed", &self.sign.is_some())
            .field("default_graph", &self.default_graph)
            .finish()
    }
}

/// Where a request goes. Read from the same [`Uri`] that is sent, so no second parser can
/// see another host in it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Origin {
    scheme: String,
    host: String,
    port: u16,
}

impl Origin {
    fn of(uri: &Uri) -> Option<Origin> {
        let scheme = uri.scheme_str()?.to_ascii_lowercase();
        let default_port = match scheme.as_str() {
            "https" => 443,
            "http" => 80,
            _ => return None,
        };
        let authority = uri.authority()?;
        // `user@host` makes ureq send credentials of its own.
        if authority.as_str().contains('@') {
            return None;
        }
        Some(Origin {
            scheme,
            host: authority.host().to_ascii_lowercase(),
            port: authority.port_u16().unwrap_or(default_port),
        })
    }

    fn is_this_machine(&self) -> bool {
        self.host == "localhost"
            || self
                .host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    }
}

/// Whether a server could read a `.` or `..` segment in `path` and so answer for another path.
fn climbs(path: &str) -> bool {
    percent::decode(path, false)
        .split(['/', '\\'])
        .any(|segment| matches!(segment, "." | ".."))
}

/// A [`Transport`] and [`Fetcher`] that sends the reader's credentials to the storages they
/// belong to, behind the SSRF guard of the plain clients. A clone is cheap. See the
/// [module documentation](self).
#[derive(Debug, Clone)]
pub struct SignedHttp {
    guard: EgressGuard,
    http: GuardedHttp,
    storages: Arc<Vec<Storage>>,
}

impl SignedHttp {
    /// A client without storages that may reach the hosts that `guard` allows.
    pub fn from_guard(guard: &EgressGuard) -> SignedHttp {
        SignedHttp {
            guard: guard.clone(),
            http: GuardedHttp::new(Client::Federation, guard.allowed_hosts().clone()),
            storages: Arc::default(),
        }
    }

    /// Sets the time that one request may take, with its redirects.
    pub fn with_timeout(mut self, timeout: Duration) -> SignedHttp {
        self.http.timeout = timeout;
        self
    }

    /// Adds `storage`. It replaces one with the same base URL. If a URL lies in several
    /// storages, the one with the longest path is used.
    pub fn with_storage(mut self, storage: Storage) -> SignedHttp {
        let storages = Arc::make_mut(&mut self.storages);
        storages.retain(|s| s.origin != storage.origin || s.path != storage.path);
        storages.push(storage);
        self
    }

    /// This client without [`Storage::default_graph`]. A server that is asked for a default
    /// graph shows no named graphs, so a query with `GRAPH` finds something only without.
    pub fn without_default_graphs(&self) -> SignedHttp {
        let mut http = self.clone();
        for storage in Arc::make_mut(&mut http.storages) {
            storage.default_graph = None;
        }
        http
    }

    /// The SPARQL endpoint at `url`, with this client as its transport and the same guard.
    pub fn endpoint(&self, url: impl Into<String>) -> Endpoint {
        Endpoint::with_guard(url, Box::new(self.clone()), self.guard.clone())
    }

    fn storage_of(&self, uri: &Uri) -> Option<&Storage> {
        self.storages
            .iter()
            .filter(|storage| storage.holds(uri))
            .max_by_key(|storage| storage.path.len())
    }

    /// Sends a POST with `query`, or a GET without one.
    fn send(&self, url: &str, accept: &str, query: Option<&str>) -> Result<String, String> {
        let failed = |why: String| format!("fedclient: request to {url} failed: {why}");
        let mut uri = url.parse::<Uri>().map_err(|e| failed(e.to_string()))?;
        let storage = self.storage_of(&uri);
        let mut form = query.map(|query| format!("query={}", percent::encode(query)));
        if let Some(graph) = storage.and_then(|s| s.default_graph.as_deref()) {
            let graph = format!("&default-graph-uri={}", percent::encode(graph));
            if let Some(form) = &mut form {
                form.push_str(&graph);
            } else if asks_a_query(&uri) {
                uri = format!("{uri}{graph}")
                    .parse()
                    .map_err(|e: ureq::http::uri::InvalidUri| failed(e.to_string()))?;
            }
        }

        let agent = self.http.agent();
        let end = Instant::now() + self.http.timeout;
        for _ in 0..=MAX_REDIRECTS {
            let method = if form.is_some() { "POST" } else { "GET" };
            let mut request = Request::builder()
                .method(method)
                .uri(uri.clone())
                .header(header::ACCEPT, accept);
            if form.is_some() {
                request = request.header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
            }
            if let Some(storage) = storage {
                let headers = storage
                    .headers(method, &uri)
                    .map_err(|e| failed(format!("can't sign it: {e}")))?;
                for (name, value) in headers {
                    request = request.header(name, value);
                }
            }
            let request = request
                .body(form.as_deref().unwrap_or_default())
                .map_err(|e| failed(e.to_string()))?;
            let request = agent
                .configure_request(request)
                .max_redirects(0)
                .timeout_global(Some(end.saturating_duration_since(Instant::now())))
                .build();
            let response = agent.run(request);
            let Some((status, location)) = response.as_ref().ok().and_then(redirect) else {
                return self.http.read_body(response, url, false);
            };
            let next = oxiri::Iri::parse(uri.to_string())
                .and_then(|base| base.resolve(location))
                .ok()
                .and_then(|next| next.as_str().parse::<Uri>().ok())
                .ok_or_else(|| failed("the server redirects to no URL".to_owned()))?;
            if storage.is_some_and(|storage| !storage.holds(&next)) {
                return Err(failed(format!(
                    "it is redirected out of its storage, to {next}"
                )));
            }
            // The other redirects keep the method (RFC 9110, section 15.4).
            if status == StatusCode::SEE_OTHER {
                form = None;
            }
            uri = next;
        }
        Err(failed("it is redirected too often".to_owned()))
    }
}

/// The status and the target of a redirect.
fn redirect(response: &ureq::http::Response<ureq::Body>) -> Option<(StatusCode, &str)> {
    let status = response.status();
    let location = response.headers().get(header::LOCATION)?.to_str().ok()?;
    status.is_redirection().then_some((status, location))
}

fn asks_a_query(uri: &Uri) -> bool {
    uri.query()
        .is_some_and(|params| params.split('&').any(|p| p.starts_with("query=")))
}

impl Transport for SignedHttp {
    fn fetch(&self, endpoint: &str, query: &str) -> Result<String, String> {
        self.send(endpoint, "application/sparql-results+json", Some(query))
    }
}

impl Fetcher for SignedHttp {
    fn get(&self, url: &str, accept: &str) -> Result<String, String> {
        self.send(url, accept, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_storage_holds_the_urls_under_its_base() {
        let storage = Storage::new("https://Pods.example/alice/").unwrap();
        for (url, held) in [
            ("https://pods.example/alice", true),
            ("https://PODS.example:443/alice/a%20b/c?d=/../#e", true),
            ("HTTPS://pods.example/alice//", true),
            ("http://pods.example/alice/", false),
            ("http://pods.example:443/alice/", false),
            ("https://pods.example:8443/alice/", false),
            ("https://pods.example./alice/", false),
            ("https://pods.example.evil.example/alice/", false),
            ("https://evil.example/https://pods.example/alice/", false),
            ("https://pods.example@evil.example/alice/", false),
            ("https://user@pods.example/alice/", false),
            ("https://pods.example/Alice/", false),
            ("https://pods.example/alice2", false),
            ("https://pods.example/", false),
            ("https://pods.example/alice/../bob", false),
            ("https://pods.example/alice/.", false),
            ("https://pods.example/alice/%2E%2e/bob", false),
            ("https://pods.example/alice/..%2fbob", false),
            ("https://pods.example/alice/..%5Cbob", false),
            ("https://pods.example/alice/..\\bob", false),
            ("https://pods.example/alice/...", true),
            ("/alice/", false),
        ] {
            assert_eq!(storage.holds(&url.parse().unwrap()), held, "{url}");
        }
    }

    #[test]
    fn a_storage_needs_a_plain_https_url() {
        for base in [
            "https://pods.example",
            "http://localhost:3000/",
            "http://127.0.0.2/a",
            "http://[::1]:3000",
        ] {
            assert!(Storage::new(base).is_ok(), "{base}");
        }
        for (base, why) in [
            ("http://pods.example/", "https"),
            ("http://10.0.0.1/", "https"),
            ("http://localhost.example/", "https"),
            ("ftp://pods.example/", "http or https"),
            ("/alice/", "http or https"),
            ("https://user:pass@pods.example/", "user name"),
            ("https://pods.example/?a", "query"),
            ("https://pods.example/a/../b", "dot segment"),
            ("https://", "no URL"),
        ] {
            let error = Storage::new(base).unwrap_err();
            assert!(error.contains(base) && error.contains(why), "{error}");
        }
    }

    #[test]
    fn debug_hides_the_token() {
        let storage = Storage::new("https://pods.example/alice").unwrap();
        let http = SignedHttp::from_guard(&EgressGuard::default())
            .with_storage(storage.bearer("secret").default_graph("urn:g"));
        let text = format!("{http:?}");
        assert!(text.contains("pods.example") && text.contains("/alice"));
        assert!(text.contains("signed: true") && text.contains("urn:g"));
        assert!(!text.contains("secret"));
    }
}
