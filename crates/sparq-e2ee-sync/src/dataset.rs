//! The replayed dataset together with its queryable graph.

use sparq_core::Graph;
use sparq_crdt::CrdtError;
use sparq_e2ee_ng::crdt::CrdtDataset;
use sparq_e2ee_ng::repo::{Apply, FrontierLabel, ReplayCommit, Snapshot};
use std::sync::OnceLock;

pub(crate) struct Dataset {
    crdt: CrdtDataset,
    view: OnceLock<Graph>,
}

impl Dataset {
    pub(crate) fn new(crdt: CrdtDataset) -> Self {
        Dataset { crdt, view: OnceLock::new() }
    }

    pub(crate) fn crdt(&self) -> &CrdtDataset {
        &self.crdt
    }

    pub(crate) fn graph(&self) -> &Graph {
        self.view.get_or_init(|| {
            let mut text = String::new();
            for quad in self.crdt.state().quads() {
                text.push_str(quad.as_str());
                text.push('\n');
            }
            Graph::load_dataset(&text, "nquads").expect("canonical quads are N-Quads")
        })
    }
}

impl Apply for Dataset {
    type Error = CrdtError;

    fn restore(&mut self, base: Option<&Snapshot>) -> Result<(), CrdtError> {
        self.view = OnceLock::new();
        self.crdt.restore(base)
    }

    fn apply(&mut self, commit: &ReplayCommit<'_>) -> Result<(), CrdtError> {
        self.view = OnceLock::new();
        self.crdt.apply(commit)
    }

    fn save(&self, label: &FrontierLabel) -> Result<Vec<u8>, CrdtError> {
        self.crdt.save(label)
    }
}
