#![cfg(feature = "literature")]

use serde_json::json;
use sparq_kb::literature::connector::parse_openalex_batch;
use sparq_kb::literature::extract::RecordedExtractor;
use sparq_kb::literature::extract_live::build_batch_prompt;
use sparq_kb::literature::pilot::{
    CapLedger, DailyLedger, HardCaps, PilotConfig, PilotRun, PreregBar, SeedSpec, SidecarFile,
};
use sparq_kb::literature::FIXTURE_OPENALEX_BATCH;
use std::fs;
use std::path::PathBuf;

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("kb-pilot-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn sidecar(&self) -> SidecarFile {
        SidecarFile::new(self.0.join("sidecar.jsonl"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn config() -> PilotConfig {
    PilotConfig {
        run_id: "trial".into(),
        seed: SeedSpec {
            id: "demo".into(),
            topic: "testing".into(),
            attribute: "correctness".into(),
            query: "tests".into(),
            max_records: 10,
        },
        source: "fixture".into(),
        caps: HardCaps::default(),
        bar: PreregBar::default(),
        bar_overridden: false,
        dry_run: true,
        created_at: "2026-01-01T00:00:00Z".into(),
    }
}

#[test]
fn append_separates_an_unterminated_record() {
    let dir = Scratch::new("newline");
    let file = dir.sidecar();
    fs::write(
        file.path(),
        r#"{"seq":0,"prev":"genesis","stage":"prereg"}"#,
    )
    .unwrap();
    file.append(json!({"stage":"metrics"})).unwrap();
    let chain = file.chain().unwrap();
    assert_eq!(chain.len(), 2);
    assert_eq!(chain[1]["stage"], "metrics");
}

#[test]
fn unreadable_history_is_preserved() {
    let dir = Scratch::new("unreadable");
    let file = dir.sidecar();
    fs::write(file.path(), [0xff]).unwrap();
    let read = file.chain();
    let append = file.append(json!({"stage":"prereg"}));
    assert_eq!(fs::read(file.path()).unwrap(), [0xff]);
    assert!(read.is_err() && append.is_err());
}

#[test]
fn corrupt_budgets_are_not_reset() {
    let dir = Scratch::new("budget");
    let path = dir.0.join("daily.json");
    let ledger = DailyLedger::new(path.clone());
    for invalid in [
        &[0xff][..],
        br#"{"date":"2026-01-01","api_requests":-1}"#,
        br#"{"api_requests":7}"#,
    ] {
        fs::write(&path, invalid).unwrap();
        assert!(ledger.charge("2026-01-01", 1, 10).is_err());
        assert_eq!(fs::read(&path).unwrap(), invalid);
    }
}

#[test]
fn record_charges_cannot_wrap() {
    let mut ledger = CapLedger::new(HardCaps::default());
    ledger.try_charge_records(2).unwrap();
    assert!(ledger.try_charge_records(usize::MAX).is_err());
    assert_eq!(ledger.records_used(), 2);
}

#[test]
fn prompt_charges_cannot_wrap() {
    let mut ledger = CapLedger::new(HardCaps {
        max_prompt_bytes_per_invocation: usize::MAX,
        max_prompt_bytes_total: usize::MAX,
        ..HardCaps::default()
    });
    ledger.try_charge_invocation(2).unwrap();
    assert!(ledger.try_charge_invocation(usize::MAX).is_err());
    assert_eq!(ledger.prompt_bytes_used(), 2);
}

#[test]
fn daily_charges_cannot_wrap() {
    let dir = Scratch::new("daily");
    let ledger = DailyLedger::new(dir.0.join("day.json"));
    ledger.charge("2026-01-01", 2, 10).unwrap();
    assert!(ledger.charge("2026-01-01", usize::MAX, 10).is_err());
    assert_eq!(ledger.used_today("2026-01-01").unwrap(), 2);
}

#[test]
fn insufficient_prompt_budget_stops_before_extraction() {
    let dir = Scratch::new("prompts");
    let (stubs, _) = parse_openalex_batch(FIXTURE_OPENALEX_BATCH).unwrap();
    let mut cfg = config();
    cfg.caps.max_prompt_bytes_total = build_batch_prompt(&stubs[..1]).len();
    let mut ledger = CapLedger::new(cfg.caps);
    let run = PilotRun::preregister(cfg, dir.sidecar().path().to_owned()).unwrap();
    let ex = RecordedExtractor::from_fixture().unwrap();
    assert!(run.extract_batched(&ex, &stubs, 1, &mut ledger).is_err());
    assert_eq!(ledger.invocations_used(), 0);
    assert_eq!(ledger.prompt_bytes_used(), 0);
}

#[test]
fn audit_precision_must_be_a_fraction() {
    let dir = Scratch::new("precision");
    let run = PilotRun::preregister(config(), dir.sidecar().path().to_owned()).unwrap();
    run.sidecar().append(json!({"stage":"metrics"})).unwrap();
    for invalid in [1.2, -0.1, f64::NAN] {
        assert!(run.record_audit(20, invalid, "reader").is_err());
    }
    assert_eq!(run.sidecar().chain().unwrap().len(), 2);
}

#[test]
fn invalid_bar_is_rejected_before_registration() {
    let dir = Scratch::new("bar");
    for invalid in [1.2, -0.1, f64::NAN] {
        let mut cfg = config();
        cfg.bar.min_precision = invalid;
        assert!(PilotRun::preregister(cfg, dir.sidecar().path().to_owned()).is_err());
        assert!(!dir.sidecar().path().exists());
    }
}

#[test]
fn batches_can_fill_the_exact_remaining_budget() {
    let dir = Scratch::new("exact");
    let mut cfg = config();
    let (stubs, _) = parse_openalex_batch(FIXTURE_OPENALEX_BATCH).unwrap();
    let first = build_batch_prompt(&stubs[..2]).len();
    let last = build_batch_prompt(&stubs[2..]).len();
    cfg.caps = HardCaps {
        max_records: 3,
        max_api_requests: 2,
        max_subagent_invocations: 2,
        max_prompt_bytes_per_invocation: first.max(last),
        max_prompt_bytes_total: first + last,
        ..HardCaps::default()
    };
    let mut ledger = CapLedger::new(cfg.caps);
    let run = PilotRun::preregister(cfg, dir.sidecar().path().to_owned()).unwrap();
    assert_eq!(*ledger.caps(), run.config().caps);
    ledger.try_charge_records(1).unwrap();
    ledger.try_charge_records(2).unwrap();
    assert_eq!(ledger.records_used(), 3);
    ledger.try_charge_api_request().unwrap();
    ledger.try_charge_api_request().unwrap();
    assert_eq!(ledger.api_requests_used(), 2);
    assert!(ledger.try_charge_api_request().is_err());
    let ex = RecordedExtractor::from_fixture().unwrap();
    let (findings, calls) = run.extract_batched(&ex, &stubs, 2, &mut ledger).unwrap();
    assert_eq!(calls, 2);
    assert_eq!(ledger.invocations_used(), 2);
    assert_eq!(ledger.remaining_invocations(), 0);
    assert_eq!(ledger.prompt_bytes_used(), first + last);
    assert_eq!(findings.len(), 6);
}

#[test]
fn charging_exactly_the_daily_limit_persists_the_total() {
    let dir = Scratch::new("exact-day");
    let ledger = DailyLedger::new(dir.0.join("day.json"));
    assert_eq!(ledger.charge("2026-01-01", 2, 5).unwrap(), 2);
    assert_eq!(ledger.charge("2026-01-01", 3, 5).unwrap(), 5);
    assert_eq!(ledger.used_today("2026-01-01").unwrap(), 5);
}

#[test]
fn capped_fetch_is_incomplete_even_on_error_and_both_tiers_need_to_conform() {
    use sparq_kb::literature::pilot::{DryRunInputs, FetchStats};
    for (name, batch_size) in [("failed", 0), ("complete", 3)] {
        let dir = Scratch::new(name);
        let cfg = config();
        let mut ledger = CapLedger::new(cfg.caps);
        let run = PilotRun::preregister(cfg, dir.sidecar().path().to_owned()).unwrap();
        let inputs = DryRunInputs {
            batch_json: FIXTURE_OPENALEX_BATCH,
            fetch: FetchStats {
                fetched_records: 3,
                complete: true,
                records_capped: true,
                ..FetchStats::default()
            },
            batch_size,
            staging_dir: None,
            generated_at_time: None,
            source_endpoint: "urn:fixture",
        };
        let ex = RecordedExtractor::from_fixture().unwrap();
        let result = run.execute_dry(
            &inputs,
            &ex,
            &mut ledger,
            Some(&|ttl| Ok(!ttl.contains(" a pkg:Finding"))),
        );
        if batch_size == 0 {
            assert!(result.is_err());
        } else {
            let metrics = result.unwrap();
            assert_eq!(metrics.shacl_conforms, Some(false));
            assert_eq!(metrics.quarantined, 2);
            assert_eq!(metrics.quarantine_reasons["dangling-citation"], 1);
        }
        let chain = run.sidecar().chain().unwrap();
        assert_eq!(chain[1]["batch_complete"], false);
        assert_eq!(chain[1]["fetched_records"], 3);
    }
}

#[test]
fn registry_accepts_both_quote_styles_and_unquoted_counts() {
    use sparq_kb::literature::pilot::parse_seed_registry;
    let seeds = parse_seed_registry(
        r#"
        [[seeds]]
        id='demo'
        topic="testing"
        attribute='correctness'
        query="tests"
        max_records=10
    "#,
    )
    .unwrap();
    assert_eq!(seeds, [config().seed]);
}

#[test]
fn audit_gate_checks_both_thresholds_and_both_validation_flags() {
    use sparq_kb::literature::pilot::live_emit_allowed;
    for (name, checked, conforms) in [
        ("unchecked", false, true),
        ("violation", true, false),
        ("validated", true, true),
    ] {
        let dir = Scratch::new(name);
        let run = PilotRun::preregister(config(), dir.sidecar().path().to_owned()).unwrap();
        let file = run.sidecar();
        file.append(json!({"stage":"metrics","shacl_checked":checked,"shacl_conforms":conforms}))
            .unwrap();
        let allowed = || live_emit_allowed(&fs::read_to_string(file.path()).unwrap()).is_ok();
        assert!(!run.record_audit(19, 1.0, "reader").unwrap());
        assert!(!allowed());
        assert!(!run.record_audit(20, 0.79, "reader").unwrap());
        assert!(!allowed());
        assert!(run.record_audit(20, 0.8, "reader").unwrap());
        assert_eq!(allowed(), checked && conforms);
    }
}

#[test]
fn any_finding_can_be_first_in_a_sample() {
    use sparq_kb::literature::pilot::{select_uniform_sample, FindingRef};
    let items: Vec<_> = (0..8)
        .map(|i| FindingRef {
            finding_iri: format!("urn:f:{i}"),
            source_iri: "urn:s".into(),
            justification: "text".into(),
        })
        .collect();
    let mut chosen = std::collections::HashSet::new();
    for seed in 0..128 {
        let sample = select_uniform_sample(&items, 1, seed);
        chosen.insert(sample[0].finding_iri.clone());
    }
    assert_eq!(chosen.len(), items.len());
}

#[test]
fn literal_text_that_looks_like_a_finding_does_not_start_a_new_node() {
    let ttl = r#"
        <urn:f> a pkg:Finding ;
          sigimpl:justification "Example: <urn:example> a pkg:Finding" ;
          prov:wasDerivedFrom <urn:doc> .
    "#;
    let findings = sparq_kb::literature::pilot::list_findings(ttl);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].finding_iri, "urn:f");
    assert_eq!(
        findings[0].justification,
        "Example: <urn:example> a pkg:Finding"
    );
}
