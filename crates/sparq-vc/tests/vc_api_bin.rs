//! The `sparq-vc-api` program starts only with a complete configuration.
#![cfg(feature = "vc-api")]

use std::net::TcpListener;
use std::process::Command;

use sparq_vc::api::CONTEXT_FILES;

#[test]
fn an_incomplete_configuration_ends_the_program_with_the_reason() {
    let contexts = std::env::temp_dir().join(format!("sparq-vc-api-{}", std::process::id()));
    std::fs::create_dir_all(&contexts).unwrap();
    for (_, file) in CONTEXT_FILES {
        std::fs::write(contexts.join(file), r#"{"@context": {}}"#).unwrap();
    }
    let missing = contexts.join("missing");
    let (contexts, missing) = (contexts.to_str().unwrap(), missing.to_str().unwrap());
    // The program can't listen on an address that is in use, so it always ends.
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = taken.local_addr().unwrap().to_string();
    let seed = "11".repeat(32);
    for (directory, seed, reason) in [
        (missing, Some(&*seed), "missing offline context"),
        (contexts, None, "SPARQ_VC_TEST_SEED is required"),
        (contexts, Some("11"), "SPARQ_VC_TEST_SEED must contain"),
        (contexts, Some(&*seed), "AddrInUse"),
    ] {
        let mut program = Command::new(env!("CARGO_BIN_EXE_sparq-vc-api"));
        program
            .env("SPARQ_VC_CONTEXT_DIR", directory)
            .env("SPARQ_VC_BIND", &address)
            .env_remove("SPARQ_VC_TEST_SEED")
            .envs(seed.map(|seed| ("SPARQ_VC_TEST_SEED", seed)));
        let output = program.output().unwrap();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{errors}");
        assert!(errors.contains(reason), "{errors}");
    }
    std::fs::remove_dir_all(contexts).unwrap();
}
