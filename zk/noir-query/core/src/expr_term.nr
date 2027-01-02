// Pass-two term functions; enabled after the separate checkpoint gate.
// Research grade; not externally audited.
use crate::expr_core::{check_string, Lane, StringLane};
use crate::expr_term_contract::{
    CheckedLexicalOpening, DT_BYTE, DT_DECIMAL, DT_DOUBLE, DT_FLOAT, DT_INT, DT_INTEGER, DT_LONG,
    DT_NEGATIVEINTEGER, DT_NONNEGATIVEINTEGER, DT_NONPOSITIVEINTEGER, DT_POSITIVEINTEGER, DT_SHORT,
    DT_STRING, DT_UNSIGNEDBYTE, DT_UNSIGNEDINT, DT_UNSIGNEDLONG, DT_UNSIGNEDSHORT, KIND_BLANK_NODE,
    KIND_IRI, KIND_LITERAL, LexicalOpening, read_input,
};
use std::collections::bounded_vec::BoundedVec;

// Constructors return derived term parts. Encoding these computed parts is the
// term module's separate responsibility; no encoding witness is accepted here.
pub struct TermParts<let L: u32, let D: u32, let G: u32> {
    pub kind: u8,
    pub lexical: StringLane<L>,
    pub datatype: StringLane<D>,
    pub language: StringLane<G>,
}
pub fn empty<let L: u32>() -> StringLane<L> {
    StringLane { bytes: [0; L], len: 0, lang: 0 }
}
pub fn text<let L: u32, let N: u32>(bytes: BoundedVec<u8, N>) -> Lane<StringLane<L>> {
    crate::expr_term_contract::check_bytes(bytes);
    let mut value = empty();
    value.len = if bytes.len() <= L { bytes.len() } else { 0 };
    for i in 0..L {
        if (bytes.len() <= L) & (i < bytes.len()) {
            value.bytes[i] = bytes.get(i);
        }
    }
    Lane { value, capacity: bytes.len() > L }
}
pub fn from_bytes<let L: u32>(bytes: [u8; L], len: u32) -> StringLane<L> {
    let out = StringLane { bytes, len, lang: 0 };
    check_string(out);
    out
}
pub fn parts<let L: u32, let D: u32, let G: u32>(
    kind: u8,
    lexical: StringLane<L>,
    datatype: StringLane<D>,
    language: StringLane<G>,
) -> TermParts<L, D, G> {
    TermParts { kind, lexical, datatype, language }
}
fn kind_test<T, let L: u32, let D: u32, let G: u32>(
    input: (Lane<T>, bool),
    kind: u8,
) -> (Lane<bool>, bool)
where
    T: CheckedLexicalOpening<L, D, G>,
{
    let (a, e, capacity) = read_input(input);
    let error = e | !a.cell.bound();
    (Lane { value: (a.cell.kind() == kind) & !error, capacity }, error)
}
pub fn is_iri<T, let L: u32, let D: u32, let G: u32>(input: (Lane<T>, bool)) -> (Lane<bool>, bool)
where
    T: CheckedLexicalOpening<L, D, G>,
{
    kind_test(input, KIND_IRI)
}
pub fn is_blank<T, let L: u32, let D: u32, let G: u32>(input: (Lane<T>, bool)) -> (Lane<bool>, bool)
where
    T: CheckedLexicalOpening<L, D, G>,
{
    kind_test(input, KIND_BLANK_NODE)
}
pub fn is_literal<T, let L: u32, let D: u32, let G: u32>(
    input: (Lane<T>, bool),
) -> (Lane<bool>, bool)
where
    T: CheckedLexicalOpening<L, D, G>,
{
    kind_test(input, KIND_LITERAL)
}
pub fn str_value<T, let L: u32, let D: u32, let G: u32>(
    input: (Lane<T>, bool),
) -> (Lane<StringLane<L>>, bool)
where
    T: CheckedLexicalOpening<L, D, G>,
{
    let (a, e, capacity) = read_input(input);
    let error =
        e | !a.cell.bound() | ((a.cell.kind() != KIND_IRI) & (a.cell.kind() != KIND_LITERAL));
    let mut out = text(a.lexical);
    out.capacity = out.capacity | capacity;
    (out, error)
}
pub fn lang<T, let L: u32, let D: u32, let G: u32>(
    input: (Lane<T>, bool),
) -> (Lane<StringLane<G>>, bool)
where
    T: CheckedLexicalOpening<L, D, G>,
{
    let (a, e, capacity) = read_input(input);
    let mut out = text(a.language);
    out.capacity = out.capacity | capacity;
    (out, e | !a.cell.bound() | (a.cell.kind() != KIND_LITERAL))
}
pub fn datatype<T, let L: u32, let D: u32, let G: u32>(
    input: (Lane<T>, bool),
) -> (Lane<TermParts<D, 0, 0>>, bool)
where
    T: CheckedLexicalOpening<L, D, G>,
{
    let (a, e, capacity) = read_input(input);
    let out = text(a.datatype);
    (
        Lane {
            value: parts(KIND_IRI, out.value, empty(), empty()),
            capacity: capacity | out.capacity,
        }, e | !a.cell.bound() | (a.cell.kind() != KIND_LITERAL),
    )
}
fn whitespace(b: u8) -> bool {
    (b == 32) | (b == 9) | (b == 10) | (b == 13)
}
fn digit(b: u8) -> bool {
    (b >= 48) & (b <= 57)
}
fn at<let L: u32>(b: BoundedVec<u8, L>, i: u32) -> u8 {
    if i < b.len() {
        b.get(i)
    } else {
        0
    }
}
fn equals<let L: u32, let N: u32>(
    b: BoundedVec<u8, L>,
    start: u32,
    end: u32,
    word: [u8; N],
) -> bool {
    let mut yes = end - start == N;
    for i in 0..N {
        yes = yes & (at(b, start + i) == word[i]);
    }
    yes
}
// Lexical validity is separate from numeric capacity: isNumeric of a valid huge
// integer or a high-precision decimal is true. Facet arithmetic saturates at u64.
pub(crate) fn numeric_lexical<let L: u32>(
    dt: Field, lexical: BoundedVec<u8, L>, strict: bool,
) -> bool {
    assert(lexical.len() <= L, "numeric opening length");
    let integer = (dt == DT_INTEGER)
        | (dt == DT_NONPOSITIVEINTEGER)
        | (dt == DT_NEGATIVEINTEGER)
        | (dt == DT_LONG)
        | (dt == DT_INT)
        | (dt == DT_SHORT)
        | (dt == DT_BYTE)
        | (dt == DT_NONNEGATIVEINTEGER)
        | (dt == DT_UNSIGNEDLONG)
        | (dt == DT_UNSIGNEDINT)
        | (dt == DT_UNSIGNEDSHORT)
        | (dt == DT_UNSIGNEDBYTE)
        | (dt == DT_POSITIVEINTEGER);
    let binary = (dt == DT_FLOAT) | (dt == DT_DOUBLE);
    let mut start: u32 = 0;
    let mut end = lexical.len();
    let mut leading = true;
    for i in 0..L {
        if i < lexical.len() {
            if leading & whitespace(at(lexical, i)) {
                start = i + 1;
            } else {
                leading = false;
            }
        }
    }
    let mut trailing = true;
    for j in 0..L {
        let i = L - 1 - j;
        if (i >= start) & (i < lexical.len()) {
            if trailing & whitespace(at(lexical, i)) {
                end = i;
            } else {
                trailing = false;
            }
        }
    }
    // Raw RDF literals use sparq_core's lexical grammar. The standalone
    // XSD adapter also accepts whitespace-collapsed input.
    if strict { start = 0; end = lexical.len(); }
    let negative = at(lexical, start) == 45;
    let mut i0 = start;
    if (at(lexical, start) == 43) | negative {
        i0 = i0 + 1;
    }
    let mut valid = end > i0;
    let mut digits: u32 = 0;
    let mut exponent_digits: u32 = 0;
    let mut dot = false;
    let mut exp = false;
    let mut nonzero = false;
    let mut magnitude: u128 = 0;
    let mut overflow = false;
    for i in 0..L {
        if (i >= i0) & (i < end) {
            let b = at(lexical, i);
            if digit(b) {
                if exp {
                    exponent_digits = exponent_digits + 1;
                } else {
                    digits = digits + 1;
                    nonzero = nonzero | (b != 48);
                    let next = magnitude * 10 + (b - 48) as u128;
                    overflow = overflow | (next > 18446744073709551615);
                    magnitude = if next <= 18446744073709551615 {
                        next
                    } else {
                        0
                    };
                }
            } else if (b == 46) & !dot & !exp & !integer {
                dot = true;
            } else if ((b == 69) | (b == 101)) & binary & !exp & (digits > 0) {
                exp = true;
            } else if ((b == 43) | (b == 45))
                & exp
                & (i > i0)
                & (
                    (at(lexical, if i > 0 { i - 1 } else { 0 }) == 69)
                        | (at(lexical, if i > 0 { i - 1 } else { 0 }) == 101)
                ) {} else {
                valid = false;
            }
        }
    }
    valid = valid & (digits > 0) & (!exp | (exponent_digits > 0));
    if binary {
        valid = valid
            | equals(lexical, start, end, "INF".as_bytes())
            | equals(lexical, start, end, "-INF".as_bytes())
            | (strict & equals(lexical, start, end, "+INF".as_bytes()))
            | equals(lexical, start, end, "NaN".as_bytes());
    }
    if dt == DT_NONPOSITIVEINTEGER {
        valid = valid & (negative | !nonzero);
    }
    if dt == DT_NEGATIVEINTEGER {
        valid = valid & negative & nonzero;
    }
    if dt == DT_NONNEGATIVEINTEGER {
        valid = valid & (!negative | !nonzero);
    }
    if dt == DT_POSITIVEINTEGER {
        valid = valid & !negative & nonzero;
    }
    let mut bound: u128 = 0;
    if dt == DT_LONG {
        bound = if negative {
            9223372036854775808
        } else {
            9223372036854775807
        };
    }
    if dt == DT_INT {
        bound = if negative { 2147483648 } else { 2147483647 };
    }
    if dt == DT_SHORT {
        bound = if negative { 32768 } else { 32767 };
    }
    if dt == DT_BYTE {
        bound = if negative { 128 } else { 127 };
    }
    if dt == DT_UNSIGNEDLONG {
        bound = 18446744073709551615;
        valid = valid & (!negative | !nonzero);
    }
    if dt == DT_UNSIGNEDINT {
        bound = 4294967295;
        valid = valid & (!negative | !nonzero);
    }
    if dt == DT_UNSIGNEDSHORT {
        bound = 65535;
        valid = valid & (!negative | !nonzero);
    }
    if dt == DT_UNSIGNEDBYTE {
        bound = 255;
        valid = valid & (!negative | !nonzero);
    }
    if bound != 0 {
        valid = valid & !overflow & (magnitude <= bound);
    }
    (integer | binary | (dt == DT_DECIMAL)) & valid
}
pub fn is_numeric<T, let L: u32, let D: u32, let G: u32>(
    input: (Lane<T>, bool),
) -> (Lane<bool>, bool)
where
    T: CheckedLexicalOpening<L, D, G>,
{
    let (a, e, capacity) = read_input(input);
    let error = e | !a.cell.bound();
    (Lane { value: (a.cell.kind() == KIND_LITERAL) & numeric_lexical(a.cell.datatype(), a.lexical, false) & !error, capacity }, error)
}
pub fn lang_matches<let L: u32, let M: u32>(
    a: (Lane<StringLane<L>>, bool),
    b: (Lane<StringLane<M>>, bool),
) -> (Lane<bool>, bool) {
    let (a, ae) = a;
    let (b, be) = b;
    check_string(a.value);
    check_string(b.value);
    // The engine accepts both string literal kinds and compares their
    // lexical forms, including empty ranges and embedded NUL bytes.
    let error = ae | be;
    let mut prefix = b.value.len <= a.value.len;
    for i in 0..M {
        if i < b.value.len {
            let x = if i < L { a.value.bytes[i] } else { 0 };
            let y = b.value.bytes[i];
            let x = if (x >= 65) & (x <= 90) { x + 32 } else { x };
            let y = if (y >= 65) & (y <= 90) { y + 32 } else { y };
            prefix = prefix & (x == y);
        }
    }
    let mut boundary = a.value.len == b.value.len;
    for i in 0..L {
        boundary =
            boundary | ((i == b.value.len) & (i < a.value.len) & (a.value.bytes[i] == 45));
    }
    let mut first: u8 = 0;
    for i in 0..M {
        if i == 0 {
            first = b.value.bytes[i];
        }
    }
    let wildcard = (b.value.len == 1) & (first == 42);
    let result = (wildcard & (a.value.len > 0)) | (prefix & boundary);
    (Lane { value: result & !error, capacity: a.capacity | b.capacity }, error)
}
fn plain<let L: u32, let D: u32, let G: u32>(a: LexicalOpening<L, D, G>) -> bool {
    (a.cell.kind() == KIND_LITERAL) & (a.cell.datatype() == DT_STRING) & (a.language.len() == 0)
}
pub fn strdt<T, U, let L: u32, let D: u32, let G: u32, let N: u32, let E: u32, let H: u32>(
    a: (Lane<T>, bool),
    b: (Lane<U>, bool),
) -> (Lane<TermParts<L, N, 0>>, bool)
where
    T: CheckedLexicalOpening<L, D, G>,
    U: CheckedLexicalOpening<N, E, H>,
{
    let (a, ae, ac) = read_input(a);
    let (b, be, bc) = read_input(b);
    let dt = text::<N, N>(b.lexical);
    let err = ae | be | !a.cell.bound() | !b.cell.bound() | !plain(a) | (b.cell.kind() != KIND_IRI);
    (
        Lane {
            value: parts(
                KIND_LITERAL,
                text::<L, L>(a.lexical).value,
                dt.value,
                empty(),
            ),
            capacity: ac | bc | dt.capacity,
        }, err,
    )
}
pub fn strlang<T, U, let L: u32, let D: u32, let G: u32, let N: u32, let E: u32, let H: u32>(
    a: (Lane<T>, bool),
    b: (Lane<U>, bool),
) -> (Lane<TermParts<L, 53, N>>, bool)
where
    T: CheckedLexicalOpening<L, D, G>,
    U: CheckedLexicalOpening<N, E, H>,
{
    let (a, ae, ac) = read_input(a);
    let (b, be, bc) = read_input(b);
    let mut language = text::<N, N>(b.lexical);
    let valid = crate::expr_language::valid(b.lexical);
    for i in 0..N {
        let c = language.value.bytes[i];
        if (i < language.value.len) & (c >= 65) & (c <= 90) {
            language.value.bytes[i] = c + 32;
        }
    }
    let dt = text::<53, 53>(BoundedVec::from_array(
        "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString".as_bytes(),
    ));
    let err = ae | be | !a.cell.bound() | !b.cell.bound() | !plain(a) | !plain(b) | !valid;
    (
        Lane {
            value: parts(
                KIND_LITERAL,
                text::<L, L>(a.lexical).value,
                dt.value,
                language.value,
            ),
            capacity: ac | bc | dt.capacity | language.capacity,
        }, err,
    )
}

fn hex(c: u8) -> bool {
    digit(c) | ((c >= 65) & (c <= 70)) | ((c >= 97) & (c <= 102))
}
fn reference<let L: u32>(a: StringLane<L>) -> (bool, u32, u32, u32, u32, bool) {
    let mut scheme: u32 = 0;
    let mut path: u32 = 0;
    let mut stop = a.len;
    let mut hash = a.len;
    let mut valid = true;
    let mut can_scheme = true;
    let mut scheme_chars = true;
    for i in 0..L {
        if i < a.len {
            let c = a.bytes[i];
            valid = valid
                & (c > 32)
                & (c != 127)
                & (c != 60)
                & (c != 62)
                & (c != 34)
                & (c != 123)
                & (c != 125)
                & (c != 124)
                & (c != 92)
                & (c != 94)
                & (c != 96);
            if c == 37 {
                let x = if i + 1 < L { a.bytes[i + 1] } else { 0 };
                let y = if i + 2 < L { a.bytes[i + 2] } else { 0 };
                valid = valid & (i + 2 < a.len) & hex(x) & hex(y);
            }
            if (c == 35) & (hash == a.len) {
                hash = i;
            }
            if ((c == 63) | (c == 35)) & (stop == a.len) {
                stop = i;
            }
            if can_scheme {
                let alpha = ((c >= 65) & (c <= 90)) | ((c >= 97) & (c <= 122));
                if c == 58 {
                    valid = valid & scheme_chars & (i > 0);
                    scheme = i + 1;
                    can_scheme = false;
                } else if (c == 47) | (c == 63) | (c == 35) {
                    can_scheme = false;
                } else {
                    scheme_chars = scheme_chars
                        & (alpha | ((i > 0) & (digit(c) | (c == 43) | (c == 45) | (c == 46))));
                }
            }
        }
    }
    let x = if scheme < L { a.bytes[scheme] } else { 0 };
    let y = if scheme + 1 < L {
        a.bytes[scheme + 1]
    } else {
        0
    };
    let authority = (scheme + 1 < a.len) & (x == 47) & (y == 47);
    path = scheme;
    if authority {
        path = stop;
        for j in 0..L {
            let i = L - 1 - j;
            if (i >= scheme + 2) & (i < stop) & (a.bytes[i] == 47) {
                path = i;
            }
        }
    }
    (valid, scheme, path, stop, hash, authority)
}
// IP literals in brackets use either IPv6, optionally with an IPv4 tail,
// or IPvFuture. The surrounding authority parser fixes both delimiters.
fn ipv6<let L: u32>(a: StringLane<L>, start: u32, end: u32) -> bool {
    let mut good = (end >= start + 2) & (end <= start + 45);
    let mut groups: u32 = 0;
    let mut compressed = false;
    let mut digits: u32 = 0;
    let mut decimal = true;
    let mut leading_zero = false;
    let mut number: u32 = 0;
    let mut dots: u32 = 0;
    let mut colon = false;
    let mut double = false;
    for i in 0..46 {
        let pos = start + i;
        let c = if (pos < end) & (pos < L) { a.bytes[pos] } else { 0 };
        if pos <= end {
            let dot = c == 46;
            let more = c == 58;
            if more | dot | (pos == end) {
                if dot | (dots > 0) {
                    good = good & !more & decimal & (digits > 0) & (digits <= 3)
                        & (!leading_zero | (digits == 1)) & (number <= 255);
                    dots = dots + dot as u32;
                } else if digits > 0 {
                    groups = groups + 1;
                } else if more & colon {
                    good = good & !compressed;
                    compressed = true;
                } else if pos == end {
                    good = good & double;
                }
                digits = 0;
                decimal = true;
                number = 0;
            } else {
                good = good & hex(c) & (digits < 4) & !((i == 1) & colon);
                if digits == 0 { leading_zero = c == 48; }
                digits = digits + 1;
                decimal = decimal & digit(c);
                number = (number % 10000) * 10 + (c & 15) as u32;
            }
            double = more & colon;
            colon = more;
        }
    }
    groups = groups + if dots == 3 { 2 } else { 0 };
    good & ((dots == 0) | (dots == 3)) & (if compressed { groups < 8 } else { groups == 8 })
}

// RFC 3987 ucschar and iprivate. The lexical adapter already constrained
// canonical UTF-8. Accumulate a scalar until the next leading byte.
pub(crate) fn accumulate(cp: u32, byte: u8) -> u32 {
    if byte < 128 { byte as u32 }
    else if byte < 192 { (cp << 6) | (byte & 63) as u32 }
    else if byte < 224 { (byte & 31) as u32 }
    else if byte < 240 { (byte & 15) as u32 }
    else { (byte & 7) as u32 }
}

fn allowed_scalar(cp: u32, query: bool) -> bool {
    let plane = (cp & 65535) <= 65533;
    ((cp >= 160) & (cp <= 0xd7ff)) | ((cp >= 0xf900) & (cp <= 0xfdcf))
        | ((cp >= 0xfdf0) & (cp <= 0xffef))
        | (plane & (((cp >= 65536) & (cp < 0xe0000)) | ((cp >= 0xe1000) & (cp < 0xf0000))))
        | (query & (((cp >= 0xe000) & (cp < 0xf900)) | ((cp >= 0xf0000) & plane)))
}

fn reference_shape<let L: u32>(
    a: StringLane<L>, scheme: u32, path: u32, stop: u32, hash: u32, authority: bool,
) -> bool {
    let mut valid = true;
    let mut host = scheme + 2;
    let mut cp: u32 = 0;
    for i in 0..L {
        let c = a.bytes[i];
        cp = accumulate(cp, c);
        let next = if i + 1 < L { a.bytes[i + 1] } else { 0 };
        if i < a.len {
            if (c >= 128) & ((next & 192) != 128) {
                valid = valid & allowed_scalar(cp, (i > stop) & (i < hash));
            }
            if c == 35 { valid = valid & (i == hash); }
            if authority & (i >= scheme + 2) & (i < path) & (c == 64) {
                valid = valid & (host == scheme + 2);
                host = i + 1;
            }
        }
    }
    let bracket = authority & (host < path) & (if host < L { a.bytes[host] == 91 } else { false });
    let mut close = path;
    let mut port = false;
    let mut future = false;
    let mut separator = path;
    for i in 0..L {
        let c = a.bytes[i];
        if i < a.len {
            if bracket & (i == host) {
                assert_eq(c, 91);
            } else if bracket & (i > host) & (i < close) {
                if c == 93 {
                    close = i;
                } else if i == host + 1 {
                    future = (c == 118) | (c == 86);
                } else if future {
                    if (separator == path) & (c == 46) {
                        separator = i;
                    } else if separator == path {
                        valid = valid & hex(c);
                    } else {
                        valid = valid & (c < 128) & (c != 37) & (c != 91);
                    }
                }
            } else {
                valid = valid & (c != 91) & (c != 93);
                if authority & (i >= host) & (i < path) {
                    if port { valid = valid & digit(c); }
                    else if c == 58 { port = true; }
                    else { valid = valid & !bracket; }
                }
            }
        }
    }
    if bracket {
        let ip = if future { (separator > host + 2) & (separator + 1 < close) }
            else { ipv6(a, host + 1, close) };
        valid = valid & (close < path) & ip;
    }
    valid
}

// RFC 3986 section 5.2.4 on the bytes [start, end) of a merged path. Each
// segment includes the slash before it, which only the first one can lack.
// The stack holds the output position of each segment, so a parent segment
// pops one entry. Discarded suffixes are zero padded.
fn normalize<let N: u32>(
    raw: StringLane<N>, start: u32, end: u32, authority: bool,
) -> (StringLane<N>, bool) {
    let mut out = empty();
    let mut positions = [start; N + 1];
    let mut depth: u32 = 0;
    // The next byte to read, and the place where a segment without a slash
    // can begin: at the start, or after a dot segment removed from there.
    let mut resume: u32 = 0;
    let mut bare = start;
    for i in 0..N {
        let at = |k: u32| if i + k < N { raw.bytes[i + k] } else { 0 };
        let within = (i >= start) & (i < end) & (i >= resume);
        let slash = within & (raw.bytes[i] == 47);
        let free = within & (i == bare) & !slash;
        // The byte at end is a delimiter or padding, never a dot or a slash.
        let (x, y, z) = if slash { (at(1), at(2), at(3)) } else { (at(0), at(1), at(2)) };
        let text = i + slash as u32;
        let one = (slash | free) & (x == 46) & ((text + 1 == end) | (y == 47));
        let two = (slash | free) & (x == 46) & (y == 46) & ((text + 2 == end) | (z == 47));
        let removed = one | two;
        let after = text + if two { 2 } else { 1 };
        let last = removed & (after == end);
        if two & slash & (depth > 0) {
            depth = depth - 1;
            out.len = positions[depth];
        }
        let segment = (slash | free) & (!removed | (slash & last));
        positions[depth] = if segment { out.len } else { positions[depth] };
        depth = depth + segment as u32;
        let take = (i >= resume) & (i < raw.len) & (segment | !(slash | free));
        out.bytes[out.len] = raw.bytes[i];
        out.len = out.len + take as u32;
        if removed {
            // A slash after the dots starts the next segment, unless the
            // removed one had none before it.
            resume = after + (free & !last) as u32;
            bare = if free { resume } else { bare };
        }
    }
    for i in 0..N { out.bytes[i] = if i < out.len { out.bytes[i] } else { 0 }; }
    // Two slashes would introduce an authority.
    let doubled = if start + 1 < N { (out.bytes[start] == 47) & (out.bytes[start + 1] == 47) } else { false };
    (out, authority | !doubled)
}

// Resolution can grow the operand by at most the public base and one
// slash. An absolute string and an IRI term both retain their spelling.
pub(crate) fn resolve_iri<T, let L: u32, let D: u32, let G: u32, let B: u32>(
    input: (Lane<T>, bool), base: StringLane<B>,
) -> (Lane<StringLane<L + B + 1>>, bool)
where
    T: CheckedLexicalOpening<L, D, G>,
{
    let (a, error, capacity) = read_input(input);
    check_string(base);
    let source = text::<L, L>(a.lexical).value;
    let (basic, scheme, path, end, hash, auth) = reference(source);
    let valid = basic & reference_shape(source, scheme, path, end, hash, auth);
    let (base_ok, bs, bp, be, bh, ba) = reference(base);
    let base_valid = base_ok & (bs > 0) & reference_shape(base, bs, bp, be, bh, ba);
    let identity = a.cell.kind() == KIND_IRI;
    let relative = (scheme == 0) & !identity;
    let merge = relative & !auth & (end > 0);
    let mut directory = bp;
    for i in 0..B {
        if (i >= bp) & (i < be) & (base.bytes[i] == 47) { directory = i + 1; }
    }
    let rooted = source.bytes[0] == 47;
    let prefix = if !relative { 0 }
        else if auth { bs }
        else if end == 0 { if end == hash { bh } else { be } }
        else if rooted { bp }
        else { directory };
    let slash = merge & !rooted & ba & (bp == be);
    let start = prefix + slash as u32;
    let mut raw: StringLane<L + B + 1> = empty();
    for i in 0..B { raw.bytes[i] = if i < prefix { base.bytes[i] } else { 0 }; }
    raw.bytes[prefix] = if slash { 47 } else { 0 };
    for i in 0..L { raw.bytes[start + i] = source.bytes[i]; }
    raw.len = start + source.len;
    let mut err = error | !a.cell.bound() | (!identity & (!plain(a) | !valid | (relative & !base_valid)));
    // An empty path inherits the base path as it is written.
    if merge | (relative & auth) {
        let first = if auth { start + path } else { bp };
        let (normalized, good) = normalize(raw, first, start + end, auth | ba);
        raw = normalized;
        err = err | !good;
    }
    (Lane { value: raw, capacity }, err)
}

pub fn iri<T, let L: u32, let D: u32, let G: u32>(
    input: (Lane<T>, bool), base: StringLane<L>,
) -> (Lane<TermParts<L, 0, 0>>, bool)
where
    T: CheckedLexicalOpening<L, D, G>,
{
    let (resolved, err) = resolve_iri(input, base);
    let mut value = empty();
    value.len = if resolved.value.len <= L { resolved.value.len } else { 0 };
    for i in 0..L { value.bytes[i] = if i < value.len { resolved.value.bytes[i] } else { 0 }; }
    (Lane {
        value: parts(KIND_IRI, value, empty(), empty()),
        capacity: resolved.capacity | (!err & (resolved.value.len > L)),
    }, err)
}

// Computed numeric results already carry their primitive datatype. This avoids
// requiring floating lexical serialization to implement DATATYPE(arithmetic).
pub fn numeric_datatype(
    input: (Lane<crate::expr_core::Numeric>, bool),
) -> (Lane<TermParts<40, 0, 0>>, bool) {
    let (a, e) = input;
    let n = if e {
        crate::expr_core::zero_numeric()
    } else {
        a.value
    };
    crate::expr_core::check_numeric(n);
    let lexical = if n.ty == crate::expr_core::INTEGER {
        text::<40, 40>(BoundedVec::from_array("http://www.w3.org/2001/XMLSchema#integer".as_bytes()))
            .value
    } else if n.ty == crate::expr_core::DECIMAL {
        text::<40, 40>(BoundedVec::from_array("http://www.w3.org/2001/XMLSchema#decimal".as_bytes()))
            .value
    } else if n.ty == crate::expr_core::FLOAT {
        text::<40, 38>(
            BoundedVec::from_array("http://www.w3.org/2001/XMLSchema#float".as_bytes()),
        )
            .value
    } else {
        text::<40, 39>(
            BoundedVec::from_array("http://www.w3.org/2001/XMLSchema#double".as_bytes()),
        )
            .value
    };
    (Lane { value: parts(KIND_IRI, lexical, empty(), empty()), capacity: a.capacity }, e)
}
