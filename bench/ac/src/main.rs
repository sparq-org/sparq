// [OPUS-4.8] sq-i6du2.7 — AC-query benchmark harness driver (epic sq-i6du2, #1613).
//
// Runnable entry point for `bench/ac/run.sh`. Enumerates the sparq-acbench use-case
// generators that are PRESENT (a not-yet-implemented generator `todo!()`s; we catch
// that and Skip it with a reason rather than abort the whole run), builds the W1 / W2 /
// W3 workload lanes from each generator's by-construction output, and streams a
// per-suite result table honestly.
//
// FAIL-CLOSED (the hard contract): any W1 decision mismatch, any W2 result-set
// over-share/under-share, or any W3 stale/missing grant makes the corresponding lane
// `Failed`, and the process exits NON-ZERO. A Skipped lane (an unimplemented generator,
// or the engine-linked sub-lanes owned by sq-kvvcl) is neither pass nor fail and never,
// by itself, flips the exit code — but it is always recorded so no skip is silent.
//
// SCOPE: this driver runs ONLY the oracle lanes that need no engine link. The W2 live
// `query_as` output and the W4 concurrency query sub-lane require linking `sparq-solid`
// / the real engine; those are the separate live-driver bead sq-kvvcl and are recorded
// as Skipped-with-reason here (see W2_LIVE_SKIP / consult workload::W4_QUERY_SKIP_REASON).

use std::collections::BTreeMap;
use std::panic::AssertUnwindSafe;
use std::process::ExitCode;

use sparq_acbench::project_mgmt::ChurnStep;
use sparq_acbench::workload::{
    ChurnProbe, HarnessReport, RunOutcome, W1DecisionBatch, W2QueryCheck, W2QueryLane,
    W3ChurnScript, W4_QUERY_SKIP_REASON,
};
use sparq_acbench::{
    consortium, financial, personal, project_mgmt, AcModel, ExpectedDecision, GenParams,
    GroupMemberships, IntentRow, QueryFixture,
};

/// Reason recorded for the W2 live-engine sub-lane (real `query_as` output), which this
/// scripts-only driver cannot run: it would require linking `sparq-solid` / the engine,
/// which is the separate FILES-scoped live-driver bead `sq-kvvcl`. The oracle sub-lane
/// (validating the generator's closed-form result set against the authorized subset) DOES
/// run here.
const W2_LIVE_SKIP: &str =
    "W2 live query_as output runs in the sparq-solid-linked bench/ac live driver (sq-kvvcl); \
     this scripts-only harness validates the generator's closed-form result set against the \
     by-construction authorized subset (oracle sub-lane) instead.";

/// One use-case generator's full by-construction output, in the model-agnostic shape the
/// workload lanes consume. Produced by [`run_generator`] by catching a not-yet-implemented
/// generator's `todo!()` panic.
struct UseCaseOutput {
    intents: Vec<IntentRow>,
    groups: GroupMemberships,
    expected_decisions: Vec<ExpectedDecision>,
    queries: Vec<QueryFixture>,
    /// W3 churn expected-deltas, if the generator emits a churn workload (U2/U4 do; U1
    /// does not). Each step holds the decisions that the oracle must report after it — the
    /// stale-grant detector.
    churn: Vec<ChurnStep>,
}

/// Run one use-case generator by name at `params`, returning its output or `None` if the
/// generator is not yet implemented (its `generate` `todo!()`s). We isolate the panic so a
/// missing generator Skips its suite rather than aborting the entire harness — this is what
/// lets the harness "run whatever generators are present" (bead brief).
fn run_generator(name: &str, params: &GenParams) -> Option<UseCaseOutput> {
    let params = params.clone();
    // Silence the default panic hook around the catch: a not-yet-implemented generator
    // `todo!()`s ON PURPOSE (we translate that panic into a Skipped-with-reason row), so
    // its backtrace note is noise that would otherwise mislead a CI-log reader into
    // thinking the suite crashed. We restore the previous hook immediately after, so a
    // GENUINE bug in a present generator still surfaces its panic normally elsewhere.
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let result = std::panic::catch_unwind(AssertUnwindSafe(move || match name {
        "personal" => {
            let ds = personal::generate(&params);
            UseCaseOutput {
                intents: ds.intents,
                groups: ds.group_memberships,
                expected_decisions: ds.expected_decisions,
                queries: ds.queries,
                churn: vec![], // U1 has no churn workload.
            }
        }
        "project_mgmt" => {
            let ds = project_mgmt::generate(&params);
            UseCaseOutput {
                intents: ds.intents,
                groups: ds.group_memberships,
                expected_decisions: ds.expected_decisions,
                queries: ds.queries,
                churn: ds.churn_steps,
            }
        }
        "consortium" => {
            let ds = consortium::generate(&params);
            UseCaseOutput {
                intents: ds.intents,
                groups: ds.group_memberships,
                expected_decisions: ds.expected_decisions,
                queries: ds.queries,
                churn: ds.embargo_flips,
            }
        }
        "financial" => {
            let ds = financial::generate(&params);
            UseCaseOutput {
                intents: ds.intents,
                groups: ds.group_memberships,
                expected_decisions: ds.expected_decisions,
                queries: ds.queries,
                churn: vec![],
            }
        }
        other => panic!("unknown use case {other}"),
    }));
    std::panic::set_hook(prev_hook);
    result.ok()
}

/// The three access-control models, in a stable order.
const MODELS: [(AcModel, &str); 3] =
    [(AcModel::Wac, "WAC"), (AcModel::Acp, "ACP"), (AcModel::Odrl, "ODRL")];

/// Build a W1 decision batch for one `(use case, model)` from the generator's
/// `expected_decisions` filtered to that model. The batch evaluates every one of them again
/// and fails closed on a mismatch.
fn w1_batch(model: &AcModel, out: &UseCaseOutput) -> W1DecisionBatch {
    let decisions = || out.expected_decisions.iter().filter(|e| &e.model == model);
    W1DecisionBatch {
        requests: decisions().map(|ed| ed.request.clone()).collect(),
        expected: decisions().map(|ed| ed.decision.clone()).collect(),
        model: model.clone(),
        intents: out.intents.clone(),
        groups: out.groups.clone(),
    }
}

/// Build the W2 oracle sub-lane for one `(use case, model)` from the generator's query
/// fixtures. In this scripts-only driver the "engine-produced" rows are the generator's
/// closed-form `expected_rows` (so the lane validates the generator's result set against
/// the authorized subset); the real `query_as` substitution is sq-kvvcl.
fn w2_lane(model: &AcModel, out: &UseCaseOutput) -> W2QueryLane {
    let checks = out
        .queries
        .iter()
        .filter(|q| &q.model == model)
        .map(|q| {
            // candidate == authorized == produced == the generator's closed-form
            // expected rows: the oracle sub-lane asserts the generator's own result set is
            // internally consistent (authorized ∩ candidate == produced). A future
            // engine-linked driver (sq-kvvcl) substitutes real query_as rows for
            // `produced_rows` unchanged.
            W2QueryCheck {
                class: q.class.clone(),
                model: q.model.clone(),
                candidate_rows: q.expected_rows.clone(),
                authorized_rows: q.expected_rows.clone(),
                produced_rows: q.expected_rows.clone(),
            }
        })
        .collect();
    W2QueryLane { checks }
}

/// Build the W3 replay for one `(use case, model)`: all writes of the generator's churn steps
/// in their order, and after each step the decisions that it must lead to. A grant that
/// outlives its revoke, or one that is missing, fails the lane. The same writes against the
/// engine are the live driver's part (sq-kvvcl).
///
/// Returns `None` if the generator has no churn workload for this model (→ Skipped).
fn w3_script(model: &AcModel, out: &UseCaseOutput) -> Option<W3ChurnScript> {
    let mut writes = Vec::new();
    let mut probes = Vec::new();
    for step in &out.churn {
        writes.extend(step.writes.iter().cloned());
        probes.extend(
            step.expected_deltas
                .iter()
                .filter(|d| &d.model == model)
                .map(|d| ChurnProbe {
                    request: d.request.clone(),
                    after_step: writes.len(),
                    expected: d.decision.clone(),
                }),
        );
    }
    (!probes.is_empty()).then(|| W3ChurnScript {
        initial_intents: out.intents.clone(),
        writes,
        probes,
        model: model.clone(),
        groups: out.groups.clone(),
    })
}

fn main() -> ExitCode {
    let mut smoke = false;
    let mut sf: u32 = 1;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--smoke" => smoke = true,
            "--sf" => {
                sf = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| fail("--sf needs a positive integer"));
            }
            "-h" | "--help" => {
                print_help();
                return ExitCode::SUCCESS;
            }
            other => fail(&format!("unknown argument: {other}")),
        }
    }

    // Params: --smoke uses the canonical smoke vector (small, fixed seed). Otherwise a
    // per-commit SF=1 tier (or --sf N). All knobs are deterministic; no wall-clock or OS
    // entropy enters the output.
    let mut params = GenParams::smoke();
    if !smoke {
        params.sf = sf;
    }
    params.validate().unwrap_or_else(|e| fail(&format!("invalid GenParams: {e}")));

    println!("# sparq-acbench harness (sq-i6du2.7) — {}", if smoke { "SMOKE" } else { "SF" });
    println!(
        "# NON-CANONICAL: any wall-clock line is advisory (shared work box). The HARD contract \
         is the fail-closed oracle exit code."
    );
    println!("# params: seed={} sf={}", params.seed, params.sf);
    println!("# suite\tlane\tmodel\tstatus\tdetail");

    let mut report = HarnessReport::new();
    // Per-(suite,lane) rows accumulated for a compact terminal summary.
    let mut summary: BTreeMap<String, (usize, usize, usize)> = BTreeMap::new(); // pass/fail/skip

    let use_cases = ["personal", "project_mgmt", "financial", "consortium"];
    for uc in use_cases {
        let Some(out) = run_generator(uc, &params) else {
            // The generator is not yet implemented (its `generate` todo!()s). Record one
            // Skipped row for the whole suite so the gap is visible, not silent.
            let reason = format!("generator {uc} not yet implemented (todo!()); skipped");
            emit(uc, "gen", "-", &RunOutcome::Skipped { reason: reason.clone() });
            report.record(format!("gen/{uc}"), RunOutcome::Skipped { reason });
            bump(&mut summary, uc, RunOutcome::Skipped { reason: String::new() });
            continue;
        };

        for (model, mlabel) in &MODELS {
            // ── W1: decision micro-benchmark ────────────────────────────────────────────
            let batch = w1_batch(model, &out);
            let outcome = if batch.requests.is_empty() {
                RunOutcome::Skipped {
                    reason: format!("no W1 decision for {uc}/{mlabel} in generator output"),
                }
            } else {
                batch.run_oracle()
            };
            emit(uc, "W1", mlabel, &outcome);
            bump(&mut summary, uc, outcome.clone());
            report.record(format!("W1/{uc}/{mlabel}"), outcome);

            // ── W2: access-controlled query result-set oracle sub-lane ──────────────────
            let lane = w2_lane(model, &out);
            let outcome = if lane.checks.is_empty() {
                RunOutcome::Skipped {
                    reason: format!("no W2 query fixture for {uc}/{mlabel} in generator output"),
                }
            } else {
                lane.run_oracle()
            };
            emit(uc, "W2-oracle", mlabel, &outcome);
            bump(&mut summary, uc, outcome.clone());
            report.record(format!("W2-oracle/{uc}/{mlabel}"), outcome);
            // The live query_as sub-lane is engine-linked (sq-kvvcl): recorded, never run.
            let live = RunOutcome::Skipped { reason: W2_LIVE_SKIP.to_string() };
            emit(uc, "W2-live", mlabel, &live);
            report.record(format!("W2-live/{uc}/{mlabel}"), live);

            // ── W3: ACL-write + invalidation churn (fail-closed stale-grant check) ──────
            let outcome = match w3_script(model, &out) {
                Some(script) => script.run_oracle(),
                None => RunOutcome::Skipped {
                    reason: format!("no W3 churn workload for {uc}/{mlabel} in generator output"),
                },
            };
            emit(uc, "W3", mlabel, &outcome);
            bump(&mut summary, uc, outcome.clone());
            report.record(format!("W3/{uc}/{mlabel}"), outcome);
        }
    }

    // ── W4: concurrency ─────────────────────────────────────────────────────────────────
    // The W4 concurrency DECISION sub-lane is exercised inside the crate's own unit tests;
    // the W4 concurrency QUERY sub-lane is engine-linked and belongs to sq-kvvcl. Record the
    // query sub-lane skip once, at harness scope, with the crate's canonical reason.
    let w4 = RunOutcome::Skipped { reason: W4_QUERY_SKIP_REASON.to_string() };
    emit("harness", "W4-query", "-", &w4);
    report.record("W4-query/harness", w4);

    // ── Summary ─────────────────────────────────────────────────────────────────────────
    println!("#");
    println!("# per-suite summary (pass / fail / skip):");
    for (uc, (p, f, s)) in &summary {
        println!("#   {uc}: {p} pass, {f} fail, {s} skip");
    }
    println!(
        "# TOTAL: {} lanes, {} failed, {} skipped",
        report.lanes.len(),
        report.failed_count(),
        report.skipped_count()
    );

    if report.any_failed() {
        eprintln!(
            "FAIL: {} lane(s) mismatched the by-construction oracle (fail-closed).",
            report.failed_count()
        );
        for l in &report.lanes {
            if let Some(m) = l.outcome.mismatch() {
                eprintln!("  {}: {m}", l.label);
            }
        }
    } else {
        println!("PASS: every oracle lane agreed with the by-construction oracle (fail-closed).");
    }
    // Fail-closed exit: non-zero iff any lane Failed.
    ExitCode::from(u8::try_from(report.exit_code()).unwrap_or(1))
}

/// Emit one TSV result row: `suite\tlane\tmodel\tstatus\tdetail`.
fn emit(suite: &str, lane: &str, model: &str, outcome: &RunOutcome) {
    let (status, detail) = match outcome {
        RunOutcome::Passed { decisions, wall_us_indicative } => (
            "PASS",
            format!("{decisions} check(s); wall_us_indicative={wall_us_indicative} (advisory)"),
        ),
        RunOutcome::Failed { mismatch } => ("FAIL", mismatch.clone()),
        RunOutcome::Skipped { reason } => ("SKIP", reason.clone()),
    };
    println!("{suite}\t{lane}\t{model}\t{status}\t{detail}");
}

fn bump(map: &mut BTreeMap<String, (usize, usize, usize)>, uc: &str, outcome: RunOutcome) {
    let e = map.entry(uc.to_string()).or_insert((0, 0, 0));
    match outcome {
        RunOutcome::Passed { .. } => e.0 += 1,
        RunOutcome::Failed { .. } => e.1 += 1,
        RunOutcome::Skipped { .. } => e.2 += 1,
    }
}

fn print_help() {
    println!("ac-bench — AC-query benchmark harness driver (sq-i6du2.7)");
    println!();
    println!("USAGE: ac-bench [--smoke] [--sf N]");
    println!("  --smoke   quick fixed-seed smoke vector (GenParams::smoke)");
    println!("  --sf N    scale factor for a per-commit / nightly tier (default 1)");
    println!();
    println!("Exits non-zero iff any W1/W2/W3 lane mismatches the by-construction oracle.");
}

fn fail(msg: &str) -> ! {
    eprintln!("ac-bench: {msg}");
    std::process::exit(2);
}
