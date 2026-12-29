//! Parse the actual output, including each timed document and HTTP response.

use oxrdf::{BlankNode, NamedOrBlankNode, Term, Triple};
use oxrdfio::{RdfFormat, RdfParser};
use sparesults::{QueryResultsFormat, QueryResultsParser, SliceQueryResultsParserOutput};
use sparq_engine::QueryResult;
use std::collections::HashMap;
use std::io::Write;
use std::process::{Command, Stdio};

pub type Check = Result<(), Box<dyn std::error::Error>>;

// A single bijection for the whole document catches both split and merged nodes.
#[derive(Default)]
struct Blanks {
    forward: HashMap<BlankNode, BlankNode>,
    reverse: HashMap<BlankNode, BlankNode>,
}

impl Blanks {
    fn blank(&mut self, a: &BlankNode, b: &BlankNode) -> bool {
        self.forward.entry(a.clone()).or_insert_with(|| b.clone()) == b
            && self.reverse.entry(b.clone()).or_insert_with(|| a.clone()) == a
    }

    fn term(&mut self, a: &Term, b: &Term) -> bool {
        match (a, b) {
            (Term::BlankNode(a), Term::BlankNode(b)) => self.blank(a, b),
            (Term::Triple(a), Term::Triple(b)) => self.triple(a, b),
            _ => a == b,
        }
    }

    fn triple(&mut self, a: &Triple, b: &Triple) -> bool {
        let subject = match (&a.subject, &b.subject) {
            (NamedOrBlankNode::BlankNode(a), NamedOrBlankNode::BlankNode(b)) => self.blank(a, b),
            (a, b) => a == b,
        };
        subject && a.predicate == b.predicate && self.term(&a.object, &b.object)
    }
}

pub fn select(source: &QueryResult, format: QueryResultsFormat, doc: &[u8]) -> Check {
    if format == QueryResultsFormat::Csv {
        return csv(source, doc);
    }
    let SliceQueryResultsParserOutput::Solutions(mut rows) =
        QueryResultsParser::from_format(format).for_slice(doc)?
    else {
        return Err("expected SELECT solutions".into());
    };
    if rows.variables() != source.vars {
        return Err("wrong SELECT variables or column order".into());
    }
    let mut blanks = Blanks::default();
    for (i, expected) in source.rows.iter().enumerate() {
        let row = rows.next().ok_or("missing SELECT row")??;
        if row.len() != expected.len() {
            return Err("wrong SELECT row width".into());
        }
        for (col, (a, b)) in expected.iter().zip(row.values()).enumerate() {
            let equal = match (a, b) {
                (Some(a), Some(b)) => blanks.term(a, b),
                _ => a == b,
            };
            if !equal {
                return Err(
                    format!("{format:?} row {i}, column {col}: expected {a:?}, got {b:?}").into(),
                );
            }
        }
    }
    if rows.next().is_some() {
        return Err("extra SELECT row or trailing parse error".into());
    }
    Ok(())
}

// sparesults rejects lossy CSV. Use the standard library's CSV reader, keeping
// embedded newlines intact. Read the entire input before writing to the pipe.
fn csv(source: &QueryResult, doc: &[u8]) -> Check {
    let mut reader = Command::new("python3")
        .args([
            "-I",
            "-c",
            r#"
import csv, io, json, sys
text = sys.stdin.buffer.read().decode('utf-8')
json.dump(list(csv.reader(io.StringIO(text, newline=''), strict=True)), sys.stdout)
"#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    reader.stdin.take().unwrap().write_all(doc)?;
    let out = reader.wait_with_output()?;
    if !out.status.success() {
        return Err("CSV reader failed".into());
    }
    let records: Vec<Vec<String>> = serde_json::from_slice(&out.stdout)?;
    let (header, rows) = records.split_first().ok_or("missing CSV header")?;
    if header.iter().ne(source.vars.iter().map(|v| v.as_str())) {
        return Err("wrong CSV header".into());
    }
    if rows.len() != source.rows.len() {
        return Err("wrong CSV row count".into());
    }
    let mut blanks = Blanks::default();
    for (i, (expected, row)) in source.rows.iter().zip(rows).enumerate() {
        if row.len() != expected.len() {
            return Err("wrong CSV row width".into());
        }
        for (col, (term, field)) in expected.iter().zip(row).enumerate() {
            let equal = match term {
                None => field.is_empty(),
                Some(Term::NamedNode(iri)) => field == iri.as_str(),
                Some(Term::Literal(lit)) => field == lit.value(),
                Some(Term::BlankNode(a)) => {
                    let label = field.strip_prefix("_:").ok_or("expected CSV blank node")?;
                    blanks.blank(a, &BlankNode::new(label)?)
                }
                Some(Term::Triple(_)) => return Err("no triple terms in the CSV fixture".into()),
            };
            if !equal {
                return Err(format!("wrong CSV field at row {i}, column {col}").into());
            }
        }
    }
    Ok(())
}

pub fn graph(source: &[Triple], format: RdfFormat, doc: &[u8]) -> Check {
    let mut triples = RdfParser::from_format(format)
        .without_named_graphs()
        .for_slice(doc);
    let mut blanks = Blanks::default();
    for (i, expected) in source.iter().enumerate() {
        let got = Triple::from(triples.next().ok_or("missing CONSTRUCT triple")??);
        if !blanks.triple(expected, &got) {
            return Err(format!("{format:?} triple {i}: expected {expected}, got {got}").into());
        }
    }
    if triples.next().is_some() {
        return Err("extra CONSTRUCT triple or trailing parse error".into());
    }
    Ok(())
}
