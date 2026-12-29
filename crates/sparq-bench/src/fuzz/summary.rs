//! Preserve the existing log prefix. Coverage counts cases, never the number of pairs.

use std::collections::BTreeMap;

use sparq_difftest::answer::Compared;

use super::oracle::{Evaluation, OracleError};
use super::review::Class;
use super::triage::Verdict;

#[derive(Default)]
struct OracleCounts {
    answered: u64,
    unsupported: u64,
    failed: u64,
}

#[derive(Default)]
pub(super) struct Summary {
    pub checked: u64,
    pub unsupported: u64,
    pub full_mismatch: u64,
    pub count_mismatch: u64,
    pub oracle_failure: u64,
    pub oracle_split: u64,
    single_oracle: u64,
    sparq_mismatch: u64,
    unreviewed_split: u64,
    no_oracle: u64,
    agreed: u64,
    triage_iso: u64,
    adjudicated: BTreeMap<Class, u64>,
    multiset: u64,
    ordered: u64,
    iso: u64,
    ask: u64,
    graph: u64,
    row_choice: u64,
    oracles: BTreeMap<&'static str, OracleCounts>,
}

impl Summary {
    pub fn observe(&mut self, name: &'static str, result: &Evaluation) {
        let counts = self.oracles.entry(name).or_default();
        match result {
            Ok(_) => counts.answered += 1,
            Err(OracleError::Unsupported(reason)) => {
                counts.unsupported += 1;
                if counts.unsupported == 1 {
                    eprintln!("UNSUPPORTED oracle={name} {reason}");
                }
            }
            Err(OracleError::Failed(_)) => counts.failed += 1,
        }
    }

    pub fn record(&mut self, verdict: &Verdict, references: usize, failed: bool) {
        if references == 0 {
            if !failed {
                self.no_oracle += 1;
                self.unsupported += 1;
            }
            return;
        }
        self.checked += 1;
        if references == 1 {
            self.single_oracle += 1;
        }
        match verdict {
            Verdict::Agree(kind) if !failed => {
                self.agreed += 1;
                match kind {
                    Compared::Multiset => self.multiset += 1,
                    Compared::Ordered => self.ordered += 1,
                    Compared::Isomorphic => self.iso += 1,
                    Compared::AskBoolean => self.ask += 1,
                    Compared::GraphIsomorphic => self.graph += 1,
                    Compared::SkippedRowChoice => self.row_choice += 1,
                    Compared::TriageIso(_) => unreachable!("triage is not agreement"),
                }
            }
            Verdict::TriageIso(_) => self.triage_iso += 1,
            Verdict::Reviewed(review) => {
                *self.adjudicated.entry(review.class).or_default() += 1;
                if !review.correct {
                    self.mismatch();
                }
            }
            Verdict::SparqMismatch => self.mismatch(),
            Verdict::UnreviewedSplit => self.unreviewed_split += 1,
            Verdict::NoOracle | Verdict::Agree(_) => {}
        }
    }

    pub fn mismatch(&mut self) {
        self.sparq_mismatch += 1;
        self.full_mismatch += 1;
    }

    pub fn value_compared(&self) -> u64 {
        self.multiset + self.ordered + self.iso + self.ask + self.graph
    }

    pub fn failed(&self) -> bool {
        self.full_mismatch + self.count_mismatch + self.oracle_failure + self.unreviewed_split != 0
    }

    pub fn line(&self, category: &str, start: u64, end: u64) -> String {
        let count = |class| self.adjudicated.get(&class).copied().unwrap_or(0);
        // Keep the legacy undecoded field. Incomplete replies are now hard failures.
        let mut line = format!(
            "fuzz[{category}] seeds {start}..{end} : checked={} skipped(unsupported)={} \
             value_compared={} compared(multiset)={} compared(order-by)={} compared(iso)={} \
             compared(ask)={} compared(construct)={} skipped(row-choice)={} skipped(undecoded)=0 \
             triage(iso)={} adjudicated(cross-family-eq)={} adjudicated(bnode-iri)={} \
             full_mismatch={} count_mismatch={}",
            self.checked,
            self.unsupported,
            self.value_compared(),
            self.multiset,
            self.ordered,
            self.iso,
            self.ask,
            self.graph,
            self.row_choice,
            self.triage_iso,
            count(Class::CrossFamily),
            count(Class::BnodeIri),
            self.full_mismatch,
            self.count_mismatch
        );
        for name in ["oxigraph", "jena"] {
            let empty = OracleCounts::default();
            let c = self.oracles.get(name).unwrap_or(&empty);
            line.push_str(&format!(
                " {name}_answered={} {name}_unsupported={} {name}_failed={}",
                c.answered, c.unsupported, c.failed
            ));
        }
        line.push_str(&format!(
            " agreed={} single_oracle={} no_oracle={} sparq_mismatch={} oracle_split={} \
             oracle_non_conformance={} spec_ambiguity={} unreviewed_split={} oracle_failure={}",
            self.agreed,
            self.single_oracle,
            self.no_oracle,
            self.sparq_mismatch,
            self.oracle_split,
            count(Class::CrossFamily) + count(Class::JenaNan) + count(Class::JenaRegex),
            count(Class::BnodeIri),
            self.unreviewed_split,
            self.oracle_failure
        ));
        for class in [Class::JenaNan, Class::JenaRegex] {
            line.push_str(&format!(" adjudicated({})={}", class.id(), count(class)));
        }
        line
    }
}
