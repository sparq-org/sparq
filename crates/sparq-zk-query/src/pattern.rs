//! Public regex compilation for private strings. REGEX scans once with
//! an unanchored DFA. REPLACE needs leftmost-first endpoints at each
//! character boundary and uses an anchored automaton.
use crate::{
    lexical::{constant, constants},
    plan::{Expr, Plan, TermOp},
    Error,
};
use oxrdf::{Literal, Term};
use regex::Regex;
use regex_automata::{
    dfa::{dense, Automaton, StartKind},
    util::primitives::StateID,
    Anchored, Input,
};

struct Arguments<'a> {
    /// Absent if every row is an error.
    regex: Option<Regex>,
    replacement: &'a str,
}

fn arguments<'a>(op: TermOp, args: &[&'a str]) -> Option<Arguments<'a>> {
    let replace = op == TermOp::Replace;
    let (&pattern, rest) = args.split_first()?;
    let (replacement, flags) = if replace {
        let (&replacement, flags) = rest.split_first()?;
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
        // REPLACE is an error for a pattern that matches the empty string.
        let usable = |r: &Regex| !(replace && r.is_match(""));
        Regex::new(&source).ok().filter(usable)
    } else {
        None
    };
    Some(Arguments { regex, replacement })
}

// Public limits on the reachable transition table. Also limit the
// intermediate dense builder, including its determinization work space.
const MAX_STATES: usize = 4096;
const MAX_EDGES: usize = 1 << 18;

fn capacity() -> Error {
    Error::Capacity("regular expression DFA".into())
}

struct Program {
    starts: Vec<u32>,
    classes: Vec<u32>,
    edges: Vec<Vec<u32>>,
    valid: bool,
}

impl Program {
    fn compile(op: TermOp, regex: Option<&Regex>) -> Result<Self, Error> {
        let Some(regex) = regex else {
            // A public pattern without a meaning is an error in each row.
            return Ok(Self {
                starts: vec![0; 257],
                classes: vec![0; 257],
                edges: vec![vec![0]],
                valid: false,
            });
        };
        let search = op == TermOp::Regex;
        let kind = if search {
            StartKind::Unanchored
        } else {
            StartKind::Anchored
        };
        let dfa = dense::Builder::new()
            .configure(
                dense::Config::new()
                    .start_kind(kind)
                    .dfa_size_limit(Some(8 * MAX_EDGES))
                    .determinize_size_limit(Some(32 * MAX_EDGES)),
            )
            .build(regex.as_str())
            .map_err(|e| {
                if e.is_size_limit_exceeded() {
                    capacity()
                } else {
                    Error::Unsupported("regular expression DFA".into())
                }
            })?;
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
            let offset = usize::from(!search && byte < 256);
            let input = Input::new(&input).range(offset..).anchored(if search {
                Anchored::No
            } else {
                Anchored::Yes
            });
            let start = dfa
                .start_state_forward(&input)
                .map_err(|_| Error::Unsupported("regular expression start".into()))?;
            starts.push(index(start, &mut states));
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
            if states.len() > MAX_STATES || states.len() > MAX_EDGES / representatives.len() {
                return Err(capacity());
            }
            let from = states[edges.len()];
            let mut row = Vec::new();
            for &byte in &representatives {
                let to = if byte == 256 {
                    dfa.next_eoi_state(from)
                } else {
                    dfa.next_state(from, byte as u8)
                };
                if dfa.is_quit_state(to) {
                    return Err(Error::Unsupported("regular expression quit state".into()));
                }
                let id = index(to, &mut states);
                row.push(id * 2 + u32::from(dfa.is_match_state(to)));
            }
            edges.push(row);
        }
        Ok(Self {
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
}

/// Refuse a pattern whose automaton is not supported. The plan holds the
/// pattern and the flags as folded terms, and [`generate`] writes the automaton
/// of those terms into the program as constants.
pub(crate) fn check(op: TermOp, args: &[Term]) -> Result<(), Error> {
    let args: Vec<_> = args.iter().collect();
    let text =
        texts(&args).ok_or_else(|| Error::Unsupported("regular expression literal".into()))?;
    let args = arguments(op, &text)
        // Capturing substitutions need submatch registers. A literal
        // replacement needs just the full match span.
        .filter(|args| !args.replacement.contains('$'))
        .ok_or_else(|| Error::Unsupported("regular expression arguments".into()))?;
    Program::compile(op, args.regex.as_ref()).map(drop)
}

fn texts<'a>(args: &[&'a Term]) -> Option<Vec<&'a str>> {
    let text = |term: &&'a Term| match term {
        Term::Literal(l) => Some(l.value()),
        _ => None,
    };
    args.iter().map(text).collect()
}

fn fixed<'a>(op: TermOp, extra: &[Expr], plan: &'a Plan) -> Arguments<'a> {
    let text = texts(&constants(extra, plan)).expect("literal regex operand");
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
    let program = Program::compile(op, args.regex.as_ref()).expect("lowered regex DFA");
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

pub(crate) fn evaluate(op: TermOp, input: &Term, extra: &[&Term]) -> Option<Term> {
    let text = crate::lexical::text_literal(input)?;
    let args = arguments(op, &texts(extra)?)?;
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
            let dfa = Program::compile(TermOp::Replace, Some(&re)).unwrap();
            let search = Program::compile(TermOp::Regex, Some(&re)).unwrap();
            for input in ["aaac123\nab", "ab\nx", "Κρκ", "", "a.b", "０１２3"] {
                let bytes = input.as_bytes();
                let mut state = search.starts[256] as usize;
                let mut matched = false;
                for symbol in bytes.iter().map(|&b| b as usize).chain([256]) {
                    let edge = search.edges[state][search.classes[symbol] as usize];
                    matched |= edge & 1 == 1;
                    state = (edge >> 1) as usize;
                }
                assert_eq!(matched, re.is_match(input), "{expr} on {input:?}");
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

    #[test]
    fn determinization_refuses_exponential_public_patterns() {
        let bounds = crate::capacity::Bounds {
            credentials: 1,
            quads_per_credential: 4,
            rows_per_table: 2,
        };
        for call in [
            r#"REGEX(?x, "[01]*1[01]{18}")"#,
            r#"REPLACE(?x, "[01]*1[01]{18}", "r")"#,
        ] {
            let query = format!("SELECT ({call} AS ?y) {{ ?s <urn:p> ?x }}");
            assert_eq!(crate::lower::lower(&query, bounds).unwrap_err(), capacity());
        }
    }
}
