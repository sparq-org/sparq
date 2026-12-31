//! The hook through which the materializers report each rule's cost to a
//! `profile::Profiler`. Without the `profile` feature [`Trace`] is a zero-sized type whose
//! [`Trace::on`] is a constant `false`, so every traced branch compiles away.

use std::ops::Range;

/// The transitivity rule's name; its conclusions are committed separately (never generators).
pub(crate) const PRP_TRP: &str = "prp-trp";
pub(crate) const SCM_DOM_RNG: &str = "scm-dom1/2, scm-rng1/2";
/// The closure of `owl:sameAs`, applied by rewriting and expanded once at the end.
pub(crate) const EQ: &str = "eq-ref/sym/trans/rep";

/// The rules fused into the OWL-RL per-fact sweep. A traced run evaluates them one at a time.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeltaRule {
    Rdfs2,
    Rdfs3,
    Rdfs5,
    Rdfs7,
    Rdfs9,
    Rdfs11,
    PrpInv,
    PrpSymp,
    PrpEqp,
    CaxEqc,
    ScmEqc,
    PrpFp,
    PrpIfp,
    PrpTrp,
}

impl DeltaRule {
    pub(crate) const ALL: [(DeltaRule, &'static str); 14] = [
        (DeltaRule::Rdfs2, "rdfs2 / prp-dom"),
        (DeltaRule::Rdfs3, "rdfs3 / prp-rng"),
        (DeltaRule::Rdfs5, "rdfs5 / scm-spo"),
        (DeltaRule::Rdfs7, "rdfs7 / prp-spo1"),
        (DeltaRule::Rdfs9, "rdfs9 / cax-sco"),
        (DeltaRule::Rdfs11, "rdfs11 / scm-sco"),
        (DeltaRule::PrpInv, "prp-inv1/2"),
        (DeltaRule::PrpSymp, "prp-symp"),
        (DeltaRule::PrpEqp, "prp-eqp1/2"),
        (DeltaRule::CaxEqc, "cax-eqc1/2"),
        (DeltaRule::ScmEqc, "scm-eqc1 / scm-eqp1"),
        (DeltaRule::PrpFp, "prp-fp"),
        (DeltaRule::PrpIfp, "prp-ifp"),
        (DeltaRule::PrpTrp, PRP_TRP),
    ];

    /// The rule's report name.
    pub(crate) fn name(self) -> &'static str {
        Self::ALL[self as usize].1
    }
}

/// A rule and the range its conclusions occupy in the candidate buffer.
pub(crate) type Mark = (&'static str, Range<usize>);

/// Reports rule activity to a profiler, or does nothing.
///
/// Time is charged by elapsed intervals: each [`mark`](Self::mark) / [`record`](Self::record)
/// charges its rule with the time since the previous one or since [`start`](Self::start).
pub(crate) struct Trace<'a> {
    #[cfg(feature = "profile")]
    active: Option<Active<'a>>,
    #[cfg(not(feature = "profile"))]
    _off: std::marker::PhantomData<&'a ()>,
}

#[cfg(feature = "profile")]
struct Active<'a> {
    profiler: &'a mut crate::profile::Profiler,
    since: std::time::Instant,
    marks: Vec<Mark>,
}

#[cfg(feature = "profile")]
impl<'a> Trace<'a> {
    pub(crate) fn off() -> Self {
        Trace { active: None }
    }

    pub(crate) fn new(profiler: &'a mut crate::profile::Profiler) -> Self {
        Trace {
            active: Some(Active {
                profiler,
                since: std::time::Instant::now(),
                marks: Vec::new(),
            }),
        }
    }

    pub(crate) fn on(&self) -> bool {
        self.active.is_some()
    }

    /// Restart the clock, leaving the time since the last report uncharged.
    pub(crate) fn start(&mut self) {
        if let Some(a) = &mut self.active {
            a.since = std::time::Instant::now();
        }
    }

    /// Charge `rule` with the elapsed interval, `fired` conclusions and `derived` new facts.
    pub(crate) fn record(&mut self, rule: &'static str, fired: usize, derived: usize) {
        if let Some(a) = &mut self.active {
            let now = std::time::Instant::now();
            a.profiler.record(rule, fired, derived, now - a.since);
            a.since = now;
        }
    }

    /// `rule` pushed everything in the candidate buffer (now `len` long) past the last mark.
    pub(crate) fn mark(&mut self, rule: &'static str, len: usize) {
        let Some(a) = &mut self.active else { return };
        let from = a.marks.last().map_or(0, |(_, r)| r.end);
        a.marks.push((rule, from..len));
        self.record(rule, len - from, 0);
    }

    pub(crate) fn take_marks(&mut self) -> Vec<Mark> {
        self.active
            .as_mut()
            .map(|a| std::mem::take(&mut a.marks))
            .unwrap_or_default()
    }

    /// One evaluation round committed `derived` new facts.
    pub(crate) fn round(&mut self, derived: usize) {
        if let Some(a) = &mut self.active {
            a.profiler.round(derived);
        }
    }
}

#[cfg(not(feature = "profile"))]
impl Trace<'_> {
    pub(crate) fn off() -> Self {
        Trace {
            _off: std::marker::PhantomData,
        }
    }
    #[inline(always)]
    pub(crate) fn on(&self) -> bool {
        false
    }
    #[inline(always)]
    pub(crate) fn start(&mut self) {}
    #[inline(always)]
    pub(crate) fn record(&mut self, _: &'static str, _: usize, _: usize) {}
    #[inline(always)]
    pub(crate) fn mark(&mut self, _: &'static str, _: usize) {}
    #[inline(always)]
    pub(crate) fn take_marks(&mut self) -> Vec<Mark> {
        Vec::new()
    }
    #[inline(always)]
    pub(crate) fn round(&mut self, _: usize) {}
}

#[cfg(all(test, feature = "profile"))]
mod tests {
    use super::Trace;
    use std::time::{Duration, Instant};

    #[test]
    fn a_restart_leaves_the_time_before_it_uncharged() {
        let mut profiler = crate::profile::Profiler::new();
        let mut trace = Trace::new(&mut profiler);
        std::thread::sleep(Duration::from_millis(100));
        let restart = Instant::now();
        trace.start();
        trace.record("rule", 1, 1);
        let since = restart.elapsed();
        let report = profiler.finish();
        let charged = report.stats()[0].wall_time;
        assert!(charged <= since, "{charged:?} charged, {since:?} passed");
    }
}
