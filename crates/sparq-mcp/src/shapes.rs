//! sq-zak4f: the structured `shapes` MCP tool — a **no-LLM**, schema-grounded
//! description of "what predicates are valid when my subject is of type `X`", for a CLIENT
//! LLM to ground NL→SPARQL on.
//!
//! This is the lean, structured alternative to a server-side NL loop (the `ask` tool,
//! feature `nlq`): instead of embedding a model, it hands the client the data-grounded
//! shape of one class so the client's own model can write a correct query. It reuses the
//! existing [`sparq_introspect`] schema miner — there is **no new engine logic** here, and
//! it ships in the **default** `sparq-mcp` build (no extra dependency, no feature flag).
//!
//! The shape is derived **only from what the data actually asserts** (the same posture as
//! [`sparq_introspect::Introspection::to_shacl`]): every predicate/datatype/cardinality
//! reported is one the current graph already exhibits — it describes the *effective*
//! schema, not an aspirational contract.
//!
//! ## What it returns
//!
//! Given a class IRI `C`, [`class_shape`] reports, for every predicate observed on
//! instances of `C`:
//! - the predicate IRI;
//! - its **coverage** (`subjects with this predicate / instances of C`, in `[0, 1]`) and
//!   the subject/triple counts behind it — so the client can tell a near-universal
//!   property from a rare one;
//! - the **cardinality** the data supports — `min_count: 1` for a predicate **universal**
//!   to the class (present on every instance), and `max_count: 1` only when that predicate
//!   is **single-valued** across the class (no instance has two values);
//! - the **object kind** split (IRI / literal / blank / triple-term) and, for literal
//!   objects, the observed **datatype** distribution — so the client knows whether to
//!   bind a literal or an IRI and which `xsd:` type to expect;
//! - the **observed range** (classes of this predicate's IRI objects) for join planning.
//!
//! Every number is about the instances of `C` alone: what another class does with the same
//! predicate does not show. All counts are exact (mined from the store indexes, no
//! sampling), and `rdf:type` itself is omitted from the property list (it is expressed by
//! the class targeting, exactly as in `to_shacl`).

use std::collections::{BTreeMap, HashMap, HashSet};

use oxrdf::{NamedNode, Term};
use serde_json::{json, Value};
use sparq_core::dict::Id;
use sparq_core::Graph;
use sparq_introspect::{ClassProfile, Introspection};

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

/// The most classes listed in one `observed_range`, as in the `introspect` tool.
const MAX_RANGES: usize = 8;

/// The objects that one predicate has on the instances of one class.
#[derive(Default)]
struct Objects {
    iri: u64,
    literal: u64,
    blank: u64,
    triple_term: u64,
    /// Triples per datatype IRI.
    datatypes: BTreeMap<String, u64>,
    /// The distinct IRI objects.
    iris: HashSet<Id>,
}

/// The [`Objects`] of each predicate on the instances of `class`.
fn objects_by_predicate(graph: &Graph, rdf_type: Id, class: Id) -> HashMap<Id, Objects> {
    let store = graph.store();
    let mut found: HashMap<Id, Objects> = HashMap::new();
    let instances = store.scan(&[None, Some(rdf_type), Some(class)]);
    for row in instances.rows.iter() {
        let [subject, ..] = instances.to_spo(row);
        let scan = store.scan(&[Some(subject), None, None]);
        for row in scan.rows.iter() {
            let [_, predicate, object] = scan.to_spo(row);
            let objects = found.entry(predicate).or_default();
            match graph.dict().term(object) {
                Term::NamedNode(_) => {
                    objects.iri += 1;
                    objects.iris.insert(object);
                }
                Term::BlankNode(_) => objects.blank += 1,
                Term::Triple(_) => objects.triple_term += 1,
                Term::Literal(literal) => {
                    objects.literal += 1;
                    let datatype = literal.datatype().as_str().to_owned();
                    *objects.datatypes.entry(datatype).or_default() += 1;
                }
            }
        }
    }
    found
}

/// Most frequent first, then by IRI.
fn ranked(counts: BTreeMap<String, u64>) -> Vec<(String, u64)> {
    let mut ranked: Vec<_> = counts.into_iter().collect();
    ranked.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    ranked
}

impl Objects {
    /// The object-kind split, the literal datatypes and the observed range, as a JSON object.
    fn facets(self, graph: &Graph, rdf_type: Id) -> Value {
        let mut ranges: BTreeMap<String, u64> = BTreeMap::new();
        for object in &self.iris {
            let types = graph.store().scan(&[Some(*object), Some(rdf_type), None]);
            for row in types.rows.iter() {
                if let Term::NamedNode(class) = graph.dict().term(types.to_spo(row)[2]) {
                    *ranges.entry(class.into_string()).or_default() += 1;
                }
            }
        }
        let ranges = ranked(ranges).into_iter().take(MAX_RANGES);
        let ranges: Vec<Value> = ranges
            .map(|(class, objects)| json!({ "class": class, "objects": objects }))
            .collect();
        let datatypes: Vec<Value> = ranked(self.datatypes)
            .into_iter()
            .map(|(datatype, triples)| json!({ "datatype": datatype, "triples": triples }))
            .collect();
        let triples = self.iri + self.literal + self.blank + self.triple_term;
        json!({
            "object_kinds": {
                "iri": self.iri,
                "literal": self.literal,
                "blank": self.blank,
                "triple_term": self.triple_term,
            },
            "literal_fraction": self.literal as f64 / triples.max(1) as f64,
            "datatypes": datatypes,
            "observed_range": ranges,
        })
    }
}

/// Build the structured shape for one class IRI from the data of `graph`.
///
/// Returns `Ok(json)` with the per-predicate constraints when the class has instances
/// there, or `Err(message)` (an MCP **tool error** string, not a panic) when
/// the IRI names no class the data actually uses — the error lists the classes that DO
/// exist so the client can correct the IRI.
///
/// The returned JSON has the shape:
///
/// ```json
/// {
///   "class": "<C>",
///   "instances": 42,
///   "predicates": [
///     {
///       "predicate": "<p>",
///       "coverage": 1.0,
///       "subjects": 42,
///       "triples": 42,
///       "min_count": 1,
///       "max_count": 1,
///       "object_kinds": { "iri": 0, "literal": 42, "blank": 0, "triple_term": 0 },
///       "literal_fraction": 1.0,
///       "datatypes": [ { "datatype": "<xsd:string>", "triples": 42 } ],
///       "observed_range": []
///     }
///   ]
/// }
/// ```
///
/// `min_count` / `max_count` are present **only** when the data proves the bound (`1`);
/// an unconstrained bound is simply absent, so a client never reads a fabricated `0`/`∞`.
pub fn class_shape(graph: &Graph, class_iri: &str) -> Result<Value, String> {
    let ix = Introspection::build(graph);
    let profile: &ClassProfile = ix
        .classes
        .iter()
        .find(|c| c.class == class_iri)
        .ok_or_else(|| unknown_class_error(&ix, class_iri))?;

    let id_of = |iri: &str| graph.id_of(&Term::NamedNode(NamedNode::new_unchecked(iri)));
    let rdf_type = id_of(RDF_TYPE).expect("a class has instances");
    let class = id_of(class_iri).expect("the class is in the graph");
    let mut objects = objects_by_predicate(graph, rdf_type, class);

    let mut predicates: Vec<Value> = Vec::new();
    for cp in &profile.predicates {
        // rdf:type is carried by the class itself, not reported as a property (matches
        // to_shacl, which expresses typing through sh:targetClass).
        if cp.predicate == RDF_TYPE {
            continue;
        }
        let used = id_of(&cp.predicate).and_then(|predicate| objects.remove(&predicate));
        let mut entry = used.unwrap_or_default().facets(graph, rdf_type);
        entry["predicate"] = json!(cp.predicate);
        entry["coverage"] = json!(cp.coverage);
        entry["subjects"] = json!(cp.subjects);
        entry["triples"] = json!(cp.triples);
        entry["samples"] = json!(cp.samples);
        // Emit a cardinality bound ONLY when the data proves it (1); an absent bound means
        // "unconstrained", never a fabricated 0 or ∞.
        if cp.subjects == profile.instances {
            entry["min_count"] = json!(1);
        }
        if cp.triples == cp.subjects {
            entry["max_count"] = json!(1);
        }
        predicates.push(entry);
    }

    Ok(json!({
        "class": class_iri,
        "instances": profile.instances,
        "predicates": predicates,
    }))
}

/// The "no such class" tool-error message: lists the classes the data DOES use (bounded,
/// most-instantiated first) so the client can correct an IRI typo or namespace mistake.
fn unknown_class_error(ix: &Introspection, class_iri: &str) -> String {
    const MAX_LISTED: usize = 20;
    if ix.classes.is_empty() {
        return format!(
            "no class `{}` in the dataset: the graph has no rdf:type assertions at all \
             (no classes to describe)",
            class_iri
        );
    }
    let listed: Vec<&str> = ix
        .classes
        .iter()
        .take(MAX_LISTED)
        .map(|c| c.class.as_str())
        .collect();
    let more = ix.classes.len().saturating_sub(listed.len());
    let tail = if more > 0 {
        format!(" (+{} more — call `introspect` for the full list)", more)
    } else {
        String::new()
    };
    format!(
        "no class `{}` in the dataset. Classes the data actually uses: {}{}",
        class_iri,
        listed.join(", "),
        tail
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparq_core::Graph;

    // alice: type Person, name "Alice" (1 value), knows bob (1 value); plus age 30.
    // bob:   type Person, name "Bob"; NO knows, NO age.
    // So on Person: name is universal+single (cov 1.0, max 1); knows present on 1/2
    // (cov 0.5, NOT min 1); age present on 1/2.
    const TTL: &str = r#"@prefix ex: <http://ex/> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
ex:alice rdf:type ex:Person ;
    ex:name "Alice" ;
    ex:age 30 ;
    ex:knows ex:bob .
ex:bob rdf:type ex:Person ;
    ex:name "Bob" .
"#;

    fn graph() -> Graph {
        Graph::load_str(TTL, "turtle").expect("load turtle")
    }

    fn predicate<'a>(shape: &'a Value, iri: &str) -> &'a Value {
        let predicates = shape["predicates"].as_array().unwrap();
        predicates.iter().find(|p| p["predicate"] == iri).unwrap()
    }

    #[test]
    fn shape_lists_the_right_predicates_for_a_known_class() {
        let shape = class_shape(&graph(), "http://ex/Person").expect("Person is a class");
        assert_eq!(shape["class"], "http://ex/Person");
        assert_eq!(shape["instances"], 2);

        let preds: Vec<&str> = shape["predicates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["predicate"].as_str().unwrap())
            .collect();
        // name, age, knows are reported; rdf:type is NOT (carried by the class itself).
        assert!(preds.contains(&"http://ex/name"));
        assert!(preds.contains(&"http://ex/age"));
        assert!(preds.contains(&"http://ex/knows"));
        assert!(
            !preds.contains(&"http://www.w3.org/1999/02/22-rdf-syntax-ns#type"),
            "rdf:type must not appear as a property (it is the class targeting)"
        );
    }

    #[test]
    fn cardinality_is_data_grounded_not_aspirational() {
        let shape = class_shape(&graph(), "http://ex/Person").unwrap();
        // name: on BOTH instances, exactly once each ⇒ min 1, max 1.
        let name = predicate(&shape, "http://ex/name");
        assert_eq!(name["min_count"], 1, "name is universal: {name}");
        assert_eq!(name["max_count"], 1, "name is single-valued: {name}");
        assert_eq!(name["coverage"], 1.0);

        // knows: only alice has it ⇒ NOT min 1 (absent), still single-valued (max 1).
        let knows = predicate(&shape, "http://ex/knows");
        assert!(
            knows.get("min_count").is_none(),
            "knows is on only 1/2 instances; min_count must be ABSENT, not a fabricated bound: {knows}"
        );
        assert_eq!(
            knows["max_count"], 1,
            "the one knows triple is single-valued"
        );
        assert_eq!(knows["coverage"], 0.5);
    }

    #[test]
    fn datatype_facets_distinguish_literal_from_iri_objects() {
        let shape = class_shape(&graph(), "http://ex/Person").unwrap();
        // age: a literal integer object.
        let age = predicate(&shape, "http://ex/age");
        assert_eq!(age["object_kinds"]["literal"], 1);
        assert_eq!(age["object_kinds"]["iri"], 0);
        let dts: Vec<&str> = age["datatypes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["datatype"].as_str().unwrap())
            .collect();
        assert!(
            dts.iter().any(|d| d.ends_with("integer")),
            "age's literal datatype should be xsd:integer, got {dts:?}"
        );

        // knows: an IRI object, not a literal.
        let knows = predicate(&shape, "http://ex/knows");
        assert_eq!(knows["object_kinds"]["iri"], 1);
        assert_eq!(knows["object_kinds"]["literal"], 0);
    }

    // bob has two names. That alice, with her email, has one does not bound the class.
    #[test]
    fn an_instance_with_two_values_leaves_the_predicate_unbounded() {
        let data = r#"@prefix ex: <http://ex/> .
ex:alice a ex:Person ; ex:name "Alice" ; ex:email "alice@ex" .
ex:bob a ex:Person ; ex:name "Bob", "Bobby" .
"#;
        let graph = Graph::load_str(data, "turtle").unwrap();
        let shape = class_shape(&graph, "http://ex/Person").unwrap();
        let name = predicate(&shape, "http://ex/name");
        assert_eq!(name["min_count"], 1, "{name}");
        assert_eq!(name["max_count"], Value::Null, "{name}");
        assert_eq!(predicate(&shape, "http://ex/email")["max_count"], 1);
    }

    #[test]
    fn a_shape_counts_the_objects_of_its_own_instances_only() {
        let data = r#"@prefix ex: <http://ex/> .
ex:alice a ex:Person ; ex:value "a", "b"@en, "c" ; ex:part ex:hand, ex:foot, ex:hat, [] .
ex:bob a ex:Person ; ex:part ex:hand, <<( ex:a ex:b ex:c )>> .
ex:hand a ex:Limb . ex:foot a ex:Limb . ex:hat a ex:Cap, [] .
ex:sensor a ex:Sensor ; ex:value 12 ; ex:part ex:chip, ex:lid, [], [], "a", "b", "c",
    <<( ex:a ex:b 1 )>>, <<( ex:a ex:b 2 )>>, <<( ex:a ex:b 3 )>> .
"#;
        let graph = Graph::load_str(data, "turtle").unwrap();
        let shape = class_shape(&graph, "http://ex/Person").unwrap();
        let value = predicate(&shape, "http://ex/value");
        assert_eq!(
            value["datatypes"],
            json!([
                {"datatype": "http://www.w3.org/2001/XMLSchema#string", "triples": 2},
                {"datatype": "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString", "triples": 1},
            ])
        );
        assert_eq!(value["literal_fraction"], 1.0);
        let part = predicate(&shape, "http://ex/part");
        assert_eq!(
            part["object_kinds"],
            json!({"iri": 4, "literal": 0, "blank": 1, "triple_term": 1})
        );
        assert_eq!(part["literal_fraction"], 0.0);
        // Both hands are one object, and a blank node is not a class.
        assert_eq!(
            part["observed_range"],
            json!([
                {"class": "http://ex/Limb", "objects": 2},
                {"class": "http://ex/Cap", "objects": 1},
            ])
        );
        let sensor = class_shape(&graph, "http://ex/Sensor").unwrap();
        let part = predicate(&sensor, "http://ex/part");
        assert_eq!(
            part["object_kinds"],
            json!({"iri": 2, "literal": 3, "blank": 2, "triple_term": 3})
        );
        assert_eq!(part["literal_fraction"], 0.3);
    }

    #[test]
    fn unknown_class_is_a_helpful_tool_error_not_a_panic() {
        let err = class_shape(&graph(), "http://ex/Nonexistent").unwrap_err();
        assert!(err.contains("no class"), "{err}");
        // It lists the classes that DO exist so the client can self-correct.
        assert!(err.ends_with("uses: http://ex/Person"), "{err}");
    }

    #[test]
    fn an_unknown_class_lists_at_most_twenty_others() {
        let data: String = (10..32)
            .map(|n| format!("<http://ex/i> a <http://ex/C{n}> .\n"))
            .collect();
        let graph = Graph::load_str(&data, "turtle").unwrap();
        let err = class_shape(&graph, "http://ex/Other").unwrap_err();
        assert_eq!(err.matches("http://ex/C").count(), 20, "{err}");
        assert!(err.contains("http://ex/C29 (+2 more"), "{err}");
    }

    #[test]
    fn empty_or_untyped_graph_reports_no_classes() {
        let g = Graph::load_str("<http://a> <http://b> <http://c> .", "ntriples").unwrap();
        let err = class_shape(&g, "http://ex/Person").unwrap_err();
        assert!(err.contains("no rdf:type"), "{err}");
    }
}
