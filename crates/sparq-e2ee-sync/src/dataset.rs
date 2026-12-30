//! The replayed dataset together with its queryable graph.

use sparq_core::Graph;
use sparq_crdt::{CrdtError, QueryView};
use sparq_e2ee_ng::crdt::CrdtDataset;
use sparq_e2ee_ng::repo::{Apply, FrontierLabel, ReplayCommit, Snapshot};
use std::sync::OnceLock;

pub(crate) struct Dataset {
    crdt: CrdtDataset,
    /// Built when it is first needed, so that a long replay does not maintain it.
    view: OnceLock<QueryView>,
}

impl Dataset {
    pub(crate) fn new(crdt: CrdtDataset) -> Self {
        Dataset {
            crdt,
            view: OnceLock::new(),
        }
    }

    pub(crate) fn crdt(&self) -> &CrdtDataset {
        &self.crdt
    }

    pub(crate) fn view(&self) -> &QueryView {
        self.view.get_or_init(|| QueryView::new(self.crdt.state()))
    }

    pub(crate) fn graph(&self) -> &Graph {
        self.view().graph()
    }
}

impl Apply for Dataset {
    type Error = CrdtError;

    fn restore(&mut self, base: Option<&Snapshot>) -> Result<(), CrdtError> {
        self.view = OnceLock::new();
        self.crdt.restore(base)
    }

    fn apply(&mut self, commit: &ReplayCommit<'_>) -> Result<(), CrdtError> {
        self.crdt.apply(commit)?;
        if let (Some(view), [payload]) = (self.view.get_mut(), commit.payloads) {
            let envelope = self.crdt.decode(commit.epoch, payload)?;
            view.follow(self.crdt.state(), &envelope);
        }
        Ok(())
    }

    fn save(&self, label: &FrontierLabel) -> Result<Vec<u8>, CrdtError> {
        self.crdt.save(label)
    }
}
