//! The default server, and one built for a local key, link no cloud provider's client.
//!
//! Gated so that `cargo tree` runs only in the encryption feature legs. It inspects the DEFAULT
//! graph there, whatever features this test itself was built with.
#![cfg(feature = "crypt")]

use std::process::Command;

fn native_tree(features: &[&str]) -> String {
    let output = Command::new(env!("CARGO"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["tree", "--package", "sparq-lws-core", "--edges", "normal"])
        .args(["--prefix", "none"])
        .args(features)
        .output()
        .expect("cargo tree must run for the default dependency boundary");
    assert!(
        output.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("cargo tree output must be UTF-8")
}

fn assert_no_cloud_client(tree: &str) {
    for name in tree.lines().filter_map(|line| line.split(' ').next()) {
        let cloud = [
            "aws-sdk-",
            "aws-config",
            "aws-sig",
            "azure_",
            "google-cloud",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix))
            || matches!(
                name,
                "object_store" | "sparq-lws-blob-object" | "rusoto_core"
            );
        assert!(!cloud, "{name} entered the native graph:\n{tree}");
    }
}

#[test]
fn default_and_local_key_builds_carry_no_cloud_client() {
    let default = native_tree(&[]);
    assert!(default.contains("sparq-lws-blob-fs v"), "{default}");
    assert!(
        !default.contains("sparq-lws-crypt v"),
        "encryption is opt-in:\n{default}"
    );
    assert_no_cloud_client(&default);

    let local = native_tree(&["--features", "crypt"]);
    assert!(local.contains("sparq-lws-crypt v"), "{local}");
    assert_no_cloud_client(&local);

    // Control: the object-store backend is what brings such a client in, and it is off above.
    let object = native_tree(&["--features", "blob-object"]);
    assert!(object.contains("object_store v"), "{object}");
}
