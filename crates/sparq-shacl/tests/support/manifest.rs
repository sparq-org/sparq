//! The W3C manifest walker and scoreboard behind every `w3c_*.rs` suite runner.
//!
//! `sparq-conformance` has a walker of its own. This one is separate because that
//! crate must not depend on `sparq-shacl`, nor this crate on it.

use super::Outcome;
use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_shacl::view::GraphView;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
pub const MF: &str = "http://www.w3.org/2001/sw/DataAccess/tests/test-manifest#";
pub const SHT: &str = "http://www.w3.org/ns/shacl-test#";
pub const SH: &str = "http://www.w3.org/ns/shacl#";

pub fn iri(s: &str) -> Term {
    NamedNode::new_unchecked(s).into()
}

/// `relative` inside the checkout made by `fetch-shacl-tests.sh`, or `None` (with a
/// note) when that has not been run, so a fresh checkout still tests green.
pub fn suite_root(relative: &str) -> Option<PathBuf> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/shacl/data-shapes")
        .join(relative);
    if !root.exists() {
        eprintln!(
            "SKIP: W3C SHACL suite not present at {} (run crates/sparq-shacl/fetch-shacl-tests.sh)",
            root.display()
        );
        return None;
    }
    Some(root.canonicalize().expect("suite root"))
}

pub fn file_iri(path: &Path) -> String {
    format!("file://{}", path.display())
}

pub fn term_path(term: &Term) -> Result<PathBuf, String> {
    match term {
        Term::NamedNode(n) => n.as_str().strip_prefix("file://").map(PathBuf::from),
        _ => None,
    }
    .ok_or_else(|| format!("expected a file IRI, got {term}"))
}

pub fn load(path: &Path) -> Result<Graph, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    sparq_shacl::load_turtle_with_base(&text, &file_iri(path))
}

pub fn object(view: &GraphView, subject: &Term, ns: &str, local: &str) -> Result<Term, String> {
    view.object(subject, &format!("{ns}{local}"))
        .ok_or_else(|| format!("missing {local} on {subject}"))
}

pub type Loader = fn(&Path) -> Result<Graph, String>;

/// One `mf:entries` member, with the manifest document that lists it.
pub struct Entry<'a> {
    pub file: &'a Path,
    pub graph: &'a Graph,
    pub view: &'a GraphView<'a>,
    pub node: &'a Term,
    load: Loader,
}

impl Entry<'_> {
    pub fn is_a(&self, sht_type: &str) -> bool {
        self.view
            .objects(self.node, RDF_TYPE)
            .contains(&iri(&format!("{SHT}{sht_type}")))
    }

    pub fn object(&self, ns: &str, local: &str) -> Result<Term, String> {
        object(self.view, self.node, ns, local)
    }

    /// The action's data and shapes graphs. `None` is the manifest document itself.
    pub fn action_graphs(&self) -> Result<[Option<Graph>; 2], String> {
        let action = self.object(MF, "action")?;
        let graph = |local| {
            let path = term_path(&object(self.view, &action, SHT, local)?)?;
            if path == self.file {
                Ok(None)
            } else {
                (self.load)(&path).map(Some)
            }
        };
        Ok([graph("dataGraph")?, graph("shapesGraph")?])
    }
}

/// Depth-first over `mf:include`: `visit` gets each manifest document's canonical
/// path with an entry, or with the reason that (part of) the document is unusable.
pub fn walk_manifest(
    file: &Path,
    load: Loader,
    visit: &mut dyn FnMut(&Path, Result<Entry, String>),
) {
    let file = match file.canonicalize() {
        Ok(file) => file,
        Err(e) => return visit(file, Err(format!("canonicalize: {e}"))),
    };
    let graph = match load(&file) {
        Ok(graph) => graph,
        Err(e) => return visit(&file, Err(format!("parse: {e}"))),
    };
    let view = GraphView::new(&graph);
    let manifests = view.subjects(RDF_TYPE, &iri(&format!("{MF}Manifest")));
    if manifests.is_empty() {
        visit(&file, Err("no mf:Manifest".into()));
    }
    for manifest in manifests {
        for include in view.objects(&manifest, &format!("{MF}include")) {
            // The rules manifests include through an rdf:List, the others directly.
            for member in view.list_strict(&include).unwrap_or(vec![include]) {
                match term_path(&member) {
                    Ok(next) => walk_manifest(&next, load, visit),
                    Err(e) => visit(&file, Err(format!("mf:include: {e}"))),
                }
            }
        }
        for head in view.objects(&manifest, &format!("{MF}entries")) {
            let Some(entries) = view.list_strict(&head) else {
                visit(&file, Err("malformed mf:entries list".into()));
                continue;
            };
            for node in &entries {
                let entry = Entry {
                    file: &file,
                    graph: &graph,
                    view: &view,
                    node,
                    load,
                };
                visit(&file, Ok(entry));
            }
        }
    }
}

/// Outcomes per group: the directory directly under `root` that holds the entry's
/// manifest, or `.` for `root` itself.
pub struct Scoreboard {
    root: PathBuf,
    earl: bool,
    /// `[pass, fail, skip]`.
    pub groups: BTreeMap<String, [usize; 3]>,
    /// Entry id (relative to `root`) and reason.
    pub failures: Vec<(String, String)>,
    pub skips: Vec<(String, String)>,
}

impl Scoreboard {
    pub fn new(root: &Path) -> Self {
        Scoreboard {
            root: root.canonicalize().expect("suite root"),
            earl: true,
            groups: BTreeMap::new(),
            failures: Vec::new(),
            skips: Vec::new(),
        }
    }

    /// Leaves the EARL report to another runner that covers the same entries.
    pub fn without_earl(self) -> Self {
        Scoreboard {
            earl: false,
            ..self
        }
    }

    pub fn record(&mut self, file: &Path, id: &str, outcome: Outcome) {
        if self.earl {
            super::earl(id, &outcome);
        }
        let group = file
            .parent()
            .and_then(|dir| dir.strip_prefix(&self.root).ok())
            .and_then(|dir| dir.components().next())
            .map_or(".".into(), |c| c.as_os_str().to_string_lossy().into_owned());
        let counts = self.groups.entry(group).or_default();
        let id = id
            .strip_prefix(&format!("{}/", file_iri(&self.root)))
            .unwrap_or(id)
            .to_string();
        match outcome {
            Outcome::Pass => counts[0] += 1,
            Outcome::Fail(why) => {
                counts[1] += 1;
                self.failures.push((id, why));
            }
            Outcome::Skip(why) => {
                counts[2] += 1;
                self.skips.push((id, why));
            }
        }
    }

    /// Runs every entry reachable from `manifest`. An unusable manifest is a failure.
    pub fn walk(&mut self, manifest: &Path, run: impl Fn(&Entry) -> Result<Outcome, String>) {
        self.walk_with(manifest, load, run)
    }

    /// [`Self::walk`] with the suite's own document loader.
    pub fn walk_with(
        &mut self,
        manifest: &Path,
        load: Loader,
        run: impl Fn(&Entry) -> Result<Outcome, String>,
    ) {
        walk_manifest(manifest, load, &mut |file, entry| {
            let (id, outcome) = match entry {
                Ok(entry) => (
                    entry_id(entry.node),
                    run(&entry).unwrap_or_else(|e| Outcome::Fail(format!("harness error: {e}"))),
                ),
                Err(why) => (file.display().to_string(), Outcome::Fail(why)),
            };
            self.record(file, &id, outcome);
        });
    }

    /// Prints the table and returns the total `[pass, fail, skip]`.
    pub fn report(&self, title: &str) -> [usize; 3] {
        let mut total = [0; 3];
        println!("\n{title} scoreboard");
        println!("{:<24} {:>5} {:>5} {:>5}", "group", "pass", "fail", "skip");
        for (group, counts) in &self.groups {
            println!(
                "{group:<24} {:>5} {:>5} {:>5}",
                counts[0], counts[1], counts[2]
            );
            for (sum, count) in total.iter_mut().zip(counts) {
                *sum += count;
            }
        }
        println!(
            "{:<24} {:>5} {:>5} {:>5}",
            "TOTAL", total[0], total[1], total[2]
        );
        for (label, rows) in [("FAIL", &self.failures), ("SKIP", &self.skips)] {
            for (id, why) in rows {
                println!("  {label} {id}: {why}");
            }
        }
        total
    }
}

pub fn entry_id(node: &Term) -> String {
    match node {
        Term::NamedNode(n) => n.as_str().to_string(),
        other => other.to_string(),
    }
}
