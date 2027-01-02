//! What the published container image can do: `Dockerfile` builds it with the `deploy` feature,
//! which has to hold every option the deployment guides offer. A setting whose code is missing
//! stops the start, and an operator can't add a feature to an image.

use std::collections::BTreeSet;

use serde_json::Value;

/// The features the image does without, and why.
const LEFT_OUT: &[(&str, &str)] = &[
    (
        "acp",
        "a separate Solid policy option that the deployment templates do not offer",
    ),
    (
        "authn-saml",
        "few deployments use SAML, and it brings an XML signature stack",
    ),
    ("http-sparq", "the image has the index in its own process"),
    (
        "http3",
        "with TLS files set it would open a UDP port that nobody asked for",
    ),
    (
        "odrl-authz",
        "a Rust host attaches the gate; the binary never does",
    ),
    ("test-support", "for the tests of other crates"),
    (
        "trust-graph",
        "a library function that the binary never calls",
    ),
    ("wasm", "for wasm32 only"),
];

fn features(manifest: &str) -> serde_json::Map<String, Value> {
    let output = std::process::Command::new(env!("CARGO"))
        .args(["metadata", "--no-deps", "--offline", "--format-version=1"])
        .arg("--manifest-path")
        .arg(format!("{}/{manifest}", env!("CARGO_MANIFEST_DIR")))
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "cargo metadata: {error}");
    let metadata: Value = serde_json::from_slice(&output.stdout).unwrap();
    let name = std::path::Path::new(manifest)
        .parent()
        .and_then(|dir| dir.file_name())
        .and_then(|name| name.to_str())
        .unwrap_or(env!("CARGO_PKG_NAME"));
    let packages = metadata["packages"].as_array().unwrap();
    let package = packages.iter().find(|package| package["name"] == name);
    package.unwrap()["features"].as_object().unwrap().clone()
}

/// Everything that the features in `names` turn on, by the names this crate's manifest uses.
fn enabled(features: &serde_json::Map<String, Value>, names: &[&str]) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut open: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
    while let Some(name) = open.pop() {
        if let Some(more) = features.get(&name) {
            let more = more.as_array().unwrap().iter();
            open.extend(more.map(|name| name.as_str().unwrap().to_owned()));
        }
        found.insert(name);
    }
    found
}

#[test]
fn the_image_is_built_with_every_deployment_option() {
    let dockerfile = include_str!("../../Dockerfile");
    assert_eq!(
        dockerfile
            .matches("-p sparq-lws-core --features deploy ${CARGO_FLAGS}")
            .count(),
        1,
        "the image must be built with the `deploy` feature"
    );

    let own = features("Cargo.toml");
    let image = enabled(&own, &["default", "deploy"]);
    for name in own.keys() {
        let left_out = LEFT_OUT.iter().any(|(other, _)| other == name);
        assert_ne!(
            image.contains(name),
            left_out,
            "add `{name}` to the `deploy` feature, or to LEFT_OUT with the reason, not to both"
        );
    }
    for (name, _) in LEFT_OUT {
        assert!(own.contains_key(*name), "there is no feature `{name}`");
    }

    let stores = features("../sparq-lws-blob-object/Cargo.toml");
    for name in stores.keys().filter(|name| *name != "default") {
        let provider = format!("sparq-lws-blob-object/{name}");
        assert!(image.contains(&provider), "`deploy` lacks {provider}");
    }
}
