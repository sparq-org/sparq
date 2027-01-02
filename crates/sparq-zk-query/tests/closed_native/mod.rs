#![allow(dead_code)]
#[path = "../support/authenticated.rs"]
mod authenticated;
pub fn canonical_policy() -> sparq_zk_query::envelope_policy::PolicyInput {
    authenticated::canonical_policy()
}

/// One verification method per issuer.
pub fn method(issuer: &str) -> oxrdf::NamedNode {
    let name = issuer.rsplit(':').next().unwrap();
    oxrdf::NamedNode::new(format!("urn:method:{name}")).unwrap()
}

pub fn canonical_credential(
    source: &str,
    issuer: &str,
    key: &sparq_zk::sig::SecretKey,
    salt: u64,
) -> sparq_merkle_suite::poseidon::Credential {
    let method = method(issuer);
    authenticated::canonical_sign_with_key(source, salt, issuer, method.as_str(), key).credential
}

// Temporary directories are unique across sandbox PID namespaces as well as threads.
pub struct Workspace(pub tempfile::TempDir);
impl Workspace {
    pub fn new(package: &sparq_zk_query::codegen::Package) -> Self {
        let root = tempfile::tempdir().unwrap();
        for (name, body) in &package.files {
            let p = root.path().join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        }
        std::os::unix::fs::symlink(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../zk")
                .canonicalize()
                .unwrap(),
            root.path().join("zk"),
        )
        .unwrap();
        Self(root)
    }
}
