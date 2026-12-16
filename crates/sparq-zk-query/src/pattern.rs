//! Public regex compilation for private strings. An anchored leftmost-first
//! automaton determines the end of a match at every UTF-8 boundary. This
//! also supplies the non-overlapping spans used by REPLACE.
use crate::{
    lexical::constant,
    plan::{Expr, Plan, TermOp},
};
use oxrdf::{Literal, Term};
use regex::Regex;
use regex_automata::{
    dfa::{dense, Automaton, StartKind},
    util::primitives::StateID,
    Anchored, Input,
};

struct Arguments<'a> {
    regex: Option<Regex>,
    replacement: &'a str,
}

fn arguments<'a>(op: TermOp, args: &[&'a str]) -> Option<Arguments<'a>> {
    let replace = op == TermOp::Replace;
    let (&pattern, rest) = args.split_first()?;
    let (replacement, flags) = if replace {
        let (&replacement, flags) = rest.split_first()?;
        // Capturing substitutions need submatch registers. A literal
        // replacement needs just the full match span.
        if replacement.contains('$') {
            return None;
        }
        (replacement, flags)
    } else {
        ("", rest)
    };
    let flags = match flags {
        [] => "",
        [f] => f,
        _ => return None,
    };
    let regex = if flags
        .chars()
        .all(|c| matches!(c, 'i' | 's' | 'm' | 'x' | 'q'))
    {
        let quoted = flags.contains('q');
        let mut options = String::new();
        for flag in ['i', 's', 'm', 'x'] {
            if (!quoted || flag == 'i') && flags.contains(flag) {
                options.push(flag);
            }
        }
        let mut source = if options.is_empty() {
            String::new()
        } else {
            format!("(?{options})")
        };
        if quoted {
            source.push_str(&regex::escape(pattern));
        } else {
            source.push_str(pattern);
        }
        Regex::new(&source).ok()
    } else {
        None
    };
    Some(Arguments { regex, replacement })
}

struct Program {
    starts: Vec<u32>,
    classes: Vec<u32>,
    edges: Vec<Vec<u32>>,
    valid: bool,
}

impl Program {
    fn compile(regex: Option<&Regex>) -> Option<Self> {
        let Some(regex) = regex else {
            // An ill-formed public pattern is an expression error in each row.
            return Some(Self {
                starts: vec![0; 257],
                classes: vec![0; 257],
                edges: vec![vec![0]],
                valid: false,
            });
        };
        let dfa = dense::Builder::new()
            .configure(dense::Config::new().start_kind(StartKind::Anchored))
            .build(regex.as_str())
            .ok()?;
        let mut states = Vec::new();
        let mut ids = std::collections::HashMap::new();
        let mut index = |id: StateID, states: &mut Vec<StateID>| {
            *ids.entry(id).or_insert_with(|| {
                states.push(id);
                (states.len() - 1) as u32
            })
        };
        // The last symbol is the boundary. Other starting states account
        // for assertions whose result depends on the preceding byte.
        let mut starts = Vec::new();
        let mut classes = Vec::new();
        let mut representatives = vec![256u32; dfa.alphabet_len()];
        for byte in 0..=256u32 {
            let input = [byte as u8];
            let offset = usize::from(byte < 256);
            let input = Input::new(&input).range(offset..).anchored(Anchored::Yes);
            starts.push(index(dfa.start_state_forward(&input).ok()?, &mut states));
            let class = if byte == 256 {
                representatives.len() - 1
            } else {
                dfa.byte_classes().get(byte as u8) as usize
            };
            classes.push(class as u32);
            representatives[class] = byte;
        }
        let mut edges = Vec::new();
        while edges.len() < states.len() {
            let from = states[edges.len()];
            let mut row = Vec::new();
            for &byte in &representatives {
                let to = if byte == 256 {
                    dfa.next_eoi_state(from)
                } else {
                    dfa.next_state(from, byte as u8)
                };
                if dfa.is_quit_state(to) {
                    return None;
                }
                let id = index(to, &mut states);
                row.push(id.checked_mul(2)? + u32::from(dfa.is_match_state(to)));
            }
            edges.push(row);
        }
        Some(Self {
            starts,
            classes,
            edges,
            valid: true,
        })
    }

    fn source(&self) -> String {
        format!(
            "core::ops_pattern::Dfa {{ starts: {:?}, classes: {:?}, edges: {:?}, valid: {} }}",
            self.starts, self.classes, self.edges, self.valid
        )
    }

    fn commitment(&self) -> Term {
        let hash = blake3::hash(self.source().as_bytes());
        Literal::new_simple_literal(hash.to_hex().as_str()).into()
    }
}

pub(crate) fn bind(op: TermOp, args: &[Term]) -> Option<Term> {
    let text = args
        .iter()
        .map(|term| match term {
            Term::Literal(l) => Some(l.value()),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    let args = arguments(op, &text)?;
    Some(Program::compile(args.regex.as_ref())?.commitment())
}

fn fixed<'a>(op: TermOp, extra: &[Expr], plan: &'a Plan) -> Arguments<'a> {
    let text = extra[..extra.len() - 1]
        .iter()
        .map(|arg| {
            let Term::Literal(l) = constant(arg, plan) else {
                unreachable!("literal regex operand")
            };
            l.value()
        })
        .collect::<Vec<_>>();
    arguments(op, &text).expect("lowered regex arguments")
}

pub(crate) fn replacement<'a>(extra: &[Expr], plan: &'a Plan) -> &'a str {
    let Term::Literal(l) = constant(&extra[1], plan) else {
        unreachable!("literal replacement")
    };
    l.value()
}

pub(crate) fn generate(op: TermOp, input: &str, extra: &[Expr], plan: &Plan) -> String {
    let args = fixed(op, extra, plan);
    let program = Program::compile(args.regex.as_ref()).expect("lowered regex DFA");
    assert_eq!(constant(extra.last().unwrap(), plan), &program.commitment());
    let dfa = program.source();
    if op == TermOp::Regex {
        format!("core::ops_pattern::test_pattern({input}, {dfa})")
    } else {
        let mut bytes = args.replacement.as_bytes().to_vec();
        if bytes.is_empty() {
            bytes.push(0);
        }
        format!(
            "core::ops_pattern::replace({input}, {dfa}, {bytes:?}, {})",
            args.replacement.len()
        )
    }
}

pub(crate) fn evaluate(op: TermOp, input: &Term, extra: &[Expr], plan: &Plan) -> Option<Term> {
    let text = crate::lexical::text_literal(input)?;
    let args = fixed(op, extra, plan);
    let regex = args.regex?;
    if op == TermOp::Regex {
        Some(Literal::from(regex.is_match(text.value())).into())
    } else {
        let result = regex.replace_all(text.value(), args.replacement);
        Some(crate::lexical::tagged(&result, text.language()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Check the complete suffix recurrence, including the one-byte delay
    // of Rust's DFA and context-sensitive start states, against find_at.
    #[test]
    fn public_automata_have_engine_match_ends() {
        for (expr, flags) in [
            ("^a", ""),
            ("a+", "i"),
            ("^.*$", "m"),
            ("a|aa", ""),
            ("aa|a", ""),
            ("\\d+?", ""),
            ("a?b*", ""),
            ("(ab|c)*", ""),
            ("a.b", "q"),
            ("κ", "i"),
            ("", ""),
        ] {
            let args = arguments(TermOp::Regex, &[expr, flags]).unwrap();
            let re = args.regex.unwrap();
            let dfa = Program::compile(Some(&re)).unwrap();
            for input in ["aaac123\nab", "ab\nx", "Κρκ", "", "a.b", "０１２3"] {
                let bytes = input.as_bytes();
                let mut rest = vec![None; dfa.edges.len()];
                for pos in (0..=bytes.len()).rev() {
                    let symbol = bytes.get(pos).map_or(256, |b| *b as usize);
                    let class = dfa.classes[symbol] as usize;
                    rest = dfa
                        .edges
                        .iter()
                        .map(|row| {
                            let edge = row[class];
                            rest[(edge >> 1) as usize].or((edge & 1 == 1).then_some(pos))
                        })
                        .collect();
                    if input.is_char_boundary(pos) {
                        let prev = if pos == 0 {
                            256
                        } else {
                            bytes[pos - 1] as usize
                        };
                        let found = rest[dfa.starts[prev] as usize];
                        let expected = re
                            .find_at(input, pos)
                            .filter(|m| m.start() == pos)
                            .map(|m| m.end());
                        assert_eq!(found, expected, "{expr} on {input:?} at {pos}");
                    }
                }
            }
        }
    }
}
