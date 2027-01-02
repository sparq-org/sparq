//! GeoSPARQL queries and drawable geometry over a browser-resident RDF dataset.
#![forbid(unsafe_code)]

mod shape;

use sparq_core::Graph;
use sparq_engine::{query_json_prepared, with_functions, FunctionRegistry, PreparedQuery};
use sparq_geo::{geof_registry, geosparql_rewrite};
use wasm_bindgen::prelude::*;

/// A parsed dataset. Call `free()` when the workspace changes.
#[wasm_bindgen]
pub struct GeoDataset {
    graph: Graph,
    functions: FunctionRegistry,
}

impl GeoDataset {
    fn load(data: &str, format: &str) -> Result<Self, String> {
        Ok(Self {
            graph: Graph::load_dataset(data, format)?,
            functions: geof_registry(),
        })
    }

    fn run(&self, sparql: &str, topology_properties: bool) -> Result<String, String> {
        let prepared = if topology_properties {
            geosparql_rewrite(sparql)?
        } else {
            PreparedQuery::parse(sparql)?
        };
        with_functions(&self.functions, || {
            query_json_prepared(&self.graph, &prepared)
        })
    }
}

#[wasm_bindgen]
impl GeoDataset {
    /// Load Turtle, N-Triples, TriG or N-Quads, preserving named graphs for GRAPH.
    #[wasm_bindgen(constructor)]
    pub fn new(data: &str, format: &str) -> Result<GeoDataset, JsError> {
        Self::load(data, format).map_err(|e| JsError::new(&e))
    }

    /// Run SELECT or ASK as SPARQL Results JSON. Opt in to computed topology triples.
    pub fn query(&self, sparql: &str, topology_properties: bool) -> Result<String, JsError> {
        self.run(sparql, topology_properties)
            .map_err(|e| JsError::new(&e))
    }

    /// Read a WKT or GML literal as a GeoJSON geometry in longitude, latitude order.
    /// Throws for empty or unsupported geometries, values over 1 MiB or geometries
    /// with more than 10,000 points across all rings and collection members.
    pub fn shape(&self, value: &str, datatype: &str) -> Result<JsValue, JsValue> {
        let geometry = shape::geojson(value, datatype).map_err(|e| JsError::new(&e))?;
        js_sys::JSON::parse(&geometry.to_string())
    }
}

#[cfg(test)]
mod tests;
