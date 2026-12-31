//! Flattening Algorithm (JSON-LD 1.1 API §7.1).
//!
//! (sq-oy1f.26) Flattening turns a JSON-LD document into a single, deterministic
//! flat form: one `@graph` array of node objects, each node object labelled and appearing
//! exactly once, with every value re-parented under its subject (no node nested inside
//! another node's property — nested nodes become references). It is the normal form the
//! W3C `flatten` conformance category checks.
//!
//! The public entry is the [`flatten()`](fn@flatten) function: it expands `input` (via
//! [`crate::expand::expand`]), generates the [`NodeMap`](crate::node_map::NodeMap) (§7.2),
//! merges every named graph into its default-graph node under `@graph` (§7.1), sorts nodes
//! by `@id`, drops empty `{ "@id": … }`-only nodes, and returns the flattened **expanded**
//! document — an array of node objects.
//!
//! [`flatten_with_context`] composes native compaction over that output, retaining the
//! graph envelope while compacting property arrays according to the options.
//!
//! Spec: <https://www.w3.org/TR/json-ld11-api/#flattening-algorithm>.

use crate::error::JsonLdError;
use crate::expand::expand;
use crate::fx::FxMap;
use crate::json::Json;
use crate::loader::DocumentLoader;
use crate::node_map::generate_node_map;
use crate::options::JsonLdOptions;

/// **Flattening** (JSON-LD 1.1 API §7.1). Expands `input` against `options`, then returns
/// its flattened **expanded** form: a JSON array of node objects, one per subject, sorted by
/// `@id`, with named graphs folded into their default-graph node under `@graph`.
///
/// Remote `@context` / `@import` references reachable during the initial expansion are
/// dereferenced only through `loader` (deny-by-default via
/// [`NoopLoader`](crate::loader::NoopLoader)). Returns the first spec
/// [`JsonLdError`] raised by expansion on invalid input.
///
/// This is the un-compacted form. The compacted `flatten(input, context)` shape
/// (`{ "@context": …, "@graph": [ … ] }`) is produced by composing the document-level
/// Compaction Algorithm over this output through [`flatten_with_context`].
///
/// (sq-oy1f.26)
pub fn flatten(
    input: &Json,
    options: &JsonLdOptions,
    loader: &dyn DocumentLoader,
) -> Result<Json, JsonLdError> {
    let expanded = expand(input, options, loader)?;
    Ok(flatten_node_map(crate::node_map::try_build(expanded)?))
}

/// Flatten and optionally compact against `context`, retaining the API's graph envelope.
/// Property arrays still follow `compact_arrays`; a null context returns expanded output.
pub fn flatten_with_context(
    input: &Json,
    context: Option<&Json>,
    options: &JsonLdOptions,
    loader: &dyn DocumentLoader,
) -> Result<Json, JsonLdError> {
    if let Json::Str(url) = input {
        if crate::context::iri::is_absolute_iri(url) {
            return crate::context::budget::with_budget(|| {
                let (expanded, document_url) = crate::expand::expand_remote(url, options, loader)?;
                let flattened = flatten_node_map(crate::node_map::try_build(expanded)?);
                let mut options = options.clone();
                if options.base.is_none() && options.compact_to_relative {
                    options.base = Some(document_url);
                }
                match context.filter(|c| !c.is_null()) {
                    Some(context) => {
                        crate::compact::compact_flattened(&flattened, context, &options, loader)
                    }
                    None => Ok(flattened),
                }
            });
        }
    }
    let flattened = flatten(input, options, loader)?;
    match context.filter(|c| !c.is_null()) {
        Some(context) => crate::compact::compact_flattened(&flattened, context, options, loader),
        None => Ok(flattened),
    }
}

/// **Flattening** over an already-expanded document (§7.1 steps 2–5). Splits out so callers
/// that already hold the expanded form (the conformance lane, `from_rdf`) skip re-expansion.
/// Returns the flattened expanded array.
///
/// (sq-oy1f.26)
pub fn flatten_expanded(expanded: &Json) -> Json {
    // §7.1 step 1–2: build the node map from the expanded input.
    flatten_node_map(generate_node_map(expanded))
}

fn flatten_node_map(node_map: crate::NodeMap) -> Json {
    // §7.1 step 3: every other graph is folded into its node in the default graph, under an
    // `@graph` member with that graph's nodes sorted by @id.
    let mut nodes = Vec::new();
    let mut named = FxMap::default();
    for (name, graph) in node_map.into_graphs() {
        if name == "@default" {
            nodes = graph;
        } else {
            named.insert(name, sorted_nodes(graph));
        }
    }
    for (id, node) in &mut nodes {
        if let Some(graph) = named.remove(id) {
            node.set("@graph", graph);
        }
    }
    // A graph named inside another one has no node in the default graph yet.
    nodes.extend(named.into_iter().map(|(name, graph)| {
        let id = ("@id".to_string(), Json::Str(name.clone()));
        (name, Json::Obj(vec![id, ("@graph".to_string(), graph)]))
    }));
    sorted_nodes(nodes)
}

/// The node objects of a graph as an array sorted by `@id`, without those that have nothing else
/// (§7.1 step 4).
fn sorted_nodes(mut nodes: Vec<(String, Json)>) -> Json {
    nodes.retain(|(_, node)| !is_id_only(node));
    nodes.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
    Json::Arr(nodes.into_iter().map(|(_, node)| node).collect())
}

/// True iff `node` is a node object whose ONLY member is `@id` (the "empty node" the
/// flattening algorithm drops from the output).
fn is_id_only(node: &Json) -> bool {
    match node {
        Json::Obj(members) => members.len() == 1 && members[0].0 == "@id",
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loader::NoopLoader;

    fn parse(s: &str) -> Json {
        Json::parse(s).expect("valid JSON fixture")
    }

    /// `flatten` over a single IRI-identified node with a value keeps the node and its value
    /// in expanded array form.
    #[test]
    fn flatten_single_node() {
        // Already-expanded input (flatten expands it again — expansion is idempotent on
        // expanded node objects with absolute IRIs).
        let input = parse(r#"[{"@id":"http://ex/a","http://ex/p":[{"@value":"v"}]}]"#);
        let out = flatten(&input, &JsonLdOptions::default(), &NoopLoader).expect("flatten ok");
        assert_eq!(
            out,
            parse(r#"[{"@id":"http://ex/a","http://ex/p":[{"@value":"v"}]}]"#)
        );
    }

    /// `flatten_expanded` folds a nested node into a separate top-level node, referenced by
    /// id, and sorts the two blank nodes by @id.
    #[test]
    fn flatten_expanded_nests_out() {
        let expanded = parse(r#"[{"@id":"_:b0","http://ex/p":[{"@id":"_:b1","http://ex/q":[{"@value":"v"}]}]}]"#);
        let out = flatten_expanded(&expanded);
        // Two top-level nodes, sorted by @id (_:b0 before _:b1).
        assert_eq!(
            out,
            parse(
                r#"[{"@id":"_:b0","http://ex/p":[{"@id":"_:b1"}]},{"@id":"_:b1","http://ex/q":[{"@value":"v"}]}]"#
            )
        );
    }

    /// `flatten_expanded` drops a node object that carries only an `@id` (an empty node).
    #[test]
    fn flatten_expanded_drops_id_only_node() {
        // A lone `{ "@id": … }` produces no properties ⇒ the node is dropped from the output.
        let expanded = parse(r#"[{"@id":"http://ex/a"}]"#);
        let out = flatten_expanded(&expanded);
        assert_eq!(out, Json::Arr(Vec::new()));
    }

    /// `flatten_expanded` folds a named graph into its default-graph node under `@graph`.
    #[test]
    fn flatten_expanded_named_graph_fold() {
        let expanded = parse(
            r#"[{"@id":"http://ex/g","@graph":[{"@id":"http://ex/a","http://ex/p":[{"@value":"x"}]}]}]"#,
        );
        let out = flatten_expanded(&expanded);
        assert_eq!(
            out,
            parse(
                r#"[{"@id":"http://ex/g","@graph":[{"@id":"http://ex/a","http://ex/p":[{"@value":"x"}]}]}]"#
            )
        );
    }
}
