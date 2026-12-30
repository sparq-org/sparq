//! Exercise the production journal, directory locks, fault hooks and on-disk feed.

use super::*;
use crate::journal_tests::{commit, name, state, triple, TempDir};
use crate::{crash, fault, io_fault, Term, TxnJournal, TxnOp, Wal, STORE_MARKER};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

mod advance;
mod apply;
mod handover;
mod log;
mod roles;
mod shared;

fn insert(i: u8) -> TxnOp {
    TxnOp::Insert {
        slot: None,
        triple: triple(i),
    }
}

fn writer(tmp: &TempDir) -> Graph {
    Graph::open_writer(&tmp.0.join("index"), ShipConfig::default()).unwrap()
}

fn at(graph: &Graph) -> Position {
    graph.shipping_history().unwrap().position()
}

fn read(graph: &Graph, after: Position) -> Vec<u8> {
    graph
        .ship_reader()
        .unwrap()
        .read_after(after, usize::MAX)
        .unwrap()
}

fn replica(tmp: &TempDir, graph: &Graph) -> Graph {
    let image = tmp.0.join("image");
    graph.save_shipping_image(&image).unwrap();
    Graph::bootstrap_replica(&image, &tmp.0.join("replica")).unwrap()
}

fn stage(graph: &mut Graph, ops: &[TxnOp]) {
    graph.commit_txn_ops(ops).unwrap();
    for op in ops {
        graph.redo_txn_op(op.clone()).unwrap();
    }
}

fn disk(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn visit(root: &Path, dir: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let key = path.strip_prefix(root).unwrap().to_owned();
            if path.is_dir() {
                files.insert(key, vec![]);
                visit(root, &path, files);
            } else {
                files.insert(key, fs::read(path).unwrap());
            }
        }
    }
    let mut files = BTreeMap::new();
    visit(dir, dir, &mut files);
    files
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dest = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &dest);
        } else {
            fs::copy(entry.path(), dest).unwrap();
        }
    }
}

fn marker(dir: &Path) -> String {
    let bytes = fs::read_to_string(dir.join(STORE_MARKER)).unwrap();
    bytes.split_once(' ').unwrap().0.to_owned()
}

fn steps(run: impl FnOnce()) -> Vec<(String, PathBuf)> {
    let log = Arc::new(Mutex::new(Vec::new()));
    let observed = log.clone();
    fault::observe(move |step, path| {
        observed
            .lock()
            .unwrap()
            .push((step.to_owned(), path.to_owned()))
    });
    run();
    assert_eq!(fault::disarm(), 0);
    Arc::into_inner(log).unwrap().into_inner().unwrap()
}

fn crash_at(n: usize) {
    let mut step = 0;
    fault::crash_at(move |_, _| {
        step += 1;
        step == n + 1
    });
}
