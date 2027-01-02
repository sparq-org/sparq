#![cfg(feature = "literature-live")]

use sparq_kb::literature::pilot::{today_utc, DailyLedger, HardCaps, SidecarFile};
use std::path::PathBuf;
use std::process::{Command, Output};

struct Trial(PathBuf);

impl Trial {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("kb-cli-{name}-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn sidecar(&self) -> SidecarFile {
        SidecarFile::new(self.0.join("trial.jsonl"))
    }

    fn invoke(&self, command: &str, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_literature-pilot"))
            .env_remove("SPARQ_KB_PILOT_LIVE_EMIT")
            .env_remove("CORE_API_KEY")
            .env_remove("SPARQ_KB_EXTRACT_CMD")
            .arg(command)
            .arg("--sidecar")
            .arg(self.sidecar().path())
            .args(args)
            .output()
            .unwrap()
    }

    fn run(&self, source: &str, extra: &[&str]) -> Output {
        let mut args = vec![
            "--seeds",
            "ingest/literature-seeds.toml",
            "--seed",
            "neurosymbolic-knowledge-integration",
            "--source",
            source,
            "--staging-dir",
            self.0.to_str().unwrap(),
            "--fixture",
            "fixtures/literature/openalex-batch.json",
            "--extract-tape",
            "fixtures/literature/extractions.json",
        ];
        args.extend_from_slice(extra);
        self.invoke("run", &args)
    }
}

impl Drop for Trial {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn fixture_run_records_settings_metrics_audit_and_verdict() {
    let trial = Trial::new("fixture");
    let out = success(trial.run(
        "fixture",
        &[
            "--bar-precision",
            "0.6",
            "--bar-min-sample",
            "2",
            "--max-records",
            "10",
            "--max-invocations",
            "3",
            "--max-api-requests",
            "1",
            "--batch-size",
            "2",
        ],
    ));
    assert!(out.contains("dry run complete: fetched=3"), "{out}");
    let chain = trial.sidecar().chain().unwrap();
    assert!(!trial.0.join("daily-ledger.json").exists());
    assert_eq!(chain.len(), 2);
    assert_eq!(
        chain[0]["seed"]["id"],
        "neurosymbolic-knowledge-integration"
    );
    assert_eq!(chain[0]["bar"]["min_precision"], 0.6);
    assert_eq!(chain[0]["bar"]["min_sample"], 2);
    assert_eq!(chain[0]["bar"]["overridden"], true);
    assert_eq!(chain[0]["caps"]["max_records"], 10);
    assert_eq!(chain[0]["caps"]["max_subagent_invocations"], 3);
    assert_eq!(chain[0]["caps"]["max_api_requests"], 1);
    assert_eq!(chain[1]["api_requests"], 0);
    assert_eq!(chain[1]["subagent_invocations"], 2);
    assert_eq!(chain[1]["shacl_checked"], cfg!(feature = "validate"));
    assert!(success(trial.invoke("check-gate", &[])).contains("REFUSED"));
    assert!(success(trial.invoke(
        "record-audit",
        &["--n", "2", "--precision", "0.6", "--auditor", "tester"]
    ))
    .contains("passed_bar=true"));
    assert!(success(trial.invoke(
        "record-verdict",
        &["--verdict", "iterate", "--notes", "repeat"]
    ))
    .contains("verdict recorded: iterate"));
    let chain = trial.sidecar().chain().unwrap();
    assert!(!trial.0.join("daily-ledger.json").exists());
    assert_eq!(chain[2]["auditor"], "tester");
    assert_eq!(chain[3]["verdict"], "iterate");
}

#[test]
fn dry_run_does_not_arm_live_emission() {
    let trial = Trial::new("refusal");
    let out = trial.run("fixture", &["--live-emit"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--live-emit REFUSED"));
}

#[test]
fn exhausted_api_budget_allows_only_the_fixture() {
    for source in ["s2", "fixture"] {
        let trial = Trial::new(&format!("exhausted-{source}"));
        let ledger = DailyLedger::new(trial.0.join("daily-ledger.json"));
        let cap = HardCaps::default().max_api_requests_per_day;
        ledger.charge(&today_utc(), cap, cap).unwrap();
        let out = trial.run(source, &[]);
        if source == "fixture" {
            success(out);
        } else {
            assert!(!out.status.success());
            assert!(String::from_utf8_lossy(&out.stderr).contains("daily API-request budget"));
        }
    }
}

#[test]
fn live_sources_explain_missing_configuration() {
    for (source, message) in [
        ("s2", "GATED"),
        ("semantic-scholar", "GATED"),
        ("core", "CORE_API_KEY is not set"),
    ] {
        let out = Trial::new(source).run(source, &[]);
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains(message));
    }
}
