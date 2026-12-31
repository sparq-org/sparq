//! The lines that the writer reads, and the statements that it makes of them.

use crate::schema::split;
use crate::Limits;
use oxrdf::vocab::xsd;
use oxrdf::{NamedNode, Term};
use sparq_nlq::guard::flatten_untrusted;
use sparq_pod_mirror::{Cited, Mirror, Passage};
use std::collections::BTreeSet;

/// One line that the writer could read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evidence {
    /// A solution of a query, or what a resource says about something.
    pub text: String,
    /// The resources that this comes from. There is none if the line is about data that is not
    /// there, as in a count of zero.
    pub sources: BTreeSet<NamedNode>,
}

/// A sentence of the answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    /// The words of a model. Show them as plain text, not as Markdown or HTML.
    pub text: String,
    /// The numbers of the lines in [`Reply::evidence`](crate::Reply::evidence) that the writer
    /// gave as its reason. The first line has the number 1.
    pub evidence: Vec<usize>,
}

/// At most `max` characters of `text`, in one line and without a code fence.
pub(crate) fn line(text: &str, max: usize) -> String {
    let mut line: String = text.chars().take(max).collect();
    if line.len() < text.len() {
        line.push('…');
    }
    flatten_untrusted(&line).into_owned()
}

fn value(term: &Term, max: usize) -> String {
    match term {
        Term::NamedNode(iri) => line(&iri.to_string(), max),
        Term::Literal(l) if l.language().is_some() || l.datatype() == xsd::STRING => {
            format!("\"{}\"", line(l.value(), max))
        }
        Term::Literal(l) => line(l.value(), max),
        Term::BlankNode(_) => "(something without a name)".into(),
        term => line(&term.to_string(), max),
    }
}

/// The solutions as lines, and how many are left out.
pub(crate) fn of_query(found: Cited, limits: &Limits) -> (Vec<Evidence>, usize) {
    let more = found.rows.len().saturating_sub(limits.lines);
    let rows = found.rows.into_iter().take(limits.lines).map(|row| {
        let values = found
            .vars
            .iter()
            .zip(&row.values)
            .filter_map(|(name, term)| {
                let value = value(term.as_ref()?, limits.characters);
                Some(format!("{}: {value}", line(name, limits.characters)))
            });
        Evidence {
            text: line(
                &values.collect::<Vec<_>>().join("; "),
                2 * limits.characters,
            ),
            sources: row.sources,
        }
    });
    (rows.collect(), more)
}

/// What the resource of a passage says about its subject.
pub(crate) fn of_passage(mirror: &Mirror, passage: &Passage, limits: &Limits) -> Evidence {
    let about = mirror.about(passage);
    let about = about.iter().map(|(property, term)| {
        let (_, name) = split(property.as_str());
        let name = if name.is_empty() {
            property.as_str()
        } else {
            name
        };
        let name = line(name, limits.characters);
        format!("{name}: {}", value(term, limits.characters))
    });
    let about = about.collect::<Vec<_>>().join("; ");
    let subject = line(&passage.subject.to_string(), limits.characters);
    Evidence {
        text: line(&format!("{subject} {about}"), 2 * limits.characters),
        sources: [passage.resource.clone()].into(),
    }
}

/// The sentences of the writer that name their evidence, and how many others there are.
pub(crate) fn statements(reply: &str, evidence: &[Evidence]) -> (Vec<Statement>, usize) {
    let lines = reply.lines().map(str::trim).filter(|line| !line.is_empty());
    let lines: Vec<_> = lines.collect();
    if lines == ["NONE"] {
        return (Vec::new(), 0);
    }
    let all = lines.len();
    let statements = lines
        .into_iter()
        .filter_map(|line| statement(line, evidence));
    let statements: Vec<_> = statements.collect();
    let others = all - statements.len();
    (statements, others)
}

fn statement(line: &str, evidence: &[Evidence]) -> Option<Statement> {
    let mut text = String::new();
    let mut cited = Vec::new();
    let mut rest = line;
    while let Some((before, after)) = rest.split_once('[') {
        text += before;
        let numbers = after.split_once(']').and_then(|(inside, after)| {
            let numbers = inside.split(',').map(|n| n.trim().parse::<usize>());
            Some((numbers.collect::<Result<Vec<_>, _>>().ok()?, after))
        });
        match numbers {
            Some((numbers, after)) => {
                cited.extend(numbers);
                text.truncate(text.trim_end().len());
                rest = after;
            }
            None => {
                text.push('[');
                rest = after;
            }
        }
    }
    text += rest;
    cited.sort_unstable();
    cited.dedup();
    let known = cited.iter().all(|n| (1..=evidence.len()).contains(n));
    let text = flatten_untrusted(text.trim()).into_owned();
    if !known || cited.is_empty() || text.is_empty() {
        return None;
    }
    // An address that is not in the evidence could carry what the writer has read to someone.
    let mut words = text.split(|c: char| c.is_whitespace() || "<>()[]\"'`".contains(c));
    let quoted = words.all(|word| {
        let word = word.trim_end_matches(['.', ',', ';', ':', '!', '?']);
        !word.contains("//") || cited.iter().any(|n| evidence[n - 1].text.contains(word))
    });
    quoted.then_some(Statement {
        text,
        evidence: cited,
    })
}
