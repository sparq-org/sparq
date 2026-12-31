//! Turtle as rdflib.js reads it.
//!
//! The two parsers agree on the grammar of strict Turtle. This host gives the answers on which
//! rdflib.js differs from the parser's own: how references are joined, that numbers and booleans
//! are kept as JavaScript prints them, that lists stay lists, and how `[]` is named.

use crate::table::{utf16_len, List, Table, WRITTEN_DOUBLE};
use sparq_core::dict::{Dict, Id};
use sparq_core::ttl::{parse_with, Host};
use std::borrow::Cow;

/// Read `text`, whose address is `document`.
pub fn turtle(text: &str, document: &str) -> Result<Table, String> {
    let mut reader = Reader {
        text,
        base: document.to_string(),
        own: format!("{document}#"),
        prefixes: Vec::new(),
        lists: Vec::new(),
        scanned: 0,
        lines: 0,
        units: 0,
    };
    let mut dict = Dict::new();
    let statements = parse_with(text.as_bytes(), &mut reader, &mut dict)?;
    Ok(Table::new(
        &dict,
        &statements,
        &reader.lists,
        &reader.prefixes,
    ))
}

struct Reader<'a> {
    text: &'a str,
    base: String,
    /// What the prefix `:` stands for until the document says otherwise.
    own: String,
    prefixes: Vec<(String, String)>,
    lists: Vec<List>,
    /// How much of the text [`Self::place`] has gone through, and the newlines and UTF-16 units
    /// in it.
    scanned: usize,
    lines: u32,
    units: u32,
}

impl Host for Reader<'_> {
    const RDF_12: bool = false;
    const OBJECTS_FIRST: bool = true;
    const LISTS: bool = true;

    fn resolve(&self, raw: &str) -> Result<String, String> {
        let iri = join(raw, &self.base)?;
        // rdflib.js has no term for anything else, and says so itself.
        if iri.contains(':') {
            Ok(iri)
        } else {
            Err(format!("<{iri}> is not absolute"))
        }
    }

    fn set_base(&mut self, raw: &str) -> Result<(), String> {
        self.base = self.resolve(raw)?;
        Ok(())
    }

    fn prefix(&mut self, name: &str, iri: &str) {
        self.prefixes.push((name.to_string(), iri.to_string()));
    }

    fn undeclared_prefix(&self, name: &str) -> Option<&str> {
        name.is_empty().then_some(&self.own)
    }

    fn number(&mut self, written: &str, datatype: &str, dict: &mut Dict) -> Id {
        if written.contains(['e', 'E']) {
            dict.intern_lit(written, WRITTEN_DOUBLE, None)
        } else {
            dict.intern_lit(&plain_number(written), datatype, None)
        }
    }

    fn boolean(&self, value: bool) -> &'static str {
        // `Literal.fromBoolean` of rdflib.js, which its parser and `store.holds(s, p, true)` use.
        if value {
            "1"
        } else {
            "0"
        }
    }

    fn language<'t>(&self, written: &'t str) -> Cow<'t, str> {
        Cow::Borrowed(written)
    }

    fn list(&mut self, items: &[Id], dict: &mut Dict) -> Id {
        // No document can write this label.
        let node = dict.intern_blank(&format!("(){}", self.lists.len()));
        self.lists.push((node, items.to_vec()));
        node
    }

    fn anonymous(&mut self, at: usize, dict: &mut Dict) -> Option<Id> {
        let (line, unit) = self.place(at);
        Some(dict.intern_blank(&format!("_g_L{line}C{}", unit + 1)))
    }
}

impl Reader<'_> {
    /// The newlines and the UTF-16 units before byte `at`, which never goes back.
    fn place(&mut self, at: usize) -> (u32, u32) {
        let passed = &self.text[self.scanned..at];
        self.lines += passed.bytes().filter(|&b| b == b'\n').count() as u32;
        self.units += utf16_len(passed);
        self.scanned = at;
        (self.lines, self.units)
    }
}

/// `Uri.join` of rdflib.js, which its parser and its other modules use for every reference.
fn join(given: &str, base: &str) -> Result<String, String> {
    let base = match base.find('#') {
        Some(at) if at > 0 => &base[..at],
        _ => base,
    };
    if given.is_empty() {
        return Ok(base.to_string());
    }
    if given.starts_with('#') {
        return Ok(format!("{base}{given}"));
    }
    if given.contains(':') || base.is_empty() {
        return Ok(given.to_string());
    }
    let colon = base
        .find(':')
        .ok_or_else(|| format!("<{base}> is not absolute"))?;
    let scheme = &base[..=colon];
    if given.starts_with("//") {
        return Ok(format!("{scheme}{given}"));
    }
    // The path starts at the first slash after the scheme, and after the host where there is one.
    let after = if base[colon + 1..].starts_with("//") {
        colon + 3
    } else {
        colon + 1
    };
    let Some(root) = base[after..].find('/').map(|at| at + after) else {
        return Ok(if base.len() > after {
            format!("{base}/{given}")
        } else {
            format!("{scheme}{given}")
        });
    };
    if given.starts_with('/') {
        return Ok(format!("{}{given}", &base[..root]));
    }
    let folder = base[root..].rfind('/').map_or(root, |at| root + at + 1);
    let mut path = format!("{}{given}", &base[root..folder]);
    while let Some(up) = path.find("/../") {
        let segment = path[..up].rfind('/').map_or(0, |at| at + 1);
        path.replace_range(segment..up + 4, "");
    }
    let mut path = path.replace("./", "");
    if path.ends_with("/.") {
        path.pop();
    }
    Ok(format!("{}{path}", &base[..root]))
}

/// The integer or decimal `written` as rdflib.js keeps it: `'' + parseInt(…)`, `'' + parseFloat(…)`.
///
/// A number with more digits than JavaScript's numbers hold keeps them here.
fn plain_number(written: &str) -> Cow<'_, str> {
    let (sign, digits) = match written.as_bytes()[0] {
        b'-' => ("-", &written[1..]),
        b'+' => ("", &written[1..]),
        _ => ("", written),
    };
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let whole = whole.trim_start_matches('0');
    let fraction = fraction.trim_end_matches('0');
    if sign.is_empty() && fraction.is_empty() && !whole.is_empty() && whole.len() == written.len() {
        return Cow::Borrowed(written);
    }
    let whole = if whole.is_empty() { "0" } else { whole };
    Cow::Owned(match (whole, fraction) {
        ("0", "") => "0".to_string(),
        (_, "") => format!("{sign}{whole}"),
        _ => format!("{sign}{whole}.{fraction}"),
    })
}

#[cfg(test)]
mod tests;
