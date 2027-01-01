//! JSON-LD 1.1 Deserialize JSON-LD to RDF, Object to RDF, and List to RDF algorithms.

use crate::context::budget;
use crate::context::iri::{is_absolute_iri, is_blank_node};
use crate::from_rdf::{RdfQuad, RdfTerm};
use crate::fx::{FxMap, FxSet};
use crate::json::ArrayItems;
use crate::node_map::BlankNodeIssuer;
use crate::{DocumentLoader, Json, JsonLdError, JsonParseError, JsonLdErrorCode as E, JsonLdOptions, RdfDirection};

pub(crate) mod limits;
pub use limits::ToRdfLimits;

macro_rules! rdf {
    ($name:literal) => {
        concat!("http://www.w3.org/1999/02/22-rdf-syntax-ns#", $name)
    };
}
macro_rules! xsd {
    ($name:literal) => {
        concat!("http://www.w3.org/2001/XMLSchema#", $name)
    };
}

/// Expand a JSON-LD document (or a URL string loaded through `loader`) and
/// convert it to an RDF dataset under the default [limits](ToRdfLimits).
/// Honors `expand_context`, `rdf_direction` and `produce_generalized_rdf`.
/// Returns distinct quads in first-emission order, with blank nodes relabelled
/// in document order. Sink callbacks can receive the same quad more than once.
pub fn to_rdf(
    input: &Json,
    options: &JsonLdOptions,
    loader: &dyn DocumentLoader,
) -> Result<Vec<RdfQuad>, JsonLdError> {
    to_rdf_with_limits(input, options, loader, ToRdfLimits::default())
}

/// Like [`to_rdf`], with caller-selected resource limits. Exhaustion returns a
/// structured error with a diagnostic and never a partial dataset.
pub fn to_rdf_with_limits(
    input: &Json,
    options: &JsonLdOptions,
    loader: &dyn DocumentLoader,
    limits: ToRdfLimits,
) -> Result<Vec<RdfQuad>, JsonLdError> {
    let mut dataset = Dataset::default();
    to_rdf_sink(input, options, loader, limits, &mut dataset)?;
    // Keep only references in the deduplication set. Retain in insertion order.
    let mut seen = FxSet::default();
    let keep: Vec<_> = dataset.quads.iter().map(|q| seen.insert(q)).collect();
    drop(seen);
    let mut keep = keep.into_iter();
    dataset.quads.retain(|_| keep.next().unwrap());
    Ok(dataset.quads)
}

/// Receives the quads of [`to_rdf_sink`] as terms of its own choosing, so a store can intern
/// each term once instead of building an intermediate dataset.
pub trait RdfSink {
    /// A term. Cloned for each quad the subject, predicate or graph name recurs in.
    type Term: Clone;

    /// Whether the sink keeps the text of a term once, however many quads it is in. Then
    /// [`ToRdfLimits::max_bytes`] counts the input and the expanded document, which hold all
    /// that text, but not the terms of every quad.
    const INTERNS: bool = false;

    /// An absolute IRI.
    fn iri(&mut self, iri: &str) -> Self::Term;

    /// The blank node that the document labels `label` (without the `_:`). The label can be any
    /// string, so a sink that keeps labels must check that it is a valid one.
    fn labelled_blank(&mut self, label: &str) -> Self::Term;

    /// A blank node distinct from every other one.
    fn fresh_blank(&mut self) -> Self::Term;

    /// A literal with a datatype.
    fn typed_literal(&mut self, lexical: String, datatype: &str) -> Self::Term;

    /// A language-tagged string. `direction` is `ltr` or `rtl`, and is given only when
    /// [`JsonLdOptions::rdf_direction`] leaves the direction out of the RDF.
    fn language_literal(
        &mut self,
        lexical: String,
        language: String,
        direction: Option<&str>,
    ) -> Self::Term;

    /// One quad. A quad that the document states twice can arrive twice.
    fn quad(
        &mut self,
        subject: &Self::Term,
        predicate: &Self::Term,
        object: Self::Term,
        graph: Option<&Self::Term>,
    );

    /// Whether the sink wants no more quads. Asked after each one; the conversion then fails.
    fn stopped(&self) -> bool {
        false
    }
}

/// Expand a JSON-LD document and hand its quads to `sink` as it is walked, so those of a nested
/// node come before the quad that links to it. After an error the sink holds part of the
/// dataset, which the caller must discard.
pub fn to_rdf_sink<S: RdfSink>(
    input: &Json,
    options: &JsonLdOptions,
    loader: &dyn DocumentLoader,
    limits: ToRdfLimits,
    sink: &mut S,
) -> Result<(), JsonLdError> {
    let expanded = limits.expand(input, options, loader)?;
    convert_expanded(expanded, options, limits, sink)
}

/// Like [`to_rdf_sink`] for the text of a JSON-LD document. The items of a top-level array, or
/// of the `@graph` array in an object that has just a `@context` before it, are parsed, expanded
/// and converted one at a time. A top-level JSON string yields no quads, even if it
/// contains an absolute IRI. On error, discard any quads already delivered.
pub fn to_rdf_sink_str<S: RdfSink>(
    text: &str,
    options: &JsonLdOptions,
    loader: &dyn DocumentLoader,
    limits: ToRdfLimits,
    sink: &mut S,
) -> Result<(), JsonLdError> {
    let Some(mut items) = ArrayItems::new(text) else {
        let input = Json::parse(text).map_err(invalid_json)?;
        // A string is a value without a node here, and not the URL of the document to load.
        if input.as_str().is_some() {
            return Ok(());
        }
        let expanded = limits.expand(&input, options, loader)?;
        drop(input);
        return convert_expanded(expanded, options, limits, sink);
    };
    let mut converter = Converter::new(options, limits, sink);
    let converted = limits.expand_items(&mut items, options, loader, |item| {
        converter.nodes(item, &Graph::Default)
    });
    converted.map_err(|error| match Json::parse(text) {
        // What an item means does not matter in a text that is not JSON further on.
        Err(invalid) if !error.is_limit => invalid_json(invalid),
        _ => error,
    })
}

fn invalid_json(error: JsonParseError) -> JsonLdError {
    if error.message == crate::json::NESTS_TOO_DEEPLY {
        return JsonLdError::limit(crate::json::NESTS_TOO_DEEPLY);
    }
    JsonLdError::with_detail(E::LoadingDocumentFailed, error.to_string())
}

fn convert_expanded<S: RdfSink>(
    expanded: Json,
    options: &JsonLdOptions,
    limits: ToRdfLimits,
    sink: &mut S,
) -> Result<(), JsonLdError> {
    let mut bytes = limits.max_bytes;
    // Expansion adds array wrappers around properties and an outer array.
    // Bound the resulting tree separately before the recursive walk.
    limits::check_tree(&expanded, limits::MAX_EXPANDED_DEPTH, &mut bytes)?;
    Converter::new(options, limits, sink).nodes(expanded, &Graph::Default)
}

/// The dataset in the crate's own model, with blank nodes relabelled in document order.
#[derive(Default)]
struct Dataset {
    quads: Vec<RdfQuad>,
    issuer: BlankNodeIssuer,
}

impl RdfSink for Dataset {
    type Term = RdfTerm;

    fn iri(&mut self, iri: &str) -> RdfTerm {
        RdfTerm::iri(iri)
    }

    fn labelled_blank(&mut self, label: &str) -> RdfTerm {
        RdfTerm::blank(&self.issuer.issue(Some(label))[2..])
    }

    fn fresh_blank(&mut self) -> RdfTerm {
        RdfTerm::blank(&self.issuer.issue(None)[2..])
    }

    fn typed_literal(&mut self, lexical: String, datatype: &str) -> RdfTerm {
        RdfTerm::typed_literal(lexical, datatype)
    }

    fn language_literal(&mut self, lexical: String, language: String, _: Option<&str>) -> RdfTerm {
        RdfTerm::lang_literal(lexical, language)
    }

    fn quad(&mut self, s: &RdfTerm, p: &RdfTerm, o: RdfTerm, g: Option<&RdfTerm>) {
        self.quads
            .push(RdfQuad::new(s.clone(), p.clone(), o, g.cloned()));
    }
}

/// A term and the bytes it charges to the limit each time it is emitted.
#[derive(Clone)]
struct Term<T> {
    term: T,
    bytes: usize,
}

/// The graph being converted.
enum Graph<T> {
    Default,
    /// The number of the node that holds the graph, and its term. It has none when it is a
    /// relative reference, and then the graph's quads are dropped.
    Named(usize, Option<Term<T>>),
}

impl<T> Graph<T> {
    fn number(&self) -> usize {
        match self {
            Graph::Default => 0,
            Graph::Named(number, _) => *number,
        }
    }
}

struct Converter<'a, S: RdfSink> {
    options: &'a JsonLdOptions,
    sink: &'a mut S,
    /// The number of the last numbered node.
    nodes: usize,
    /// The number of each identifier and property that needed one.
    numbers: FxMap<String, usize>,
    /// The `@index` of each node of a graph that has one. It must not differ between the node's
    /// occurrences.
    indexes: FxMap<(usize, String), Json>,
    /// The graph, subject, property and JSON text of each compound literal. Every conversion
    /// of one makes a new blank node, so a repeated one is dropped here. Names are kept as
    /// numbers, or the set could outgrow the document by far.
    compounds: FxSet<(usize, usize, usize, String)>,
    bytes: usize,
    quads: usize,
}

type Object<T> = Result<Option<Term<T>>, JsonLdError>;

impl<'a, S: RdfSink> Converter<'a, S> {
    fn new(options: &'a JsonLdOptions, limits: ToRdfLimits, sink: &'a mut S) -> Self {
        Self {
            options,
            sink,
            nodes: 0,
            numbers: FxMap::default(),
            indexes: FxMap::default(),
            compounds: FxSet::default(),
            bytes: limits.max_bytes,
            quads: limits.max_quads,
        }
    }

    /// Converts the node objects of `element` and of its lists. Anything else has no subject and
    /// is dropped.
    fn nodes(&mut self, element: Json, graph: &Graph<S::Term>) -> Result<(), JsonLdError> {
        for item in into_items(element) {
            let Json::Obj(mut members) = item else {
                continue;
            };
            if let Some(list) = members.iter().position(|(k, _)| k == "@list") {
                self.nodes(members.swap_remove(list).1, graph)?;
            } else if !is_value_or_list(&members) {
                self.node(members, graph)?;
            }
        }
        Ok(())
    }

    /// Converts a node object and everything nested in it. The result is its term.
    fn node(&mut self, members: Vec<(String, Json)>, graph: &Graph<S::Term>) -> Object<S::Term> {
        let id = match members.iter().find(|(k, _)| k == "@id") {
            // An identifier that expanded to null: neither a term nor a node.
            Some((_, id)) if id.is_null() => return Ok(None),
            Some((_, Json::Str(id))) => Some(id.clone()),
            _ => None,
        };
        let (id, subject) = match id {
            Some(id) => {
                let term = self.resource(&id);
                (Some(id), term)
            }
            None => (None, Some(self.fresh_blank())),
        };
        // Set once needed.
        let mut number = None;
        for (key, value) in members {
            match key.as_str() {
                "@id" => {}
                "@index" => self.index(graph, id.as_deref(), value)?,
                "@included" => self.nodes(value, graph)?,
                "@type" => {
                    let predicate = self.iri(rdf!("type"));
                    for name in distinct_items(value) {
                        let object = name.as_str().and_then(|name| self.resource(name));
                        self.emit(&subject, &Some(predicate.clone()), object, graph)?;
                    }
                }
                "@graph" => {
                    let number = *number.get_or_insert_with(|| self.number(id.as_deref()));
                    self.nodes(value, &Graph::Named(number, subject.clone()))?;
                }
                "@reverse" => {
                    let Json::Obj(properties) = value else {
                        continue;
                    };
                    for (property, values) in properties {
                        let predicate = self.predicate(&property);
                        for item in distinct_items(values) {
                            let Json::Obj(members) = item else { continue };
                            if is_value_or_list(&members) {
                                continue;
                            }
                            let node = self.node(members, graph)?;
                            self.emit(&node, &predicate, subject.clone(), graph)?;
                        }
                    }
                }
                property if property.starts_with('@') => {}
                property => {
                    let predicate = self.predicate(property);
                    let live = subject.is_some()
                        && predicate.is_some()
                        && !matches!(graph, Graph::Named(_, None));
                    let mut place = None;
                    for item in distinct_items(value) {
                        if live && self.is_compound(&item) {
                            let (node, property) = *place.get_or_insert_with(|| {
                                let node = number.get_or_insert_with(|| self.number(id.as_deref()));
                                (*node, self.number(Some(property)))
                            });
                            let mut text = String::new();
                            item.write(&mut text);
                            let literal = (graph.number(), node, property, text);
                            if !self.compounds.insert(literal) {
                                continue;
                            }
                        }
                        let object = self.object(item, graph, live)?;
                        self.emit(&subject, &predicate, object, graph)?;
                    }
                }
            }
        }
        Ok(subject)
    }

    /// A number for a node or property: the same one for the same identifier, otherwise a new one.
    fn number(&mut self, id: Option<&str>) -> usize {
        if let Some(&number) = id.and_then(|id| self.numbers.get(id)) {
            return number;
        }
        self.nodes += 1;
        if let Some(id) = id {
            self.numbers.insert(id.to_string(), self.nodes);
        }
        self.nodes
    }

    /// Whether a value object becomes a blank node of its own.
    fn is_compound(&self, item: &Json) -> bool {
        self.options.rdf_direction == RdfDirection::CompoundLiteral
            && item.is_value_object()
            && item.get("@direction").is_some()
    }

    /// Two occurrences of a node cannot give it different indexes.
    fn index(
        &mut self,
        graph: &Graph<S::Term>,
        id: Option<&str>,
        index: Json,
    ) -> Result<(), JsonLdError> {
        let Some(id) = id else { return Ok(()) };
        let known = self.indexes.entry((graph.number(), id.to_string()));
        if *known.or_insert_with(|| index.clone()) != index {
            return Err(JsonLdError::new(E::ConflictingIndexes));
        }
        Ok(())
    }

    fn iri(&mut self, iri: &str) -> Term<S::Term> {
        Term {
            term: self.sink.iri(iri),
            bytes: iri.len(),
        }
    }

    fn fresh_blank(&mut self) -> Term<S::Term> {
        Term {
            term: self.sink.fresh_blank(),
            bytes: 4,
        }
    }

    /// The term of an identifier: none for a relative reference.
    fn resource(&mut self, id: &str) -> Option<Term<S::Term>> {
        if let Some(label) = id.strip_prefix("_:") {
            Some(Term {
                term: self.sink.labelled_blank(label),
                bytes: label.len(),
            })
        } else {
            is_absolute_iri(id).then(|| self.iri(id))
        }
    }

    /// The term of a property: none for a blank node, except in generalized RDF.
    fn predicate(&mut self, property: &str) -> Option<Term<S::Term>> {
        if is_blank_node(property) && !self.options.produce_generalized_rdf {
            return None;
        }
        self.resource(property)
    }

    /// Emits a quad if all of its terms exist.
    fn emit(
        &mut self,
        subject: &Option<Term<S::Term>>,
        predicate: &Option<Term<S::Term>>,
        object: Option<Term<S::Term>>,
        graph: &Graph<S::Term>,
    ) -> Result<(), JsonLdError> {
        let (Some(s), Some(p), Some(o)) = (subject, predicate, object) else {
            return Ok(());
        };
        let g = match graph {
            Graph::Default => None,
            Graph::Named(_, Some(name)) => Some(name),
            Graph::Named(_, None) => return Ok(()),
        };
        self.quads = self
            .quads
            .checked_sub(1)
            .ok_or_else(|| JsonLdError::limit(crate::error::TO_RDF_QUADS))?;
        if !S::INTERNS {
            let bytes = s.bytes + p.bytes + o.bytes + g.map_or(0, |g| g.bytes);
            limits::charge(&mut self.bytes, bytes)?;
        }
        self.sink.quad(&s.term, &p.term, o.term, g.map(|g| &g.term));
        if self.sink.stopped() {
            return Err(JsonLdError::limit(crate::error::SINK_FULL));
        }
        Ok(())
    }

    /// The term of a property value or list item, converting any node or list in it. If the quad
    /// that links to it is dropped (`live` is false), only the nodes in it are converted.
    fn object(&mut self, item: Json, graph: &Graph<S::Term>, live: bool) -> Object<S::Term> {
        let Json::Obj(mut members) = item else {
            return Ok(None);
        };
        if members.iter().any(|(k, _)| k == "@value") {
            return if live {
                self.literal(members, graph)
            } else {
                Ok(None)
            };
        }
        match members.iter().position(|(k, _)| k == "@list") {
            Some(list) => self.list(members.swap_remove(list).1, graph, live),
            None => self.node(members, graph),
        }
    }

    fn list(&mut self, items: Json, graph: &Graph<S::Term>, live: bool) -> Object<S::Term> {
        let mut objects = Vec::new();
        for item in into_items(items) {
            objects.push(self.object(item, graph, live)?);
        }
        if !live {
            return Ok(None);
        }
        let mut tail = self.iri(rdf!("nil"));
        if objects.is_empty() {
            return Ok(Some(tail));
        }
        let first = Some(self.iri(rdf!("first")));
        let rest = Some(self.iri(rdf!("rest")));
        for object in objects.into_iter().rev() {
            let cell = self.fresh_blank();
            let subject = Some(cell.clone());
            self.emit(&subject, &first, object, graph)?;
            self.emit(&subject, &rest, Some(tail), graph)?;
            tail = cell;
        }
        Ok(Some(tail))
    }

    fn typed(&mut self, lexical: String, datatype: &str) -> Term<S::Term> {
        Term {
            bytes: lexical.len() + datatype.len(),
            term: self.sink.typed_literal(lexical, datatype),
        }
    }

    fn literal(&mut self, members: Vec<(String, Json)>, graph: &Graph<S::Term>) -> Object<S::Term> {
        let (mut value, mut datatype, mut language, mut direction) = (None, None, None, None);
        for (key, member) in members {
            match (key.as_str(), member) {
                ("@value", member) => value = Some(member),
                ("@type", Json::Str(s)) => datatype = Some(s),
                ("@language", Json::Str(s)) => language = Some(s),
                ("@direction", Json::Str(s)) => direction = Some(s),
                _ => {}
            }
        }
        let value = value.unwrap_or_else(Json::null);
        let datatype = datatype.as_deref();
        if datatype == Some("@json") {
            let lexical = canonical_json(&value)?;
            return Ok(Some(self.typed(lexical, rdf!("JSON"))));
        }
        if datatype.is_some_and(|d| !is_absolute_iri(d))
            || value.is_null()
            || language
                .as_deref()
                .is_some_and(|lang| !crate::from_rdf::well_formed_language(lang))
        {
            return Ok(None);
        }
        let mut native = xsd!("string");
        let lexical = match value {
            Json::Str(s) => s,
            Json::Raw(raw) if raw == "true" || raw == "false" => {
                native = xsd!("boolean");
                raw
            }
            Json::Raw(raw) => {
                let n: f64 = raw
                    .parse()
                    .map_err(|_| JsonLdError::new(E::InvalidValueObjectValue))?;
                if !n.is_finite() {
                    return Err(JsonLdError::new(E::InvalidValueObjectValue));
                }
                let (lexical, native) = if datatype == Some(xsd!("double")) {
                    (double(n), xsd!("double"))
                } else if is_canonical_integer(&raw) {
                    // As written, since a float cannot hold every integer beyond 2^53.
                    (raw, xsd!("integer"))
                } else if n.fract() != 0.0 || n.abs() >= 1e21 {
                    (double(n), xsd!("double"))
                } else if n == 0.0 {
                    ("0".into(), xsd!("integer"))
                } else {
                    (format!("{n:.0}"), xsd!("integer"))
                };
                return Ok(Some(self.typed(lexical, datatype.unwrap_or(native))));
            }
            _ => return Err(JsonLdError::new(E::InvalidValueObjectValue)),
        };
        let language = language.map(|lang| lang.to_lowercase());
        match (self.options.rdf_direction, direction.as_deref()) {
            (RdfDirection::I18nDatatype, Some(direction)) => {
                let language = language.unwrap_or_default();
                let datatype = format!("https://www.w3.org/ns/i18n#{language}_{direction}");
                Ok(Some(self.typed(lexical, &datatype)))
            }
            (RdfDirection::CompoundLiteral, Some(direction)) => {
                let node = Some(self.fresh_blank());
                for (property, text) in [
                    (rdf!("value"), Some(lexical)),
                    (rdf!("language"), language),
                    (rdf!("direction"), Some(direction.to_string())),
                ] {
                    if let Some(text) = text {
                        let predicate = Some(self.iri(property));
                        let object = self.typed(text, xsd!("string"));
                        self.emit(&node, &predicate, Some(object), graph)?;
                    }
                }
                Ok(node)
            }
            (_, direction) => Ok(Some(match language {
                Some(language) => Term {
                    bytes: lexical.len() + language.len(),
                    term: self.sink.language_literal(lexical, language, direction),
                },
                None => self.typed(lexical, datatype.unwrap_or(native)),
            })),
        }
    }
}

fn is_value_or_list(members: &[(String, Json)]) -> bool {
    members.iter().any(|(k, _)| k == "@value" || k == "@list")
}

/// The items of an array, or the value itself as the only one.
fn into_items(value: Json) -> Vec<Json> {
    match value {
        Json::Arr(items) => items,
        other => vec![other],
    }
}

/// Up to this many values, a property's repeated ones are dropped before conversion.
const LINEAR_DEDUP: usize = 16;

/// The items of a property's value, without the repeated ones if there are few. A repeated
/// type, literal or node reference adds nothing to the dataset. Other nodes and lists can hold
/// new blank nodes, so they stay.
fn distinct_items(value: Json) -> Vec<Json> {
    let mut items = into_items(value);
    if (2..=LINEAR_DEDUP).contains(&items.len()) {
        let mut i = 1;
        while i < items.len() {
            let plain = match &items[i] {
                Json::Str(_) => true,
                Json::Obj(members) => match members.as_slice() {
                    [(key, _)] => key == "@id" || key == "@value",
                    _ => items[i].is_value_object(),
                },
                _ => false,
            };
            if plain && items[..i].contains(&items[i]) {
                items.remove(i);
            } else {
                i += 1;
            }
        }
    }
    items
}

/// Whether a JSON number is written as the canonical form of a nonzero integer below 10^21.
fn is_canonical_integer(raw: &str) -> bool {
    let digits = raw.strip_prefix('-').unwrap_or(raw);
    digits.len() <= 21 && !digits.starts_with('0') && digits.bytes().all(|b| b.is_ascii_digit())
}

fn double(number: f64) -> String {
    // Zero has no sign here: only a value below 0 gets one.
    let scientific = format!("{:.15E}", number + 0.0);
    let (mantissa, exponent) = scientific.split_once('E').unwrap();
    let mantissa = mantissa.trim_end_matches('0');
    let mantissa = if mantissa.ends_with('.') {
        format!("{mantissa}0")
    } else {
        mantissa.into()
    };
    format!("{mantissa}E{}", exponent.parse::<i32>().unwrap())
}

fn canonical_json(value: &Json) -> Result<String, JsonLdError> {
    let mut out = String::new();
    match value {
        Json::Obj(members) => {
            let mut sorted: Vec<_> = members.iter().collect();
            crate::sort::sort_by(&mut sorted, |(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
            out.push('{');
            for (i, (key, value)) in sorted.into_iter().enumerate() {
                if i != 0 {
                    out.push(',');
                }
                Json::Str(key.clone()).write(&mut out);
                out.push(':');
                out.push_str(&canonical_json(value)?);
            }
            out.push('}');
        }
        Json::Arr(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i != 0 {
                    out.push(',');
                }
                out.push_str(&canonical_json(item)?);
            }
            out.push(']');
        }
        Json::Raw(raw) if !["true", "false", "null"].contains(&raw.as_str()) => {
            let n: f64 = raw
                .parse()
                .map_err(|_| JsonLdError::new(E::InvalidJsonLiteral))?;
            if !n.is_finite() {
                return Err(JsonLdError::new(E::InvalidJsonLiteral));
            }
            if n == 0.0 {
                out.push('0');
            } else if n.abs() >= 1e21 || n.abs() < 1e-6 {
                let text = format!("{n:e}");
                let (m, e) = text.split_once('e').unwrap();
                let e: i32 = e.parse().unwrap();
                out.push_str(&format!("{m}e{}{e}", if e >= 0 { "+" } else { "" }));
            } else {
                out.push_str(&n.to_string());
            }
        }
        other => other.write(&mut out),
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RemoteDocument;

    #[test]
    fn loader_depth_guard_is_scoped_to_the_conversion() {
        struct Probe;
        impl DocumentLoader for Probe {
            fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
                limits::check_loaded(&Json::Arr(vec![Json::obj()]))?;
                Ok(RemoteDocument::new("[]", url))
            }
        }

        let limits = ToRdfLimits {
            max_depth: 1,
            ..Default::default()
        };
        let url = Json::Str("urn:input".into());
        let error =
            to_rdf_with_limits(&url, &JsonLdOptions::default(), &Probe, limits).unwrap_err();
        assert_eq!(error.detail(), Some("toRdf depth limit exceeded"));
        assert!(Probe.load_document("urn:input").is_ok());
    }
}
