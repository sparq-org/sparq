//! Serialisation out of a [`Graph`](crate::Graph) and the module-level JSON-LD document
//! functions `expand` / `compact` / `flatten` / `frame`, whose signatures and option names
//! follow pyld. Documents cross the Python boundary through the `json` module.

use pyo3::exceptions::{PyException, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyString};
use sparq_core::Graph as CoreGraph;
use sparq_engine::serialize::{self, JsonLdDocument, JsonLdForm, JsonLdPrettyOptions};
use sparq_jsonld::frame::FrameOptions;
use sparq_jsonld::{
    DocumentLoader, EmbedFlag, Json, JsonLdErrorCode, JsonLdOptions, NoopLoader, ProcessingMode,
    RdfDirection, RemoteDocument,
};
use std::sync::Mutex;

pyo3::create_exception!(
    sparq,
    JsonLdError,
    PyValueError,
    "A JSON-LD processing error. `code` is the specification's error code, for example \
     `\"loading remote context failed\"`."
);

/// Every JSON-LD entry point calls this first, so a wheel built without the `jsonld`
/// feature refuses JSON-LD output as it refuses JSON-LD input.
fn require_jsonld() -> PyResult<()> {
    if cfg!(feature = "jsonld") {
        Ok(())
    } else {
        Err(PyValueError::new_err(
            "JSON-LD support is not compiled into this wheel (the `jsonld` cargo feature)",
        ))
    }
}

/// A JSON-compatible Python value as [`Json`]. A top-level `str` is a string (an IRI to
/// load), not JSON text.
fn to_json(value: &Bound<'_, PyAny>) -> PyResult<Json> {
    let kwargs = PyDict::new(value.py());
    kwargs.set_item("allow_nan", false)?;
    let text: String = value
        .py()
        .import("json")?
        .call_method("dumps", (value,), Some(&kwargs))?
        .extract()?;
    Json::parse(&text).map_err(|e| PyValueError::new_err(e.to_string()))
}

fn to_python(py: Python<'_>, value: &Json) -> PyResult<Py<PyAny>> {
    let mut text = String::new();
    value.write(&mut text);
    Ok(py.import("json")?.call_method1("loads", (text,))?.unbind())
}

/// A pyld-style `documentLoader`: `loader(url, options)` returning a dict with `document`
/// and, optionally, `documentUrl`, `contentType` and `contextUrl`.
struct PyLoader {
    callable: Py<PyAny>,
    /// The first exception the callable raised, chained as the cause of the final error.
    raised: Mutex<Option<PyErr>>,
}

impl PyLoader {
    fn call(&self, py: Python<'_>, url: &str) -> PyResult<RemoteDocument> {
        let result = self.callable.bind(py).call1((url, PyDict::new(py)))?;
        let field = |name: &str| -> PyResult<Option<Bound<'_, PyAny>>> {
            let value = result.call_method1("get", (name,))?;
            Ok((!value.is_none()).then_some(value))
        };
        let text = |name: &str| field(name)?.map(|v| v.extract::<String>()).transpose();
        let document = field("document")?
            .ok_or_else(|| PyValueError::new_err("documentLoader returned no `document`"))?;
        let body = if document.is_instance_of::<PyString>() {
            document.extract()?
        } else {
            let mut body = String::new();
            to_json(&document)?.write(&mut body);
            body
        };
        let mut remote = RemoteDocument::new(
            body,
            text("documentUrl")?.unwrap_or_else(|| url.to_string()),
        );
        remote.content_type = text("contentType")?;
        remote.context_url = text("contextUrl")?;
        Ok(remote)
    }
}

impl DocumentLoader for PyLoader {
    fn load_document(&self, url: &str) -> Result<RemoteDocument, sparq_jsonld::JsonLdError> {
        Python::attach(|py| self.call(py, url)).map_err(|error| {
            let detail = format!("{url}: {error}");
            self.raised
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_or_insert(error);
            sparq_jsonld::JsonLdError::with_detail(JsonLdErrorCode::LoadingDocumentFailed, detail)
        })
    }
}

/// The parsed pyld-style options dict.
#[derive(Default)]
struct Options {
    jsonld: JsonLdOptions,
    frame: FrameOptions,
    loader: Option<PyLoader>,
    /// The names given with a value.
    given: Vec<String>,
}

impl Options {
    /// An unknown name or value is an error: a misspelt option must not pass unnoticed.
    fn parse(options: Option<&Bound<'_, PyDict>>) -> PyResult<Self> {
        let mut o = Options::default();
        for (key, value) in options.into_iter().flatten() {
            let key: String = key.extract()?;
            let bad = |expected: &str| {
                PyValueError::new_err(format!("JSON-LD option '{key}': expected {expected}"))
            };
            let boolean = || value.extract::<bool>().map_err(|_| bad("a bool"));
            let string = |expected| value.extract::<String>().map_err(|_| bad(expected));
            if value.is_none() && Self::supported(&key, None) {
                continue;
            }
            match key.as_str() {
                "base" => o.jsonld.base = Some(string("an IRI string")?),
                "processingMode" => {
                    let expected = "'json-ld-1.0' or 'json-ld-1.1'";
                    o.jsonld.processing_mode = match string(expected)?.as_str() {
                        "json-ld-1.0" => ProcessingMode::JsonLd10,
                        "json-ld-1.1" => ProcessingMode::JsonLd11,
                        _ => return Err(bad(expected)),
                    };
                }
                "rdfDirection" => {
                    let expected = "'i18n-datatype' or 'compound-literal'";
                    o.jsonld.rdf_direction = match string(expected)?.as_str() {
                        "i18n-datatype" => RdfDirection::I18nDatatype,
                        "compound-literal" => RdfDirection::CompoundLiteral,
                        _ => return Err(bad(expected)),
                    };
                }
                "embed" => {
                    let expected = "'@always', '@once', '@never', '@link' or a bool";
                    o.jsonld.embed = match value.extract::<bool>() {
                        Ok(true) => EmbedFlag::Once,
                        Ok(false) => EmbedFlag::Never,
                        Err(_) => match string(expected)?.as_str() {
                            "@always" => EmbedFlag::Always,
                            "@once" => EmbedFlag::Once,
                            "@never" => EmbedFlag::Never,
                            "@link" => EmbedFlag::Link,
                            _ => return Err(bad(expected)),
                        },
                    };
                }
                "expandContext" => o.jsonld.expand_context = Some(to_json(&value)?),
                "compactArrays" => o.jsonld.compact_arrays = boolean()?,
                "compactToRelative" => o.jsonld.compact_to_relative = boolean()?,
                "ordered" => o.jsonld.ordered = boolean()?,
                "explicit" => o.jsonld.explicit = boolean()?,
                "omitDefault" => o.jsonld.omit_default = boolean()?,
                "requireAll" => o.jsonld.require_all = boolean()?,
                "omitGraph" => o.frame.omit_graph = Some(boolean()?),
                "pruneBlankNodeIdentifiers" => {
                    o.frame.prune_blank_node_identifiers = Some(boolean()?)
                }
                "frameDefault" => o.frame.frame_default = boolean()?,
                "documentLoader" => {
                    if !value.is_callable() {
                        return Err(bad("a callable"));
                    }
                    o.loader = Some(PyLoader {
                        callable: value.clone().unbind(),
                        raised: Mutex::new(None),
                    });
                }
                _ => {
                    return Err(PyValueError::new_err(format!(
                        "unsupported JSON-LD option '{key}'"
                    )))
                }
            }
            o.given.push(key);
        }
        Ok(o)
    }

    /// With no output form, check the name alone.
    fn supported(name: &str, form: Option<&JsonLdDocument<'_>>) -> bool {
        match name {
            "rdfDirection" => true,
            "base" | "compactToRelative" | "compactArrays" | "processingMode" | "ordered"
            | "documentLoader" => matches!(
                form,
                None | Some(JsonLdDocument::Framed(_) | JsonLdDocument::Compacted(_))
            ),
            "embed" | "explicit" | "omitDefault" | "requireAll" => {
                matches!(form, None | Some(JsonLdDocument::Framed(_)))
            }
            "expandContext" | "omitGraph" | "pruneBlankNodeIdentifiers" | "frameDefault" => {
                form.is_none()
            }
            _ => false,
        }
    }

    /// The first given option that has no effect on `Graph.serialize` in `form`.
    fn unused_by(&self, form: &JsonLdDocument<'_>) -> Option<&str> {
        self.given
            .iter()
            .map(String::as_str)
            .find(|name| !Self::supported(name, Some(form)))
    }

    /// Runs `op` without the GIL, turning a processor error into a [`JsonLdError`]. An
    /// exception of the loader that is not an `Exception` (`KeyboardInterrupt`) passes through.
    fn run<T: Send>(
        &self,
        py: Python<'_>,
        op: impl Fn(&Self, &dyn DocumentLoader) -> Result<T, sparq_jsonld::JsonLdError> + Send + Sync,
    ) -> PyResult<T> {
        py.detach(|| match &self.loader {
            Some(loader) => op(self, loader),
            None => op(self, &NoopLoader),
        })
        .map_err(|error| {
            let raised = JsonLdError::new_err(error.to_string());
            if let Err(e) = raised.value(py).setattr("code", error.code().as_str()) {
                return e;
            }
            if let Some(loader) = &self.loader {
                let cause = loader
                    .raised
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                match cause {
                    Some(e) if !e.is_instance_of::<PyException>(py) => return e,
                    cause => raised.set_cause(py, cause),
                }
            }
            raised
        })
    }
}

/// Expand a JSON-LD document: a list of node objects with full IRIs and no `@context`.
///
/// `input` is a JSON-compatible value, or a `str` IRI to load. `options` takes pyld's option
/// names. No remote document is fetched unless `options["documentLoader"]` is given; without
/// it a remote `@context` raises `JsonLdError`.
#[pyfunction]
#[pyo3(signature = (input, options=None))]
pub fn expand(
    py: Python<'_>,
    input: &Bound<'_, PyAny>,
    options: Option<&Bound<'_, PyDict>>,
) -> PyResult<Py<PyAny>> {
    require_jsonld()?;
    let (input, options) = (to_json(input)?, Options::parse(options)?);
    let out = options.run(py, |o, loader| {
        sparq_jsonld::expand(&input, &o.jsonld, loader)
    })?;
    to_python(py, &out)
}

/// Compact a JSON-LD document against `ctx` (a context, or a document whose `@context` is
/// used). See `expand` for `input` and `options`.
#[pyfunction]
#[pyo3(signature = (input, ctx, options=None))]
pub fn compact(
    py: Python<'_>,
    input: &Bound<'_, PyAny>,
    ctx: &Bound<'_, PyAny>,
    options: Option<&Bound<'_, PyDict>>,
) -> PyResult<Py<PyAny>> {
    require_jsonld()?;
    let (input, ctx, options) = (to_json(input)?, to_json(ctx)?, Options::parse(options)?);
    let out = options.run(py, |o, loader| {
        sparq_jsonld::compact::compact(&input, &ctx, &o.jsonld, loader)
    })?;
    to_python(py, &out)
}

/// Flatten a JSON-LD document to one node object per subject, compacted against `ctx` when
/// it is given. See `expand` for `input` and `options`.
#[pyfunction]
#[pyo3(signature = (input, ctx=None, options=None))]
pub fn flatten(
    py: Python<'_>,
    input: &Bound<'_, PyAny>,
    ctx: Option<&Bound<'_, PyAny>>,
    options: Option<&Bound<'_, PyDict>>,
) -> PyResult<Py<PyAny>> {
    require_jsonld()?;
    let (input, options) = (to_json(input)?, Options::parse(options)?);
    let ctx = ctx.map(to_json).transpose()?;
    let out = options.run(py, |o, loader| {
        sparq_jsonld::flatten::flatten_with_context(&input, ctx.as_ref(), &o.jsonld, loader)
    })?;
    to_python(py, &out)
}

/// Frame a JSON-LD document: select and nest the nodes that match `frame`, compacted
/// against the frame's `@context`. See `expand` for `input` and `options`.
#[pyfunction]
#[pyo3(signature = (input, frame, options=None))]
pub fn frame(
    py: Python<'_>,
    input: &Bound<'_, PyAny>,
    frame: &Bound<'_, PyAny>,
    options: Option<&Bound<'_, PyDict>>,
) -> PyResult<Py<PyAny>> {
    require_jsonld()?;
    let (input, frame, options) = (to_json(input)?, to_json(frame)?, Options::parse(options)?);
    let out = options.run(py, |o, loader| {
        sparq_jsonld::frame::frame(&input, &frame, &o.jsonld, &o.frame, loader)
    })?;
    to_python(py, &out)
}

/// The body of `Graph.serialize`.
pub fn serialize_graph(
    py: Python<'_>,
    g: &CoreGraph,
    format: &str,
    context: Option<&Bound<'_, PyAny>>,
    frame: Option<&Bound<'_, PyAny>>,
    options: Option<&Bound<'_, PyDict>>,
) -> PyResult<String> {
    let refuse = |message: String| Err(PyValueError::new_err(message));
    let plain: Option<fn(&CoreGraph) -> String> = match format {
        "turtle" | "ttl" => Some(serialize::graph_to_turtle),
        "turtle-pretty" | "ttl-pretty" => Some(serialize::graph_to_turtle_pretty),
        "trig" => Some(serialize::graph_to_trig),
        "trig-pretty" => Some(serialize::graph_to_trig_pretty),
        "nquads" | "n-quads" => Some(serialize::graph_to_nquads),
        "ntriples" | "n-triples" => Some(default_graph_ntriples),
        "jsonld-compacted" => Some(|g| serialize::graph_to_jsonld(g, JsonLdForm::Compacted)),
        "jsonld-pretty-compacted" => {
            Some(|g| serialize::graph_to_jsonld_pretty(g, JsonLdForm::Compacted))
        }
        // Without options the direct writer gives these two forms, as in the CLI.
        "jsonld" | "json-ld" | "jsonld-expanded" if options.is_none() => {
            Some(|g| serialize::graph_to_jsonld(g, JsonLdForm::Expanded))
        }
        "jsonld-pretty" | "json-ld-pretty" | "jsonld-pretty-expanded" if options.is_none() => {
            Some(|g| serialize::graph_to_jsonld_pretty(g, JsonLdForm::Expanded))
        }
        "jsonld-flattened" if options.is_none() => {
            Some(|g| serialize::graph_to_jsonld(g, JsonLdForm::Flattened))
        }
        "jsonld-pretty-flattened" if options.is_none() => {
            Some(|g| serialize::graph_to_jsonld_pretty(g, JsonLdForm::Flattened))
        }
        _ => None,
    };
    if format.starts_with("json") {
        require_jsonld()?;
    }
    // Compaction leaves named graphs closed. Dataset writers need every slot open.
    if format.starts_with("json") || matches!(format, "trig" | "trig-pretty" | "nquads" | "n-quads")
    {
        py.detach(|| g.open_all_named())?;
    }
    let (needs_context, needs_frame) = (
        matches!(
            format,
            "jsonld-compact"
                | "json-ld-compact"
                | "jsonld-compact-pretty"
                | "json-ld-compact-pretty"
        ),
        matches!(
            format,
            "jsonld-framed" | "json-ld-framed" | "jsonld-framed-pretty" | "json-ld-framed-pretty"
        ),
    );
    for (name, given, needed) in [
        ("context", context.is_some(), needs_context),
        ("frame", frame.is_some(), needs_frame),
    ] {
        if given != needed {
            let verb = if needed { "needs" } else { "takes no" };
            return refuse(format!("format '{format}' {verb} `{name}`"));
        }
    }
    if let Some(write) = plain {
        if options.is_some() {
            return refuse(format!("format '{format}' takes no `options`"));
        }
        return Ok(py.detach(|| write(g)));
    }
    let options = Options::parse(options)?;
    let template = context
        .or(frame)
        .map(to_json)
        .transpose()?
        .unwrap_or_default();
    let (form, pretty) = match format {
        "jsonld" | "json-ld" | "jsonld-expanded" => (JsonLdDocument::Expanded, false),
        "jsonld-pretty" | "json-ld-pretty" | "jsonld-pretty-expanded" => {
            (JsonLdDocument::Expanded, true)
        }
        "jsonld-flattened" => (JsonLdDocument::Flattened, false),
        "jsonld-pretty-flattened" => (JsonLdDocument::Flattened, true),
        "jsonld-compact" | "json-ld-compact" => (JsonLdDocument::Compacted(&template), false),
        "jsonld-compact-pretty" | "json-ld-compact-pretty" => {
            (JsonLdDocument::Compacted(&template), true)
        }
        "jsonld-framed" | "json-ld-framed" => (JsonLdDocument::Framed(&template), false),
        "jsonld-framed-pretty" | "json-ld-framed-pretty" => {
            (JsonLdDocument::Framed(&template), true)
        }
        _ => {
            return refuse(format!(
                "unknown serialization format '{format}' (known: turtle | turtle-pretty | trig | \
                 trig-pretty | nquads | ntriples | jsonld[-expanded|-flattened|-compacted] | \
                 jsonld-pretty[-expanded|-flattened|-compacted] | jsonld-compact[-pretty] | \
                 jsonld-framed[-pretty])"
            ))
        }
    };
    if let Some(name) = options.unused_by(&form) {
        return refuse(format!(
            "JSON-LD option '{name}' has no effect on Graph.serialize to '{format}'"
        ));
    }
    options.run(py, |o, loader| {
        let out = serialize::graph_to_jsonld_document(g, form, &o.jsonld, loader)?;
        Ok(if pretty {
            serialize::pretty_jsonld(&out, &JsonLdPrettyOptions::default())
        } else {
            out
        })
    })
}

/// The default graph as N-Triples.
fn default_graph_ntriples(g: &CoreGraph) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for [s, p, o] in crate::all_triples(g) {
        let dict = g.dict();
        writeln!(out, "{} {} {} .", dict.term(s), dict.term(p), dict.term(o))
            .expect("writing to a String cannot fail");
    }
    out
}
