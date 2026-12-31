//! Percent-encoding helpers shared across the workspace (RFC 3986 §2.1).
//!
//! [`decode`] is the lenient decoder several crates had their own copy of: every valid
//! `%XX` pair becomes its byte, a stray `%` or malformed escape passes through verbatim,
//! and the decoded bytes are read as UTF-8 lossily. With `plus_as_space` it decodes an
//! `application/x-www-form-urlencoded` component (`+` → space). [`encode`] escapes every
//! byte outside the RFC 3986 unreserved set as uppercase `%XX`.

/// Percent-decodes `s`, leniently: valid `%XX` pairs (either hex case) decode to their
/// byte, a `%` not followed by two hex digits is kept verbatim, and the result is read as
/// UTF-8 with invalid sequences replaced by U+FFFD. With `plus_as_space`, `+` decodes to a
/// space (form-urlencoded); a `%2B` still decodes to `+`.
pub fn decode(s: &str, plus_as_space: bool) -> String {
    // Decoding never grows the text, so it can happen in place.
    let mut out = s.as_bytes().to_vec();
    let (mut read, mut write) = (0, 0);
    while let Some(&byte) = out.get(read) {
        read += 1;
        out[write] = match byte {
            b'%' => match out
                .get(read..read + 2)
                .map(|hex| (nibble(hex[0]), nibble(hex[1])))
            {
                Some((Some(h), Some(l))) => {
                    read += 2;
                    (h << 4) | l
                }
                _ => b'%',
            },
            b'+' if plus_as_space => b' ',
            _ => byte,
        };
        write += 1;
    }
    out.truncate(write);
    // Only malformed input needs the replacing copy.
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// Percent-encodes `s` for a URL component: the RFC 3986 unreserved characters
/// (`A-Z a-z 0-9 - _ . ~`) pass through and every other byte becomes uppercase `%XX`.
pub fn encode(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[usize::from(b >> 4)] as char);
            out.push(HEX[usize::from(b & 0xF)] as char);
        }
    }
    out
}

fn nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_valid_escapes_either_case() {
        assert_eq!(decode("a%20b%2fc%2F", false), "a b/c/");
        assert_eq!(decode("caf%C3%A9", false), "café");
    }

    #[test]
    fn decode_keeps_malformed_and_truncated_escapes() {
        assert_eq!(decode("100%", false), "100%");
        assert_eq!(decode("%4", false), "%4");
        assert_eq!(decode("%zz%41", false), "%zzA");
        assert_eq!(decode("%%41", false), "%A");
    }

    #[test]
    fn decode_plus_only_in_form_mode() {
        assert_eq!(decode("a+b%2Bc", true), "a b+c");
        assert_eq!(decode("a+b%2Bc", false), "a+b+c");
    }

    #[test]
    fn decode_invalid_utf8_is_lossy() {
        assert_eq!(decode("%FF", false), "\u{FFFD}");
    }

    #[test]
    fn encode_escapes_all_but_unreserved() {
        assert_eq!(encode("aZ0-_.~"), "aZ0-_.~");
        assert_eq!(encode("{ }"), "%7B%20%7D");
        assert_eq!(encode("http://ex/g1"), "http%3A%2F%2Fex%2Fg1");
        assert_eq!(encode("é"), "%C3%A9");
    }

    #[test]
    fn round_trip() {
        for s in ["", "plain", "a b+c/%", "SELECT * { ?s ?p \"é\" }", "%zz"] {
            assert_eq!(decode(&encode(s), false), s);
            assert_eq!(decode(&encode(s), true), s);
        }
    }

    /// Every short string over the characters that matter, against a decoder
    /// that copies byte by byte.
    #[test]
    fn decode_matches_a_plain_copy() {
        fn reference(bytes: &[u8], plus: bool) -> Vec<u8> {
            match bytes {
                [] => Vec::new(),
                [b'%', h, l, rest @ ..] if h.is_ascii_hexdigit() && l.is_ascii_hexdigit() => {
                    let hex = std::str::from_utf8(&bytes[1..3]).unwrap();
                    let byte = u8::from_str_radix(hex, 16).unwrap();
                    [vec![byte], reference(rest, plus)].concat()
                }
                [b'+', rest @ ..] if plus => [b" ".to_vec(), reference(rest, plus)].concat(),
                [byte, rest @ ..] => [vec![*byte], reference(rest, plus)].concat(),
            }
        }
        const PARTS: [&str; 8] = ["%", "+", "2", "C", "b", "g", "%C3", "\u{e9}"];
        let len = if cfg!(miri) { 3 } else { 5 };
        for n in 0..8usize.pow(len) {
            let text: String = (0..len).map(|i| PARTS[n >> (3 * i) & 7]).collect();
            for plus in [false, true] {
                let want = reference(text.as_bytes(), plus);
                let want = String::from_utf8_lossy(&want);
                assert_eq!(decode(&text, plus), want, "{text} {plus}");
            }
        }
    }
}
