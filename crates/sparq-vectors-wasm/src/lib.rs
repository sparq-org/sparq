//! An exact in-memory scan with SPARQL vector predicates. Label hashing compares
//! spelling, not meaning.
#![forbid(unsafe_code)]

mod input;

use std::collections::HashSet;

use oxrdf::{NamedNode, Term};
use serde::Serialize;
use sparq_core::{dict::TermParts, Graph};
use sparq_vectors::{
    embed_labels, label_predicates, nearest_exact_tiebreak, prepare_vec, verbalize,
    EntityTextConfig, HashEmbedder, VectorStore,
};
use wasm_bindgen::prelude::*;

const MAX_VECTOR_COMPONENTS: usize = 4 * 1024 * 1024;

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Stats {
    dimension: usize,
    loaded: usize,
    not_in_data: usize,
}

#[derive(Serialize, Debug, PartialEq)]
struct Neighbour {
    iri: String,
    label: Option<String>,
    score: f32,
}

/// A parsed graph and a single replaceable set of vectors. Call `free()` when done.
#[wasm_bindgen]
pub struct VectorDataset {
    graph: Graph,
    // Only finalize writes to disk. All exact queries work during the build phase.
    store: Option<VectorStore>,
}

impl VectorDataset {
    fn load(data: &str, format: &str) -> Result<Self, String> {
        Ok(Self {
            graph: Graph::load_str(data, format)?,
            store: None,
        })
    }

    fn embed(&mut self, dimension: f64) -> Result<usize, String> {
        if dimension.fract() != 0.0 || !(1.0..=MAX_VECTOR_COMPONENTS as f64).contains(&dimension) {
            return Err(format!(
                "Dimension must be an integer from 1 to {MAX_VECTOR_COMPONENTS}"
            ));
        }
        let dimension = dimension as usize;
        // Count the candidates before HashEmbedder allocates any vectors.
        let mut subjects = HashSet::new();
        for p in label_predicates() {
            let Some(id) = self.graph.id_of(&p.into()) else {
                continue;
            };
            let scan = self.graph.store().scan(&[None, Some(id), None]);
            for row in scan.rows.iter() {
                let [s, _, o] = scan.to_spo(row);
                if matches!(self.graph.dict().term(o), Term::Literal(l) if !l.value().trim().is_empty())
                {
                    subjects.insert(s);
                }
            }
        }
        let limit = MAX_VECTOR_COMPONENTS / dimension;
        if subjects.len() > limit {
            let capacity = if limit == 1 { "label fits" } else { "labels fit" };
            return Err(format!(
                "Found {} labels. At {dimension} components per vector, {limit} {capacity}. \
                 Use a workspace predicate or a JSON file instead.",
                subjects.len()
            ));
        }
        let mut store = VectorStore::create("", dimension)?;
        embed_labels(&self.graph, &mut store, &HashEmbedder::new(dimension))?;
        // Blank nodes have no stable IRI for a seed or a vec:search result.
        let is_iri = |id| matches!(self.graph.dict().term_parts(id), TermParts::Iri { .. });
        if store.iter().any(|(id, _)| !is_iri(id)) {
            let mut named = VectorStore::create("", dimension)?;
            for (id, v) in store.iter().filter(|(id, _)| is_iri(*id)) {
                named.put(id, v)?;
            }
            store = named;
        }
        let loaded = store.len();
        self.store = Some(store);
        Ok(loaded)
    }

    fn replace(&mut self, json: &str) -> Result<Stats, String> {
        let (store, stats) = input::load(&self.graph, json)?;
        self.store = Some(store);
        Ok(stats)
    }

    fn active(&self) -> Result<&VectorStore, String> {
        self.store
            .as_ref()
            .ok_or_else(|| "Embed labels or load vectors first".into())
    }

    fn neighbours(&self, iri: &str, k: f64) -> Result<Vec<Neighbour>, String> {
        if k.fract() != 0.0 || !(0.0..=u32::MAX as f64).contains(&k) {
            return Err("k must be a non-negative integer in the 32-bit range".into());
        }
        let store = self.active()?;
        let term = NamedNode::new(iri).map_err(|e| format!("Invalid IRI {iri}: {e}"))?;
        let seed = self
            .graph
            .id_of(&term.into())
            .ok_or_else(|| format!("{iri} is absent from the data"))?;
        let query = store
            .get(seed)
            .ok_or_else(|| format!("{iri} has no vector"))?;
        let labels = EntityTextConfig::labels_only(label_predicates(), 1);
        let mut hits = Vec::new();
        for (id, score) in
            nearest_exact_tiebreak(store, &self.graph, query, k as usize, Some(seed))?
        {
            let term = self.graph.dict().term(id);
            if let Term::NamedNode(node) = &term {
                hits.push(Neighbour {
                    iri: node.as_str().to_string(),
                    label: verbalize(&self.graph, &term, &labels),
                    score,
                });
            }
        }
        // Match the crate's N-Triples order at the cutoff, including the closing
        // '>' when one IRI is a prefix of another.
        hits.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.iri.chars().chain(['>']).cmp(b.iri.chars().chain(['>'])))
        });
        Ok(hits)
    }

    fn run(&self, sparql: &str) -> Result<String, String> {
        // The predicate picker reads RDF before the first set of vectors exists.
        let Some(store) = &self.store else {
            return sparq_engine::query_json(&self.graph, sparql);
        };
        // Use query_vec's rewrite with the JSON executor so ASK keeps its boolean.
        let prepared = prepare_vec(&self.graph, sparql, store)?;
        sparq_engine::query_json_prepared(&self.graph, &prepared)
    }
}

fn object(value: impl Serialize) -> Result<JsValue, JsValue> {
    let json = serde_json::to_string(&value).map_err(|e| JsError::new(&e.to_string()))?;
    js_sys::JSON::parse(&json)
}

#[wasm_bindgen]
impl VectorDataset {
    /// Load Turtle, N-Triples, TriG or N-Quads. Named graphs are folded into the
    /// default graph for both queries and indexing.
    #[wasm_bindgen(constructor)]
    pub fn new(data: &str, format: &str) -> Result<VectorDataset, JsError> {
        Self::load(data, format).map_err(|e| JsError::new(&e))
    }

    /// Replace the vectors with label hashes. This compares spelling, not meaning.
    /// Returns the number of IRIs embedded. The dimension must be a positive integer
    /// up to 4,194,304. That same component limit applies across all labelled subjects,
    /// including blank nodes, which are then excluded from the index.
    #[wasm_bindgen(js_name = embedLabels)]
    pub fn embed_labels(&mut self, dimension: f64) -> Result<usize, JsError> {
        self.embed(dimension).map_err(|e| JsError::new(&e))
    }

    /// Replace the vectors from a nonempty JSON object keyed by distinct IRIs.
    /// Vectors must be nonzero, finite `f32` arrays of equal length, with at most
    /// 4,194,304 components in total. Returns `{dimension, loaded, notInData}`.
    /// Missing IRIs count towards the limits but are skipped. If all are missing,
    /// the new index is empty.
    #[wasm_bindgen(js_name = loadVectors)]
    pub fn load_vectors(&mut self, json: &str) -> Result<JsValue, JsValue> {
        object(self.replace(json).map_err(|e| JsError::new(&e))?)
    }

    /// Exact cosine neighbours as an array of `{iri, label, score}`, excluding the seed.
    /// Scores descend, with ties in ascending N-Triples IRI order. `label` may be `null`.
    /// Requires a seed with a vector and an unsigned 32-bit integer `k`. Zero `k` or
    /// an all-zero seed vector yields no neighbours.
    pub fn nearest(&self, iri: &str, k: f64) -> Result<JsValue, JsValue> {
        object(self.neighbours(iri, k).map_err(|e| JsError::new(&e))?)
    }

    /// Run SELECT or ASK as SPARQL Results JSON. Before vectors are loaded,
    /// predicates are ordinary RDF. Loading vectors enables vec:nearest and vec:search.
    pub fn query(&self, sparql: &str) -> Result<String, JsError> {
        self.run(sparql).map_err(|e| JsError::new(&e))
    }
}

#[cfg(test)]
mod tests;
