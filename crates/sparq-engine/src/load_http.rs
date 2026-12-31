//! `LOAD <http://…>`: which documents it may read, and reading them before the update runs.

use crate::update::parse_update_rec2013;
use crate::QueryBudget;
use oxrdf::Term;
use rustc_hash::FxHashMap;
use spargebra::{GraphUpdateOperation, Update};
use sparq_core::dict::{Dict, Id};
use sparq_core::Graph;
use sparq_engine_service::document::{Document, DocumentClient};
use std::cell::RefCell;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub use sparq_engine_service::document::DocumentError;

/// What `LOAD <http://…>` and `LOAD <https://…>` may read. Install it with [`with_load_http`].
/// Without it, every such `LOAD` is refused.
///
/// The checks are those of `SERVICE`: a host is compared with the list before its name is looked
/// up, every address is checked after that, and so is every redirect. No proxy is used.
///
/// All documents that an update names are read before its first operation runs, each one once.
/// The limits hold for all of them together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadHttp {
    strict: bool,
    hosts: Vec<String>,
    max_bytes: u64,
    timeout: Duration,
}

impl LoadHttp {
    /// With `strict`, `LOAD` reaches only `hosts`. Otherwise it reaches every other host with a
    /// public address too. An entry of `hosts` may have a private address. It is a name or an
    /// address (`"data.example.org"`, `"10.0.0.5"`), with a port if only that one is allowed
    /// (`"10.0.0.5:8080"`), or a domain with all its subdomains (`".example.org"`).
    #[must_use]
    pub fn new(strict: bool, hosts: impl IntoIterator<Item = String>) -> Self {
        Self {
            strict,
            hosts: hosts.into_iter().collect(),
            max_bytes: 64 << 20,
            timeout: Duration::from_secs(30),
        }
    }

    /// The most bytes that the documents of one update may have (64 MiB if not set).
    #[must_use]
    pub fn max_bytes(mut self, max_bytes: u64) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// The most time that reading the documents of one update may take (30 seconds if not set).
    /// The deadline of a [`QueryBudget`] can make it shorter.
    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Reads the documents that `sparql` names, for a caller that applies updates one at a time and
    /// should not wait for the network while it does: [`with_loaded_documents`] then runs the
    /// update with them. `Ok(None)` if it names no such document, and also if `sparql` is not an
    /// update: running it will say so.
    ///
    /// # Errors
    /// A document could not be read for a `LOAD` without `SILENT`.
    pub fn read_documents(
        &self,
        sparql: &str,
        budget: &QueryBudget,
    ) -> Result<Option<LoadedDocuments>, DocumentError> {
        // Most updates have no LOAD, and need no second parse.
        if !sparql
            .as_bytes()
            .windows(4)
            .any(|word| word.eq_ignore_ascii_case(b"load"))
        {
            return Ok(None);
        }
        let Ok(update) = parse_update_rec2013(sparql) else {
            return Ok(None);
        };
        self.read(
            &update,
            budget
                .deadline
                .map(|d| d.saturating_duration_since(Instant::now())),
        )
    }

    fn read(
        &self,
        update: &Update,
        remaining: Option<Duration>,
    ) -> Result<Option<LoadedDocuments>, DocumentError> {
        let mut client = None;
        let mut documents = FxHashMap::default();
        let end = Instant::now() + remaining.map_or(self.timeout, |r| r.min(self.timeout));
        let mut left = self.max_bytes;
        for operation in &update.operations {
            let GraphUpdateOperation::Load { silent, source, .. } = operation else {
                continue;
            };
            let source = source.as_str();
            if !is_http(source) {
                continue;
            }
            let address = address(source);
            let document = documents.entry(address.to_owned()).or_insert_with(|| {
                let client =
                    client.get_or_insert_with(|| DocumentClient::new(self.strict, &self.hosts));
                let time = end.saturating_duration_since(Instant::now());
                if time.is_zero() {
                    return Err(DocumentError::TimedOut(format!(
                        "LOAD <{source}>: no time left to read it"
                    )));
                }
                let document = client.get(&escaped(address), accept(), time, left)?;
                left -= document.text.len() as u64;
                parse(address, &document)
            });
            if let (Err(error), false) = (document, silent) {
                return Err(error.clone());
            }
        }
        Ok((!documents.is_empty()).then(|| LoadedDocuments(Arc::new(documents))))
    }
}

/// The documents of one update, read by [`LoadHttp::read_documents`].
#[derive(Clone)]
pub struct LoadedDocuments(Arc<FxHashMap<String, Result<Parsed, DocumentError>>>);

impl std::fmt::Debug for LoadedDocuments {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}

type Parsed = (Dict, Vec<[Id; 3]>);

#[derive(Clone)]
enum Source {
    Read(Arc<LoadHttp>),
    Documents(LoadedDocuments),
}

thread_local! {
    static SOURCE: RefCell<Option<Source>> = const { RefCell::new(None) };
}

/// Restores the previous source when dropped.
pub(crate) struct Guard(Option<Source>);

impl Drop for Guard {
    fn drop(&mut self) {
        SOURCE.set(self.0.take());
    }
}

fn install(source: Source) -> Guard {
    Guard(SOURCE.replace(Some(source)))
}

/// Runs `f` with `LOAD <http://…>` and `LOAD <https://…>` allowed as `policy` says, in the updates
/// that `f` makes on this thread.
///
/// ```no_run
/// use sparq_engine::{update_in_place, with_load_http, LoadHttp};
/// # let mut graph = sparq_core::Graph::new();
/// let policy = LoadHttp::new(true, ["data.example.org".to_owned()]);
/// with_load_http(policy, || update_in_place(&mut graph, "LOAD <https://data.example.org/people.ttl>"))?;
/// # Ok::<(), String>(())
/// ```
pub fn with_load_http<R>(policy: LoadHttp, f: impl FnOnce() -> R) -> R {
    let _guard = install(Source::Read(Arc::new(policy)));
    f()
}

/// Runs `f`, which applies the update that `documents` were read for. Its `LOAD` operations take
/// them from there, and nothing is fetched, however often the update runs.
pub fn with_loaded_documents<R>(documents: &LoadedDocuments, f: impl FnOnce() -> R) -> R {
    let _guard = install(Source::Documents(documents.clone()));
    f()
}

/// Reads the documents of `update` before its first operation, if there is a policy to read them.
pub(crate) fn prepare(update: &Update) -> Result<Option<Guard>, String> {
    let Some(Source::Read(policy)) = SOURCE.with_borrow(Clone::clone) else {
        return Ok(None);
    };
    let documents = policy.read(update, crate::exec::budget::remaining_timeout());
    match documents {
        Ok(documents) => Ok(documents.map(|documents| install(Source::Documents(documents)))),
        // The deadline of the budget has its own message, which callers look for.
        Err(DocumentError::TimedOut(text)) => {
            Err(crate::exec::budget::check(0).err().unwrap_or(text))
        }
        Err(error) => Err(error.to_string()),
    }
}

/// The triples of a document that `LOAD` names, in the order of the document.
pub(crate) fn triples(source: &str) -> Result<Vec<[Term; 3]>, String> {
    SOURCE.with_borrow(|installed| match installed {
        Some(Source::Documents(LoadedDocuments(documents))) => match documents.get(address(source)) {
            Some(Ok((dict, rows))) => {
                Ok(rows.iter().map(|row| row.map(|id| dict.term(id))).collect())
            }
            Some(Err(error)) => Err(error.to_string()),
            None => Err(format!(
                "LOAD <{source}>: this document was not read before the update"
            )),
        },
        _ => Err(format!("LOAD refused: no host is allowed for <{source}>")),
    })
}

/// Whether `source` is an address that [`LoadHttp`] is about.
pub(crate) fn is_http(source: &str) -> bool {
    let scheme = source.split_once("://").map_or("", |(scheme, _)| scheme);
    scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
}

/// What is asked for: a fragment is a part of the document (RFC 9110 §7.1).
fn address(source: &str) -> &str {
    source.split_once('#').map_or(source, |(address, _)| address)
}

/// The URI of an IRI (RFC 3987 §3.1): other characters than ASCII as escaped UTF-8.
fn escaped(iri: &str) -> String {
    let mut uri = String::with_capacity(iri.len());
    for c in iri.chars() {
        if c.is_ascii() {
            uri.push(c);
        } else {
            let mut bytes = [0; 4];
            uri.extend(
                c.encode_utf8(&mut bytes)
                    .bytes()
                    .map(|b| format!("%{b:02X}")),
            );
        }
    }
    uri
}

/// Whether this build of `sparq-core` can read `format`, which depends on its features.
fn readable(format: &str) -> bool {
    !matches!(Graph::parse_to_triples("", format), Err(e) if e.starts_with("unknown RDF format"))
}

/// The `Accept` header: the formats that this build can read.
fn accept() -> &'static str {
    match (readable("rdfxml"), readable("jsonld")) {
        (false, false) => "text/turtle, application/n-triples, application/trig;q=0.9, application/n-quads;q=0.9, */*;q=0.1",
        (true, false) => "text/turtle, application/n-triples, application/trig;q=0.9, application/n-quads;q=0.9, application/rdf+xml;q=0.8, */*;q=0.1",
        (false, true) => "text/turtle, application/n-triples, application/trig;q=0.9, application/n-quads;q=0.9, application/ld+json;q=0.8, */*;q=0.1",
        (true, true) => "text/turtle, application/n-triples, application/trig;q=0.9, application/n-quads;q=0.9, application/rdf+xml;q=0.8, application/ld+json;q=0.7, */*;q=0.1",
    }
}

/// The format of a document: what `Content-Type` says, or for a type that says little, the
/// extension in `address`. Turtle if both are silent. `None` for a type that is not RDF.
fn format_of(content_type: Option<&str>, address: &str) -> Option<&'static str> {
    let essence = content_type
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let unknown = match essence.as_str() {
        "text/turtle" | "application/turtle" | "application/x-turtle" => return Some("turtle"),
        "application/n-triples" => return Some("ntriples"),
        "application/n-quads" | "text/x-nquads" => return Some("nquads"),
        "application/trig" | "application/x-trig" => return Some("trig"),
        "application/rdf+xml" => return Some("rdfxml"),
        "application/ld+json" => return Some("jsonld"),
        "" | "text/plain" | "application/octet-stream" | "binary/octet-stream" => "turtle",
        "application/xml" | "text/xml" => "rdfxml",
        "application/json" => "jsonld",
        _ => return None,
    };
    // Behind `scheme://host/`, up to the query.
    let path = address
        .splitn(4, '/')
        .nth(3)
        .unwrap_or("")
        .split(['?', '#'])
        .next()
        .unwrap_or("");
    let name = path.rsplit('/').next().unwrap_or("");
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    Some(match extension.to_ascii_lowercase().as_str() {
        "ttl" => "turtle",
        "nt" => "ntriples",
        "nq" => "nquads",
        "trig" => "trig",
        "rdf" | "owl" => "rdfxml",
        "jsonld" => "jsonld",
        _ => unknown,
    })
}

fn parse(address: &str, document: &Document) -> Result<Parsed, DocumentError> {
    // Relative IRIs resolve against the address that sent the document (RFC 3986 §5.1.3).
    let base = document.moved_to.as_deref().unwrap_or(address);
    let failed = |error: String| DocumentError::Failed(format!("LOAD <{address}>: {error}"));
    let content_type = document.content_type.as_deref();
    let format = format_of(content_type, base).ok_or_else(|| {
        failed(format!(
            "{} is not an RDF format",
            content_type.unwrap_or("")
        ))
    })?;
    sparq_core::untrusted::check_untrusted(document.text.as_bytes(), format, Some(base))
        .map_err(failed)?;
    Graph::parse_to_triples_with_base(&document.text, format, base).map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_type_of_a_document_decides_before_its_extension() {
        for (content_type, address, format) in [
            (
                Some("text/turtle; charset=utf-8"),
                "http://e/d.nt",
                Some("turtle"),
            ),
            (
                Some("Application/N-Triples"),
                "http://e/d",
                Some("ntriples"),
            ),
            (Some("application/n-quads"), "http://e/d", Some("nquads")),
            (Some("application/trig"), "http://e/d", Some("trig")),
            (Some("application/rdf+xml"), "http://e/d", Some("rdfxml")),
            (Some("application/ld+json"), "http://e/d", Some("jsonld")),
            (Some("text/plain"), "http://e/d.nt", Some("ntriples")),
            (
                Some("text/plain; charset=utf-8"),
                "http://e/d.TriG?v=1.nt",
                Some("trig"),
            ),
            (
                Some("application/octet-stream"),
                "http://e/d.nq",
                Some("nquads"),
            ),
            (Some("text/plain"), "http://e/a.nt/d", Some("turtle")),
            (Some("application/xml"), "http://e/d.xml", Some("rdfxml")),
            (Some("application/json"), "http://e/d", Some("jsonld")),
            (None, "http://e/d.owl", Some("rdfxml")),
            (None, "http://e/d.jsonld", Some("jsonld")),
            (None, "http://e/d.ttl", Some("turtle")),
            (None, "http://e.nt", Some("turtle")),
            (Some("text/html"), "http://e/d.ttl", None),
            (Some("application/gzip"), "http://e/d.ttl.gz", None),
        ] {
            assert_eq!(
                format_of(content_type, address),
                format,
                "{content_type:?} {address}"
            );
        }
    }

    #[test]
    fn an_address_has_only_ascii() {
        assert_eq!(
            escaped("http://e/%20é/木?q=ü"),
            "http://e/%20%C3%A9/%E6%9C%A8?q=%C3%BC"
        );
        assert!(is_http("HTTPS://e/") && is_http("http://e/"));
        assert!(!is_http("file:///e") && !is_http("httpx://e") && !is_http("http:e"));
    }
}
