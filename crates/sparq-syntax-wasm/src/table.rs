//! The result of reading a document, in the few arrays that JavaScript takes over.

use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::{is_inline, Dict, Id, TermParts, INLINE_BASE};
use wasm_bindgen::prelude::*;

/// What the low three bits of a word in [`Table::terms`] say. The rest of the word depends on it.
pub mod kind {
    /// The term's text is its IRI.
    pub const IRI: u32 = 0;
    /// The text is the label, without `_:`.
    pub const BLANK: u32 = 1;
    /// The text is the value; the rest of the word is the text with the datatype's IRI.
    pub const TYPED: u32 = 2;
    /// The text is the value; the rest of the word is the text with the language tag.
    pub const TAGGED: u32 = 3;
    /// No text; the rest of the word is the place in [`super::Table::lists`] of the number of
    /// members, which the members follow.
    pub const LIST: u32 = 4;
    /// An `xsd:double` written without quotes. The text is what was written, which JavaScript
    /// turns into the form that it prints itself.
    pub const DOUBLE: u32 = 5;
}

/// The datatype under which the reader keeps a double written without quotes. It is no IRI, so no
/// document can name it.
pub(crate) const WRITTEN_DOUBLE: &str = "\u{0}double";

/// The terms and statements of a document.
///
/// Texts are numbered: the first ones belong to the terms, in the order of [`Table::terms`], and
/// the others are datatypes, language tags, and the names and IRIs of the prefixes.
#[wasm_bindgen]
#[derive(Debug, Default)]
pub struct Table {
    texts: String,
    ends: Vec<u32>,
    terms: Vec<u32>,
    lists: Vec<u32>,
    statements: Vec<u32>,
    prefixes: Vec<u32>,
}

#[wasm_bindgen]
impl Table {
    /// All texts, one after the other.
    #[wasm_bindgen(getter)]
    pub fn texts(&self) -> String {
        self.texts.clone()
    }

    /// Where each text ends in [`Self::texts`], counted in UTF-16 units as JavaScript does.
    #[wasm_bindgen(getter)]
    pub fn ends(&self) -> Vec<u32> {
        self.ends.clone()
    }

    /// One word for each term. Its low three bits say what it is (`kind` in `src/table.rs`), and
    /// what the rest means depends on that.
    #[wasm_bindgen(getter)]
    pub fn terms(&self) -> Vec<u32> {
        self.terms.clone()
    }

    /// For each list the number of its members, and then the members. A list stands after the
    /// lists inside it.
    #[wasm_bindgen(getter)]
    pub fn lists(&self) -> Vec<u32> {
        self.lists.clone()
    }

    /// Subject, predicate and object of each statement. No statement stands here twice.
    #[wasm_bindgen(getter)]
    pub fn statements(&self) -> Vec<u32> {
        self.statements.clone()
    }

    /// The texts with the name and the IRI of each prefix declared, in the order of the document.
    #[wasm_bindgen(getter)]
    pub fn prefixes(&self) -> Vec<u32> {
        self.prefixes.clone()
    }
}

/// A list as the reader kept it: the node that stands for it, and its members.
pub(crate) type List = (Id, Vec<Id>);

impl Table {
    pub(crate) fn new(
        dict: &Dict,
        statements: &[[Id; 3]],
        lists: &[List],
        prefixes: &[(String, String)],
    ) -> Table {
        let mut out = Table::default();
        // The numbers of the terms, in the order in which statements and lists name them.
        let mut order: Vec<Id> = Vec::new();
        let mut numbers: FxHashMap<Id, u32> = FxHashMap::default();
        let mut number = |id: Id| {
            *numbers.entry(id).or_insert_with(|| {
                order.push(id);
                order.len() as u32 - 1
            })
        };
        // The offset of each list, by the node that stands for it.
        let mut offsets: FxHashMap<Id, u32> = FxHashMap::default();
        for (node, items) in lists {
            offsets.insert(*node, out.lists.len() as u32);
            out.lists.push(items.len() as u32);
            out.lists.extend(items.iter().map(|&item| number(item)));
        }
        let mut seen: FxHashSet<[Id; 3]> =
            FxHashSet::with_capacity_and_hasher(statements.len(), Default::default());
        out.statements.reserve(statements.len() * 3);
        for statement in statements {
            if seen.insert(*statement) {
                out.statements
                    .extend(statement.iter().map(|&id| number(id)));
            }
        }

        let mut texts = Texts::default();
        let mut later: Vec<&str> = Vec::new();
        let mut extra: FxHashMap<&str, u32> = FxHashMap::default();
        let first = order.len() as u32;
        let mut other = |text| {
            *extra.entry(text).or_insert_with(|| {
                later.push(text);
                first + later.len() as u32 - 1
            })
        };
        for &id in &order {
            let word = if let Some(&offset) = offsets.get(&id) {
                texts.push(&[""]);
                kind::LIST | offset << 3
            } else if is_inline(id) {
                texts.push(&[&(id - INLINE_BASE).to_string()]);
                kind::TYPED | other("http://www.w3.org/2001/XMLSchema#integer") << 3
            } else {
                match dict.term_parts(id) {
                    TermParts::Iri { prefix, suffix } => {
                        texts.push(&[prefix, suffix]);
                        kind::IRI
                    }
                    TermParts::Blank(label) => {
                        texts.push(&[label]);
                        kind::BLANK
                    }
                    TermParts::Lit {
                        value,
                        lang: Some(lang),
                        ..
                    } => {
                        texts.push(&[value]);
                        kind::TAGGED | other(lang) << 3
                    }
                    TermParts::Lit {
                        value,
                        datatype: WRITTEN_DOUBLE,
                        ..
                    } => {
                        texts.push(&[value]);
                        kind::DOUBLE
                    }
                    TermParts::Lit {
                        value, datatype, ..
                    } => {
                        texts.push(&[value]);
                        kind::TYPED | other(datatype) << 3
                    }
                    TermParts::Triple(_) => unreachable!("Turtle 1.1 has no triple terms"),
                }
            };
            out.terms.push(word);
        }
        for (name, iri) in prefixes {
            out.prefixes.extend([other(name), other(iri)]);
        }
        for text in later {
            texts.push(&[text]);
        }
        out.texts = texts.all;
        out.ends = texts.ends;
        out
    }

    /// The text with number `at`.
    #[cfg(test)]
    pub(crate) fn text(&self, at: u32) -> String {
        let units: Vec<u16> = self.texts.encode_utf16().collect();
        let start = if at == 0 {
            0
        } else {
            self.ends[at as usize - 1]
        };
        String::from_utf16(&units[start as usize..self.ends[at as usize] as usize]).unwrap()
    }
}

#[derive(Default)]
struct Texts {
    all: String,
    ends: Vec<u32>,
    units: u32,
}

impl Texts {
    fn push(&mut self, parts: &[&str]) {
        for part in parts {
            self.all.push_str(part);
            self.units += utf16_len(part);
        }
        self.ends.push(self.units);
    }
}

/// The length of `text` in UTF-16 units.
pub(crate) fn utf16_len(text: &str) -> u32 {
    if text.is_ascii() {
        text.len() as u32
    } else {
        text.chars().map(|c| c.len_utf16() as u32).sum()
    }
}
