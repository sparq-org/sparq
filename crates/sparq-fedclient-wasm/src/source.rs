use std::fmt::Write;

use serde::{Deserialize, Serialize};
use sparq_fedclient::discovery::{discover, well_known_void_url, MapFetcher};
use sparq_fedclient::{discovery, Capability, FilterClass};
use sparq_fedplan::{SourceDescriptor, SourceId};

const MAX_URL_BYTES: usize = 4096;
const MAX_DOCUMENT_BYTES: usize = 128 * 1024;
const MAX_EXPANDED_BYTES: usize = 1024 * 1024;
const MAX_STATEMENTS: usize = 4096;

// The user declares a source. An unversioned service has no ORDER/LIMIT claim
// and lets discovery read VoID without a reachability probe.
const DECLARATION: &str = "_:s <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/sparql-service-description#Service> .";

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Interface {
    Sparql,
    Brtpf,
    Tpf,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Source {
    pub url: String,
    pub interface: Interface,
    max_bindings: Option<u32>,
    service_description: Option<String>,
    void: Option<String>,
}

impl Source {
    pub fn read(&self) -> Result<(SourceDescriptor, Capability), String> {
        if self.url.len() > MAX_URL_BYTES {
            return Err(format!("URL exceeds {MAX_URL_BYTES} bytes"));
        }
        let url = oxiri::Iri::parse(self.url.as_str()).map_err(|e| format!("Invalid URL: {e}"))?;
        if !matches!(url.scheme(), "http" | "https")
            || url
                .authority()
                .is_none_or(|a| a.is_empty() || a.contains('@') || a.starts_with(':'))
        {
            return Err("Use an HTTP or HTTPS source URL without credentials".into());
        }
        if self.max_bindings == Some(0) {
            return Err("maxBindings must be positive".into());
        }
        let void_url = well_known_void_url(&self.url).ok_or("Missing URL authority")?;
        if self.url == void_url {
            return Err("Enter the source URL, not its VoID document URL".into());
        }
        let service = document(self.service_description.as_deref(), &self.url)
            .map_err(|e| format!("Service description: {e}"))?
            .unwrap_or_else(|| DECLARATION.to_owned());
        // Keep maps separate for sources on the same host with different pasted statistics.
        let mut map = MapFetcher::new().with(&self.url, service);
        if let Some(nt) =
            document(self.void.as_deref(), &void_url).map_err(|e| format!("VoID: {e}"))?
        {
            map = map.with(void_url, nt);
        }
        // With no HTTP fallback, a document without sd:Service says nothing about reachability.
        let found = discover(&self.url, &map).map_err(|_| {
            "Expected an sd:Service in the service description. Leave it blank if unknown."
        })?;
        let descriptor = found
            .descriptor
            .unwrap_or_else(|| SourceDescriptor::builder(SourceId::new(&self.url)).build());
        let capability = match self.interface {
            Interface::Sparql => Capability {
                pushable_filters: match found.capability.pushable_filters {
                    discovery::FilterClass::Full => FilterClass::Full,
                    discovery::FilterClass::None => FilterClass::None,
                },
                order_limit: found.capability.order_limit,
                aggregates: found.capability.aggregates,
                property_paths: found.capability.property_paths,
                ..Capability::endpoint()
            },
            Interface::Brtpf => Capability::brtpf(self.max_bindings.unwrap_or(1)),
            Interface::Tpf => Capability::tpf(),
        };
        Ok((descriptor, capability))
    }
}

// Discovery consumes N-Triples. Accept Turtle and resolve relative IRIs against the document.
fn document(rdf: Option<&str>, base: &str) -> Result<Option<String>, String> {
    let rdf = rdf.unwrap_or_default();
    if rdf.len() > MAX_DOCUMENT_BYTES {
        return Err(format!("Document exceeds {MAX_DOCUMENT_BYTES} bytes"));
    }
    if rdf.trim().is_empty() {
        return Ok(None);
    }
    sparq_core::untrusted::check_untrusted(rdf.as_bytes(), "turtle", Some(base))?;
    let parser = oxttl::TurtleParser::new()
        .with_base_iri(base)
        .map_err(|e| e.to_string())?;
    let mut nt = String::new();
    for (i, t) in parser.for_slice(rdf.as_bytes()).enumerate() {
        if i >= MAX_STATEMENTS {
            return Err(format!("Document exceeds {MAX_STATEMENTS} triples"));
        }
        let t = t.map_err(|e| e.to_string())?;
        writeln!(nt, "{t} .").map_err(|e| e.to_string())?;
        if nt.len() > MAX_EXPANDED_BYTES {
            return Err(format!(
                "Expanded document exceeds {MAX_EXPANDED_BYTES} bytes"
            ));
        }
    }
    Ok(Some(nt))
}
