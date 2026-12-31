//! `reason --profile[=N]`: what each reasoning rule cost, on stderr.

use sparq_core::dict::{Dict, Id};
use sparq_reason::profile::{Profiler, Report};
use sparq_reason::{materialize_profiled_with, Profile};
use std::time::{Duration, Instant};

/// Progress lines are at least this far apart, so that a long fixpoint stays readable.
const PROGRESS_INTERVAL: Duration = Duration::from_secs(1);

/// `sparq_reason::materialize`, with a table of the `top` rules. Prints its progress while it
/// runs when `progress` is true.
pub(crate) fn materialize(
    top: usize,
    progress: bool,
    profile: Profile,
    dict: &mut Dict,
    triples: &mut Vec<[Id; 3]>,
) -> (usize, String) {
    let mut total = 0;
    let mut last: Option<Instant> = None;
    let profiler = Profiler::with_progress(move |p| {
        total += p.derived_count;
        if progress && last.is_none_or(|t| t.elapsed() >= PROGRESS_INTERVAL) {
            eprintln!(
                "  round {}: +{} facts ({total} so far)",
                p.round, p.derived_count
            );
            last = Some(Instant::now());
        }
    });
    let started = Instant::now();
    let (added, report) = materialize_profiled_with(profiler, profile, dict, triples);
    (added, render(&report, top, started.elapsed()))
}

fn render(report: &Report, top: usize, elapsed: Duration) -> String {
    let ranked = report.top(usize::MAX);
    let shown = top.min(ranked.len());
    let mut out = format!(
        "rule costs, top {shown} of {} by derived triples:\n",
        ranked.len()
    );
    let mut row = |derived: &str, fired: &str, seconds: &str, rule: &str| {
        out.push_str(&format!(
            "{derived:>14} {fired:>14} {seconds:>11}  {rule}\n"
        ));
    };
    let secs = |t: Duration| format!("{:.6}", t.as_secs_f64());
    row("derived", "fired", "seconds", "rule");
    for s in &ranked[..shown] {
        let (derived, fired) = (s.derived_count.to_string(), s.fired_count.to_string());
        row(&derived, &fired, &secs(s.wall_time), s.rule);
    }
    let rest = &ranked[shown..];
    if !rest.is_empty() {
        let derived: usize = rest.iter().map(|s| s.derived_count).sum();
        let fired: usize = rest.iter().map(|s| s.fired_count).sum();
        let time = rest.iter().map(|s| s.wall_time).sum();
        let label = format!("({} more)", rest.len());
        row(
            &derived.to_string(),
            &fired.to_string(),
            &secs(time),
            &label,
        );
    }
    let in_rules = ranked.iter().map(|s| s.wall_time).sum();
    row(
        "",
        "",
        &secs(elapsed.saturating_sub(in_rules)),
        "(index upkeep and sorting)",
    );
    out
}
