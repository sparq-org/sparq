//! `sparq-fedplan-wasm`: the federated query planner compiled to WebAssembly.
//!
//! One stateless entry point, [`FederationPlanner::explain`], takes a JSON request (source
//! descriptors, triple patterns, cost options) and returns the planner's decisions as JSON:
//! which sources each pattern keeps or prunes, and the join plan. All decisions come from
//! [`sparq_fedplan::select_sources`] and [`sparq_fedplan::plan_bgp`]; this crate only
//! translates. Nothing here opens a connection: it plans over the statistics it is given and
//! never executes the plan.
//!
//! ```js
//! import init, { FederationPlanner } from "./sparq_fedplan_wasm.js";
//! await init();
//! const { selection, plan } = JSON.parse(FederationPlanner.explain(JSON.stringify({
//!   sources: [{
//!     id: "https://social.example/sparql",
//!     totalTriples: 50000,
//!     predicates: [{
//!       predicate: "http://xmlns.com/foaf/0.1/name",
//!       triples: 2000, distinctSubjects: 2000, distinctObjects: 1970,
//!     }],
//!   }],
//!   patterns: [["?person", "<http://xmlns.com/foaf/0.1/name>", "?name"]],
//!   options: { requestCost: 2 },
//! })));
//! ```
#![forbid(unsafe_code)]

mod request;
mod response;

use sparq_fedplan::{plan_bgp, select_sources};
use wasm_bindgen::prelude::*;

pub use request::{
    MAX_CHARACTERISTIC_SETS, MAX_PATTERNS, MAX_REQUEST_BYTES, MAX_SOURCES, MAX_TERM_BYTES,
};

/// The JavaScript-facing planner. Stateless: every call carries its whole input.
#[wasm_bindgen]
pub struct FederationPlanner;

#[wasm_bindgen]
impl FederationPlanner {
    /// Plans a federated basic graph pattern over declared source descriptors.
    ///
    /// `request` and the result are JSON documents; the crate README lists every field.
    /// Throws an `Error` with a readable message when the request is malformed, too large,
    /// or describes statistics whose estimates overflow.
    pub fn explain(request: &str) -> Result<String, JsError> {
        explain_json(request).map_err(|e| JsError::new(&e))
    }
}

/// The native form of [`FederationPlanner::explain`] (a `JsError` cannot be built off wasm).
pub fn explain_json(request: &str) -> Result<String, String> {
    let (sources, bgp, options) = request::parse(request)?;
    let selection = select_sources(&bgp, &sources);
    let plan = plan_bgp(&bgp, &selection, &sources, &options)
        .ok_or("the planner returned no plan for this request")?;
    response::render(&selection, &plan, sources.len())
}
