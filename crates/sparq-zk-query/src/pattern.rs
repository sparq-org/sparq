//! Public XPath patterns for private strings. Lowering, code generation
//! and evaluation all compile the same terms to the same transition table.
mod dfa;
mod xpath;

use crate::{
    lexical::{constant, constants},
    plan::{Expr, Plan, TermOp},
    Error,
};
use oxrdf::{vocab::xsd, Literal, Term};
use std::{cell::RefCell, collections::VecDeque, rc::Rc};

const END: usize = 256;

fn capacity() -> Error {
    Error::Capacity("regular expression DFA".into())
}

struct Program {
    starts: [u32; END + 1],
    classes: [u32; END + 1],
    edges: Vec<Vec<u32>>,
    valid: bool,
}

impl Program {
    fn invalid() -> Self {
        Self {
            starts: [0; END + 1],
            classes: [0; END + 1],
            edges: vec![vec![0]],
            valid: false,
        }
    }

    fn source(&self) -> String {
        format!(
            "core::ops_pattern::Dfa {{ starts: {:?}, classes: {:?}, edges: {:?}, valid: {} }}",
            self.starts, self.classes, self.edges, self.valid
        )
    }

    // Mirror ops_pattern.nr, consuming the end marker exactly once.
    fn search(&self, text: &str) -> bool {
        let mut state = self.starts[END] as usize;
        let mut matched = false;
        for symbol in text.bytes().map(usize::from).chain([END]) {
            let edge = self.edges[state][self.classes[symbol] as usize];
            matched |= edge & 1 != 0;
            state = (edge >> 1) as usize;
        }
        matched
    }

    // Zero means no match, otherwise one plus the exclusive end. The
    // destination can report a later, higher-priority match for this start.
    fn ends(&self, text: &str) -> Vec<usize> {
        let bytes = text.as_bytes();
        let mut spans = vec![0; bytes.len() + 1];
        let mut tail = vec![0; self.edges.len()];
        let mut here = tail.clone();
        for i in (0..=bytes.len()).rev() {
            let symbol = bytes.get(i).map_or(END, |&b| b as usize);
            let column = self.classes[symbol] as usize;
            for (end, row) in here.iter_mut().zip(&self.edges) {
                let edge = row[column];
                let last = tail[(edge >> 1) as usize];
                *end = if last == 0 && edge & 1 != 0 {
                    i + 1
                } else {
                    last
                };
            }
            if text.is_char_boundary(i) {
                let previous = if i == 0 { END } else { bytes[i - 1] as usize };
                spans[i] = here[self.starts[previous] as usize];
            }
            std::mem::swap(&mut here, &mut tail);
        }
        spans
    }

    fn substitute(&self, text: &str, replacement: &str) -> String {
        let mut out = Vec::new();
        let mut last = 0;
        for (i, end) in self.ends(text).into_iter().enumerate() {
            if end > 0 && last <= i + 1 && end != last {
                out.extend_from_slice(replacement.as_bytes());
                last = end;
            }
            if i < text.len() && last <= i + 1 {
                out.push(text.as_bytes()[i]);
            }
        }
        String::from_utf8(out).expect("matches span whole characters")
    }
}

fn arguments_error() -> Error {
    Error::Unsupported("regular expression arguments".into())
}

// The gadget takes literal bytes. A capture would require submatch registers.
fn replacement_text(text: &str, quoted: bool) -> Result<Option<String>, Error> {
    if quoted {
        return Ok(Some(text.to_owned()));
    }
    let mut result = String::new();
    let mut chars = text.chars();
    let mut capture = false;
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(c @ ('\\' | '$')) => result.push(c),
                _ => return Ok(None),
            },
            '$' => match chars.next() {
                Some('0'..='9') => capture = true,
                _ => return Ok(None),
            },
            _ => result.push(c),
        }
    }
    if capture {
        return Err(arguments_error());
    }
    Ok(Some(result))
}

// A dynamic error is a valid plan. Only unsupported constructs and public
// limits refuse lowering, including when folding a constant or a VALUES row.
fn compile(op: TermOp, extra: &[&Term]) -> Result<(Program, String), Error> {
    let invalid = || Ok((Program::invalid(), String::new()));
    let mut text = Vec::new();
    for term in extra {
        let Term::Literal(l) = term else {
            return Err(Error::Unsupported("regular expression literal".into()));
        };
        if l.datatype() == xsd::STRING {
            text.push(l.value());
        }
    }
    if text.len() != extra.len() {
        return invalid();
    }
    let (pattern, replacement, flags) = match (op, text.as_slice()) {
        (TermOp::Regex, [p]) => (*p, "", ""),
        (TermOp::Regex, [p, f]) => (*p, "", *f),
        (TermOp::Replace, [p, r]) => (*p, *r, ""),
        (TermOp::Replace, [p, r, f]) => (*p, *r, *f),
        _ => return Err(arguments_error()),
    };
    let Some(hir) = xpath::parse(pattern, flags)? else {
        return invalid();
    };
    let Some(replacement) = replacement_text(replacement, flags.contains('q'))? else {
        return invalid();
    };
    let program = dfa::compile(&hir, op == TermOp::Regex)?;
    if op == TermOp::Replace && program.search("") {
        return invalid();
    }
    Ok((program, replacement))
}

pub(crate) fn check(op: TermOp, args: &[Term]) -> Result<(), Error> {
    compile(op, &args.iter().collect::<Vec<_>>()).map(drop)
}

// Keep the plan's width bound based on the original RDF spelling.
// Decoding replacement escapes can only shorten it.
pub(crate) fn replacement<'a>(extra: &[Expr], plan: &'a Plan) -> &'a str {
    let Term::Literal(l) = constant(&extra[1], plan) else {
        unreachable!("literal replacement")
    };
    l.value()
}

pub(crate) fn generate(op: TermOp, input: &str, extra: &[Expr], plan: &Plan) -> String {
    let (program, replacement) =
        compile(op, &constants(extra, plan)).expect("lowered regex arguments");
    let dfa = program.source();
    if op == TermOp::Regex {
        format!("core::ops_pattern::test_pattern({input}, {dfa})")
    } else {
        let mut bytes = replacement.as_bytes().to_vec();
        if bytes.is_empty() {
            bytes.push(0);
        }
        format!(
            "core::ops_pattern::replace({input}, {dfa}, {bytes:?}, {})",
            replacement.len()
        )
    }
}

/// A plan evaluates the same few public patterns once per row.
const CACHED_PROGRAMS: usize = 8;

struct Cached {
    op: TermOp,
    extra: Vec<Term>,
    program: Rc<(Program, String)>,
}

thread_local! {
    static PROGRAMS: RefCell<VecDeque<Cached>> = const { RefCell::new(VecDeque::new()) };
}

fn compiled(op: TermOp, extra: &[&Term]) -> Result<Rc<(Program, String)>, Error> {
    PROGRAMS.with_borrow_mut(|programs| {
        if let Some(hit) = programs
            .iter()
            .find(|c| c.op == op && c.extra.iter().eq(extra.iter().copied()))
        {
            return Ok(hit.program.clone());
        }
        let program = Rc::new(compile(op, extra)?);
        programs.truncate(CACHED_PROGRAMS - 1);
        programs.push_front(Cached {
            op,
            extra: extra.iter().copied().cloned().collect(),
            program: program.clone(),
        });
        Ok(program)
    })
}

pub(crate) fn evaluate(op: TermOp, input: &Term, extra: &[&Term]) -> Result<Option<Term>, Error> {
    let compiled = compiled(op, extra)?;
    let (program, replacement) = &*compiled;
    let Some(text) = crate::lexical::text_literal(input).filter(|_| program.valid) else {
        return Ok(None);
    };
    Ok(Some(if op == TermOp::Regex {
        Literal::from(program.search(text.value())).into()
    } else {
        let result = program.substitute(text.value(), replacement);
        crate::lexical::tagged(&result, text.language())
    }))
}

#[cfg(test)]
mod tests;
