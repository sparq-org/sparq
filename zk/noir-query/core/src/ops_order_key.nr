//! The place of a term in an order, as words that compare from the left.
//! Two rows of keys then compare by their first different word alone.
use crate::ops_closed_numeric::PREFIX;
use crate::suite_constants::{
    CLASS_NONE, DT_BOOLEAN, DT_DATE, DT_DATETIME, DT_DECIMAL, DT_DOUBLE, DT_FLOAT, DT_LANGSTRING,
    DT_STRING, KIND_BLANK_NODE,
};
use crate::suite_entry::BoundedTermOpening;
use crate::table::TermCell;
use crate::term::bounded_lt;
use crate::term_number::{FIELD_DIGITS, power_of_ten};
use std::collections::bounded_vec::BoundedVec;

/// Every word is below 2^WORD_BITS.
global WORD_BITS: u32 = 252;
// A word of text holds 27 characters of nine bits, the first one highest. A
// class can stand before them. Zero follows the last character.
global CHARS: u32 = 27;
pub(crate) global CLASS: Field = 0x8000000000000000000000000000000000000000000000000000000000000;
global ONES: Field = (CLASS - 1) / 511;
pub(crate) global UNITS: [Field; CHARS] = {
    let mut out = [1; CHARS];
    for i in 1..CHARS { out[CHARS - 1 - i] = out[CHARS - i] * 512; }
    out
};

/// Whether `a` comes before `b`, and whether they are equal.
pub(crate) fn compare<let N: u32>(a: [Field; N], b: [Field; N]) -> (bool, bool) {
    // Safety: compare_at accepts one claim for each pair.
    let (at, less, equal) = unsafe { difference(a, b) };
    compare_at(a, b, at, less, equal)
}

// All words before the claimed one agree. The claimed one has a positive gap in
// the claimed direction, so it is the first difference.
pub(crate) fn compare_at<let N: u32>(
    a: [Field; N], b: [Field; N], at: [bool; N], less: bool, equal: bool,
) -> (bool, bool) {
    let mut found: Field = 0;
    let mut gap: Field = 0;
    for i in 0..N {
        let step = b[i] - a[i];
        gap = gap + at[i] as Field * step;
        found = found + at[i] as Field;
        assert(step * (1 - found) == 0, "difference of two keys");
    }
    assert(found == 1 - equal as Field, "difference of two keys");
    let signed = if less { gap } else { -gap };
    (signed - found).assert_max_bit_size::<WORD_BITS>();
    (less & !equal, equal)
}

unconstrained fn difference<let N: u32>(a: [Field; N], b: [Field; N]) -> ([bool; N], bool, bool) {
    let mut at = [false; N];
    let mut less = false;
    let mut equal = true;
    for i in 0..N {
        if equal & (a[i] != b[i]) {
            at[i] = true;
            less = a[i].lt(b[i]);
            equal = false;
        }
    }
    (at, less, equal)
}

/// The opposite order of a word.
pub(crate) fn reversed(word: Field) -> Field { CLASS * 512 - 1 - word }

// The characters of a text as words. `raw` holds the bytes, `live` a one for
// each of them, and `end` a one behind the last.
struct Words<let N: u32> { raw: [Field; N], live: [Field; N], end: [Field; N] }

// Storage behind the text is zero. N is L / 27 + 1, so that the end has a place.
fn words<let L: u32, let N: u32>(text: [u8; L], len: u32) -> Words<N> {
    std::static_assert(N == L / CHARS + 1, "words of a text");
    assert(len <= L, "text length");
    let last = len / CHARS;
    let unit = UNITS[len % CHARS];
    let mut out = Words { raw: [0; N], live: [0; N], end: [0; N] };
    let mut open: Field = 1;
    for w in 0..N {
        for i in 0..CHARS {
            if w * CHARS + i < L { out.raw[w] += text[w * CHARS + i] as Field * UNITS[i]; }
        }
        let here = (w == last) as Field;
        open = open - here;
        out.end[w] = here * unit;
        // The characters before the end in this word are the ones above its unit.
        out.live[w] = open * ONES + (here * CLASS - out.end[w] * 512) / 511;
    }
    out
}

impl<let N: u32> Words<N> {
    /// A character is its byte plus one, and `mark` stands behind the last.
    fn text(self, mark: Field) -> [Field; N] {
        let mut out = self.raw;
        for w in 0..N { out[w] += self.live[w] + mark * self.end[w]; }
        out
    }
}

// The byte > plus one, which follows a written IRI.
global IRI_END: Field = 63;

// The rank of a written character in a literal. An escape starts with a
// backslash, and its letter and digits follow. These tell all escapes apart.
pub(crate) global LITERAL_END: Field = 3;
pub(crate) global NONCHARACTER: Field = 96;
pub(crate) global RANKS: [Field; 256] = {
    let mut out = [0; 256];
    out[32] = 1;
    out[33] = 2;
    for b in 35..92 { out[b] = b as Field - 31; }
    // \" \\ \b \f \n \r \t, then \u with its digits.
    let escapes: [u32; 7] = [34, 92, 8, 12, 10, 13, 9];
    for i in 0..7 { out[escapes[i]] = 61 + i as Field; }
    let mut next: Field = 68;
    for b in 0..32 { if out[b] == 0 { out[b] = next; next += 1; } }
    out[127] = next;
    for b in 93..127 { out[b] = b as Field + 4; }
    for b in 128..256 { out[b] = b as Field + 3; }
    out
};

/// Where U+FFFE or U+FFFF starts.
pub(crate) fn noncharacters<let L: u32>(text: [u8; L]) -> [bool; L] {
    // Safety: the check accepts one claim for each text.
    let claimed = unsafe { noncharacters_of(text) };
    check_noncharacters(text, claimed);
    claimed
}

// The distance of three bytes from the first of two numbers. It is short, so a
// product of distances is zero only if one of them is.
fn distance<let L: u32>(text: [u8; L], i: u32) -> Field {
    if i + 2 < L { text[i] as Field * 0x10000 + text[i + 1] as Field * 0x100 + text[i + 2] as Field - 0xefbfbe }
    else { -1 }
}

// The distance is zero or one at each claimed place, and at no other one.
pub(crate) fn check_noncharacters<let L: u32>(text: [u8; L], claimed: [bool; L]) {
    let mut others: Field = 1;
    for i in 0..L {
        let next = distance(text, i);
        std::as_witness(next);
        // One at a noncharacter with a claim, and zero at one without.
        let factor = next * (next - 1) + claimed[i] as Field;
        std::as_witness(factor);
        assert(claimed[i] as Field * factor == claimed[i] as Field, "noncharacter");
        others *= factor;
    }
    assert(others != 0, "noncharacter");
}

unconstrained fn noncharacters_of<let L: u32>(text: [u8; L]) -> [bool; L] {
    let mut out = [false; L];
    for i in 0..L { out[i] = (distance(text, i) == 0) | (distance(text, i) == 1); }
    out
}

fn written<let L: u32, let N: u32>(text: [u8; L], words: Words<N>, special: [bool; L]) -> [Field; N] {
    let mut out = [0; N];
    for w in 0..N {
        let mut capacity: Field = 0;
        for i in 0..CHARS {
            let at = w * CHARS + i;
            if at < L {
                let rank = RANKS[text[at] as u32] + special[at] as Field * (NONCHARACTER - RANKS[0xef]);
                out[w] += rank * UNITS[i];
                capacity += UNITS[i];
            }
        }
        // Storage behind the text has the rank of its zeros.
        out[w] += LITERAL_END * words.end[w] - RANKS[0] * (capacity - words.live[w]);
    }
    out
}

/// Whether every character of a string is an XML character. Only U+0000,
/// U+FFFE and U+FFFF are not.
fn xml<let L: u32>(text: [u8; L], len: u32, special: [bool; L]) -> bool {
    // Storage behind the text is zero, so any other zero is a character.
    let mut zeros: Field = 0;
    let mut found: Field = 0;
    for i in 0..L {
        zeros += (text[i] == 0) as Field;
        found += special[i] as Field;
    }
    zeros + found == (L - len) as Field
}

pub(crate) fn valid_string<let L: u32>(text: [u8; L], len: u32) -> bool {
    xml(text, len, noncharacters(text))
}

/// What the orders need of one opened term, except its value.
pub(crate) struct Spelling<let N: u32, let T: u32> {
    /// The lexical form by its bytes, and as written in N-Triples.
    pub(crate) plain: [Field; N],
    written: [Field; N],
    /// The language tag, or the written datatype of any other literal.
    tail: [Field; T],
    valid: bool,
}

pub(crate) fn spelling<let L: u32, let D: u32, let G: u32, let N: u32, let T: u32>(
    c: TermCell, raw: BoundedTermOpening<L, D, G>,
) -> Spelling<N, T> {
    let text: Words<N> = words(raw.lexical, raw.lexical_len);
    let special = noncharacters(raw.lexical);
    let literal = written(raw.lexical, text, special);
    let iri = text.text(IRI_END);
    let datatype: Words<D / CHARS + 1> = words(raw.datatype, raw.datatype_len);
    let language: Words<G / CHARS + 1> = words(raw.language, raw.language_len);
    let datatype = datatype.text(IRI_END);
    let language = language.text(0);
    let tagged = c.dt == DT_LANGSTRING;
    let class: Field = if c.dt == DT_STRING { 0 } else if tagged { 1 } else { 2 };
    let mut tail = [0; T];
    for t in 0..T {
        let tag = if t < G / CHARS + 1 { language[t] } else { 0 };
        let name = if t < D / CHARS + 1 { datatype[t] } else { 0 };
        tail[t] = if class == 0 { 0 } else if tagged { tag } else { name };
    }
    tail[0] += class * CLASS;
    let is_literal = c.kind == 3;
    let mut form = [0; N];
    for w in 0..N { form[w] = if is_literal { literal[w] } else { iri[w] }; }
    Spelling { plain: text.text(0), written: form, tail, valid: xml(raw.lexical, raw.lexical_len, special) }
}

/// Canonical term order: unbound, blank nodes, IRIs, then literals, the last
/// two by their canonical N-Triples in code point order. All blank nodes tie.
pub(crate) fn canonical_words<let N: u32, let T: u32>(c: TermCell, s: Spelling<N, T>) -> [Field; N + T] {
    let mut out = [0; N + T];
    let blank = c.kind == KIND_BLANK_NODE;
    let class = if !c.bound { 0 } else if blank { 1 } else if c.kind == 1 { 2 } else { 3 };
    let spelled = c.bound & !blank;
    for w in 0..N { out[w] = if spelled { s.written[w] } else { 0 }; }
    for t in 0..T { out[N + t] = if spelled & (c.kind == 3) { s.tail[t] } else { 0 }; }
    out[0] += class * CLASS;
    out
}

// Classes of the value order: unbound, blank nodes, IRIs, then literals. These
// are numbers except NaN, valid strings, booleans, dateTimes, dates and
// language-tagged strings. All others follow in canonical term order.
global NUMBER: Field = 3;
global STRING: Field = 4;
global BOOLEAN: Field = 5;
global DATETIME: Field = 6;
global DATE: Field = 7;
global TAGGED: Field = 8;
global OTHER: Field = 9;

/// The place of a term in the value order, whose first word starts with its
/// class. The key is derived from the opening, and no ordering decision trusts
/// an issuer-supplied key alone.
pub(crate) struct Value<let N: u32> {
    pub(crate) words: [Field; N],
    /// A valid date or dateTime outside the timeline, which has no position.
    pub(crate) beyond: bool,
}

/// The cell of a blank node has an empty opening.
pub(crate) fn value<let L: u32, let D: u32, let G: u32>(
    c: TermCell, raw: BoundedTermOpening<L, D, G>, absolute: bool,
) -> Value<L / 27 + (D + G) / 27 + 3> {
    let s: Spelling<L / 27 + 1, (D + G) / 27 + 1> = spelling(c, raw);
    value_words(c, raw, s, absolute)
}

pub(crate) fn value_words<let L: u32, let D: u32, let G: u32, let N: u32, let T: u32>(
    c: TermCell, raw: BoundedTermOpening<L, D, G>, s: Spelling<N, T>, absolute: bool,
) -> Value<N + T + 1> {
    let text = BoundedVec::from_parts_unchecked(raw.lexical, raw.lexical_len);
    let date = c.dt == DT_DATE;
    let clock = date | (c.dt == DT_DATETIME);
    // One walk serves the date and the number that the text can be.
    let scan = crate::term_calendar::scan(text);
    let time = crate::ops_calendar::moment_of(scan.calendar(date), false);
    // ABS ignores a calendar value. Any other key needs its instant.
    let beyond = clock & time.beyond & !absolute;
    let instant = clock & time.valid;
    let number = number(c, text, scan.number(), absolute);
    let (yes, truth) = crate::ops_number::truth_value(text);
    let truth = truth & (c.dt == DT_BOOLEAN);
    let (_, key) = crate::term_key::recompute(text, DT_BOOLEAN);
    assert((c.dt != DT_BOOLEAN) | (key == c.key), "boolean key differs from lexical form");
    let class: Field = if !c.bound | beyond | (absolute & !number.real & !number.nan) { 0 }
        else if c.kind == KIND_BLANK_NODE { 1 }
        else if c.kind == 1 { 2 }
        else if number.real { NUMBER }
        else if (c.dt == DT_STRING) & s.valid { STRING }
        else if truth { BOOLEAN }
        else if instant { if date { DATE } else { DATETIME } }
        else if c.dt == DT_LANGSTRING { TAGGED } else { OTHER };
    let small = if class == NUMBER { number.image }
        else if class == BOOLEAN { yes as Field }
        else if (class == DATE) | (class == DATETIME) { time.second as Field }
        else { 0 };
    let fraction: [Field; L / FIELD_DIGITS + 1] =
        fraction(text, time, instant & !date);
    let plain = (class == 2) | (class == STRING) | (class == TAGGED);
    let mut out = [0; N + T + 1];
    out[0] = class * CLASS + small;
    for w in 0..N {
        let spelled = if plain { s.plain[w] } else if class == OTHER { s.written[w] } else { 0 };
        let digits = if w < L / FIELD_DIGITS + 1 {
            if class == NUMBER { number.digits[w] } else if class == DATETIME { fraction[w] } else { 0 }
        } else { 0 };
        out[1 + w] = spelled + digits;
    }
    let tail = (class == TAGGED) | (class == OTHER);
    for t in 0..T { out[1 + N + t] = if tail { s.tail[t] } else { 0 }; }
    Value { words: out, beyond }
}

struct Number<let N: u32> {
    // A number except NaN, and NaN.
    real: bool,
    nan: bool,
    // The place of its binary64 image, and its side of the image. A binary32
    // value is its own image.
    image: Field,
    // An exact number beside its image: its decimal order and its digits. Two
    // different numbers of one image and one side are both exact.
    digits: [Field; N],
}

fn number<let L: u32>(
    c: TermCell, text: BoundedVec<u8, L>, walk: crate::term_number::Number<L>, absolute: bool,
) -> Number<L / FIELD_DIGITS + 1> {
    let integer = crate::term_key::integer_datatype(c.dt);
    let exact = integer | (c.dt == DT_DECIMAL);
    let single = c.dt == DT_FLOAT;
    let floating = single | (c.dt == DT_DOUBLE);
    let (class, key) = crate::term_key::decimal_number(walk, c.dt, integer).0;
    assert(!exact | (key == c.key), "numeric key differs from lexical form");
    let parts = crate::term_float::number_parts(text, walk);
    let (valid, nan, bits, side) = crate::term_float::ranked_parts(parts, single);
    let wide = crate::expr_arith::widened(bits, single);
    let (image_class, image_key) = crate::term_key::float_key(valid, nan, wide);
    assert(!floating | (image_key == c.key), "IEEE key differs from lexical form");
    let held = exact & (class != CLASS_NONE);
    let real = held | (floating & (image_class == crate::suite_constants::CLASS_DOUBLE));
    // The payload of an IEEE key is a 64-bit word that rises with the value.
    let image = (image_key - image_class as Field * PREFIX) / 0x100000000000000000000000000000000000000000000;
    let zero: Field = 0x8000000000000000;
    let negative = parts.negative & (parts.inf | (parts.significant != 0));
    let image = if absolute & negative & (image != zero) { 2 * zero - 1 - image } else { image };
    let side = if floating { 1 } else if absolute & negative { 2 - side } else { side };
    if absolute { assert(!held | fits(parts), "exact number range"); }
    let beside = held & (side != 1);
    let mut digits = significant(parts, beside);
    // An exact number has at most MAX_DIGITS places on either side of its
    // point. Eleven bits before the digits hold their order.
    let order = if beside { (parts.effective + 1048576) as u32 as Field - 1048576 + parts.significant as Field + 1024 }
        else { 0 };
    order.assert_max_bit_size::<11>();
    digits[0] += order * PREFIX;
    let mut out = digits;
    for w in 0..L / FIELD_DIGITS + 1 {
        if beside & negative & !absolute { out[w] = reversed(digits[w]); }
    }
    Number { real, nan: floating & nan, image: image * 4 + side as Field, digits: out }
}

// ABS has the arithmetic domain and refuses a valid operand or result outside
// it. Raw ordering also admits such decimal and integer values.
fn fits<let L: u32>(p: crate::term_float::Parts<L>) -> bool {
    let limit: u128 = (1_u128 << 127) - 1;
    if L <= FIELD_DIGITS { bounded_lt::<240>(p.mantissa, limit as Field + 1) }
    else {
        let mut mantissa: u128 = 0;
        let mut fits = true;
        for i in 0..L {
            if i < p.count {
                let digit = p.digits[i] as u128;
                fits = fits & (mantissa <= (limit - digit) / 10);
                if fits { mantissa = mantissa * 10 + digit; }
            }
        }
        fits
    }
}

// The significant digits from the left, FIELD_DIGITS to a word.
fn significant<let L: u32>(p: crate::term_float::Parts<L>, wanted: bool) -> [Field; L / FIELD_DIGITS + 1] {
    let mut out = [0; L / FIELD_DIGITS + 1];
    if L <= FIELD_DIGITS {
        let digits = p.mantissa * power_of_ten(if wanted { FIELD_DIGITS - p.significant } else { 0 });
        out[0] = if wanted { digits } else { 0 };
    } else {
        out = aligned(p.digits, 0, p.count - p.significant, p.count, wanted);
    }
    out
}

// The digits of the seconds behind their point, FIELD_DIGITS to a word. Zeros
// at the end do not matter.
fn fraction<let L: u32>(
    text: BoundedVec<u8, L>, time: crate::ops_calendar::Moment, wanted: bool,
) -> [Field; L / FIELD_DIGITS + 1] {
    if L <= FIELD_DIGITS {
        let mut out = [0; L / FIELD_DIGITS + 1];
        if wanted { out[0] = time.places; }
        out
    } else { aligned(text.storage(), 48, time.fraction, time.end, wanted) }
}

// The digits from start to end, moved to the left.
fn aligned<let L: u32, let N: u32>(digits: [u8; L], zero: u8, start: u32, end: u32, wanted: bool) -> [Field; N] {
    let mut memory = [zero; L + 1];
    for i in 0..L { memory[i] = digits[i]; }
    let mut out = [0; N];
    for w in 0..N {
        for k in 0..FIELD_DIGITS {
            let at = w * FIELD_DIGITS + k;
            let live = if at < L { wanted & (start + at < end) } else { false };
            let digit = if at < L { memory[if live { start + at } else { L }] - zero } else { 0 };
            out[w] = out[w] * 10 + digit as Field;
        }
    }
    out
}
