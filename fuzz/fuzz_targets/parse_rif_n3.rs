// Coverage-guided fuzz target for the RIF-Core XML + N3 rule parsers.
// Bead sq-3dyje.5; threat-model T-PARSE-FUZZ (untrusted rule documents). [SONNET-4.6]
//
// SURFACES:
//   * `sparq_reason::rif_xml::import(bytes)` — RIF-Core XML presentation syntax parser.
//     Parses the W3C RIF-Core XML dialect from raw bytes (quick-xml underneath) into a
//     `rif::Document`, performing Or-split / Exists-flatten desugaring and a fail-closed
//     taxonomy.  An `ImportError` of any variant is a clean outcome.
//   * `sparq_reason::reason_n3_terms(src, base)` — N3 rules parser + forward-chainer.
//     Takes a Notation3 text and returns the full N3Closure.  A `String` error from the
//     parser or chainer is a clean outcome.  The default `ClosureLimits` leave join work
//     unbounded (a caller opts in), so the target sets finite limits, as a caller with
//     untrusted rules must.  A document that fits them is then run again under the
//     defaults, which reach some of the evaluators that only run without join accounting.
//
// The first byte of the fuzz input selects which surface is exercised (so a single corpus
// covers both code paths):
//   data[0] & 1 == 0  → RIF-XML path (bytes fed raw — XML is byte-driven, not UTF-8)
//   data[0] & 1 == 1  → N3 text path  (remainder converted to UTF-8 lossily)
//
// INVARIANT: hostile bytes must produce Ok(...) or a clean Err — never a panic, stack
// overflow from runaway recursion, OOB access, integer-overflow abort (overflow-checks on
// in this profile), or UB.  An N3 document accepted under the finite limits is accepted
// under the larger defaults, with a closure of the same size.
#![no_main]

use libfuzzer_sys::fuzz_target;
use sparq_reason::{rif_xml, ClosureLimits, NegationCycles};
use std::time::{Duration, Instant};

/// Small enough that a refused document costs little time and memory, large enough that
/// the seed corpus still reaches a fixpoint. Distinct backward proof nodes are capped at
/// `max_rounds` times `max_join_rows`, so both are low; the deadline stops a run that keeps
/// visiting the same ones.
fn limits() -> ClosureLimits {
    let mut limits = ClosureLimits::default();
    limits.max_rounds = 32;
    limits.max_facts = 10_000;
    limits.max_term_bytes = 64 << 10;
    limits.max_join_rows = 500;
    limits.max_total_join_rows = 5_000;
    limits.deadline = Some(Instant::now() + Duration::from_secs(1));
    limits
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }

    let ctrl = data[0];
    let body = &data[1..];

    if ctrl & 1 == 0 {
        // RIF-XML path: feed raw bytes (XML is byte-level; import() accepts &[u8]).
        // Any ImportError variant is a clean outcome — not a finding.
        let _ = rif_xml::import(body);
    } else {
        // N3 text path: convert bytes to UTF-8 lossily, as the N3 parser takes &str.
        let src = String::from_utf8_lossy(body);
        // base = None so no document resolver is invoked (no I/O in the fuzzer).
        let metered = sparq_reason::reason_n3_terms_with_limits(
            &src,
            None,
            None,
            NegationCycles::Reject,
            limits(),
        )
        // Keep the count only: two closures at once could pass the memory limit.
        .map(|closure| closure.facts.len());
        if let Ok(metered) = metered {
            let default = sparq_reason::reason_n3_terms(&src, None)
                .expect("the default limits accept what smaller limits accept");
            assert_eq!(metered, default.facts.len());
        }
    }
});
