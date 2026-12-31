//! The MCP server: configuration, the in-memory graph it serves, and the
//! transport-agnostic JSON-RPC dispatch core.
//!
//! (sq-0z43i, gh #909) [`McpServer::handle_message`] is the single
//! entry point: it takes one raw JSON-RPC message string and returns the raw
//! response string (or `None` for a notification). The stdio transport in the
//! `transport` module (feature `stdio`) is a thin loop around it; the round-trip
//! test calls it directly, so the test exercises the real dispatch path with no
//! process spawn.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use sparq_core::Graph;
use sparq_engine::QueryBudget;
use sparq_introspect::Introspection;

use crate::jsonrpc::{
    Request, Response, RpcError, INTERNAL_ERROR, INVALID_PARAMS, INVALID_REQUEST, METHOD_NOT_FOUND,
    PARSE_ERROR, RESOURCE_NOT_FOUND,
};
use crate::prompts;
use crate::resources::{self, ReadError};
use crate::tools;

#[cfg(feature = "shacl")]
mod forms;

/// The newest MCP protocol revision this server implements — the version offered in
/// the `initialize` result when the client proposes an unsupported (or no) revision,
/// per the MCP versioning rules. sq-bvnqm
pub const PROTOCOL_VERSION: &str = "2025-11-25";

/// Every published MCP protocol revision this server can speak, newest first
/// (`[0]` is [`PROTOCOL_VERSION`]). The `initialize` / `tools/list` / `tools/call`
/// request-response shapes this tools-only server implements are identical across
/// these revisions — the later additions (structured tool output, elicitation,
/// tasks, icons, resource links) are all optional capabilities a server may simply
/// not declare, and the plain `type`/`properties`/`required` tool input schemas are
/// valid under the JSON Schema 2020-12 dialect that 2025-11-25 makes the default.
///
/// 2025-03-26 is the one revision that REQUIRES receiving JSON-RPC batches (added
/// there, removed again in 2025-06-18). (gh #2497) [`McpServer::handle_message`]
/// now accepts a top-level batch array in both dispatch cores, so the revision is claimed here
/// rather than declined; before that it was deliberately absent because claiming it
/// would have overstated conformance. sq-bvnqm
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] =
    &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// MCP version negotiation over the client's `initialize` params: accept the
/// client's proposed `protocolVersion` when it is one we support, otherwise respond
/// with our latest ([`PROTOCOL_VERSION`]) — the client then decides whether to
/// continue or disconnect. A missing or non-string proposal gets the latest too.
/// sq-bvnqm
pub(crate) fn negotiate_protocol_version(params: &Value) -> &'static str {
    params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .and_then(|proposed| {
            SUPPORTED_PROTOCOL_VERSIONS
                .iter()
                .copied()
                .find(|supported| *supported == proposed)
        })
        .unwrap_or(PROTOCOL_VERSION)
}

/// The default [`ServerConfig::max_request_bytes`]: 16 MiB per JSON-RPC request line —
/// far above any realistic tool call, small enough that one request cannot exhaust
/// memory.
pub const DEFAULT_MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;

/// The per-tool-call deadline duration from a config's seconds and milliseconds fields:
/// the milliseconds field wins when set (gh #5696), else the seconds field, else none.
pub(crate) fn timeout_duration(secs: Option<u64>, ms: Option<u64>) -> Option<Duration> {
    ms.map(Duration::from_millis)
        .or_else(|| secs.map(Duration::from_secs))
}

/// Server configuration. The security-relevant field is [`Self::allow_update`]:
/// it is **`false` by default**, so a freshly-built server is strictly read-only
/// and never advertises or accepts the mutating `update` tool.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Whether `update` and (with `shacl`) `apply_form_edit` are exposed. **OFF by default.**
    /// When `false` neither tool is advertised in `tools/list` or callable via
    /// `tools/call` (a call returns a `METHOD_NOT_FOUND`-class tool error), so a
    /// default server cannot mutate the dataset at all. Turn it on only when the
    /// MCP client is trusted to issue writes — see the crate-level trust model.
    pub allow_update: bool,
    /// Wall-clock deadline applied to every tool-issued query/update, in seconds.
    /// Bounds an expensive or adversarial query so one `tools/call` cannot run the
    /// server unbounded. `None` disables the deadline (unbounded — not recommended
    /// for an agent-facing server). [`Self::query_timeout_ms`] overrides it when set.
    pub query_timeout_secs: Option<u64>,
    /// The same deadline in MILLISECONDS, for a sub-second per-tool bound (e.g. 250 ms
    /// for an interactive agent loop). When `Some`, it takes precedence over
    /// [`Self::query_timeout_secs`]; `None` (the default) defers to the seconds field,
    /// so existing configurations are unchanged. (gh #5696)
    pub query_timeout_ms: Option<u64>,
    /// Upper bound on the rows of any materialised result, applied to every
    /// tool-issued query. `None` disables the row cap.
    pub max_rows: Option<usize>,
    /// The server name reported in the `initialize` handshake (`serverInfo.name`).
    pub server_name: String,
    /// Upper bound, in bytes, on one line-delimited JSON-RPC request read by the stdio
    /// transport (`serve` / `serve_stdio`). A longer line is answered with an
    /// `INVALID_REQUEST` error and discarded as it streams in — never buffered whole —
    /// so a client cannot make the server allocate without bound (this caps the operand
    /// of a whereless update such as `INSERT DATA`, which the query budget does not).
    /// Defaults to [`DEFAULT_MAX_REQUEST_BYTES`]; `None` disables the cap. An embedder
    /// driving [`McpServer::handle_message`] with its own transport must cap the
    /// request itself. (gh #6051)
    pub max_request_bytes: Option<usize>,
    /// (sq-lsp7k.10, feature `templates`) The named parameterized templates this
    /// server exposes through the `template_list` / `template_invoke` tools. Registered by
    /// the embedder as ALREADY-VALIDATED [`sparq_engine::templates::Template`]s (parse +
    /// declared-parameter validation happen at construction, fail-closed), so every listed
    /// template is invocable. Empty (the default) ⇒ the two tools are not advertised. An
    /// UPDATE template is advertised but only *invocable* when [`Self::allow_update`] is
    /// also `true` — the template layer never widens the read-only posture.
    #[cfg(feature = "templates")]
    pub templates: Vec<sparq_engine::templates::Template>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            // Security default: read-only.
            allow_update: false,
            // A generous-but-bounded default deadline so an agent's runaway query
            // cannot hang the server; opt out explicitly with `None`.
            query_timeout_secs: Some(30),
            query_timeout_ms: None,
            max_rows: Some(1_000_000),
            server_name: "sparq-mcp".to_string(),
            max_request_bytes: Some(DEFAULT_MAX_REQUEST_BYTES),
            // sq-lsp7k.10: no templates unless the embedder registers them.
            #[cfg(feature = "templates")]
            templates: Vec::new(),
        }
    }
}

impl ServerConfig {
    /// The query budget for one tool call that starts now.
    pub(crate) fn budget(&self) -> QueryBudget {
        let mut b = QueryBudget::unlimited();
        if let Some(d) = timeout_duration(self.query_timeout_secs, self.query_timeout_ms) {
            b.deadline = Some(std::time::Instant::now() + d);
        }
        b.max_rows = self.max_rows;
        b
    }
}

/// An MCP server over an in-memory sparq [`Graph`].
///
/// Construct it with a loaded graph and a [`ServerConfig`], then drive it either via
/// [`McpServer::handle_message`] (embed your own transport) or, with the `stdio`
/// feature, the `serve_stdio` loop (the standard MCP stdio transport).
pub struct McpServer {
    graph: Graph,
    config: ServerConfig,
    /// (sq-lsp7k.10, feature `text`) The lazily-built BM25 literal index behind
    /// the `text_search` tool. `None` until the first search; reconciled incrementally
    /// (`O(new dictionary terms)`) before every search so it stays current across
    /// `update` / `template_invoke` mutations without a per-call rebuild.
    #[cfg(feature = "text")]
    text_index: Option<sparq_text::TextIndex>,
    /// The index behind the `complete` tool, built on first use and dropped by every update:
    /// a label added between known terms leaves no trace that it could be reconciled from.
    #[cfg(feature = "text")]
    completion_index: Option<sparq_text::CompletionIndex>,
}

impl McpServer {
    /// Build a read-only server over `graph` with the default [`ServerConfig`]
    /// (update disabled).
    pub fn new(graph: Graph) -> Self {
        Self::with_config(graph, ServerConfig::default())
    }

    /// Build a server over `graph` with an explicit [`ServerConfig`].
    ///
    /// Some tools read every named graph. For a directory-backed `graph`, call
    /// [`Graph::open_all_named`] first: those tools panic on one that cannot be opened.
    pub fn with_config(graph: Graph, config: ServerConfig) -> Self {
        McpServer {
            graph,
            config,
            #[cfg(feature = "text")]
            text_index: None,
            #[cfg(feature = "text")]
            completion_index: None,
        }
    }

    /// Whether the mutating `update` tool is exposed (mirrors
    /// [`ServerConfig::allow_update`]).
    pub fn allow_update(&self) -> bool {
        self.config.allow_update
    }

    /// The configured query budget for one tool call.
    fn budget(&self) -> QueryBudget {
        self.config.budget()
    }

    /// Read-only borrow of the served graph (for embedders / tests).
    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// The server's configuration (crate-internal: template-tool advertisement and the
    /// stdio transport's request cap read it).
    #[cfg(any(feature = "templates", feature = "stdio"))]
    pub(crate) fn config(&self) -> &ServerConfig {
        &self.config
    }

    /// Handle one raw JSON-RPC message. Returns `Some(response_json)` for a request,
    /// `None` for a notification (no response is emitted), and a serialized error
    /// response for a malformed / failed request.
    ///
    /// The string is one complete JSON value; the transport is responsible for
    /// delimiting (the stdio transport uses one value per line). That value may be a
    /// single request object or a top-level **batch array**, in which case the reply is
    /// an array of the non-notification responses: every element is dispatched in order,
    /// notification entries are omitted, an all-notification batch gets no response at
    /// all, an empty array is answered with a single (non-array) `INVALID_REQUEST` error,
    /// and a malformed element gets an error of its own without voiding the rest of the
    /// batch — the JSON-RPC 2.0 §6 contract the MCP 2025-03-26 revision requires.
    /// gh #2497
    pub fn handle_message(&mut self, raw: &str) -> Option<String> {
        if let Some(max) = self.config.max_request_bytes {
            if raw.len() > max {
                return Some(oversized(max));
            }
        }
        handle_raw(raw, |req| self.dispatch(req))
    }

    /// Route a request to its method handler. Returns the JSON `result` or a JSON-RPC
    /// error object.
    fn dispatch(&mut self, req: &Request) -> Result<Value, RpcError> {
        match req.method.as_str() {
            "initialize" => Ok(self.initialize_result(&req.params)),
            // Lifecycle notification from the client; nothing to do.
            "notifications/initialized" | "initialized" => Ok(Value::Null),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(self.tools_list_result()),
            "tools/call" => self.tools_call(&req.params),
            // sq-sjey1: the read-only resources + prompts surfaces.
            "resources/list" => Ok(self.resources_list()),
            "resources/read" => self.resources_read(&req.params),
            "prompts/list" => Ok(self.prompts_list()),
            "prompts/get" => self.prompts_get(&req.params),
            other => Err(RpcError::new(
                METHOD_NOT_FOUND,
                format!("method not found: {}", other),
            )),
        }
    }

    /// The `initialize` handshake result: the negotiated protocol version, server
    /// info, and the declared capabilities.
    ///
    /// sq-sjey1: `resources` and `prompts` join `tools`. Both sub-capability
    /// flags are declared FALSE and mean it: this server never pushes an unsolicited
    /// `listChanged` notification, and it implements no `resources/subscribe` (the pod
    /// server — feature `solid` — is the one that does, and declares `subscribe: true`
    /// itself). Declaring a flag whose machinery does not exist would be an overclaim.
    fn initialize_result(&self, params: &Value) -> Value {
        json!({
            "protocolVersion": negotiate_protocol_version(params),
            "capabilities": {
                "tools": {},
                "resources": { "subscribe": false, "listChanged": false },
                "prompts": { "listChanged": false },
            },
            "serverInfo": {
                "name": self.config.server_name,
                "version": env!("CARGO_PKG_VERSION"),
            }
        })
    }

    /// The `tools/list` result: every advertised tool's `name`/`description`/
    /// `inputSchema`. `update` appears here only when update is enabled.
    fn tools_list_result(&self) -> Value {
        let tools: Vec<Value> = tools::advertised(self)
            .iter()
            .map(|t| t.to_json())
            .collect();
        json!({ "tools": tools })
    }

    /// `resources/list`: the dataset descriptor, the default graph, and one entry per
    /// named graph. See [`crate::resources`]. sq-sjey1
    fn resources_list(&self) -> Value {
        json!({ "resources": resources::descriptors(&self.graph) })
    }

    /// `resources/read`: materialise one resource in the MCP `contents` shape, under the
    /// server's [`QueryBudget`].
    ///
    /// A URI this server does not serve is MCP's `RESOURCE_NOT_FOUND`; a served resource
    /// that could not be materialised (a tripped budget) is an INTERNAL error, because
    /// reporting it as "not found" would assert something false about the dataset.
    /// sq-sjey1
    fn resources_read(&self, params: &Value) -> Result<Value, RpcError> {
        let uri = params.get("uri").and_then(Value::as_str).ok_or_else(|| {
            RpcError::new(INVALID_PARAMS, "resources/read requires a string `uri`")
        })?;
        let text = resources::read(&self.graph, uri, &self.budget()).map_err(|e| match e {
            ReadError::NotFound(m) => RpcError::new(RESOURCE_NOT_FOUND, m),
            ReadError::Failed(m) => RpcError::new(INTERNAL_ERROR, m),
        })?;
        Ok(json!({
            "contents": [ {
                "uri": uri,
                "mimeType": resources::NTRIPLES_MIME,
                "text": text,
            } ]
        }))
    }

    /// `prompts/list`: the static canned-query prompt catalog. See [`crate::prompts`].
    /// sq-sjey1
    fn prompts_list(&self) -> Value {
        let prompts: Vec<Value> = prompts::PROMPTS.iter().map(|p| p.to_json()).collect();
        json!({ "prompts": prompts })
    }

    /// `prompts/get`: render one prompt into the MCP `messages` shape. An unknown prompt
    /// name and an unusable argument are both `INVALID_PARAMS`, as the MCP prompts spec
    /// prescribes — a prompt is never rendered around an argument that failed validation.
    /// sq-sjey1
    fn prompts_get(&self, params: &Value) -> Result<Value, RpcError> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "prompts/get requires a string `name`"))?;
        let spec = prompts::find(name)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, format!("unknown prompt: {}", name)))?;
        let args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let text = (spec.render)(&args).map_err(|m| RpcError::new(INVALID_PARAMS, m))?;
        Ok(json!({
            "description": spec.description,
            "messages": [ {
                "role": "user",
                "content": { "type": "text", "text": text },
            } ]
        }))
    }

    /// Handle a `tools/call`: validate the requested tool name + arguments, run it,
    /// and wrap the output in the MCP `CallToolResult` shape (a `content` array with a
    /// single text item, plus `isError` on a tool-level failure).
    fn tools_call(&mut self, params: &Value) -> Result<Value, RpcError> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "tools/call requires a string `name`"))?;
        if !self.allow_update() && tools::WRITE.iter().any(|tool| tool.name == name) {
            return Err(RpcError::new(
                METHOD_NOT_FOUND,
                format!(
                    "tool `{name}` is not available: this server is read-only \
                         (start it with update enabled to allow writes)"
                ),
            ));
        }
        let args = match tools::call_arguments(&tools::advertised(self), params) {
            Ok(args) => args,
            Err(message) => return Ok(tool_text_result(message, true)),
        };

        let result = match name {
            "query" => self.tool_query(&args),
            "construct" => self.tool_construct(&args),
            "introspect" => self.tool_introspect(&args),
            "shapes" => self.tool_shapes(&args),
            "stats" => self.tool_stats(),
            "classes" => self.tool_classes(),
            "prefixes" => self.tool_prefixes(),
            "void" => self.tool_void(&args),
            "facets" => self.tool_facets(&args),
            #[cfg(feature = "nlq")]
            "ask" => self.tool_ask(&args),
            #[cfg(feature = "nlq")]
            "nl_query" => self.tool_nl_query(&args),
            #[cfg(feature = "templates")]
            "template_list" => self.tool_template_list(),
            #[cfg(feature = "templates")]
            "template_invoke" => self.tool_template_invoke(&args),
            #[cfg(feature = "text")]
            "text_search" => self.tool_text_search(&args),
            #[cfg(feature = "text")]
            "complete" => self.tool_complete(&args),
            #[cfg(feature = "shacl")]
            "validate" => self.tool_validate(&args),
            #[cfg(feature = "shacl")]
            "describe_form" => self.tool_describe_form(&args),
            #[cfg(feature = "shacl")]
            "apply_form_edit" => self.tool_apply_form_edit(&args),
            "update" => self.tool_update(&args),
            other => {
                return Err(RpcError::new(
                    METHOD_NOT_FOUND,
                    format!("unknown tool: {}", other),
                ))
            }
        };

        // A tool-execution failure (a bad SPARQL string, a budget trip) is reported
        // as an MCP tool error (`isError: true` + a text message), NOT a JSON-RPC
        // protocol error — the client/agent reads it and can retry. A protocol error
        // (bad method, bad params shape) is the JSON-RPC `Err` path above.
        match result {
            Ok(text) => Ok(tool_text_result(text, false)),
            Err(msg) => Ok(tool_text_result(msg, true)),
        }
    }

    /// `query`: SELECT/ASK → SPARQL 1.1 JSON results.
    fn tool_query(&self, args: &Value) -> Result<String, String> {
        let sparql = arg_str(args, "sparql")?;
        sparq_engine::query_json_with_budget(&self.graph, sparql, &self.budget())
    }

    /// `construct`: CONSTRUCT/DESCRIBE → N-Triples text.
    fn tool_construct(&self, args: &Value) -> Result<String, String> {
        let sparql = arg_str(args, "sparql")?;
        sparq_engine::construct_ntriples_with_budget(&self.graph, sparql, &self.budget())
    }

    /// `introspect`: the effective schema as JSON (default) or a text summary.
    fn tool_introspect(&self, args: &Value) -> Result<String, String> {
        let format = args.get("format").and_then(Value::as_str).unwrap_or("json");
        let ix = Introspection::build(&self.graph);
        match format {
            "json" => Ok(ix.to_json()),
            "text" => Ok(ix.to_text_summary(arg_count(args, "budget_chars", 4000))),
            other => Err(format!(
                "unknown format `{}` (expected \"json\" or \"text\")",
                other
            )),
        }
    }

    /// `shapes`: the data-grounded shape (valid predicates + datatypes + cardinalities)
    /// of one class IRI, as structured JSON for a client LLM to ground NL→SPARQL on. No
    /// server-side model — reuses the introspection schema miner. sq-zak4f
    fn tool_shapes(&self, args: &Value) -> Result<String, String> {
        let class_iri = arg_str(args, "class")?;
        let shape = crate::shapes::class_shape(&self.graph, class_iri)?;
        Ok(serde_json::to_string_pretty(&shape).unwrap_or_else(|_| shape.to_string()))
    }

    /// `ask` (feature `nlq`): server-side NL→SPARQL→execute via sparq-nlq. Degrades
    /// cleanly — returns a clear "not configured" tool error when no LLM backend is set,
    /// never a fabricated answer or a panic. sq-jxjgr
    #[cfg(feature = "nlq")]
    fn tool_ask(&self, args: &Value) -> Result<String, String> {
        let question = arg_str(args, "question")?;
        crate::nlq::ask(&self.graph, question, &self.budget())
    }

    /// `nl_query` (feature `nlq`): server-side NL→SPARQL **translation** via sparq-nlq —
    /// the query is validated but never executed, so it takes no [`QueryBudget`]. Degrades
    /// cleanly on the same "not configured" path as `ask`. sq-sj1f9
    #[cfg(feature = "nlq")]
    fn tool_nl_query(&self, args: &Value) -> Result<String, String> {
        let question = arg_str(args, "question")?;
        crate::nlq::nl_query(&self.graph, question)
    }

    /// `stats`: totals of the default graph, and the size of the named graphs, as a small JSON
    /// object.
    fn tool_stats(&self) -> Result<String, String> {
        let ix = Introspection::build(&self.graph);
        let (named_graphs, named_graph_triples) = named_size(&self.graph);
        let stats = json!({
            "named_graphs": named_graphs,
            "named_graph_triples": named_graph_triples,
            "triples": self.graph.len(),
            "distinct_subjects": ix.subjects,
            "typed_entities": ix.entities,
            "classes": ix.classes.len(),
            "predicates": ix.predicates.len(),
            "namespaces": ix.vocabularies.distinct,
        });
        Ok(serde_json::to_string_pretty(&stats).unwrap_or_else(|_| stats.to_string()))
    }

    /// sq-cekgj: `classes`, class profiles ranked by instance count.
    fn tool_classes(&self) -> Result<String, String> {
        let ix = Introspection::build(&self.graph);
        let mut profiles = ix.classes;
        let distinct_classes = profiles.len();
        profiles.sort_by(|a, b| b.instances.cmp(&a.instances).then(a.class.cmp(&b.class)));
        let classes: Vec<Value> = profiles
            .into_iter()
            .map(|profile| {
                json!({
                    "class": profile.class,
                    "instances": profile.instances,
                    "predicate_count": profile.predicates.len(),
                })
            })
            .collect();
        let result = json!({
            "distinct_classes": distinct_classes,
            "classes": classes,
        });
        Ok(serde_json::to_string_pretty(&result).unwrap_or_else(|_| result.to_string()))
    }

    /// sq-kx5b0: `prefixes`, namespace declarations ranked by term count.
    fn tool_prefixes(&self) -> Result<String, String> {
        let ix = Introspection::build(&self.graph);
        let distinct_prefixes = ix.vocabularies.distinct;
        let mut namespaces = ix.vocabularies.namespaces;
        namespaces.sort_by(|a, b| b.terms.cmp(&a.terms).then(a.namespace.cmp(&b.namespace)));
        let prefixes: Vec<Value> = namespaces
            .into_iter()
            .map(|vocabulary| {
                json!({
                    "prefix": vocabulary.prefix,
                    "namespace": vocabulary.namespace,
                    "term_count": vocabulary.terms,
                })
            })
            .collect();
        let result = json!({
            "distinct_prefixes": distinct_prefixes,
            "prefixes": prefixes,
        });
        Ok(serde_json::to_string_pretty(&result).unwrap_or_else(|_| result.to_string()))
    }

    /// `void`: W3C VoID dataset descriptor as deterministic N-Triples.
    fn tool_void(&self, args: &Value) -> Result<String, String> {
        let dataset = match args.get("dataset") {
            None => resources::DATASET_URI.to_string(),
            Some(value) => iri_arg(value, "dataset")?,
        };
        let ix = Introspection::build(&self.graph);
        Ok(if args["characteristic_sets"] == true {
            ix.to_void_with_cs(&dataset)
        } else {
            ix.to_void(&dataset)
        })
    }

    /// `facets`: type, predicate and value counts over the subjects that match the filters.
    /// A malformed filter is an error here, because the library would report it as no match.
    fn tool_facets(&self, args: &Value) -> Result<String, String> {
        let class = match args.get("class") {
            None => None,
            Some(value) => Some(iri_arg(value, "class")?),
        };
        let mut constraints = Vec::new();
        for item in args["constraints"].as_array().into_iter().flatten() {
            let object: oxrdf::Term = arg_str(item, "object")?.parse().map_err(|error| {
                format!("constraint `object` must be an N-Triples term such as <http://ex/a> or \"red\": {error}")
            })?;
            let predicate = iri_arg(&item["predicate"], "predicate")?;
            constraints.push((predicate, object.to_string()));
        }
        let facet_predicates = args["predicates"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .map(|item| iri_arg(item, "predicates"))
                    .collect()
            })
            .transpose()?;
        if facet_predicates
            .as_ref()
            .is_some_and(|p: &Vec<_>| p.len() > tools::FACETS_MAX)
        {
            return Err(format!(
                "`predicates` takes at most {} IRIs",
                tools::FACETS_MAX
            ));
        }
        let default_predicates = facet_predicates.is_none();
        let top_k = arg_count(args, "top_k", 10);
        let mut response = sparq_introspect::facets(
            &self.graph,
            &sparq_introspect::FacetRequest {
                class,
                constraints,
                facet_predicates,
                top_k,
            },
        );
        if default_predicates {
            let shown = &response.predicates;
            response
                .values
                .retain(|v| shown.iter().any(|p| p.iri == v.predicate));
        }
        Ok(response.to_json())
    }

    /// `template_list` (feature `templates`): the registered named-template definitions
    /// as JSON — name / kind / text / declared typed parameters / description — so an
    /// agent can ground a `template_invoke` call. sq-lsp7k.10
    #[cfg(feature = "templates")]
    fn tool_template_list(&self) -> Result<String, String> {
        let defs: Vec<Value> = self.config.templates.iter().map(|t| t.to_json()).collect();
        let out = Value::Array(defs);
        Ok(serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string()))
    }

    /// `template_invoke` (feature `templates`): bind typed JSON arguments into a
    /// registered template through the injection-safe #901 algebra rewrite and execute
    /// it. FAIL-CLOSED: an unknown template name, an unknown/missing parameter, or a
    /// JSON shape that does not match the declared type is a tool error, never a guess.
    /// An UPDATE template additionally requires `allow_update` — exactly the raw
    /// `update` tool's gate, so the template layer never widens write access.
    /// sq-lsp7k.10
    #[cfg(feature = "templates")]
    fn tool_template_invoke(&mut self, args: &Value) -> Result<String, String> {
        let name = arg_str(args, "name")?;
        let template = self
            .config
            .templates
            .iter()
            .find(|t| t.name() == name)
            .ok_or_else(|| format!("no such template `{}` (see template_list)", name))?
            .clone();
        if template.is_update() && !self.allow_update() {
            return Err(format!(
                "template `{}` is a SPARQL UPDATE and this server is read-only \
                 (start it with update enabled to allow template writes)",
                name
            ));
        }
        let params = args.get("parameters").cloned().unwrap_or_else(|| json!({}));
        let bound = template.bind_json(&params)?;
        // The bound algebra renders to canonical SPARQL (values escaped as data) and runs
        // through the SAME budgeted engine entry points as the raw query/update tools.
        let rendered = bound.render();
        if bound.is_update() {
            self.apply_update(&rendered, &self.budget())
        } else if bound.is_graph_form() {
            sparq_engine::construct_ntriples_with_budget(&self.graph, &rendered, &self.budget())
        } else {
            sparq_engine::query_json_with_budget(&self.graph, &rendered, &self.budget())
        }
    }

    /// `text_search` (feature `text`): BM25 full-text search over the graph's string
    /// literals via `sparq-text`. The index is built lazily on first use and reconciled
    /// incrementally (`O(new dictionary terms)`) before every search, so it stays current
    /// after `update` / `template_invoke` mutations. Returns ranked hits as JSON —
    /// each the matching literal (N-Triples form) plus its BM25 score.
    /// sq-lsp7k.10
    #[cfg(feature = "text")]
    fn tool_text_search(&mut self, args: &Value) -> Result<String, String> {
        let query = arg_str(args, "query")?;
        let mode = args.get("mode").and_then(Value::as_str).unwrap_or("and");
        let limit = arg_count(args, "limit", 20);
        // Lazy build / incremental reconcile (a shrunken dictionary — impossible within
        // one live Graph, but guarded anyway — forces a rebuild).
        let rebuild = match &self.text_index {
            None => true,
            Some(ix) => ix.needs_rebuild(&self.graph),
        };
        if rebuild {
            self.text_index = Some(sparq_text::TextIndex::build(&self.graph));
        }
        let index = self.text_index.as_mut().expect("just ensured");
        index.reconcile(&self.graph);
        let hits = match mode {
            "and" => index.search(query),
            "any" => index.search_any(query),
            other => {
                return Err(format!(
                    "unknown mode `{}` (expected \"and\" or \"any\")",
                    other
                ))
            }
        };
        // The dictionary, and so the index, keeps a literal after its last triple is deleted.
        let in_use = |id| {
            let uses = self.graph.store().scan(&[None, None, Some(id)]);
            !uses.rows.is_empty()
        };
        let hits: Vec<_> = hits.into_iter().filter(|hit| in_use(hit.id)).collect();
        let total = hits.len();
        let rows: Vec<Value> = hits
            .iter()
            .take(limit)
            .map(|h| {
                json!({
                    "literal": self.graph.dict().term(h.id).to_string(),
                    "score": h.score,
                })
            })
            .collect();
        let out = json!({ "total_matches": total, "returned": rows.len(), "hits": rows });
        Ok(serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string()))
    }

    /// `complete` (feature `text`): IRIs by the start of their IRI, local name or label.
    #[cfg(feature = "text")]
    fn tool_complete(&mut self, args: &Value) -> Result<String, String> {
        let prefix = arg_str(args, "prefix")?;
        if prefix.is_empty() {
            return Err("argument `prefix` must not be empty".to_string());
        }
        let limit = arg_count(args, "limit", 20);
        let index = self
            .completion_index
            .get_or_insert_with(|| sparq_text::CompletionIndex::build(&self.graph));
        let query = sparq_text::CompletionQuery::new(prefix, limit + 1);
        let matches = index.complete(&self.graph, &query);
        let truncated = matches.len() > limit;
        let candidates: Vec<Value> = matches
            .into_iter()
            .take(limit)
            .map(|c| {
                let oxrdf::Term::NamedNode(iri) = self.graph.dict().term(c.id) else {
                    unreachable!("completion candidates are IRIs")
                };
                json!({ "iri": iri.as_str(), "key": c.key, "kind": c.kind.name() })
            })
            .collect();
        let out = json!({ "candidates": candidates, "truncated": truncated });
        Ok(serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string()))
    }

    /// `validate` (feature `shacl`): parse a caller-owned shapes graph and run the
    /// existing SHACL validator over a shared borrow of the served data.
    #[cfg(feature = "shacl")]
    fn tool_validate(&self, args: &Value) -> Result<String, String> {
        let source = arg_str(args, "shapes")?;
        let format = args
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("turtle");
        let shapes = load_shapes(source, format)?;

        let (model, report) = sparq_shacl::with_query_budget(self.budget(), |_| {
            let model = sparq_shacl::ShapesModel::parse(&shapes);
            let report = sparq_shacl::validate_with_model(self.graph(), &model);
            (model, report)
        })?;
        if model.is_incomplete() {
            return Err("the shapes use the same lists, texts, paths or queries too often to \
                        validate with all of them"
                .into());
        }
        // ValidationReport retains below-threshold results for diagnostics. The MCP
        // contract returns only results at severities that participate in this shapes
        // graph's conformance decision.
        let disallowed: Vec<&str> = model
            .conformance_disallows()
            .map(|set| set.iter().map(String::as_str).collect())
            .unwrap_or_else(|| sparq_shacl::DEFAULT_CONFORMANCE_DISALLOWS.to_vec());
        let results: Vec<Value> = report
            .results
            .iter()
            .filter(|result| disallowed.contains(&result.severity.as_str()))
            .map(|result| {
                let message = result
                    .effective_messages()
                    .into_iter()
                    .next()
                    .map(|term| match term {
                        oxrdf::Term::Literal(literal) => literal.value().to_owned(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default();
                json!({
                    "focusNode": result.focus_node.to_string(),
                    "path": result.path.as_ref().map(|path| path.to_turtle()),
                    "severity": result.severity,
                    "message": message,
                })
            })
            .collect();
        let out = json!({ "conforms": report.conforms, "results": results });
        Ok(serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string()))
    }

    /// `describe_form` (feature `shacl`): parse the focus node + a caller-owned
    /// shapes graph (the same parsing path as `validate`), derive the form with
    /// `sparq_forms::derive_form` (or `derive_form_validated`, for `validate`)
    /// over a shared borrow of the served data, and
    /// return its `FormDescription` JSON VERBATIM (no key reshaping — agents and
    /// renderers consume the one canonical contract). sq-lsp7k.1.6
    #[cfg(feature = "shacl")]
    fn tool_describe_form(&self, args: &Value) -> Result<String, String> {
        let focus = parse_focus_term(arg_str(args, "focus")?)?;
        let source = arg_str(args, "shapes")?;
        let format = args
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("turtle");
        let shapes = load_shapes(source, format)?;

        let mut opts = sparq_forms::FormOptions::default();
        if let Some(mode) = args.get("mode").and_then(Value::as_str) {
            opts.mode = match mode {
                "edit" => sparq_forms::Mode::Edit,
                "view" => sparq_forms::Mode::View,
                other => {
                    // Fail closed on an unknown mode rather than silently editing.
                    return Err(format!(
                        "unknown mode `{}` (expected \"edit\" or \"view\")",
                        other
                    ));
                }
            };
        }
        if let Some(shape) = args.get("shape").and_then(Value::as_str) {
            opts.shape = Some(parse_shape(shape)?);
        }

        let validate = args["validate"] == true;
        let form = sparq_shacl::with_query_budget(self.budget(), |_| {
            if validate {
                sparq_forms::derive_form_validated(
                    self.graph(),
                    &shapes,
                    &sparq_shacl::ShapesModel::parse(&shapes),
                    &focus,
                    &opts,
                    &sparq_forms::WidgetRegistry::dash(),
                )
            } else {
                sparq_forms::derive_form(self.graph(), &shapes, &focus, &opts)
            }
        })?;
        serde_json::to_string_pretty(&form)
            .map_err(|error| format!("form serialization failed: {}", error))
    }

    /// `update`: apply a SPARQL 1.1 Update atomically (only reachable when enabled).
    fn tool_update(&mut self, args: &Value) -> Result<String, String> {
        self.apply_update(arg_str(args, "sparql")?, &self.budget())
    }

    fn apply_update(&mut self, sparql: &str, budget: &QueryBudget) -> Result<String, String> {
        #[cfg(feature = "text")]
        {
            self.completion_index = None;
        }
        sparq_engine::update_in_place_atomic_with_budget(&mut self.graph, sparql, budget)?;
        Ok(format!("ok; graph now has {}", describe_size(&self.graph)))
    }
}

/// The number of named graphs, and of the triples in them.
fn named_size(graph: &Graph) -> (usize, usize) {
    let named = graph.named();
    (
        named.len(),
        named.iter().map(|(_, graph)| graph.len()).sum(),
    )
}

/// The size of `graph` in words. A dataset can keep all of its triples in named graphs.
pub fn describe_size(graph: &Graph) -> String {
    let triples = graph.len();
    match named_size(graph) {
        (0, _) => format!("{triples} triples"),
        (graphs, named) => format!("{triples} triples, and {named} in named graphs ({graphs})"),
    }
}

/// Parse a `describe_form` focus argument: `_:label` denotes a blank node, anything
/// else must be a valid IRI (literals cannot be SHACL focus nodes for a form).
/// sq-lsp7k.1.6
#[cfg(feature = "shacl")]
fn parse_focus_term(focus: &str) -> Result<oxrdf::Term, String> {
    if let Some(label) = focus.strip_prefix("_:") {
        oxrdf::BlankNode::new(label)
            .map(oxrdf::Term::BlankNode)
            .map_err(|error| format!("invalid focus blank-node label: {}", error))
    } else {
        oxrdf::NamedNode::new(focus)
            .map(oxrdf::Term::NamedNode)
            .map_err(|error| format!("invalid focus IRI: {}", error))
    }
}

#[cfg(feature = "shacl")]
fn parse_shape(shape: &str) -> Result<oxrdf::Term, String> {
    oxrdf::NamedNode::new(shape)
        .map(oxrdf::Term::NamedNode)
        .map_err(|error| format!("invalid shape IRI: {error}"))
}

/// Loads a shapes graph that the caller wrote, refusing one that expands out of proportion.
#[cfg(feature = "shacl")]
fn load_shapes(source: &str, format: &str) -> Result<Graph, String> {
    sparq_core::untrusted::check_untrusted(source.as_bytes(), format, None)
        .and_then(|()| Graph::load_str(source, format).map_err(|error| error.to_string()))
        .map_err(|error| format!("invalid SHACL shapes graph: {error}"))
}

/// Extract a required string argument or produce a tool-level error message.
pub(crate) fn arg_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing required string argument `{}`", key))
}

/// An optional count. The schema of the tool states its range, see [`tools::call_arguments`].
pub(crate) fn arg_count(args: &Value, key: &str, default: usize) -> usize {
    let count = args.get(key).and_then(Value::as_u64);
    count.map_or(default, |n| usize::try_from(n).unwrap_or(usize::MAX))
}

/// `value` as an absolute IRI, written without angle brackets.
fn iri_arg(value: &Value, key: &str) -> Result<String, String> {
    let iri = value
        .as_str()
        .ok_or_else(|| format!("argument `{key}` must be an IRI string"))?;
    oxrdf::NamedNode::new(iri)
        .map(oxrdf::NamedNode::into_string)
        .map_err(|error| format!("argument `{key}` is not an IRI ({error}): {iri}"))
}

/// Wrap a tool's textual output in the MCP `CallToolResult` shape.
pub(crate) fn tool_text_result(text: String, is_error: bool) -> Value {
    json!({
        "content": [ { "type": "text", "text": text } ],
        "isError": is_error,
    })
}

/// Serialize a response, falling back to a hand-built internal-error object if
/// serialization itself somehow fails (it cannot for our concrete types, but we never
/// panic on the I/O path).
pub(crate) fn serialize(resp: &Response) -> String {
    serde_json::to_string(resp).unwrap_or_else(|_| {
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{{\"code\":{},\"message\":\"response serialization failed\"}}}}",
            INTERNAL_ERROR
        )
    })
}

/// Serialize a batch of responses as a JSON array, with the same never-panics
/// fallback as [`serialize`].
fn serialize_batch(responses: &[Response]) -> String {
    serde_json::to_string(responses).unwrap_or_else(|_| {
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{{\"code\":{},\"message\":\"response serialization failed\"}}}}",
            INTERNAL_ERROR
        )
    })
}

/// The response to a message that is not JSON: there is no id to echo, so it is null.
fn parse_error(e: serde_json::Error) -> Response {
    Response::err(
        Value::Null,
        RpcError::new(PARSE_ERROR, format!("invalid JSON: {}", e)),
    )
}

/// The response to JSON that is not a request, with its id where it has a usable one.
/// `None` for a response: this server sends no requests, so nothing waits for it, and an error
/// that carries its id would look like the answer to a request of the client.
fn invalid_request(message: &Value, reason: serde_json::Error) -> Option<Response> {
    let is_response = message.get("result").or(message.get("error")).is_some();
    if is_response && message.get("method").is_none() {
        return None;
    }
    let id = message.get("id").filter(|id| is_request_id(id));
    Some(Response::err(
        id.cloned().unwrap_or(Value::Null),
        RpcError::new(
            INVALID_REQUEST,
            format!("invalid JSON-RPC request: {}", reason),
        ),
    ))
}

/// MCP allows a string or a number as the id of a request, and no `null`.
fn is_request_id(id: &Value) -> bool {
    id.is_string() || id.is_number()
}

/// Dispatch one already-parsed request, returning its response — or `None` when it is
/// a notification, which never gets a response, even on error.
fn dispatch_request<F>(req: &Request, dispatch: &mut F) -> Option<Response>
where
    F: FnMut(&Request) -> Result<Value, RpcError>,
{
    if req.id.as_ref().is_some_and(|id| !is_request_id(id)) {
        return Some(Response::err(
            Value::Null,
            RpcError::new(
                INVALID_REQUEST,
                "invalid JSON-RPC request: the id must be a string or a number",
            ),
        ));
    }
    let outcome = dispatch(req);
    if req.is_notification() {
        return None;
    }
    let id = req.id.clone().unwrap_or(Value::Null);
    Some(match outcome {
        Ok(result) => Response::ok(id, result),
        Err(e) => Response::err(id, e),
    })
}

/// Dispatch one *batch element*. An element that is not a well-formed request object
/// gets its own `INVALID_REQUEST` error rather than voiding the whole batch, which is
/// what JSON-RPC 2.0 §6 requires.
fn dispatch_element<F>(elem: &Value, dispatch: &mut F) -> Option<Response>
where
    F: FnMut(&Request) -> Result<Value, RpcError>,
{
    match Request::deserialize(elem) {
        Ok(req) => dispatch_request(&req, dispatch),
        Err(e) => invalid_request(elem, e),
    }
}

/// The shared framing core behind [`McpServer::handle_message`] and its pod twin
/// `SolidMcpServer::handle_message`: take one raw JSON-RPC message — a single request
/// object **or a top-level batch array** — and route each request through `dispatch`.
///
/// (gh #2497) Batch *receipt* is the one thing the MCP **2025-03-26** revision
/// requires that the other revisions do not (batching was added there and removed again
/// in 2025-06-18), so it is what lets `2025-03-26` sit in
/// [`SUPPORTED_PROTOCOL_VERSIONS`]. Per JSON-RPC 2.0 §6:
///
/// - every element is dispatched in order and the responses come back as a JSON array;
/// - notification entries are omitted from that array;
/// - a batch of nothing but notifications gets no response at all (`None`), exactly
///   like a single notification;
/// - an EMPTY array is itself an invalid request, answered with a single *non-array*
///   error object;
/// - a malformed element is answered with an error of its own and does not void the rest of
///   the batch.
///
/// A batch is accepted whatever revision was negotiated: receiving one is a strict
/// superset of the revisions that dropped batching, the framing is unambiguous, and
/// these servers keep no negotiated-version state to reject it against. Note the
/// direction — an array is only ever emitted in reply to an array, never unsolicited,
/// so a client speaking a batch-free revision is never handed one it did not ask for.
pub(crate) fn handle_raw<F>(raw: &str, mut dispatch: F) -> Option<String>
where
    F: FnMut(&Request) -> Result<Value, RpcError>,
{
    #[cfg(test)]
    RAW_PARSES.with(|count| count.set(count.get() + 1));
    // A top-level JSON array can only begin with `[` once insignificant leading
    // whitespace is skipped, so this one-byte probe keeps the single-object path (the
    // overwhelmingly common one) on exactly the parse it always had: straight to
    // `Request`, with no intermediate `Value`.
    if raw.trim_start().starts_with('[') {
        let elements: Vec<Value> = match serde_json::from_str(raw) {
            Ok(elements) => elements,
            Err(e) => return Some(serialize(&parse_error(e))),
        };
        if elements.is_empty() {
            return Some(serialize(&Response::err(
                Value::Null,
                RpcError::new(INVALID_REQUEST, "invalid JSON-RPC request: empty batch"),
            )));
        }
        let responses: Vec<Response> = elements
            .iter()
            .filter_map(|elem| dispatch_element(elem, &mut dispatch))
            .collect();
        if responses.is_empty() {
            return None;
        }
        return Some(serialize_batch(&responses));
    }

    let response = match serde_json::from_str::<Request>(raw) {
        Ok(req) => dispatch_request(&req, &mut dispatch),
        // Read it again as any JSON: is it a malformed request, or not JSON at all?
        Err(e) => match serde_json::from_str(raw) {
            Ok(message) => invalid_request(&message, e),
            Err(e) => Some(parse_error(e)),
        },
    };
    response.map(|response| serialize(&response))
}

#[cfg(test)]
mod tests {
    use super::*;

    // gh #5696: a sub-second budget is expressible, and the ms field takes precedence.
    #[test]
    fn timeout_ms_overrides_secs() {
        assert_eq!(timeout_duration(None, None), None);
        assert_eq!(
            timeout_duration(Some(30), None),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            timeout_duration(Some(30), Some(250)),
            Some(Duration::from_millis(250))
        );
        assert_eq!(
            timeout_duration(None, Some(250)),
            Some(Duration::from_millis(250))
        );
        assert_eq!(
            ServerConfig::default().query_timeout_ms,
            None,
            "default unchanged"
        );
    }
}

pub(crate) fn oversized(max: usize) -> String {
    serialize(&Response::err(
        Value::Null,
        RpcError::new(
            INVALID_REQUEST,
            format!("invalid JSON-RPC request: exceeds the {max}-byte request size limit"),
        ),
    ))
}

#[cfg(test)]
std::thread_local! {
    pub(crate) static RAW_PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod request_size_tests {
    use super::*;
    #[test]
    fn direct_dispatch_checks_the_cap_before_parsing() {
        let mut server = McpServer::with_config(
            Graph::default(),
            ServerConfig {
                max_request_bytes: Some(4),
                ..Default::default()
            },
        );
        RAW_PARSES.with(|count| count.set(0));
        assert_eq!(server.handle_message("invalid JSON"), Some(oversized(4)));
        RAW_PARSES.with(|count| assert_eq!(count.get(), 0));
    }
}
