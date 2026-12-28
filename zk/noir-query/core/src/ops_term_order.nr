//! Canonical term order over checked preimages: blank nodes, IRIs, then
//! literals, each kind by its canonical N-Triples in code point order.
use crate::suite_constants::{DT_LANGSTRING, DT_STRING, KIND_BLANK_NODE};
use crate::suite_entry::BoundedTermOpening;
use crate::table::TermCell;

// One side of the first difference between two byte strings. `around` has two
// bytes on either side of the difference, enough for a three-byte character.
struct Side {
    ended: bool,
    around: [u8; 5],
}

pub(crate) struct Split {
    equal: bool,
    x: Side,
    y: Side,
}

// Both strings come from checked openings, so storage past the length is zero.
pub(crate) fn split<let L: u32>(x: [u8; L], x_len: u32, y: [u8; L], y_len: u32) -> Split {
    let mut run: Field = 1;
    let mut index: Field = 0;
    let mut a = [0 as Field; 5];
    let mut b = [0 as Field; 5];
    for i in 0..L {
        let next = run * (x[i] == y[i]) as Field;
        let first = run - next;
        for j in 0..5 {
            if (i + j >= 2) & (i + j < L + 2) {
                a[j] = a[j] + first * x[i + j - 2] as Field;
                b[j] = b[j] + first * y[i + j - 2] as Field;
            }
        }
        index = index + next;
        run = next;
    }
    let index = index as u32;
    let end = if x_len < y_len { x_len } else { y_len };
    // The shorter string can end in front of a U+0000 of the other one.
    let bytes = |around: [Field; 5]| {
        let mut out = [0; 5];
        for j in 0..5 { if index <= end { out[j] = around[j] as u8; } }
        out
    };
    Split {
        equal: (run == 1) & (x_len == y_len),
        x: Side { ended: (x_len <= index) & (x_len <= y_len), around: bytes(a) },
        y: Side { ended: (y_len <= index) & (y_len <= x_len), around: bytes(b) },
    }
}

pub(crate) fn split_lexical<let L: u32, let D: u32, let G: u32>(
    x: BoundedTermOpening<L, D, G>, y: BoundedTermOpening<L, D, G>,
) -> Split {
    split(x.lexical, x.lexical_len, y.lexical, y.lexical_len)
}

/// Code point order of the strings themselves. A prefix comes first.
pub(crate) fn plain(s: Split) -> (bool, bool) {
    (!s.equal & (s.x.ended | (!s.y.ended & (s.x.around[2] < s.y.around[2]))), s.equal)
}

pub(crate) fn tags<let L: u32, let D: u32, let G: u32>(
    x: BoundedTermOpening<L, D, G>, y: BoundedTermOpening<L, D, G>,
) -> (bool, bool) {
    plain(split(x.language, x.language_len, y.language, y.language_len))
}

// The noncharacters U+FFFE and U+FFFF in UTF-8.
fn noncharacter(a: u8, b: u8, c: u8) -> bool {
    (a == 239) & (b == 191) & ((c == 190) | (c == 191))
}

// Position of the next written character. An escape starts with a backslash
// and continues with its letter, and `\u` with its hexadecimal digits.
fn written(side: Side, end: u8, escapes: bool) -> u32 {
    let at = side.around;
    let b = at[2];
    let mut letter: u8 = 0;
    let mut digits: u8 = 0;
    if escapes {
        if (b < 32) | (b == 127) { letter = 117; digits = b; }
        if b == 8 { letter = 98; digits = 0; }
        if b == 9 { letter = 116; digits = 0; }
        if b == 10 { letter = 110; digits = 0; }
        if b == 12 { letter = 102; digits = 0; }
        if b == 13 { letter = 114; digits = 0; }
        if (b == 34) | (b == 92) { letter = b; }
        for start in 0..3 {
            if noncharacter(at[start], at[start + 1], at[start + 2]) {
                letter = 117;
                digits = at[start + 2];
            }
        }
    }
    if side.ended { end as u32 * 65536 }
        else if letter != 0 { 92 * 65536 + letter as u32 * 256 + digits as u32 }
        else { b as u32 * 65536 }
}

fn terminated(s: Split, end: u8, escapes: bool) -> (bool, bool) {
    (!s.equal & (written(s.x, end, escapes) < written(s.y, end, escapes)), s.equal)
}

fn rank(c: TermCell) -> u8 {
    if !c.bound { 0 } else if c.kind == KIND_BLANK_NODE { 1 } else if c.kind == 1 { 2 } else { 3 }
}

fn suffix(c: TermCell) -> u8 {
    if c.dt == DT_STRING { 0 } else if c.dt == DT_LANGSTRING { 1 } else { 2 }
}

/// Whether `a` comes before `b`, and whether they tie. Unbound comes first and
/// all blank nodes tie. `s` splits the two lexical forms.
pub(crate) fn canonical<let L: u32, let D: u32, let G: u32>(
    a: TermCell, b: TermCell,
    x: BoundedTermOpening<L, D, G>, y: BoundedTermOpening<L, D, G>, s: Split,
) -> (bool, bool) {
    let (kind, other) = (rank(a), rank(b));
    let mut before = kind < other;
    let mut tied = kind == other;
    if tied & (kind >= 2) {
        let literal = kind == 3;
        let (lt, eq) = terminated(s, if literal { 34 } else { 62 }, literal);
        before = lt;
        tied = eq;
        if eq & literal {
            let (u, v) = (suffix(a), suffix(b));
            before = u < v;
            tied = u == v;
            if tied & (u == 1) {
                let (lt, eq) = tags(x, y);
                before = lt;
                tied = eq;
            }
            if tied & (u == 2) {
                let datatype = split(x.datatype, x.datatype_len, y.datatype, y.datatype_len);
                let (lt, eq) = terminated(datatype, 62, false);
                before = lt;
                tied = eq;
            }
        }
    }
    (before, tied)
}

/// Whether every character of a string is an XML character. Only U+0000,
/// U+FFFE and U+FFFF are not.
pub(crate) fn valid_string<let L: u32>(text: [u8; L], len: u32) -> bool {
    // Storage past the length is zero, so any other zero is a character.
    let mut zeros: u32 = 0;
    let mut valid = true;
    for i in 0..L {
        zeros = zeros + (text[i] == 0) as u32;
        if i + 2 < L { valid = valid & !noncharacter(text[i], text[i + 1], text[i + 2]); }
    }
    valid & (zeros == L - len)
}

fn literal(text: [u8; 8], len: u32, dt: Field, datatype: [u8; 8], tag: [u8; 4], tag_len: u32) -> (TermCell, BoundedTermOpening<8, 8, 4>) {
    let mut cell = crate::table::unbound();
    cell.bound = true;
    cell.kind = 3;
    cell.dt = dt;
    let mut datatype_len = 0;
    for b in datatype { if b != 0 { datatype_len = datatype_len + 1; } }
    (cell, BoundedTermOpening {
        bound: true, kind: 3, lexical: text, lexical_len: len, datatype, datatype_len,
        language: tag, language_len: tag_len, key: [0; 31],
    })
}

fn resource(kind: u8, text: [u8; 8], len: u32) -> (TermCell, BoundedTermOpening<8, 8, 4>) {
    let (mut cell, mut raw) = literal(text, len, 0, [0; 8], [0; 4], 0);
    cell.kind = kind;
    raw.kind = kind;
    (cell, raw)
}

#[test]
fn canonical_order_of_written_terms() {
    let string = |text: [u8; 8], len: u32| literal(text, len, DT_STRING, [120, 0, 0, 0, 0, 0, 0, 0], [0; 4], 0);
    let tagged = |tag: [u8; 4], len: u32| literal([97, 0, 0, 0, 0, 0, 0, 0], 1, DT_LANGSTRING, [121, 0, 0, 0, 0, 0, 0, 0], tag, len);
    let typed = |text: [u8; 8], len: u32, name: [u8; 8]| literal(text, len, 5, name, [0; 4], 0);
    let terms = [
        (crate::table::unbound(), std::mem::zeroed()),
        resource(2, [0; 8], 0),
        resource(1, [97, 33, 0, 0, 0, 0, 0, 0], 2),   // <a!>
        resource(1, [97, 0, 0, 0, 0, 0, 0, 0], 1),    // <a>
        resource(1, [97, 98, 0, 0, 0, 0, 0, 0], 2),   // <ab>
        string([97, 32, 0, 0, 0, 0, 0, 0], 2),        // "a "
        string([97, 33, 0, 0, 0, 0, 0, 0], 2),        // "a!"
        string([97, 0, 0, 0, 0, 0, 0, 0], 1),         // "a"
        tagged([100, 101, 0, 0], 2),                  // "a"@de
        tagged([100, 101, 45, 97], 4),                // "a"@de-a
        typed([97, 0, 0, 0, 0, 0, 0, 0], 1, [98, 45, 0, 0, 0, 0, 0, 0]), // "a"^^<b->
        typed([97, 0, 0, 0, 0, 0, 0, 0], 1, [98, 0, 0, 0, 0, 0, 0, 0]),  // "a"^^<b>
        string([97, 90, 0, 0, 0, 0, 0, 0], 2),        // "aZ"
        string([97, 34, 0, 0, 0, 0, 0, 0], 2),        // "a\""
        string([97, 92, 0, 0, 0, 0, 0, 0], 2),        // "a\\"
        string([97, 8, 0, 0, 0, 0, 0, 0], 2),         // "a\b"
        string([97, 10, 0, 0, 0, 0, 0, 0], 2),        // "a\n"
        string([97, 9, 0, 0, 0, 0, 0, 0], 2),         // "a\t"
        string([97, 0, 0, 0, 0, 0, 0, 0], 2),         // "a\u0000"
        string([97, 0, 1, 0, 0, 0, 0, 0], 3),         // "a\u0000\u0001"
        string([97, 1, 0, 0, 0, 0, 0, 0], 2),         // "a\u0001"
        string([97, 127, 0, 0, 0, 0, 0, 0], 2),       // "a\u007F"
        string([97, 239, 191, 190, 0, 0, 0, 0], 4),   // "a\uFFFE"
        string([97, 239, 191, 191, 0, 0, 0, 0], 4),   // "a\uFFFF"
        string([97, 97, 0, 0, 0, 0, 0, 0], 2),        // "aa"
        string([97, 239, 190, 128, 0, 0, 0, 0], 4),   // "a" U+FF80
        string([97, 239, 191, 189, 0, 0, 0, 0], 4),   // "a" U+FFFD
    ];
    for i in 0..27 {
        for j in 0..27 {
            let (a, x) = terms[i];
            let (b, y) = terms[j];
            let (before, tied) = canonical(a, b, x, y, split_lexical(x, y));
            assert_eq(before, i < j);
            assert_eq(tied, i == j);
        }
    }
}

#[test]
fn string_order_puts_prefixes_first() {
    let a = split([97, 0, 0], 1, [97, 0, 0], 2);
    assert(plain(a).0 & !plain(a).1);
    let b = split([97, 0, 0], 2, [97, 0, 0], 1);
    assert(!plain(b).0 & !plain(b).1);
    let c = split([97, 98, 0], 2, [97, 98, 0], 2);
    assert(plain(c).1);
    let d = split([97, 0, 98], 3, [97, 0, 0], 1);
    assert(!plain(d).0 & !plain(d).1);
}

#[test]
fn strings_without_xml_characters_are_not_valid() {
    assert(valid_string([97, 0, 0], 1) & valid_string([0; 3], 0));
    assert(valid_string([239, 191, 189], 3));
    assert(!valid_string([97, 0, 0], 2) & !valid_string([97, 0, 98], 3));
    assert(!valid_string([239, 191, 190], 3) & !valid_string([97, 239, 191, 191], 4));
}
