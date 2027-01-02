//! Integration tests of the LWS server that share one test binary, so they link once.
//!
//! A new test belongs here. It gets a file of its own under `tests/` only if it changes
//! state the whole process shares (the environment, the allocator), kills a real server,
//! or some command elsewhere names its binary.

#[path = "../common/mod.rs"]
mod common;

mod acp_http;
mod adversarial_invariants;
mod append_without_read;
mod auth_cache_integration;
mod auth_middleware;
mod blob_contract;
mod body_limit;
mod concurrent_mutations;
mod control_document_names;
mod cors_origin_policy;
mod default_dependency_boundary;
mod demo_seed;
mod embedded_read_counters;
mod history_http;
mod http3_ldp;
mod http_sparq_client;
mod identity_conneg;
mod identity_http;
mod image_features;
mod ldp_conneg;
mod ldp_http;
mod ldp_range_multipart;
mod ldp_target;
mod lws_cors;
mod lws_sparql;
mod lws_trust_admit;
mod native_routing;
mod odrl_gate;
mod odrl_query_enforcement;
mod overload_http;
mod pop_dpop_sk;
mod pop_mtls;
mod public_read_skip;
mod rate_limit_http;
mod read_path_counters;
mod response_write_coalescing;
mod snapshot;
mod sparql_endpoint;
mod storage_description;
mod store;
mod store_embedded;
mod tcp_nodelay;
mod wasm_dependency_boundary;
mod write_path_counters;
mod write_preconditions;

/// A file here without its `mod` line above compiles nowhere and tests nothing.
#[test]
fn every_file_is_a_module() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/suite");
    for entry in std::fs::read_dir(dir).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        let module = name.strip_suffix(".rs").unwrap();
        assert!(
            module == "main" || include_str!("main.rs").contains(&format!("\nmod {module};\n")),
            "tests/suite/{name} has no `mod` line in main.rs"
        );
    }
}
