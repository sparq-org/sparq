//! `sparq-wrapper-gen`: writes Rust types for the node shapes of a shapes graph.

use oxrdf::{BlankNode, NamedOrBlankNode, Term};
use sparq_core::Graph;
use sparq_shacl::view::GraphView;
use sparq_wrapper_shacl::{generate, Options};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::{env, fs, io};

const USAGE: &str = "\
Writes Rust types for the node shapes of a SHACL shapes graph.

Usage: sparq-wrapper-gen [OPTIONS] <SHAPES>...

Several files are one shapes graph. The generated module needs the crate sparq-wrapper
with its feature shape-models.

Options:
  -o, --output <FILE>   Write to this file, which changes only on success. Otherwise the
                        types go to the standard output.
      --allow-unchecked Leave out constraints that a Rust type can't check, such as
                        sh:pattern, and name them in the documentation of the type.
  -h, --help            Print this text.";

fn main() -> ExitCode {
    match run(env::args_os().skip(1).map(PathBuf::from)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("sparq-wrapper-gen: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(mut args: impl Iterator<Item = PathBuf>) -> Result<(), String> {
    let (mut files, mut output, mut options) = (Vec::new(), None, Options::default());
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("{USAGE}");
                return Ok(());
            }
            Some("-o" | "--output") => {
                output = Some(args.next().ok_or("--output needs a file")?);
            }
            Some("--allow-unchecked") => options.allow_unchecked = true,
            Some(flag) if flag.starts_with('-') => return Err(format!("unknown option {flag}")),
            _ => files.push(arg),
        }
    }
    if files.is_empty() {
        return Err("no shapes file is given; see --help".to_owned());
    }
    let text = generate(&load(&files)?, options).map_err(|error| error.to_string())?;
    match output {
        Some(file) => write(&file, &text).map_err(|error| format!("{}: {error}", file.display())),
        None => {
            print!("{text}");
            Ok(())
        }
    }
}

/// Reads the files as one graph. A blank node belongs to its file.
fn load(files: &[PathBuf]) -> Result<Graph, String> {
    let mut all = Graph::new();
    for (i, file) in files.iter().enumerate() {
        let error = |error: String| format!("{}: {error}", file.display());
        let text = fs::read_to_string(file).map_err(|e| error(e.to_string()))?;
        let format = file.extension().and_then(|e| e.to_str()).unwrap_or("ttl");
        let path = std::path::absolute(file).map_err(|e| error(e.to_string()))?;
        let base = format!("file://{}", iri_path(&path.to_string_lossy()));
        let graph = Graph::load_str_with_base(&text, format, &base).map_err(error)?;
        let triples = GraphView::new(&graph).triples(None, None, None);
        let triples: Vec<_> = triples.into_iter().map(|t| t.map(|term| own(term, i))).collect();
        all.apply_delta(&triples, &[]).map_err(error)?;
    }
    Ok(all)
}

/// The path of an IRI. Other characters than these have to be escaped, or may be.
fn iri_path(path: &str) -> String {
    let escape = |byte: u8| match byte {
        b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'.' | b'_' | b'~' => {
            char::from(byte).to_string()
        }
        _ => format!("%{byte:02X}"),
    };
    path.bytes().map(escape).collect()
}

/// The term with the number of its file in the labels of blank nodes.
fn own(term: Term, file: usize) -> Term {
    let rename = |node: &BlankNode| BlankNode::new_unchecked(format!("f{file}{}", node.as_str()));
    match term {
        Term::BlankNode(node) => rename(&node).into(),
        Term::Triple(mut triple) => {
            if let NamedOrBlankNode::BlankNode(node) = &mut triple.subject {
                *node = rename(node);
            }
            triple.object = own(triple.object, file);
            triple.into()
        }
        term => term,
    }
}

/// Replaces the file in one step, unless it has this text already.
fn write(file: &Path, text: &str) -> io::Result<()> {
    if fs::read(file).is_ok_and(|old| old == text.as_bytes()) {
        return Ok(());
    }
    // Writes through a symbolic link instead of replacing it.
    let file = fs::canonicalize(file).unwrap_or_else(|_| file.to_owned());
    let mut name = file.file_name().ok_or(io::ErrorKind::InvalidInput)?.to_owned();
    name.push(format!(".{}.tmp", std::process::id()));
    let new = file.with_file_name(name);
    let result = fs::write(&new, text).and_then(|()| fs::rename(&new, &file));
    if result.is_err() {
        let _ = fs::remove_file(&new);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxrdf::{NamedNode, Triple};

    #[test]
    fn blank_nodes_in_triple_terms_belong_to_their_file_too() {
        let (a, b) = (BlankNode::new_unchecked("a"), BlankNode::new_unchecked("b"));
        let iri = NamedNode::new_unchecked("http://example.org/p");
        let inner = Triple::new(iri.clone(), iri.clone(), b);
        let term = own(Triple::new(a, iri, inner).into(), 3);
        let [p, inner] = ["<http://example.org/p>", "<http://example.org/p> <http://example.org/p> _:f3b"];
        assert_eq!(term.to_string(), format!("<<( _:f3a {p} <<( {inner} )>> )>>"));
    }
}
