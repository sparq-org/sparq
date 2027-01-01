#![cfg(feature = "literature")]

use serde_json::json;
use sparq_kb::literature::connector::parse_openalex_batch;
use sparq_kb::literature::connector_core::{backoff_delay, RetryPolicy};
use sparq_kb::literature::extract::{Extractor, RecordedExtractor};
use sparq_kb::literature::extract_live::parse_transcript;
use sparq_kb::literature::pilot::{combine_records, normalise_openalex_records};
use sparq_kb::literature::pipeline::{self, BatchCompleteness};
use std::time::Duration;

const BATCH: &str = r#"{"results":[
    {"doi":"10.1/a","title":"First paper","abstract":"The results agree."},
    {"doi":"10.1/b","title":"Other paper"}
]}"#;

fn candidate() -> serde_json::Value {
    json!({"verdict":"yes","confidence":0.6,"assurance":"Claimed",
           "justification":"The results agree.","cited_dois":["10.1/a"]})
}

#[test]
fn replay_preserves_each_entry_for_the_same_paper() {
    let (stubs, _) = parse_openalex_batch(BATCH).unwrap();
    let mut second = candidate();
    second["verdict"] = json!("partial");
    let tape = json!({"extractions":[
        {"source_doi":"doi:10.1/A","candidates":[candidate()]},
        {"source_doi":"10.1/a","candidates":[second]}
    ]})
    .to_string();
    let replay = RecordedExtractor::from_tape(&tape)
        .unwrap()
        .extract(&stubs)
        .unwrap();
    assert_eq!(replay, parse_transcript(&stubs, &tape).unwrap().0);
    assert_eq!(replay.len(), 2);
}

#[test]
fn malformed_citations_are_errors_in_both_formats() {
    let (stubs, _) = parse_openalex_batch(BATCH).unwrap();
    for citations in [json!("10.1/a"), json!(["10.1/a", 7]), json!(["doi: "])] {
        let mut finding = candidate();
        finding["cited_dois"] = citations;
        let tape =
            json!({"extractions":[{"source_doi":"10.1/a","candidates":[finding]}]}).to_string();
        assert_eq!(
            (
                RecordedExtractor::from_tape(&tape).is_err(),
                parse_transcript(&stubs, &tape).is_err()
            ),
            (true, true),
            "{tape}"
        );
    }
}

#[test]
fn combined_and_tiered_outputs_count_each_source_once() {
    let batch = BATCH.replace(
        r#"{"doi":"10.1/b""#,
        r#"{"doi":"doi:10.1/A","title":"Same paper","abstract":"The results agree."},
        {"doi":"10.1/b""#,
    );
    let tape = json!({"extractions":[{"source_doi":"10.1/a","candidates":[candidate()]}]});
    let ex = RecordedExtractor::from_tape(&tape.to_string()).unwrap();
    let out = pipeline::run(&batch, &ex).unwrap();
    let tiered = pipeline::run_tiered(
        &batch,
        &ex,
        Some(out.generated_at_time.clone()),
        BatchCompleteness::Complete,
    )
    .unwrap();
    assert_eq!(out.sidecar.grounded, 1);
    assert_eq!(out.sidecar.sources_explored, 1);
    assert_eq!(out.sidecar.sources_dead_end, 1);
    assert_eq!(out.turtle.matches("a pkg:Source").count(), 2);
    assert_eq!(
        out.turtle.matches("a pkg:Finding").count(),
        out.sidecar.grounded
    );
    assert_eq!(
        sparq_kb::literature::pilot::list_findings(&out.turtle),
        sparq_kb::literature::pilot::list_findings(&tiered.license_restricted_tier)
    );
}

#[test]
fn blank_location_licenses_allow_fallback() {
    let batch = r#"{"results":[
        {"doi":"10.1/a","title":"First","primary_location":{"license":" "},
         "best_oa_location":{"license":"cc-by-nc"},"license":"cc-by"},
        {"doi":"10.1/b","title":"Second","best_oa_location":{"license":""},"license":"cc0"}
    ]}"#;
    let live = combine_records(&normalise_openalex_records(batch).unwrap());
    for input in [batch, &live] {
        let (stubs, _) = parse_openalex_batch(input).unwrap();
        assert_eq!(stubs[0].license.as_deref(), Some("cc-by-nc"));
        assert_eq!(stubs[1].license.as_deref(), Some("cc0"));
    }
}

#[test]
fn retry_delay_keeps_fractional_milliseconds() {
    let policy = RetryPolicy {
        base_delay: Duration::from_micros(750),
        ..RetryPolicy::default()
    };
    assert_eq!(backoff_delay(1, None, &policy), Duration::from_micros(1500));
    assert_eq!(backoff_delay(u32::MAX, None, &policy), policy.max_delay);
}

#[test]
fn doi_suffix_is_a_path_in_the_resolver_iri() {
    let (stubs, _) = parse_openalex_batch(
        r#"{"results":[
        {"doi":"10.1/old<article>#a?b","title":"Older DOI"}
    ]}"#,
    )
    .unwrap();
    assert_eq!(
        stubs[0].source_iri(),
        "https://doi.org/10.1/old%3Carticle%3E%23a%3Fb"
    );
}

#[test]
fn resolver_iris_round_trip_to_the_batch_key() {
    use sparq_kb::literature::connector::normalise_doi;
    let (stubs, _) = parse_openalex_batch(
        r#"{"results":[
        {"doi":"10.1/old<article>","title":"Older DOI"}
    ]}"#,
    )
    .unwrap();
    let raw = "HTTPS://DOI.ORG/10.1/OLD%3CArticle%3E";
    assert_eq!(normalise_doi(raw).as_deref(), Some("10.1/old<article>"));
    assert_eq!(
        normalise_doi(&stubs[0].source_iri()).as_ref(),
        Some(&stubs[0].doi)
    );
}

#[test]
fn connectors_skip_blank_titles_and_keep_the_count() {
    let batch = r#"{"results":[
      {"title":"  ","doi":"10.1/a"},
      {"title":"B","doi":"10.1/b"},
      {"title":"C"},
      {"title":"","doi":"10.1/c"}
    ]}"#;
    let output = pipeline::run(batch, &RecordedExtractor::from_fixture().unwrap()).unwrap();
    assert_eq!(output.sidecar.sources_skipped, 3);
    assert!(output.turtle.contains("dcterms:title \"B\""));
    for (sources, skipped) in [
        parse_openalex_batch(batch).unwrap(),
        sparq_kb::literature::connector_core::parse_core_batch(batch).unwrap(),
    ] {
        assert_eq!(skipped, 3);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].title, "B");
    }
}

#[test]
fn quarantine_preserves_eighty_characters_and_marks_longer_text() {
    let full = "é".repeat(80);
    let mut finding = candidate();
    finding["justification"] = json!(full);
    let mut longer = finding.clone();
    longer["justification"] = json!(format!("{full}x"));
    let tape = json!({"extractions":[{"source_doi":"10.1/a","candidates":[finding,longer]}]});
    let ex = RecordedExtractor::from_tape(&tape.to_string()).unwrap();
    let result = pipeline::run(BATCH, &ex).unwrap();
    assert_eq!(result.sidecar.quarantined[0].justification, full);
    assert_eq!(
        result.sidecar.quarantined[1].justification,
        format!("{full}…")
    );
    let empty = pipeline::run(r#"{"results":[]}"#, &ex).unwrap();
    assert_eq!(empty.sidecar.grounding_rate(), 1.0);
}

#[test]
fn tiers_preserve_global_finding_numbers_and_restricted_metadata() {
    use sparq_kb::literature::pilot::list_findings;
    let batch = r#"{"results":[
        {"doi":"10.1/a","title":"One","abstract":"The results agree.","license":"CC-BY"},
        {"doi":"10.1/b","title":"Two","abstract":"The results agree.","license":"cc-by-nc"},
        {"doi":"10.1/c","title":"Three"}
    ]}"#;
    let tape = json!({"extractions":[
        {"source_doi":"10.1/a","candidates":[candidate()]},
        {"source_doi":"10.1/b","candidates":[candidate()]}
    ]});
    let ex = RecordedExtractor::from_tape(&tape.to_string()).unwrap();
    let combined = pipeline::run(batch, &ex).unwrap();
    let all = list_findings(&combined.turtle);
    assert_eq!(all.len(), 2);
    assert_ne!(all[0].finding_iri, all[1].finding_iri);
    let tiers = pipeline::run_tiered(batch, &ex, None, BatchCompleteness::Complete).unwrap();
    assert!(tiers
        .machine_tier
        .contains("pkg:exploredStatus pkg:Explored"));
    assert_eq!(list_findings(&tiers.machine_tier), all[..1]);
    assert_eq!(list_findings(&tiers.license_restricted_tier), all[1..]);
    let projection = tiers.restricted_public_projection;
    assert!(projection.contains("dcterms:license \"cc-by-nc\""));
    assert!(projection.contains("dcterms:license \"unknown\""));
    assert!(projection.contains("pkg:exploredStatus pkg:Explored"));
    assert!(projection.contains("pkg:exploredStatus pkg:DeadEnd"));
}

#[test]
fn fenced_json_wins_over_unrelated_braces() {
    use sparq_kb::literature::extract_live::extract_json_block;
    let transcript = "example {}\n```json\n{\"extractions\":[]}\n```\nnotes {}";
    assert_eq!(
        extract_json_block(transcript).unwrap(),
        r#"{"extractions":[]}"#
    );
    assert!(extract_json_block("} then {").is_err());
}

#[test]
fn timestamps_match_the_utc_clock() {
    use std::time::{SystemTime, UNIX_EPOCH};
    let seconds = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    };
    let before = seconds();
    let timestamp = sparq_kb::literature::pilot::now_utc_iso();
    let after = seconds();
    let hour = timestamp[11..13].parse::<u64>().unwrap();
    let minute = timestamp[14..16].parse::<u64>().unwrap();
    let second = timestamp[17..19].parse::<u64>().unwrap();
    assert!(hour < 24 && minute < 60 && second < 60);
    assert!(
        (before..=after).any(|t| t % 86400 == hour * 3600 + minute * 60 + second),
        "{timestamp}"
    );
}
