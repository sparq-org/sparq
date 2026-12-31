//! Reading the RDF documents that the command line names.

use crate::{die_unknown_format, load_quiet_raw, open_reader};
use sparq_core::dict::{Dict, Id};
use sparq_core::Graph;

/// The one name that the loaders know `format` by, so that all its names behave alike. Exits 2
/// on a format that this build cannot read.
pub(crate) fn rdf_format(format: &str) -> &'static str {
    match format {
        "turtle" | "ttl" | "text/turtle" | "application/turtle" => "turtle",
        "ntriples" | "n-triples" | "nt" | "application/n-triples" => "ntriples",
        "nquads" | "n-quads" | "nq" | "application/n-quads" => "nquads",
        "trig" | "application/trig" => "trig",
        #[cfg(feature = "jsonld")]
        "jsonld" | "json-ld" | "application/ld+json" => "jsonld",
        #[cfg(feature = "rdfxml")]
        "rdfxml" | "rdf-xml" | "application/rdf+xml" => "rdfxml",
        "hdt" => "hdt",
        _ => die_unknown_format(format),
    }
}

/// The format that the extension of `path` stands for, before one of a compression.
#[cfg(any(feature = "diff", feature = "shacl"))]
pub(crate) fn format_of_name(path: &str) -> Option<&'static str> {
    let path = path.to_ascii_lowercase();
    let name = sparq_codec::split_extension(&path).0;
    Some(match std::path::Path::new(name).extension()?.to_str()? {
        "nt" | "ntriples" => "ntriples",
        "ttl" | "turtle" => "turtle",
        "nq" | "nquads" => "nquads",
        "trig" => "trig",
        "jsonld" => "jsonld",
        "rdf" | "owl" | "rdfxml" => "rdfxml",
        "hdt" => "hdt",
        _ => return None,
    })
}

/// Whether documents in `format` (as [`rdf_format`] names it) can hold named graphs.
pub(crate) fn has_named_graphs(format: &str) -> bool {
    matches!(format, "nquads" | "trig" | "jsonld")
}

/// The `file:` URL of a document, which its relative IRIs resolve against (RFC 3986, section
/// 5.1.3). `None` for a pipe or a descriptor, and for formats without relative IRIs.
pub(crate) fn base_iri(path: &str, format: &str) -> Option<String> {
    use std::fmt::Write;
    let relative = matches!(format, "turtle" | "trig" | "rdfxml" | "jsonld" | "n3");
    let descriptor = crate::is_descriptor_or_device_path(std::path::Path::new(path))
        && !path.starts_with("/dev/shm/");
    if !relative || descriptor || !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let path = std::path::absolute(path).ok()?;
    let path = path.to_str()?.replace(std::path::MAIN_SEPARATOR, "/");
    let mut iri = String::from("file://");
    if !path.starts_with('/') {
        iri.push('/');
    }
    for byte in path.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => iri.push(byte as char),
            _ if b"-._~/:@!$&'()*+,;=".contains(&byte) => iri.push(byte as char),
            _ => write!(iri, "%{byte:02X}").expect("a String takes everything"),
        }
    }
    Some(iri)
}

/// The text of a possibly compressed document.
pub(crate) fn read_text(path: &str) -> Result<String, String> {
    let mut bytes = Vec::new();
    open_reader(path)
        .and_then(|mut reader| std::io::Read::read_to_end(&mut reader, &mut bytes))
        .map_err(|e| e.to_string())?;
    String::from_utf8(bytes).map_err(|_| "stream did not contain valid UTF-8".to_owned())
}

/// Runs `parse` without a base IRI, for which the loaders have their fast parsers, and again with
/// the one of the document if that meets a relative IRI. JSON-LD takes it at once: it drops a
/// relative IRI that has no base, where the other formats refuse the document.
pub(crate) fn with_base<T>(
    path: &str,
    format: &str,
    parse: impl Fn(Option<&str>) -> Result<T, String>,
) -> Result<T, String> {
    let base = base_iri(path, format);
    if format == "jsonld" {
        return parse(base.as_deref());
    }
    parse(None).or_else(|e| match base {
        Some(base) if e.contains("No scheme found in an absolute IRI") => parse(Some(&base)),
        _ => Err(e),
    })
}

/// The document as a dataset, or `None` when its format holds one graph only. Exits on an error.
pub(crate) fn dataset(path: &str, format: &str) -> Option<Graph> {
    may_have_named_graphs(path, format).then(|| load_quiet_raw(path, format))
}

/// Whether the document can hold named graphs, by its format and its name.
pub(crate) fn may_have_named_graphs(path: &str, format: &str) -> bool {
    !is_hdt(path, format) && has_named_graphs(rdf_format(format))
}

/// Whether the document is an HDT archive, by its format or its name.
fn is_hdt(path: &str, format: &str) -> bool {
    format == "hdt" || path.ends_with(".hdt") || path.ends_with(".hdt.gz")
}

/// The triples of a document that holds one graph, for a reasoner. Exits on an error.
pub(crate) fn parse_triples(path: &str, format: &str) -> (Dict, Vec<[Id; 3]>) {
    if is_hdt(path, format) {
        let graph = load_quiet_raw(path, "hdt");
        return (graph.dict().clone(), graph.iter_ids().collect());
    }
    let format = rdf_format(format);
    let text = read_text(path).unwrap_or_else(|e| {
        eprintln!("error reading {path}: {e}");
        std::process::exit(1);
    });
    with_base(path, format, |base| match base {
        Some(base) => Graph::parse_to_triples_with_base(&text, format, base),
        None => Graph::parse_to_triples(&text, format),
    })
    .unwrap_or_else(|e| {
        eprintln!("parse error: {e}");
        std::process::exit(1);
    })
}

/// A Notation3 document, with its base IRI stated in it. Exits on an error.
pub(crate) fn read_n3(path: &str) -> String {
    let text = read_text(path).unwrap_or_else(|e| {
        eprintln!("error reading {path}: {e}");
        std::process::exit(1);
    });
    match base_iri(path, "n3") {
        // On the first line, so that the line numbers of errors stay right.
        Some(base) => format!("@base <{base}> . {text}"),
        None => text,
    }
}

/// The number of named graphs of `graph`, and of the triples in them.
pub(crate) fn named_graphs(graph: &Graph) -> (usize, usize) {
    let (mut graphs, mut triples) = (0, 0);
    graph.for_named_graphs_with_prefix("", |_, named| {
        graphs += 1;
        triples += named.len();
    });
    (graphs, triples)
}

/// How many triples `graph` has, and how many of them are in named graphs.
pub(crate) fn size(graph: &Graph) -> String {
    match named_graphs(graph) {
        (0, _) => format!("{} triples", graph.len()),
        (graphs, triples) => format!(
            "{} triples ({triples} of them in {graphs} named graph(s))",
            graph.len() + triples
        ),
    }
}
