//! The **tree graph**: every skill, research record, crate and conformance floor of the
//! current tree, as `ingest_pkg.py --tree` writes it.
//!
//! It is not committed, because it changes with nearly every pull request. So it can be
//! absent, or older than the files it was made from, and a query has to say so. The file
//! starts with one comment line for each input:
//!
//! ```text
//! # file 1c291ca3 skills/cli/SKILL.md
//! # dir 0f4a7b22 skills/cli
//! # file - crates/sparq-x/README.md
//! ```
//!
//! The number is the CRC-32 of the file, or of the names in the directory. `-` stands for a
//! path that was absent. `load` compares the lines with the tree, so a changed, a removed
//! and a new input are all noticed, and the rules for what is an input stay in one place:
//! the ingest.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Where the ingest writes the graph, relative to the repository root.
pub const TREE_GRAPH: &str = "target/sparq-kb/tree.ttl";

/// The command that makes the graph.
pub const BUILD_COMMAND: &str = "python3 crates/sparq-kb/ingest/ingest_pkg.py --tree";

/// The checkout that holds `start`: the nearest directory above it with this crate inside, or
/// `start` itself when there is none. Not the checkout that this crate was compiled in: a
/// question is about the tree where it is asked.
pub fn repository_root(start: &Path) -> PathBuf {
    start
        .ancestors()
        .find(|dir| dir.join("crates/sparq-kb/Cargo.toml").is_file())
        .unwrap_or(start)
        .to_path_buf()
}

/// What [`load`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeGraph {
    /// There is no such file.
    Absent,
    /// The Turtle and the changed input paths. An empty list means the graph is current.
    Built {
        /// The document.
        turtle: String,
        /// The paths that changed, appeared or went away, in the order of the file.
        changed: Vec<String>,
    },
}

impl TreeGraph {
    /// What to tell the user, or `None` when the graph is there and current.
    pub fn message(&self) -> Option<String> {
        match self {
            TreeGraph::Absent => Some(format!(
                "the graph of the current tree is absent, so skills, research records, crates \
                 and conformance floors are missing. Make it (it takes seconds) with: \
                 {BUILD_COMMAND}"
            )),
            TreeGraph::Built { changed, .. } if changed.is_empty() => None,
            TreeGraph::Built { changed, .. } => {
                let more = match changed.len() {
                    n if n > 3 => format!(" and {} more", n - 3),
                    _ => String::new(),
                };
                let first = changed.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
                Some(format!(
                    "the graph of the current tree is out of date: {first}{more} changed after \
                     it was made. Make it again with: {BUILD_COMMAND}"
                ))
            }
        }
    }

    /// The Turtle, if there is any.
    pub fn turtle(&self) -> Option<&str> {
        match self {
            TreeGraph::Absent => None,
            TreeGraph::Built { turtle, .. } => Some(turtle),
        }
    }
}

/// Read the graph at `file` and compare its listed inputs with the files below `root`.
/// Returns [`TreeGraph::Absent`] if the file is missing.
///
/// # Errors
///
/// Returns an error for other read failures or if the header lists no inputs.
pub fn load(root: &Path, file: &Path) -> Result<TreeGraph, String> {
    let turtle = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(TreeGraph::Absent),
        Err(e) => return Err(format!("cannot read `{}`: {e}", file.display())),
    };
    let mut inputs = 0;
    let mut changed = Vec::new();
    for line in turtle.lines().take_while(|l| l.starts_with('#')) {
        let mut parts = line.splitn(4, ' ').skip(1);
        let (Some(kind), Some(crc), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let now = match kind {
            "file" => file_crc(&root.join(path)),
            "dir" => dir_crc(&root.join(path)),
            _ => continue,
        };
        inputs += 1;
        if now != crc {
            changed.push(path.to_string());
        }
    }
    if inputs == 0 {
        return Err(format!(
            "`{}` does not list its inputs, so it is not a graph made by: {BUILD_COMMAND}",
            file.display()
        ));
    }
    Ok(TreeGraph::Built { turtle, changed })
}

fn file_crc(path: &Path) -> String {
    std::fs::read(path).map_or_else(|_| "-".to_string(), |bytes| format!("{:08x}", crc32(&bytes)))
}

/// The names in a directory, without hidden ones, sorted and joined with newlines.
fn dir_crc(path: &Path) -> String {
    let Ok(entries) = std::fs::read_dir(path) else {
        return "-".to_string();
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| Some(e.ok()?.file_name().to_string_lossy().into_owned()))
        .filter(|n| !n.starts_with('.'))
        .collect();
    names.sort();
    format!("{:08x}", crc32(names.join("\n").as_bytes()))
}

/// CRC-32 as zlib computes it. It has to notice an edit, not an attack.
fn crc32(bytes: &[u8]) -> u32 {
    let table: [u32; 256] = std::array::from_fn(|i| {
        (0..8).fold(i as u32, |c, _| if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 })
    });
    !bytes
        .iter()
        .fold(!0, |c, b| table[((c ^ u32::from(*b)) & 0xFF) as usize] ^ (c >> 8))
}

/// The committed tier describes some skills and records too, in words that were current when
/// it was made. Drop those words where the tree graph has its own, so that a question gets
/// one title, and the current one.
pub(super) fn without_superseded(committed: &str, tree: &str) -> Result<String, String> {
    const WORDS: [&str; 4] = [
        "http://purl.org/dc/terms/title",
        "http://purl.org/dc/terms/abstract",
        "http://www.w3.org/2004/02/skos/core#prefLabel",
        "http://www.w3.org/2000/01/rdf-schema#comment",
    ];
    let base = "https://sparq.dev/ns/pkg/kb";
    let current = crate::validate::parse_turtle(tree, base)?;
    let described: HashSet<_> = current
        .iter()
        .filter(|t| WORDS.contains(&t.predicate.as_str()))
        .map(|t| (&t.subject, &t.predicate))
        .collect();
    Ok(crate::validate::parse_turtle(committed, base)?
        .into_iter()
        .filter(|t| !described.contains(&(&t.subject, &t.predicate)))
        .map(|t| format!("{t} .\n"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The check value of CRC-32. The ingest uses Python's `zlib.crc32`.
    #[test]
    fn crc32_is_the_one_of_zlib() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }
}
