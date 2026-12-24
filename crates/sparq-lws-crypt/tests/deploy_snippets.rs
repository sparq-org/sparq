#![cfg(any(feature = "aws-kms", feature = "azure-kv"))]

//! The deploy snippets must grant exactly what the providers call.

use std::path::Path;

fn deploy(file: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../deploy")
        .join(file);
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn the_aws_policies_require_an_encryption_context_and_grant_only_two_actions() {
    for file in [
        "aws/crypt-kms-task-policy.json",
        "aws/crypt-kms-key-policy.json",
    ] {
        let policy: serde_json::Value = serde_json::from_str(&deploy(file)).unwrap();
        let grants: Vec<_> = policy["Statement"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|statement| {
                let actions = statement["Action"].as_array().unwrap();
                statement["Effect"] == "Allow" && actions.iter().any(|a| a == "kms:Decrypt")
            })
            .collect();
        assert_eq!(grants.len(), 1, "{file}");
        assert_eq!(
            grants[0]["Action"],
            serde_json::json!(["kms:GenerateDataKey", "kms:Decrypt"]),
            "{file}"
        );
        // `ForAllValues` alone also matches a request with no encryption context.
        let condition = &grants[0]["Condition"];
        assert_eq!(
            condition["ForAllValues:StringEquals"]["kms:EncryptionContextKeys"],
            serde_json::json!(["pod", "scheme"]),
            "{file}"
        );
        assert_eq!(
            condition["Null"]["kms:EncryptionContextKeys"], "false",
            "{file}"
        );
    }
}

#[test]
fn the_azure_assignment_uses_the_wrap_and_unwrap_only_role() {
    let bicep = deploy("azure/crypt-key-vault-access.bicep");
    // Key Vault Crypto Service Encryption User, not the broader Crypto User.
    assert!(bicep.contains("e147488a-f6f5-4113-8e2d-b22465e65bf6"));
    assert!(!bicep.contains("12338af0-0e69-4776-bea7-57ae8d297424"));
}
