//! Node Map Generation (JSON-LD 1.1 API §7.2) + Merge Node Maps (§7.3) + the
//! Generate Blank Node Identifier helper (§7.4).
//!
//! (sq-oy1f.26) The **node map** is the shared intermediate that the
//! [`flatten`](mod@crate::flatten) module (and, later, `from_rdf`) projects from. It indexes
//! every node object of an **expanded** document by graph name and `@id`, assigns fresh
//! blank-node identifiers to unlabelled nodes and named graphs (in first-encounter order,
//! so the labels are deterministic), and re-materialises every value under its subject so
//! the graph is "flat": no value is nested inside another node's property.
//!
//! The public entry is [`generate_node_map`], which runs the recursive algorithm over an
//! expanded element and returns the finished [`NodeMap`]. The input MUST already be
//! expanded (the output of [`crate::expand::expand`]); node-map generation does not itself
//! expand terms or resolve contexts.
//!
//! Spec: <https://www.w3.org/TR/json-ld11-api/#node-map-generation>.

use crate::fx::FxMap;
use crate::json::Json;
use crate::keys::{is_new, Positions, Values, SHORT};
use std::borrow::Cow;
use std::collections::BTreeMap;

/// A blank-node identifier issuer (§7.4 *Generate Blank Node Identifier*). Maps an input
/// identifier (a node's existing `@id`, or `None` for a truly anonymous node) to a freshly
/// minted `_:bN` label, minting labels in first-request order so the output is
/// deterministic. A previously seen identifier returns the same label.
#[derive(Default)]
pub struct BlankNodeIssuer {
    map: BTreeMap<String, String>,
    counter: usize,
}

impl BlankNodeIssuer {
    /// Constructs a fresh issuer whose first minted label is `_:b0`.
    pub fn new() -> Self {
        BlankNodeIssuer {
            map: BTreeMap::new(),
            counter: 0,
        }
    }

    /// **Generate Blank Node Identifier** (§7.4). Returns the label for `identifier`:
    /// - if `identifier` is `Some(id)` already issued, the previously minted label;
    /// - if `identifier` is `Some(id)` not yet seen, a fresh label recorded under `id`;
    /// - if `identifier` is `None` (an anonymous node), always a fresh label.
    pub fn issue(&mut self, identifier: Option<&str>) -> String {
        if let Some(id) = identifier {
            if let Some(existing) = self.map.get(id) {
                return existing.clone();
            }
        }
        // positional format arg (avoids the CodeQL rust/unused-variable
        // false positive on inline-captured identifiers).
        let label = format!("_:b{}", self.counter);
        self.counter += 1;
        if let Some(id) = identifier {
            self.map.insert(id.to_string(), label.clone());
        }
        label
    }
}

/// The set of node objects in one graph, keyed by subject (`@id`) and preserving
/// first-insertion order of the subjects (so blank-node subjects appear in the order
/// node-map generation created them — the sort into `@id` order happens later, in
/// flattening).
#[derive(Default)]
pub struct GraphMap {
    /// subject `@id` → its node object (a `Json::Obj`), in first-insertion order.
    nodes: Vec<(String, Json)>,
    /// subject `@id` → its position in `nodes`, so lookups don't scan.
    index: FxMap<String, usize>,
    /// node position → where its members are, once it has more than [`SHORT`].
    long: FxMap<usize, Positions>,
    /// (node position, member position) → the values of that property, once it has [`SHORT`].
    seen: FxMap<(usize, usize), Values>,
}

impl GraphMap {
    fn new() -> Self {
        GraphMap::default()
    }

    /// The subject ids present in this graph, in first-insertion order.
    pub fn subjects(&self) -> impl Iterator<Item = &str> {
        self.nodes.iter().map(|(k, _)| k.as_str())
    }

    /// Borrows the node object for `subject`, or `None` if absent.
    pub fn get(&self, subject: &str) -> Option<&Json> {
        self.index.get(subject).map(|&pos| &self.nodes[pos].1)
    }

    /// The position in `nodes` of `subject`'s node object, created as `{ "@id": subject }` if
    /// absent (§7.2 the "reference a node" step).
    fn position(&mut self, subject: &str) -> usize {
        if let Some(&pos) = self.index.get(subject) {
            return pos;
        }
        let node = Json::Obj(vec![("@id".to_string(), Json::Str(subject.to_string()))]);
        self.nodes.push((subject.to_string(), node));
        self.index.insert(subject.to_string(), self.nodes.len() - 1);
        self.nodes.len() - 1
    }

    /// The members of the node object at `node`.
    fn members(&mut self, node: usize) -> &mut Vec<(String, Json)> {
        match &mut self.nodes[node].1 {
            Json::Obj(members) => members,
            _ => unreachable!("position() makes objects"),
        }
    }

    /// The position of `property` among the members of `node`, created with an empty array if
    /// absent. Members are only ever added at the end, so it stays valid.
    fn slot(&mut self, node: usize, property: Cow<'_, str>) -> usize {
        let Json::Obj(members) = &mut self.nodes[node].1 else {
            unreachable!("position() makes objects")
        };
        let found = if members.len() <= SHORT {
            members.iter().position(|(k, _)| *k == property)
        } else {
            self.long.entry(node).or_default().find(members, &property)
        };
        found.unwrap_or_else(|| {
            members.push((property.into_owned(), Json::Arr(Vec::new())));
            members.len() - 1
        })
    }

    /// Adds `value` to the array in `slot` of `node` unless an equal value is already there
    /// (the algorithm's "if node does not already contain value"). List objects are always
    /// added: two equal lists are distinct list nodes (W3C flatten/0042).
    fn add(&mut self, (node, slot): (usize, usize), value: Json) {
        let Json::Obj(members) = &mut self.nodes[node].1 else { return };
        let Json::Arr(items) = &mut members[slot].1 else { return };
        if value.is_list_object() || is_new(&mut self.seen, (node, slot), items, &value) {
            items.push(value);
        }
    }
}

/// The finished node map: graph name (`@default` or a graph `@id`) → its [`GraphMap`],
/// preserving first-insertion order of graph names.
#[derive(Default)]
pub struct NodeMap {
    error: Option<crate::JsonLdErrorCode>,
    graphs: Vec<(String, GraphMap)>,
    /// graph name → its position in `graphs`.
    index: FxMap<String, usize>,
}

impl NodeMap {
    fn new() -> Self {
        let mut nm = NodeMap::default();
        nm.position("@default");
        nm
    }

    /// The position in `graphs` of the graph `name`, created if absent.
    fn position(&mut self, name: &str) -> usize {
        if let Some(&pos) = self.index.get(name) {
            return pos;
        }
        self.graphs.push((name.to_string(), GraphMap::new()));
        self.index.insert(name.to_string(), self.graphs.len() - 1);
        self.graphs.len() - 1
    }

    fn graph_at(&mut self, position: usize) -> &mut GraphMap {
        &mut self.graphs[position].1
    }

    /// Borrows the [`GraphMap`] for graph `name`, or `None` if it has no entry.
    pub fn graph(&self, name: &str) -> Option<&GraphMap> {
        self.index.get(name).map(|&pos| &self.graphs[pos].1)
    }

    /// Consumes the map, yielding each graph's name and its `(subject, node)` pairs, in
    /// first-insertion order.
    pub fn into_graphs(self) -> impl Iterator<Item = (String, Vec<(String, Json)>)> {
        self.graphs.into_iter().map(|(name, g)| (name, g.nodes))
    }

    /// The graph names present, in first-insertion order (always includes `@default`).
    pub fn graph_names(&self) -> impl Iterator<Item = &str> {
        self.graphs.iter().map(|(k, _)| k.as_str())
    }
}

/// **Node Map Generation** (JSON-LD 1.1 API §7.2). Runs the algorithm over an already
/// **expanded** `element` and returns the finished [`NodeMap`] (with its `@default` graph
/// plus one entry per named graph). Blank-node identifiers are minted deterministically in
/// first-encounter order.
///
/// `element` must be the output of [`crate::expand::expand`] (an array of node
/// objects, value objects, or lists). Node-map generation performs no context processing.
///
/// (sq-oy1f.26)
pub fn generate_node_map(element: &Json) -> NodeMap {
    build(element.clone())
}

/// Generate a node map, rejecting conflicting `@index` values for the same node.
pub fn try_generate_node_map(element: &Json) -> Result<NodeMap, crate::JsonLdError> {
    try_build(element.clone())
}

/// [`try_generate_node_map`] over a document given away, whose values move into the map.
pub(crate) fn try_build(element: Json) -> Result<NodeMap, crate::JsonLdError> {
    let map = build(element);
    match map.error {
        Some(code) => Err(crate::JsonLdError::new(code)),
        None => Ok(map),
    }
}

/// [`generate_node_map`] over a document given away.
pub(crate) fn build(element: Json) -> NodeMap {
    let mut generator = Generator {
        map: NodeMap::new(),
        issuer: BlankNodeIssuer::new(),
    };
    generator.element(element, 0, &mut Target::Nowhere);
    generator.map
}

struct Generator {
    map: NodeMap,
    issuer: BlankNodeIssuer,
}

/// Where the values met next belong.
enum Target {
    /// Nowhere: at the top level, or in `@graph`, `@included` or `@reverse`.
    Nowhere,
    /// A property of a node of the graph being built: the node's position, and the property's.
    Property((usize, usize)),
    /// The list object being read.
    List(Vec<Json>),
}

impl Generator {
    /// The recursive core (§7.2). `graph` is the position of the graph being built. The result is
    /// the position of the node that `element` stands for, if it is a node object.
    fn element(&mut self, element: Json, graph: usize, target: &mut Target) -> Option<usize> {
        let mut members = match element {
            // step 1: an array. Each item in turn.
            Json::Arr(items) => {
                for item in items {
                    self.element(item, graph, target);
                }
                return None;
            }
            Json::Obj(members) => members,
            // A bare scalar under a property.
            scalar => {
                self.add(graph, target, scalar);
                return None;
            }
        };
        let position = |key: &str| members.iter().position(|(k, _)| k == key);
        let is_value = position("@value").is_some();
        // step 5: a list object, with its items flattened.
        if let Some(list) = position("@list").filter(|_| !is_value) {
            let mut inner = Target::List(Vec::new());
            self.element(members.swap_remove(list).1, graph, &mut inner);
            if let Target::List(items) = inner {
                self.add(graph, target, Json::Obj(vec![("@list".to_string(), Json::Arr(items))]));
            }
            return None;
        }
        // step 4: a value object, unchanged. Nor does an `@id` that expanded to null name a node.
        if is_value || position("@id").is_some_and(|id| members[id].1.is_null()) {
            self.add(graph, target, Json::Obj(members));
            return None;
        }

        // step 6: a node object.
        let id = self.identifier(&mut members);
        if !matches!(target, Target::Nowhere) {
            self.add(graph, target, Json::Obj(vec![("@id".to_string(), Json::Str(id.clone()))]));
        }
        let node = self.map.graph_at(graph).position(&id);
        self.members(members, graph, node, &id);
        Some(node)
    }

    /// Adds `value` to `target`. Without one it is dropped.
    fn add(&mut self, graph: usize, target: &mut Target, value: Json) {
        match target {
            Target::Nowhere => {}
            Target::Property(place) => self.map.graph_at(graph).add(*place, value),
            Target::List(items) => items.push(value),
        }
    }

    /// The `@id` of a node object, taken out of `members`. A node without one gets a blank node
    /// identifier, and existing blank nodes a new label, so that all are named alike.
    fn identifier(&mut self, members: &mut [(String, Json)]) -> String {
        let id = members.iter_mut().find(|(k, _)| k == "@id").map(|(_, v)| std::mem::take(v));
        match id {
            Some(Json::Str(id)) if id.starts_with("_:") => self.issuer.issue(Some(&id)),
            Some(Json::Str(id)) => id,
            _ => self.issuer.issue(None),
        }
    }

    /// Adds the members of a node object (steps 6.6 to 6.12) to `node`, whose `@id` is `id`.
    fn members(&mut self, members: Vec<(String, Json)>, graph: usize, node: usize, id: &str) {
        for (key, value) in members {
            match key.as_str() {
                "@id" => {}
                "@type" => {
                    for mut name in into_items(value) {
                        if let Json::Str(label) = &mut name {
                            if label.starts_with("_:") {
                                *label = self.issuer.issue(Some(label));
                            }
                        }
                        let graph = self.map.graph_at(graph);
                        let slot = graph.slot(node, Cow::Borrowed("@type"));
                        graph.add((node, slot), name);
                    }
                }
                "@included" => {
                    self.element(value, graph, &mut Target::Nowhere);
                }
                "@reverse" => {
                    let Json::Obj(properties) = value else { continue };
                    for (property, values) in properties {
                        let property = self.property(property);
                        for value in into_items(values) {
                            let Some(from) = self.element(value, graph, &mut Target::Nowhere) else {
                                continue;
                            };
                            let graph = self.map.graph_at(graph);
                            let slot = graph.slot(from, Cow::Borrowed(&property));
                            let reference = Json::Obj(vec![("@id".to_string(), Json::Str(id.to_string()))]);
                            graph.add((from, slot), reference);
                        }
                    }
                }
                "@graph" => {
                    let named = self.map.position(id);
                    self.element(value, named, &mut Target::Nowhere);
                }
                "@index" => self.index(graph, node, value),
                // An ordinary property. It is there even without values.
                _ => {
                    let property = self.property(key);
                    let slot = self.map.graph_at(graph).slot(node, Cow::Owned(property));
                    self.element(value, graph, &mut Target::Property((node, slot)));
                }
            }
        }
    }

    /// Properties and node identifiers share the blank node labels.
    fn property(&mut self, property: String) -> String {
        if property.starts_with("_:") {
            self.issuer.issue(Some(&property))
        } else {
            property
        }
    }

    /// Two occurrences of a node cannot give it different indexes.
    fn index(&mut self, graph: usize, node: usize, index: Json) {
        let members = self.map.graph_at(graph).members(node);
        match members.iter().find(|(k, _)| k == "@index") {
            Some((_, existing)) if *existing != index => {
                self.map.error = Some(crate::JsonLdErrorCode::ConflictingIndexes);
            }
            Some(_) => {}
            None => members.push(("@index".to_string(), index)),
        }
    }
}

/// The items of an array; anything else is its own only item.
fn into_items(value: Json) -> Vec<Json> {
    match value {
        Json::Arr(items) => items,
        other => vec![other],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Json {
        Json::parse(s).expect("valid JSON fixture")
    }

    /// A subject with many values keeps each distinct value once, every list, and
    /// insertion order, without a quadratic duplicate scan.
    #[test]
    fn many_values_dedup_in_linear_time() {
        let mut values: Vec<String> = (0..40_000).map(|i| format!(r#"{{"@id":"http://ex/o{}"}}"#, i % 20_000)).collect();
        values.push(r#"{"@list":[{"@value":1}]}"#.to_string());
        values.push(r#"{"@list":[{"@value":1}]}"#.to_string());
        let doc = parse(&format!(r#"[{{"@id":"http://ex/s","http://ex/p":[{}]}}]"#, values.join(",")));
        let started = std::time::Instant::now();
        let nm = generate_node_map(&doc);
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        let p = nm.graph("@default").and_then(|g| g.get("http://ex/s")).and_then(|n| n.get("http://ex/p")).unwrap();
        let Json::Arr(items) = p else { panic!() };
        assert_eq!(items.len(), 20_002);
        assert_eq!(items[0].get("@id").and_then(Json::as_str), Some("http://ex/o0"));
        assert_eq!(items[19_999].get("@id").and_then(Json::as_str), Some("http://ex/o19999"));
    }

    /// `BlankNodeIssuer::new` mints `_:b0` first and reuses labels per input id.
    #[test]
    fn blank_node_issuer_new_mints_and_reuses() {
        let mut issuer = BlankNodeIssuer::new();
        assert_eq!(issuer.issue(None), "_:b0");
        assert_eq!(issuer.issue(Some("_:orig")), "_:b1");
        // Same input id ⇒ same label.
        assert_eq!(issuer.issue(Some("_:orig")), "_:b1");
        // Anonymous ⇒ always fresh.
        assert_eq!(issuer.issue(None), "_:b2");
    }

    /// `BlankNodeIssuer::issue` on a `Default` issuer also starts at `_:b0`.
    #[test]
    fn blank_node_issuer_default_starts_at_zero() {
        let mut issuer = BlankNodeIssuer::default();
        assert_eq!(issuer.issue(None), "_:b0");
    }

    /// `generate_node_map` places an IRI-identified node into the `@default` graph and its
    /// `graph`/`graph_names`/`subjects`/`get` accessors expose it.
    #[test]
    fn generate_node_map_indexes_default_graph_node() {
        let expanded = parse(r#"[{"@id":"http://ex/a","http://ex/p":[{"@value":"v"}]}]"#);
        let nm = generate_node_map(&expanded);
        assert_eq!(nm.graph_names().collect::<Vec<_>>(), vec!["@default"]);
        let g = nm.graph("@default").expect("default graph present");
        assert_eq!(g.subjects().collect::<Vec<_>>(), vec!["http://ex/a"]);
        let node = g.get("http://ex/a").expect("node present");
        assert_eq!(
            node.get("http://ex/p"),
            Some(&Json::Arr(vec![Json::Obj(vec![(
                "@value".to_string(),
                Json::Str("v".to_string())
            )])]))
        );
    }

    /// `graph`/`get` return `None` for absent names/subjects.
    #[test]
    fn node_map_accessors_absent() {
        let nm = generate_node_map(&parse("[]"));
        assert!(nm.graph("http://ex/missing").is_none());
        // @default always exists but is empty.
        let g = nm.graph("@default").expect("default graph");
        assert!(g.get("http://ex/x").is_none());
        assert_eq!(g.subjects().count(), 0);
    }

    /// A blank-node node object is minted `_:b0`; a nested node it references gets `_:b1`
    /// and lands as a separate top-level node (the flattening property).
    #[test]
    fn generate_node_map_flattens_nested_blank_nodes() {
        // Expanded form of `{ "p": { "q": "v" } }` under @vocab http://ex/.
        let expanded = parse(r#"[{"http://ex/p":[{"http://ex/q":[{"@value":"v"}]}]}]"#);
        let nm = generate_node_map(&expanded);
        let g = nm.graph("@default").expect("default graph");
        let subs: Vec<&str> = g.subjects().collect();
        assert_eq!(subs, vec!["_:b0", "_:b1"]);
        // The outer node references the inner by id.
        let outer = g.get("_:b0").unwrap();
        assert_eq!(
            outer.get("http://ex/p"),
            Some(&Json::Arr(vec![Json::Obj(vec![(
                "@id".to_string(),
                Json::Str("_:b1".to_string())
            )])]))
        );
    }

    /// A `@graph` member creates a named-graph entry keyed by the enclosing node's id.
    #[test]
    fn generate_node_map_creates_named_graph_entry() {
        let expanded = parse(
            r#"[{"@id":"http://ex/g","@graph":[{"@id":"http://ex/a","http://ex/p":[{"@value":"x"}]}]}]"#,
        );
        let nm = generate_node_map(&expanded);
        let names: Vec<&str> = nm.graph_names().collect();
        assert!(
            names.contains(&"http://ex/g"),
            "named graph created: {:?}",
            names
        );
        let g = nm.graph("http://ex/g").expect("named graph");
        assert!(g.get("http://ex/a").is_some());
    }

    /// `try_generate_node_map` gives the same map, unless one node has two indexes.
    #[test]
    fn a_node_with_two_indexes_is_an_error() {
        let doc = |second: &str| {
            parse(&format!(
                r#"[{{"@id":"http://ex/a","@index":"i"}},{{"@id":"http://ex/a","@index":"{second}"}}]"#
            ))
        };
        let map = try_generate_node_map(&doc("i")).expect("the index is the same");
        assert_eq!(map.graph("@default").and_then(|g| g.get("http://ex/a")), Some(&doc("i").items()[0]));
        let error = try_generate_node_map(&doc("j")).err().expect("two indexes");
        assert_eq!(error.code(), crate::JsonLdErrorCode::ConflictingIndexes);
    }
}
