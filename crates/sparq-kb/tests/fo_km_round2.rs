//! The overlays and questions of `bench/fo-km/round2` against the committed graph: every
//! ontology whose classes can express a question gives the right answer to it.
#![cfg(feature = "close")]

use std::process::Command;

#[test]
fn every_arm_gives_the_right_answers() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let out = Command::new("python3")
        .current_dir(root)
        .arg("bench/fo-km/round2/round2.py")
        .args(["--pkg-query", env!("CARGO_BIN_EXE_pkg-query"), "check"])
        .output()
        .expect("python3 runs");
    let text = String::from_utf8_lossy(&out.stdout);
    let errors = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{text}{errors}");
    assert!(text.contains("34 questions, 9 arms"), "{text}");
}
