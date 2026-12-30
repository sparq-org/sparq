#![cfg(any(feature = "aws-kms", feature = "azure-kv", feature = "attested"))]

//! Mutation witness for the default dependency boundary. It runs in the feature-matrix legs
//! of the default-off providers and inspects the DEFAULT graph, so enabling one of them by
//! default — or moving one of their dependency edges out of its optional entry — turns
//! this test red.

#[test]
fn the_default_graph_carries_no_cloud_provider_dependency() {
    let output = std::process::Command::new(env!("CARGO"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["tree", "--package", "sparq-lws-crypt", "--edges", "normal"])
        .output()
        .expect("cargo tree must run for the default dependency boundary");
    assert!(
        output.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tree = String::from_utf8(output.stdout).expect("cargo tree output must be UTF-8");
    assert!(
        tree.lines().any(|line| line.contains("aws-lc-rs v")),
        "the default graph lost its crypto dependency:\n{}",
        tree
    );
    for forbidden in [
        "reqwest v",
        "serde_json v",
        "base64 v",
        "hyper v",
        "tokio v",
        "aws-sdk-",
        "azure_",
    ] {
        assert!(
            !tree.lines().any(|line| line.contains(forbidden)),
            "{} entered the default dependency graph:\n{}",
            forbidden,
            tree
        );
    }
}
