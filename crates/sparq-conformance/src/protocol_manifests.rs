//! Runs the W3C test manifests of the SPARQL 1.1 Protocol and the Graph Store HTTP Protocol.
//!
//! The manifests describe raw HTTP exchanges: requests in order, and for each response the
//! allowed status codes, the kind of result, and for a graph read the expected triples. Every
//! test gets its own in-process server ([`crate::service_loopback`]), filled with the named
//! graphs the test asks for. The data comes from `scripts/fetch-conformance.sh`.

use std::path::{Path, PathBuf};

use oxrdf::{NamedOrBlankNode, Term};
use sparq_core::Graph;

use crate::http_protocol::{send, url_encode, HttpRequest, HttpResponse, Outcome, SuiteReport};
use crate::manifest::{MF, UT};
use crate::quadset::{compare_quad_sets, dataset_quads, SetCompare};
use crate::rdf::{as_node, iri_to_path, parse_file, MiniGraph};
use crate::service_loopback::LoopbackEndpoint;

const HT: &str = "http://www.w3.org/2011/http#";
const HTS: &str = "http://www.w3.org/2011/http-statusCodes#";
const CNT: &str = "http://www.w3.org/2011/content#";
const LABEL: &str = "http://www.w3.org/2000/01/rdf-schema#label";

/// Where the server answers what the manifests address as `/sparql/` and `/gsp`. The graph
/// `/gsp/<path>` is a resource of its own, here `/graphs/<path>`.
const PATHS: [(&str, &str); 3] = [
    ("/sparql/", "/sparql"),
    ("/gsp/", "/graphs/"),
    ("/gsp", "/sparql/graph"),
];

/// The status that a test expects, and why the server answers `200` with no triples instead.
const ABSENT_GRAPH: &str = "a read of a graph that does not exist answers 200 with no triples, \
                            not 404 (docs/http-wire-contract.md, section 3)";

struct Expected {
    /// Local names of `hts:` resources, such as `Created` or `StatusCode4xx`.
    statuses: Vec<String>,
    boolean: Option<bool>,
    format: Option<String>,
    media_type: Option<String>,
    graph: Option<String>,
    /// The variable that stands for the value of `Location` in later requests.
    location: Option<String>,
}

struct Step {
    request: HttpRequest,
    expected: Expected,
}

struct ProtocolTest {
    name: String,
    graphs: Vec<(String, PathBuf)>,
    steps: Vec<Step>,
}

/// Runs every test of `manifests`, each against a server of its own.
pub fn run(manifests: &[PathBuf]) -> Result<SuiteReport, String> {
    let mut report = SuiteReport::default();
    for path in manifests {
        for test in read_manifest(path)? {
            let outcome = test.run();
            report.outcomes.push((test.name, outcome));
        }
    }
    Ok(report)
}

fn read_manifest(path: &Path) -> Result<Vec<ProtocolTest>, String> {
    let path = path
        .canonicalize()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let graph = MiniGraph::load(&path)?;
    let manifest = graph.subjects_with_type(&format!("{MF}Manifest"));
    let entries = manifest
        .first()
        .and_then(|m| graph.object(m, &format!("{MF}entries")))
        .ok_or_else(|| format!("{}: no mf:entries", path.display()))?;
    graph
        .checked_list(entries)?
        .iter()
        .map(|entry| {
            let node = as_node(entry).ok_or("a manifest entry is a literal")?;
            read_test(&graph, &node).map_err(|e| format!("{node}: {e}"))
        })
        .collect()
}

fn read_test(graph: &MiniGraph, test: &NamedOrBlankNode) -> Result<ProtocolTest, String> {
    let name = graph
        .str_object(test, &format!("{MF}name"))
        .ok_or("no mf:name")?;
    let mut graphs = Vec::new();
    for data in graph.objects(test, &format!("{UT}graphData")) {
        let data = as_node(data).ok_or("ut:graphData is a literal")?;
        let file = match graph.object(&data, &format!("{UT}graph")) {
            Some(Term::NamedNode(file)) => iri_to_path(file.as_str()),
            _ => None,
        };
        let label = graph.str_object(&data, LABEL);
        graphs.push(
            label
                .zip(file)
                .ok_or("ut:graphData without a graph or a label")?,
        );
    }
    let connection = node(graph, test, &format!("{MF}action"))?;
    let authority = graph
        .str_object(&connection, &format!("{HT}connectionAuthority"))
        .ok_or("no ht:connectionAuthority")?;
    let steps = list(graph, &connection, "requests")?
        .iter()
        .map(|request| read_step(graph, request, &authority))
        .collect::<Result<Vec<_>, String>>()?;
    if steps.is_empty() {
        return Err("no requests".into());
    }
    Ok(ProtocolTest {
        name,
        graphs,
        steps,
    })
}

fn read_step(
    graph: &MiniGraph,
    request: &NamedOrBlankNode,
    authority: &str,
) -> Result<Step, String> {
    let text = |property: &str| {
        graph
            .str_object(request, &format!("{HT}{property}"))
            .ok_or_else(|| format!("no ht:{property}"))
    };
    let path = text("absolutePath")?;
    let (prefix, served) = PATHS
        .into_iter()
        .find(|(prefix, _)| path.starts_with(prefix))
        .ok_or_else(|| format!("unknown path {path}"))?;
    let mut http = HttpRequest::new(
        &text("methodName")?,
        &format!("{served}{}", &path[prefix.len()..]),
    )
    .header("Host", authority);
    http.headers.extend(headers(graph, request)?);
    if let Some(body) = body(graph, request)? {
        http = http.body(body);
    }

    let response = node(graph, request, &format!("{HT}resp"))?;
    let of = |property: &str| graph.str_object(&response, &format!("{MF}{property}"));
    let statuses: Vec<String> = graph
        .objects(&response, &format!("{MF}expectedStatus"))
        .into_iter()
        .filter_map(|status| match status {
            Term::NamedNode(status) => status.as_str().strip_prefix(HTS).map(str::to_owned),
            _ => None,
        })
        .collect();
    if statuses.is_empty() {
        return Err("no mf:expectedStatus".into());
    }
    let graph_text = match body(graph, &response)? {
        Some(body) => Some(String::from_utf8(body).map_err(|e| e.to_string())?),
        None => None,
    };
    let expected = Expected {
        statuses,
        boolean: of("expectedBoolean").map(|b| b == "true"),
        format: of("expectedFormat"),
        media_type: headers(graph, &response)?
            .into_iter()
            .find(|(name, _)| name == "content-type")
            .map(|(_, value)| essence(&value).to_owned()),
        graph: graph_text,
        location: of("expectedLocation"),
    };
    Ok(Step {
        request: http,
        expected,
    })
}

fn node(
    graph: &MiniGraph,
    subject: &NamedOrBlankNode,
    property: &str,
) -> Result<NamedOrBlankNode, String> {
    graph
        .object(subject, property)
        .and_then(as_node)
        .ok_or_else(|| format!("no <{property}>"))
}

/// The members of an `ht:` list, or none where the property is absent.
fn list(
    graph: &MiniGraph,
    subject: &NamedOrBlankNode,
    property: &str,
) -> Result<Vec<NamedOrBlankNode>, String> {
    let Some(head) = graph.object(subject, &format!("{HT}{property}")) else {
        return Ok(Vec::new());
    };
    graph
        .checked_list(head)?
        .iter()
        .map(|member| as_node(member).ok_or_else(|| format!("ht:{property} holds a literal")))
        .collect()
}

fn headers(graph: &MiniGraph, message: &NamedOrBlankNode) -> Result<Vec<(String, String)>, String> {
    list(graph, message, "headers")?
        .iter()
        .map(|header| {
            let of = |property: &str| graph.str_object(header, &format!("{HT}{property}"));
            of("fieldName")
                .map(|name| name.to_ascii_lowercase())
                .zip(of("fieldValue"))
                .ok_or_else(|| "a header without a name or a value".into())
        })
        .collect()
}

fn body(graph: &MiniGraph, message: &NamedOrBlankNode) -> Result<Option<Vec<u8>>, String> {
    let Some(body) = graph
        .object(message, &format!("{HT}body"))
        .and_then(as_node)
    else {
        return Ok(None);
    };
    let chars = graph
        .str_object(&body, &format!("{CNT}chars"))
        .ok_or("a body without text")?;
    match graph
        .str_object(&body, &format!("{CNT}characterEncoding"))
        .as_deref()
    {
        Some("UTF-8") => Ok(Some(chars.into_bytes())),
        Some("UTF-16") => {
            let units = std::iter::once(0xFEFF).chain(chars.encode_utf16());
            Ok(Some(units.flat_map(u16::to_be_bytes).collect()))
        }
        other => Err(format!("unknown character encoding {other:?}")),
    }
}

/// A media type without its parameters.
fn essence(content_type: &str) -> &str {
    content_type.split(';').next().unwrap_or_default().trim()
}

impl ProtocolTest {
    fn run(&self) -> Outcome {
        let endpoint = match self.dataset() {
            Ok(dataset) => LoopbackEndpoint::serve(dataset),
            Err(why) => return Outcome::Fail(why),
        };
        let mut divergence = None;
        let mut variables: Vec<(&str, String)> = Vec::new();
        for (number, step) in self.steps.iter().enumerate() {
            let mut request = step.request.clone();
            for (name, value) in &variables {
                request.target = request.target.replace(name, &url_encode(value));
            }
            let response = match send(endpoint.addr(), &request) {
                Ok(response) => response,
                Err(why) => return Outcome::Fail(format!("request {}: {why}", number + 1)),
            };
            match step.expected.check(&request, &response) {
                Ok(()) => {}
                Err(_) if reads_an_absent_graph(&step.expected, &request, &response) => {
                    divergence = Some(ABSENT_GRAPH.to_owned());
                }
                Err(why) => {
                    return Outcome::Fail(format!(
                        "request {}, {} {}: {why}",
                        number + 1,
                        request.method,
                        request.target
                    ))
                }
            }
            if let Some((name, value)) = step
                .expected
                .location
                .as_deref()
                .zip(response.header("location"))
            {
                variables.push((name, value.to_owned()));
            }
        }
        divergence.map_or(Outcome::Pass, Outcome::Divergence)
    }

    fn dataset(&self) -> Result<Graph, String> {
        let mut quads = String::new();
        for (name, file) in &self.graphs {
            for triple in parse_file(file)? {
                quads.push_str(&format!("{triple} <{name}> .\n"));
            }
        }
        Graph::load_dataset(&quads, "nquads")
    }
}

fn reads_an_absent_graph(
    expected: &Expected,
    request: &HttpRequest,
    response: &HttpResponse,
) -> bool {
    matches!(request.method.as_str(), "GET" | "HEAD")
        && expected.statuses == ["NotFound"]
        && response.status == 200
        && response.body.is_empty()
}

impl Expected {
    fn check(&self, request: &HttpRequest, response: &HttpResponse) -> Result<(), String> {
        if !self
            .statuses
            .iter()
            .any(|status| status_matches(status, response.status))
        {
            return Err(format!(
                "status {} is none of {:?}: {}",
                response.status, self.statuses, response.body
            ));
        }
        let media_type = essence(response.content_type().unwrap_or_default());
        if let Some(expected) = &self.media_type {
            if media_type != expected {
                return Err(format!("media type {media_type:?} is not {expected}"));
            }
        }
        if let Some(format) = &self.format {
            check_format(format, media_type, &response.body)?;
        }
        if let Some(expected) = self.boolean {
            let json: serde_json::Value =
                serde_json::from_str(&response.body).map_err(|e| e.to_string())?;
            if json["boolean"] != expected {
                return Err(format!("the answer is not {expected}: {}", response.body));
            }
        }
        if self.location.is_some() && response.header("location").is_none() {
            return Err("no Location header".into());
        }
        match &self.graph {
            Some(expected) if request.method != "HEAD" => same_graph(expected, &response.body),
            _ => Ok(()),
        }
    }
}

fn status_matches(expected: &str, status: u16) -> bool {
    match expected {
        "OK" => status == 200,
        "Created" => status == 201,
        "NoContent" => status == 204,
        "NotFound" => status == 404,
        class => class
            .strip_prefix("StatusCode")
            .and_then(|class| class.strip_suffix("xx"))
            .is_some_and(|class| class == (status / 100).to_string()),
    }
}

fn check_format(format: &str, media_type: &str, body: &str) -> Result<(), String> {
    let is_ask =
        || serde_json::from_str::<serde_json::Value>(body).is_ok_and(|v| v["boolean"].is_boolean());
    let results = media_type == "application/sparql-results+json";
    let matches = match format {
        "boolean" => results && is_ask(),
        "tabular" => results && !is_ask(),
        "RDF" => media_type == "application/n-triples" || media_type == "text/turtle",
        other => return Err(format!("unknown format {other}")),
    };
    matches
        .then_some(())
        .ok_or_else(|| format!("{media_type:?} is not a {format} result: {body}"))
}

fn same_graph(expected: &str, actual: &str) -> Result<(), String> {
    let quads = |text: &str| Graph::load_str(text, "turtle").map(|graph| dataset_quads(&graph));
    match compare_quad_sets(&quads(expected)?, &quads(actual)?) {
        SetCompare::Equal => Ok(()),
        _ => Err(format!("other triples than expected: {actual}")),
    }
}
