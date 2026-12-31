//! What the planner learns about the data: the names of its classes and properties, and how many
//! pods use them. No text from a pod is among them, not even a label.

use oxrdf::vocab::{rdf, xsd};
use oxrdf::{NamedNode, Term};
use sparq_pod_mirror::Mirror;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

const KNOWN: &[(&str, &str)] = &[
    ("acl", "http://www.w3.org/ns/auth/acl#"),
    ("as", "https://www.w3.org/ns/activitystreams#"),
    ("dc", "http://purl.org/dc/elements/1.1/"),
    ("dcterms", "http://purl.org/dc/terms/"),
    ("foaf", "http://xmlns.com/foaf/0.1/"),
    ("geo", "http://www.w3.org/2003/01/geo/wgs84_pos#"),
    ("ical", "http://www.w3.org/2002/12/cal/ical#"),
    ("ldp", "http://www.w3.org/ns/ldp#"),
    ("org", "http://www.w3.org/ns/org#"),
    ("owl", "http://www.w3.org/2002/07/owl#"),
    ("prov", "http://www.w3.org/ns/prov#"),
    ("rdf", "http://www.w3.org/1999/02/22-rdf-syntax-ns#"),
    ("rdfs", "http://www.w3.org/2000/01/rdf-schema#"),
    ("schema", "https://schema.org/"),
    ("sioc", "http://rdfs.org/sioc/ns#"),
    ("skos", "http://www.w3.org/2004/02/skos/core#"),
    ("solid", "http://www.w3.org/ns/solid/terms#"),
    ("vcard", "http://www.w3.org/2006/vcard/ns#"),
    ("xsd", "http://www.w3.org/2001/XMLSchema#"),
];

/// How many classes, and how many properties, the description has at most.
const MAX_NAMES: usize = 200;
/// How many kinds of subjects, and of values, it has for a property, and how many narrower names
/// for a wide one.
const MAX_KINDS: usize = 4;

/// The prefixes that queries can use. One that was given stays the same.
#[derive(Debug, Default)]
pub(crate) struct Prefixes {
    /// The namespaces of `ns1`, `ns2` and so on.
    added: Vec<String>,
}

impl Prefixes {
    fn all(&self) -> impl Iterator<Item = (String, &str)> {
        let known = KNOWN.iter().map(|(p, iri)| ((*p).to_owned(), *iri));
        let added = self.added.iter().enumerate();
        known.chain(added.map(|(i, iri)| (format!("ns{}", i + 1), &iri[..])))
    }

    /// The declarations for the start of a query, all in its first line.
    pub(crate) fn declared(&self) -> String {
        let all = self.all();
        all.map(|(prefix, iri)| format!("PREFIX {prefix}: <{iri}> "))
            .collect()
    }

    fn shorten(&mut self, iri: &str) -> String {
        let (namespace, name) = split(iri);
        let simple = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
        if !name.starts_with(|c: char| c.is_ascii_alphabetic()) || !name.chars().all(simple) {
            return format!("<{iri}>");
        }
        let known = self.all().find(|(_, known)| *known == namespace);
        let prefix = known.map(|(prefix, _)| prefix).unwrap_or_else(|| {
            self.added.push(namespace.to_owned());
            format!("ns{}", self.added.len())
        });
        format!("{prefix}:{name}")
    }
}

/// An IRI up to its last `#` or `/`, and the rest.
pub(crate) fn split(iri: &str) -> (&str, &str) {
    iri.split_at(iri.rfind(['#', '/']).map_or(0, |at| at + 1))
}

/// Which pods use a name.
type Pods<'a> = HashMap<String, HashSet<&'a str>>;

#[derive(Default)]
struct Property<'a> {
    pods: HashSet<&'a str>,
    subjects: Pods<'a>,
    values: Pods<'a>,
}

fn note<'a>(pods: &mut Pods<'a>, name: &str, pod: &'a str) {
    match pods.get_mut(name) {
        Some(known) => drop(known.insert(pod)),
        None => drop(pods.insert(name.to_owned(), HashSet::from([pod]))),
    }
}

/// The names, those that the most pods use first. So no pod alone can push out those of others.
pub(crate) fn describe(mirror: &Mirror, prefixes: &mut Prefixes) -> String {
    let graph = mirror.graph();
    let mut classes_of: HashMap<Term, Vec<String>> = HashMap::new();
    if let Some(a) = graph.id_of(&rdf::TYPE.into_owned().into()) {
        for [s, _, o] in graph.iter_ids().filter(|[_, p, _]| *p == a) {
            if let Term::NamedNode(class) = graph.dict().term(o) {
                let known = classes_of.entry(graph.dict().term(s)).or_default();
                known.push(class.into_string());
            }
        }
    }
    let kinds = |term: &Term, other: &'static str| -> Vec<&str> {
        let classes = classes_of.get(term).into_iter().flatten();
        let classes: Vec<_> = classes.map(|class| &class[..]).collect();
        match classes.is_empty() {
            true => vec![other],
            false => classes,
        }
    };

    let mut classes = Pods::new();
    let mut properties: HashMap<String, Property> = HashMap::new();
    for (pod, resource) in mirror.resources() {
        let resource = Term::from(resource.clone());
        let graph = graph
            .named_graph(&resource)
            .expect("each resource is there");
        for triple in graph.iter_ids() {
            let [subject, property, value] = triple.map(|id| graph.dict().term(id));
            let Term::NamedNode(property) = property else {
                continue;
            };
            if property == rdf::TYPE {
                if let Term::NamedNode(class) = value {
                    note(&mut classes, class.as_str(), pod);
                }
                continue;
            }
            let known = properties.entry(property.into_string()).or_default();
            known.pods.insert(pod);
            for class in kinds(&subject, "others") {
                note(&mut known.subjects, class, pod);
            }
            match &value {
                Term::NamedNode(_) => {
                    for class in kinds(&value, "IRI") {
                        note(&mut known.values, class, pod);
                    }
                }
                Term::BlankNode(_) => {
                    for class in kinds(&value, "blank node") {
                        note(&mut known.values, class, pod);
                    }
                }
                Term::Literal(text) if text.language().is_some() => {
                    note(&mut known.values, "text", pod);
                }
                Term::Literal(text) if text.datatype() == xsd::STRING => {
                    note(&mut known.values, "text", pod);
                }
                Term::Literal(literal) => {
                    note(&mut known.values, literal.datatype().as_str(), pod);
                }
                Term::Triple(_) => note(&mut known.values, "triple term", pod),
            }
        }
    }

    let mut text = String::new();
    let (shown, more) = first(
        classes.iter().map(|(class, pods)| (&class[..], pods.len())),
        MAX_NAMES,
    );
    let _ = writeln!(text, "Classes:");
    for (class, pods) in shown {
        let _ = writeln!(text, "{} ({})", prefixes.shorten(class), count(pods));
    }
    left_out(&mut text, more);
    let (shown, more) = first(
        properties
            .iter()
            .map(|(p, known)| (&p[..], known.pods.len())),
        MAX_NAMES,
    );
    let _ = writeln!(
        text,
        "Properties, from the classes that have them to their values:"
    );
    for (property, pods) in shown {
        let known = &properties[property];
        let mut kinds = |kinds: &Pods| -> String {
            let (shown, more) = first(
                kinds.iter().map(|(kind, pods)| (&kind[..], pods.len())),
                MAX_KINDS,
            );
            let names = shown.into_iter().map(|(kind, _)| match kind.contains(':') {
                true => prefixes.shorten(kind),
                false => kind.to_owned(),
            });
            let names = names.chain((more > 0).then(|| "...".to_owned()));
            names.collect::<Vec<_>>().join(", ")
        };
        let (subjects, values) = (kinds(&known.subjects), kinds(&known.values));
        let property = prefixes.shorten(property);
        let _ = writeln!(text, "{property} ({}): {subjects} -> {values}", count(pods));
    }
    left_out(&mut text, more);

    let mut wide: HashMap<&str, (HashSet<&str>, String)> = HashMap::new();
    if let Some(schema) = mirror.schema() {
        let pods_of = |name: &NamedNode| {
            let property = properties.get(name.as_str()).map(|known| &known.pods);
            classes.get(name.as_str()).or(property)
        };
        let (wide_classes, wide_properties) = schema.names();
        for name in wide_classes.union(&wide_properties) {
            let below = schema.below(name, |name| pods_of(name).is_some());
            let pods = below.iter().filter_map(pods_of).flatten().copied();
            let pods: HashSet<_> = pods.collect();
            let (shown, more) = first(
                below.iter().map(|name| {
                    let pods = pods_of(name).map_or(0, HashSet::len);
                    (name.as_str(), pods)
                }),
                MAX_KINDS,
            );
            if !shown.is_empty() {
                let names = shown.into_iter().map(|(name, _)| prefixes.shorten(name));
                let names = names.chain((more > 0).then(|| "...".to_owned()));
                let names = names.collect::<Vec<_>>().join(", ");
                wide.insert(name.as_str(), (pods, names));
            }
        }
    }
    let (shown, more) = first(
        wide.iter().map(|(name, (pods, _))| (*name, pods.len())),
        MAX_NAMES,
    );
    if !shown.is_empty() {
        text += "A query for a name on the left also finds what the data says with those on the \
                 right:\n";
        for (name, _) in shown {
            let _ = writeln!(text, "{}: {}", prefixes.shorten(name), wide[name].1);
        }
        left_out(&mut text, more);
    }
    let used = prefixes
        .all()
        .filter(|(prefix, _)| text.contains(&format!("{prefix}:")));
    let used: String = used
        .map(|(prefix, iri)| format!("{prefix}: <{iri}>\n"))
        .collect();
    format!("Prefixes, which are declared already:\n{used}{text}")
}

fn count(pods: usize) -> String {
    format!("{pods} {}", if pods == 1 { "pod" } else { "pods" })
}

fn left_out(text: &mut String, more: usize) {
    if more > 0 {
        let _ = writeln!(text, "and {more} more");
    }
}

/// The `max` names that the most pods use, and how many others there are.
fn first<'a>(
    names: impl Iterator<Item = (&'a str, usize)>,
    max: usize,
) -> (Vec<(&'a str, usize)>, usize) {
    let mut names: Vec<_> = names.collect();
    let all = names.len();
    // A name this long is more of a text.
    names.retain(|(name, _)| name.len() <= 200 && split(name).1.len() <= 60);
    names.sort_by_key(|(name, pods)| (std::cmp::Reverse(*pods), *name));
    names.truncate(max);
    let more = all - names.len();
    (names, more)
}
