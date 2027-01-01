//! Parsing and validation of the JSON request into the planner's own types.
//!
//! The planner trusts its input, so everything it would silently drop, overwrite or let
//! overflow is rejected here with a message that names the offending entry.

use std::collections::HashSet;

use serde::de::{value::MapAccessDeserializer, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use sparq_fedplan::{
    Bgp, CharSet, ClassPartition, PlanOptions, PredPartition, SourceDescriptor, SourceId, Term,
    TriplePattern, Var,
};

/// Largest accepted request document, in bytes.
pub const MAX_REQUEST_BYTES: usize = 256 * 1024;
/// Largest accepted number of sources.
pub const MAX_SOURCES: usize = 32;
/// Largest accepted number of triple patterns. The greedy join order is quadratic in it.
pub const MAX_PATTERNS: usize = 32;
/// Largest accepted number of characteristic sets across all sources. Every star-join
/// estimate scans them.
pub const MAX_CHARACTERISTIC_SETS: usize = 512;
/// Longest accepted term, IRI or source id, in bytes. It also bounds the error messages
/// that quote one.
pub const MAX_TERM_BYTES: usize = 2048;

// Derived structs also accept positional arrays. Require named fields at every level.
#[derive(Default)]
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct Fields<T>(std::marker::PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for Fields<T> {
            type Value = Object<T>;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object with named fields")
            }

            fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }

        de.deserialize_map(Fields(std::marker::PhantomData))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    sources: Vec<Object<Source>>,
    /// `[subject, predicate, object]`, each `?variable` or a term in N-Triples syntax.
    patterns: Vec<[String; 3]>,
    #[serde(default)]
    options: Object<Options>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Source {
    id: String,
    #[serde(default)]
    total_triples: u64,
    #[serde(default)]
    predicates: Vec<Object<Predicate>>,
    #[serde(default)]
    classes: Vec<Object<Class>>,
    #[serde(default)]
    characteristic_sets: Vec<Object<CharacteristicSet>>,
    #[serde(default)]
    authorities_complete: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Predicate {
    predicate: String,
    triples: u64,
    distinct_subjects: u64,
    distinct_objects: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Class {
    class: String,
    entities: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CharacteristicSet {
    subjects: u64,
    predicates: Vec<Object<CharacteristicPredicate>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CharacteristicPredicate {
    predicate: String,
    avg_multiplicity: f64,
}

/// Absent options keep the planner's own defaults.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Options {
    #[serde(default, deserialize_with = "present")]
    request_cost: Option<f64>,
    #[serde(default, deserialize_with = "present")]
    stream_threshold: Option<f64>,
    #[serde(default, deserialize_with = "present")]
    use_predicate_selectivity: Option<bool>,
}

// Only an omitted option gets the default. A supplied value must have the right type.
fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(de: D) -> Result<Option<T>, D::Error> {
    T::deserialize(de).map(Some)
}

pub(crate) fn parse(json: &str) -> Result<(Vec<SourceDescriptor>, Bgp, PlanOptions), String> {
    if json.len() > MAX_REQUEST_BYTES {
        return Err(format!(
            "the request is {} bytes; the limit is {MAX_REQUEST_BYTES}",
            json.len()
        ));
    }
    let Object(request): Object<Request> =
        serde_json::from_str(json).map_err(|e| format!("invalid request: {e}"))?;
    bounded("sources", request.sources.len(), MAX_SOURCES)?;
    bounded("patterns", request.patterns.len(), MAX_PATTERNS)?;
    let char_sets = request
        .sources
        .iter()
        .map(|Object(s)| s.characteristic_sets.len())
        .sum::<usize>();
    if char_sets > MAX_CHARACTERISTIC_SETS {
        return Err(format!(
            "the sources declare {char_sets} characteristic sets; the limit is {MAX_CHARACTERISTIC_SETS}"
        ));
    }

    let sources = request
        .sources
        .into_iter()
        .enumerate()
        .map(|(i, Object(s))| descriptor(s).map_err(|e| format!("sources[{i}]: {e}")))
        .collect::<Result<_, _>>()?;
    let patterns = request
        .patterns
        .into_iter()
        .enumerate()
        .map(|(i, p)| pattern(p).map_err(|e| format!("patterns[{i}]: {e}")))
        .collect::<Result<_, _>>()?;
    Ok((sources, Bgp::new(patterns), options(request.options.0)?))
}

fn bounded(name: &str, len: usize, max: usize) -> Result<(), String> {
    match len {
        0 => Err(format!("{name}: at least one entry is required")),
        n if n > max => Err(format!("{name}: {n} entries given; the limit is {max}")),
        _ => Ok(()),
    }
}

fn descriptor(source: Source) -> Result<SourceDescriptor, String> {
    if source.id.is_empty() {
        return Err("id must not be empty".into());
    }
    short("id", &source.id)?;
    let mut builder =
        SourceDescriptor::builder(SourceId::new(source.id)).total_triples(source.total_triples);

    // The builder keys partitions by IRI, so a duplicate would silently replace the first.
    let mut seen = HashSet::new();
    for Object(p) in source.predicates {
        iri(&p.predicate)?;
        if !seen.insert(p.predicate.clone()) {
            return Err(format!("predicate {} is declared twice", p.predicate));
        }
        builder = builder.predicate(PredPartition {
            predicate: p.predicate,
            triples: p.triples,
            distinct_subjects: p.distinct_subjects,
            distinct_objects: p.distinct_objects,
        });
    }
    let mut seen = HashSet::new();
    for Object(c) in source.classes {
        iri(&c.class)?;
        if !seen.insert(c.class.clone()) {
            return Err(format!("class {} is declared twice", c.class));
        }
        builder = builder.class(ClassPartition {
            class: c.class,
            entities: c.entities,
        });
    }
    for (i, Object(set)) in source.characteristic_sets.into_iter().enumerate() {
        builder =
            builder.char_set(char_set(set).map_err(|e| format!("characteristicSets[{i}]: {e}"))?);
    }
    if source.authorities_complete {
        builder = builder.authorities_complete();
    }
    Ok(builder.build())
}

fn char_set(set: CharacteristicSet) -> Result<CharSet, String> {
    let mut seen = HashSet::new();
    let mut out = CharSet {
        predicates: Vec::with_capacity(set.predicates.len()),
        subjects: set.subjects,
        avg_multiplicity: Vec::with_capacity(set.predicates.len()),
    };
    for Object(p) in set.predicates {
        iri(&p.predicate)?;
        if !seen.insert(p.predicate.clone()) {
            return Err(format!("predicate {} is listed twice", p.predicate));
        }
        out.avg_multiplicity
            .push(non_negative("avgMultiplicity", p.avg_multiplicity)?);
        out.predicates.push(p.predicate);
    }
    Ok(out)
}

fn options(options: Options) -> Result<PlanOptions, String> {
    let mut out = PlanOptions::default();
    if let Some(v) = options.request_cost {
        out.request_cost = non_negative("options.requestCost", v)?;
    }
    if let Some(v) = options.stream_threshold {
        out.stream_threshold = non_negative("options.streamThreshold", v)?;
    }
    if let Some(v) = options.use_predicate_selectivity {
        out.use_predicate_selectivity = v;
    }
    Ok(out)
}

fn pattern([subject, predicate, object]: [String; 3]) -> Result<TriplePattern, String> {
    let (s, p, o) = (term(&subject)?, term(&predicate)?, term(&object)?);
    if matches!(s, Term::Literal(_)) {
        return Err(format!("the subject {subject} is a literal"));
    }
    if matches!(p, Term::Literal(_)) {
        return Err(format!("the predicate {predicate} is a literal"));
    }
    Ok(TriplePattern::new(s, p, o))
}

fn term(text: &str) -> Result<Term, String> {
    short("term", text)?;
    if let Some(name) = text.strip_prefix('?') {
        let valid = !name.starts_with(':') && oxrdf::VariableRef::new(name).is_ok();
        return match valid {
            true => Ok(Term::Var(Var::new(name))),
            false => Err(format!("{text:?} is not a variable name")),
        };
    }
    match text.parse::<oxrdf::Term>() {
        Ok(oxrdf::Term::NamedNode(n)) => Ok(Term::Iri(n.into_string())),
        Ok(oxrdf::Term::Literal(l)) => {
            if !text.trim_start().starts_with('"') || text.contains(['\n', '\r']) {
                return Err(format!("{text:?} is not a quoted N-Triples literal"));
            }
            Ok(Term::Literal(l.to_string()))
        }
        Ok(_) => Err(format!(
            "{text} is not supported in a pattern; use a variable, an IRI or a literal"
        )),
        Err(_) => Err(format!(
            "{text:?} is not a term; write ?variable, <iri> or \"literal\""
        )),
    }
}

fn iri(text: &str) -> Result<(), String> {
    short("IRI", text)?;
    oxrdf::NamedNode::new(text)
        .map(drop)
        .map_err(|e| format!("{text:?} is not an absolute IRI: {e}"))
}

fn short(what: &str, text: &str) -> Result<(), String> {
    match text.len() {
        n if n > MAX_TERM_BYTES => Err(format!(
            "{what} is {n} bytes long; the limit is {MAX_TERM_BYTES}"
        )),
        _ => Ok(()),
    }
}

/// JSON has no NaN or infinity and `serde_json` rejects an out-of-range number, so only the
/// sign needs checking.
fn non_negative(what: &str, value: f64) -> Result<f64, String> {
    match value >= 0.0 {
        true => Ok(value),
        false => Err(format!("{what} must not be negative (got {value})")),
    }
}
