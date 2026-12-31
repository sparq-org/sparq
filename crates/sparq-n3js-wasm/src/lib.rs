//! The parser behind `packages/n3-compat`, a JavaScript package with the API of N3.js.
//!
//! It is a port of the lexer and the parser of N3.js (MIT licence, see `LICENSE-N3.js`), so that
//! documents give the same quads, errors and tokens. JavaScript writes the document into the
//! memory of this module, and reads numbered terms and quads of these numbers from it.
#![forbid(unsafe_code)]

mod chars;
mod grammar;
mod iri;
mod lexer;
mod terms;

use chars::utf16_length;
use grammar::{Event, Grammar, State};
use lexer::{Lexer, Plain, Step, Type, View};
use wasm_bindgen::prelude::*;

/// The input ended before the document did.
const WAIT: u32 = 0;
/// There is a batch of results, and more to do.
const MORE: u32 = 1;
const DONE: u32 = 2;
/// No token starts at the current place.
const FAIL: u32 = 3;

/// Reads one document at a time.
#[wasm_bindgen]
pub struct Reader {
    lexer: Lexer,
    grammar: Grammar,
    /// Type, line, start, end, last line, flags, the ends of the value and prefix in `text`, and
    /// how many quads and events there are after it.
    tokens: Vec<u32>,
    text: Vec<u8>,
    places: [u32; 18],
}

impl Default for Reader {
    fn default() -> Self {
        Self::new()
    }
}

impl Reader {
    fn push(&mut self, token: lexer::Token, (value, prefix): &(Vec<u8>, Vec<u8>)) -> u32 {
        let (start, end) = self.lexer.columns(&token);
        // JavaScript counts the text in UTF-16 code units.
        let before = match self.tokens.len() {
            0 => 0,
            length => self.tokens[length - 3],
        };
        let value_end = before + utf16_length(value) as u32;
        self.text.extend_from_slice(value);
        self.text.extend_from_slice(prefix);
        self.tokens.extend_from_slice(&[
            token.ty as u32,
            token.line,
            start,
            end,
            token.last.map_or(0, |(line, _)| line),
            u32::from(token.triple_quoted),
            value_end,
            value_end + utf16_length(prefix) as u32,
            0,
            0,
        ]);
        end
    }
}

fn place<T>(list: &[T]) -> [u32; 2] {
    [list.as_ptr() as usize as u32, list.len() as u32]
}

#[wasm_bindgen]
impl Reader {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Reader {
        Reader {
            lexer: Lexer::new(),
            grammar: Grammar::new(),
            tokens: Vec::new(),
            text: Vec::new(),
            places: [0; 18],
        }
    }

    /// Starts a document. The flags are in the order of `flag` below, the names of the
    /// directives have spaces between them.
    pub fn start(
        &mut self,
        flags: u32,
        max_depth: u32,
        base: &str,
        blank_prefix: &str,
        version: &str,
        directives: &str,
    ) {
        let flag = |bit: u32| flags >> bit & 1 != 0;
        let directives: Vec<Vec<u8>> = directives
            .split_ascii_whitespace()
            .map(|name| name.as_bytes().to_vec())
            .collect();
        self.lexer.reset(lexer::Options {
            line_mode: flag(0),
            n3: flag(1),
            implied_by: flag(2),
            comments: flag(3),
            directives: directives.clone(),
        });
        self.grammar.reset(
            grammar::Options {
                line_mode: flag(0),
                n3: flag(1),
                named_graphs: flag(4),
                quads: flag(5),
                implicit_empty_prefix: flag(6),
                empty_formula_as_true: flag(7),
                explicit_quantifiers: flag(8),
                formula_scoped_blanks: flag(9),
                any_version: flag(10),
                keep_case: flag(11),
                max_depth,
            },
            base,
            blank_prefix,
            version,
            directives,
        );
        self.tokens.clear();
        self.text.clear();
    }

    /// Where to write `length` more bytes of the document, which `feed` then takes.
    pub fn room(&mut self, length: u32) -> u32 {
        self.lexer.room(length as usize).as_ptr() as usize as u32
    }

    pub fn feed(&mut self, length: u32, finished: bool) {
        self.lexer.feed(length as usize, finished);
    }

    /// Reads on until there are `limit` quads, or no more input. With `observe`, it also puts
    /// the tokens where `lex` puts them.
    pub fn run(&mut self, limit: u32, observe: bool) -> u32 {
        let limit = limit as usize * 4;
        self.tokens.clear();
        self.text.clear();
        while self.grammar.state != State::Done {
            if self.grammar.quads.len() >= limit || self.tokens.len() >= limit * 2 {
                return MORE;
            }
            match self.lexer.next() {
                Step::Token => {
                    if observe {
                        let end = self.push(self.lexer.token, &self.lexer.view().owned());
                        self.lexer.pass(end);
                    }
                    let token = self.lexer.view();
                    if token.ty == Type::Comment {
                        self.grammar.event(Event::Comment, 0, token.value);
                    } else {
                        self.grammar.step(&token);
                    }
                    if let Some([.., quads, events]) = self.tokens.last_chunk_mut::<2>() {
                        *quads = self.grammar.quads.len() as u32;
                        *events = self.grammar.events.len() as u32;
                    }
                }
                Step::Wait => return WAIT,
                Step::Fail => {
                    self.grammar
                        .event(Event::Unexpected, 0, self.lexer.unexpected());
                    self.grammar.state = State::Done;
                }
            }
        }
        DONE
    }

    /// Reads up to `limit` tokens without looking at their grammar.
    pub fn lex(&mut self, limit: u32) -> u32 {
        self.tokens.clear();
        self.text.clear();
        for _ in 0..limit {
            match self.lexer.next() {
                Step::Token => {
                    let token = self.lexer.token;
                    let end = self.push(token, &self.lexer.view().owned());
                    self.lexer.pass(end);
                    if token.ty == Type::Eof {
                        return DONE;
                    }
                }
                Step::Wait => return WAIT,
                Step::Fail => {
                    self.text.extend_from_slice(self.lexer.unexpected());
                    return FAIL;
                }
            }
        }
        MORE
    }

    /// Puts the current token and the one before it, if there is one, where `lex` puts tokens.
    pub fn context(&mut self) {
        self.tokens.clear();
        self.text.clear();
        self.push(self.lexer.token, &self.lexer.view().owned());
        if let Some(previous) = self.lexer.previous {
            if let Some(view) = self.lexer.previous_view().map(|view| view.owned()) {
                self.push(previous, &view);
            }
        }
    }

    /// The line where the lexer is.
    pub fn line(&self) -> u32 {
        self.lexer.line
    }

    /// Reads a token from another lexer. True if the document goes on.
    pub fn read(&mut self, ty: u8, value: &str, prefix: &str, triple_quoted: bool) -> bool {
        let ty = Type::from_number(ty);
        self.grammar.step(&View {
            ty,
            value: value.as_bytes(),
            prefix: prefix.as_bytes(),
            // Which datatype it is matters only to the lexer.
            plain: if ty == Type::Literal && !prefix.is_empty() {
                Plain::Integer
            } else {
                Plain::None
            },
            triple_quoted,
        });
        self.grammar.state != State::Done
    }

    /// Where the results are: the address and length of each list. Valid until the next call.
    pub fn places(&mut self) -> u32 {
        let Grammar {
            terms,
            quads,
            events,
            event_text,
            ..
        } = &self.grammar;
        let lists = [
            place(quads),
            place(events),
            place(event_text),
            place(&terms.text),
            place(&terms.kinds),
            place(&terms.ends16),
            place(&terms.triples),
            place(&self.tokens),
            place(&self.text),
        ];
        for (at, value) in lists.into_iter().flatten().enumerate() {
            self.places[at] = value;
        }
        self.places.as_ptr() as usize as u32
    }

    /// Forgets the quads and events that JavaScript has read.
    pub fn take(&mut self) {
        self.grammar.take();
    }

    /// Starts a new table of terms with those of the statements that are open. The result has
    /// the old numbers of the terms in the new table.
    pub fn recycle(&mut self) -> Vec<u32> {
        self.grammar.recycle()
    }

    /// The base IRI, which declarations in the document change.
    pub fn base(&self) -> String {
        String::from_utf8_lossy(&self.grammar.base.iri).into_owned()
    }
}

/// The names of the types of tokens in the order of their numbers, with spaces between them.
#[wasm_bindgen]
pub fn token_types() -> String {
    Type::names()
}

#[cfg(test)]
mod tests;
