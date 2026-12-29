//! Opt-in materialization profiling.
//!
//! A profiled run evaluates one rule at a time on the calling thread, so that cost can be
//! attributed: it computes the same closure as an ordinary run but takes longer.
//!
//! Implements the core instrumentation proposed in
//! `research/reasoner-program-differential-and-instrumentation.md`.

use std::{collections::BTreeMap, time::Duration};

/// Aggregate observations for one rule, or for a small group of rules evaluated together
/// (the name then lists them).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleStat {
    /// Stable rule name.
    pub rule: &'static str,
    /// Conclusions the rule reached, including facts that were already known.
    pub fired_count: usize,
    /// New facts credited to the rule. A fact that several rules reach in the same round is
    /// credited to the first of them, so the counts add up to the number of derived triples.
    pub derived_count: usize,
    /// Wall time spent evaluating the rule and de-duplicating its conclusions.
    pub wall_time: Duration,
}

/// Materialization progress notification, sent after each evaluation round.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    /// Round number, from 1.
    pub round: usize,
    /// New facts committed in this round.
    pub derived_count: usize,
}

/// Completed instrumentation report.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    stats: Vec<RuleStat>,
}
impl Report {
    /// Statistics in stable rule-name order.
    pub fn stats(&self) -> &[RuleStat] {
        &self.stats
    }
    /// The `n` greatest sources of derived facts.
    pub fn top(&self, n: usize) -> Vec<&RuleStat> {
        let mut v: Vec<_> = self.stats.iter().collect();
        v.sort_by(|a, b| {
            b.derived_count
                .cmp(&a.derived_count)
                .then_with(|| b.wall_time.cmp(&a.wall_time))
                .then_with(|| a.rule.cmp(b.rule))
        });
        v.truncate(n);
        v
    }
}

/// Accumulates materialization observations.
#[derive(Default)]
pub struct Profiler {
    stats: BTreeMap<&'static str, RuleStat>,
    rounds: usize,
    progress: Option<Box<dyn FnMut(Progress) + Send>>,
}
impl Profiler {
    /// Create a profiler without a progress callback.
    pub fn new() -> Self {
        Self::default()
    }
    /// Create a profiler that reports progress.
    pub fn with_progress(callback: impl FnMut(Progress) + Send + 'static) -> Self {
        Self {
            progress: Some(Box::new(callback)),
            ..Self::default()
        }
    }
    pub(crate) fn record(
        &mut self,
        rule: &'static str,
        fired: usize,
        derived: usize,
        time: Duration,
    ) {
        let s = self.stats.entry(rule).or_insert(RuleStat {
            rule,
            fired_count: 0,
            derived_count: 0,
            wall_time: Duration::ZERO,
        });
        s.fired_count += fired;
        s.derived_count += derived;
        s.wall_time += time;
    }
    pub(crate) fn round(&mut self, derived_count: usize) {
        self.rounds += 1;
        if let Some(cb) = &mut self.progress {
            cb(Progress {
                round: self.rounds,
                derived_count,
            });
        }
    }
    pub(crate) fn finish(self) -> Report {
        Report {
            stats: self.stats.into_values().collect(),
        }
    }
}
