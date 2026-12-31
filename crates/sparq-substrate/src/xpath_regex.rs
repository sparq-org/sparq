//! XPath regular expressions in the syntax of the `regex` crate.
//!
//! SPARQL's `REGEX` and `REPLACE`, and SHACL's `sh:pattern`, take the patterns of XPath
//! (`fn:matches` and `fn:replace` in "XQuery and XPath Functions and Operators"). The `regex`
//! crate reads many of them differently, often without an error: `[A-Z-[OI]]` is a union
//! there, `\s` matches a no-break space, and `$1c` in a replacement names the group `1c`.
//! [`pattern`] and [`replacement`] rewrite both texts. They don't compile anything.
//!
//! **More than XPath is accepted.** Escapes and groups that XPath doesn't have, such as `\b`,
//! `\x41` and `(?i)`, keep their meaning in the `regex` crate.
//!
//! **What differs from XPath.** These follow the `regex` crate:
//!
//! - `\w` matches `_` and no symbols such as `+`, as in other SPARQL engines.
//! - Inside `[…]`, the flag `i` also applies to `\p{Lu}` and `\p{Ll}`.
//! - With the flag `m`, `^` also matches after a line feed that ends the text.
//! - Back-references such as `\1` and blocks such as `\p{IsGreek}` are errors.

use std::borrow::Cow;

/// XML 1.0 `NameStartChar`, which is `\i`, as the inside of a character class.
macro_rules! name_start {
    () => {
        concat!(
            r":A-Z_a-z\x{C0}-\x{D6}\x{D8}-\x{F6}\x{F8}-\x{2FF}\x{370}-\x{37D}",
            r"\x{37F}-\x{1FFF}\x{200C}-\x{200D}\x{2070}-\x{218F}\x{2C00}-\x{2FEF}",
            r"\x{3001}-\x{D7FF}\x{F900}-\x{FDCF}\x{FDF0}-\x{FFFD}\x{10000}-\x{EFFFF}"
        )
    };
}
const NAME_START: &str = name_start!();
/// XML 1.0 `NameChar`, which is `\c`.
const NAME: &str = concat!(
    name_start!(),
    r"\-.0-9\x{B7}\x{300}-\x{36F}\x{203F}-\x{2040}"
);
const SPACE: &str = r" \t\n\r";
const NO_LINE_END: &str = r"[^\n\r]";

/// The text to give to the `regex` crate for an XPath `pattern`.
///
/// Of `flags`, `x` is applied here and must not be passed on. `i`, `s` and `m` have to be
/// passed on: with `s`, the dots stay in the pattern. For the flag `q`, which makes every
/// character literal, use `regex::escape` instead.
///
/// An error says why the pattern can't be used. `Ok` doesn't mean that it is valid: the
/// `regex` crate reports the mistakes that it understands the same way.
pub fn pattern<'a>(pattern: &'a str, flags: &str) -> Result<Cow<'a, str>, &'static str> {
    let skip_space = flags.contains('x') && pattern.contains(is_space);
    // Without the flag `s`, the dot of XPath stops at a carriage return too.
    let lines = !flags.contains('s');
    let rewritten = |c| matches!(c, '\\' | '[') || (lines && c == '.');
    if !skip_space && !pattern.contains(rewritten) {
        return Ok(Cow::Borrowed(pattern));
    }
    let fold = flags.contains('i');
    let mut out = String::with_capacity(pattern.len());
    let mut rest = pattern.chars();
    // `x` takes white space away before the pattern is read, except inside `[…]`.
    let next = |rest: &mut std::str::Chars<'_>| {
        rest.by_ref().find(|&c| !(skip_space && is_space(c)))
    };
    while let Some(c) = next(&mut rest) {
        match c {
            '[' => class(&mut rest, &mut out)?,
            '.' if lines => out.push_str(NO_LINE_END),
            '\\' => match next(&mut rest).ok_or(LONE_BACKSLASH)? {
                e @ ('p' | 'P') => {
                    let mut name = String::new();
                    if next(&mut rest.clone()) == Some('{') {
                        while !name.ends_with('}') {
                            name.push(next(&mut rest).ok_or(OPEN_PROPERTY)?);
                        }
                    } else {
                        name.extend(next(&mut rest));
                    }
                    let property = property(e, &name)?;
                    // `\p{Lu}` stays upper case with the flag `i`.
                    out.push_str(&if fold { format!("(?-i:{property})") } else { property });
                }
                e => match multi_character_class(e) {
                    Some(class) => out.push_str(&class),
                    None => out.extend(['\\', e]),
                },
            },
            c => out.push(c),
        }
    }
    Ok(Cow::Owned(out))
}

const LONE_BACKSLASH: &str = "a pattern can't end with a single backslash";
const OPEN_CLASS: &str = "a character class has no closing bracket";
const OPEN_PROPERTY: &str = "\\p{ has no closing brace";

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

/// The escapes that stand for many characters and that the `regex` crate lacks or reads
/// differently.
fn multi_character_class(escape: char) -> Option<String> {
    let (not, class) = match escape {
        's' => ("", SPACE),
        'S' => ("^", SPACE),
        'i' => ("", NAME_START),
        'I' => ("^", NAME_START),
        'c' => ("", NAME),
        'C' => ("^", NAME),
        _ => return None,
    };
    Some(format!("[{not}{class}]"))
}

/// `\p` or `\P` with the rest, `{…}` or one letter.
fn property(escape: char, name: &str) -> Result<String, &'static str> {
    // The regex crate would read the block `IsGreek` as the script Greek, another set.
    let bare = name.trim_start_matches(['{', '^']);
    if bare.get(..2).is_some_and(|is| is.eq_ignore_ascii_case("is")) {
        return Err("blocks such as \\p{IsBasicLatin} are not supported");
    }
    Ok(format!("\\{escape}{name}"))
}

/// Translates a character class. Its opening bracket is read already.
///
/// `[a-z-[aeiou]]` takes the vowels away. The regex crate writes that `[a-z--[aeiou]]`, and it
/// has the operators `--`, `&&` and `~~` where XPath has only characters.
fn class(rest: &mut std::str::Chars<'_>, out: &mut String) -> Result<(), &'static str> {
    // How many classes are open: each one takes from the one before.
    let mut open = 1usize;
    loop {
        out.push('[');
        let mut items = String::new();
        let not = rest.clone().next() == Some('^');
        if not {
            rest.next();
        }
        let subtraction = loop {
            let start = items.len();
            match rest.next().ok_or(OPEN_CLASS)? {
                ']' if start > 0 => break false,
                '-' if start > 0 && rest.clone().next() == Some('[') => {
                    rest.next();
                    break true;
                }
                '[' | ']' => return Err("[ and ] need a backslash inside a character class"),
                c => {
                    let single = class_item(c, rest, &mut items)?;
                    let mut ahead = rest.clone();
                    let range = single
                        && ahead.next() == Some('-')
                        && !matches!(ahead.next(), Some('[' | ']') | None);
                    if range {
                        rest.next();
                        items.push('-');
                        let end = rest.next().ok_or(OPEN_CLASS)?;
                        if !class_item(end, rest, &mut items)? {
                            return Err("a range in a character class has to end with a character");
                        }
                    }
                }
            }
        };
        match (not, subtraction) {
            (false, _) => out.push_str(&items),
            // `^` belongs to the first class alone.
            (true, true) => out.extend(["[^", &items, "]"]),
            (true, false) => out.extend(["^", &items]),
        }
        if !subtraction {
            break;
        }
        out.push_str("--");
        open += 1;
    }
    out.push(']');
    for _ in 1..open {
        if rest.next() != Some(']') {
            return Err("a subtraction has to be the last part of a character class");
        }
        out.push(']');
    }
    Ok(())
}

/// Adds the character `c`, or the escape that it starts, to a class. `true` if that is a
/// single character, which can start or end a range.
fn class_item(
    c: char,
    rest: &mut std::str::Chars<'_>,
    out: &mut String,
) -> Result<bool, &'static str> {
    if c != '\\' {
        if matches!(c, '^' | '-' | '&' | '~') {
            out.push('\\');
        }
        out.push(c);
        return Ok(true);
    }
    let escape = rest.next().ok_or(LONE_BACKSLASH)?;
    if let Some(class) = multi_character_class(escape) {
        out.push_str(&class);
        return Ok(false);
    }
    // The rest of an escape with braces, or of `digits` characters.
    let mut tail = |digits: usize| -> Result<String, &'static str> {
        let mut tail = String::new();
        let braces = rest.clone().next() == Some('{');
        while if braces { !tail.ends_with('}') } else { tail.chars().count() < digits } {
            tail.push(rest.next().ok_or(OPEN_CLASS)?);
        }
        Ok(tail)
    };
    match escape {
        'p' | 'P' => out.push_str(&property(escape, &tail(1)?)?),
        'd' | 'D' | 'w' | 'W' => out.extend(['\\', escape]),
        _ => {
            let tail = match escape {
                'x' => tail(2)?,
                'u' => tail(4)?,
                'U' => tail(8)?,
                _ => String::new(),
            };
            out.extend(['\\', escape]);
            out.push_str(&tail);
            return Ok(true);
        }
    }
    Ok(false)
}

/// The text to give to the `regex` crate for the third argument of `fn:replace`, with a
/// pattern that has `groups` groups. With the flag `q` the replacement is literal: write
/// `$$` for each `$` instead of calling this.
///
/// `$N` is a group, and `$0` the whole match. If there is no group `N`, the longest beginning
/// of `N` that is a group counts, so with one group `$12` is that group and then a `2`. A
/// group that doesn't exist at all is empty. `\$` and `\\` are the two characters. `None` for
/// any other `$` or `\`, which XPath refuses.
pub fn replacement(text: &str, groups: usize) -> Option<Cow<'_, str>> {
    if !text.bytes().any(|b| matches!(b, b'$' | b'\\')) {
        return Some(Cow::Borrowed(text));
    }
    // Most replacements need no change: `$` and one digit, where no letter or digit follows.
    let same = text.split('$').skip(1).all(|after| {
        let mut bytes = after.bytes();
        bytes.next().and_then(|b| digit(&b)).is_some_and(|group| group <= groups)
            && !bytes.next().is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
    });
    if same && !text.contains('\\') {
        return Some(Cow::Borrowed(text));
    }
    let mut out = String::with_capacity(text.len() + 8);
    let mut rest = text;
    while let Some(at) = rest.find(['$', '\\']) {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        if rest.as_bytes()[at] == b'\\' {
            out.push_str(match after.as_bytes().first()? {
                b'$' => "$$",
                b'\\' => "\\",
                _ => return None,
            });
            rest = &after[1..];
            continue;
        }
        let mut group = digit(after.as_bytes().first()?)?;
        let mut read = 1;
        for next in after.as_bytes()[1..].iter().map_while(digit) {
            let longer = group * 10 + next;
            if longer > groups {
                break;
            }
            (group, read) = (longer, read + 1);
        }
        if group <= groups {
            out.extend(["${", &after[..read], "}"]);
        }
        rest = &after[read..];
    }
    out.push_str(rest);
    Some(Cow::Owned(out))
}

fn digit(byte: &u8) -> Option<usize> {
    byte.is_ascii_digit().then(|| usize::from(byte - b'0'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(source: &str, text: &str, flags: &str) -> Option<bool> {
        let source = pattern(source, flags).ok()?;
        regex::RegexBuilder::new(&source)
            .case_insensitive(flags.contains('i'))
            .build()
            .ok()
            .map(|re| re.is_match(text))
    }

    #[test]
    fn a_class_can_take_characters_away() {
        for (source, yes, no) in [
            ("^[a-z-[aeiou]]+$", "xyz", "xyza"),
            ("^[^a-z-[AB]]+$", "CD1", "CA"),
            ("^[a-z-[^aeiou]]+$", "aei", "aeix"),
            ("^[a-z-[a-m-[e]]]+$", "xyze", "a"),
            (r"^[\w-[\d]]+$", "ab", "a1"),
            (r"^[\i-[:]][\c-[:]]*$", "a1", "a:1"),
        ] {
            assert_eq!(matches(source, yes, ""), Some(true), "{source} {yes}");
            assert_eq!(matches(source, no, ""), Some(false), "{source} {no}");
        }
        assert_eq!(matches("[A-Z-[OI]]", "o", "i"), Some(false));
        assert_eq!(matches("[A-Z-[OI]]", "a", "i"), Some(true));
    }

    #[test]
    fn a_dot_ends_at_a_line_end() {
        for (source, text) in [("^a.b$", "a.b"), ("^a.*b$", "a€b"), (r"^a\..b$", "a.xb"), ("^a[.]b$", "a.b")] {
            assert_eq!(matches(source, text, ""), Some(true), "{source}");
        }
        for (source, text) in [("a.b", "a\nb"), ("a.b", "a\rb"), ("^.*$", "a\r"), (r"a\.b", "axb"), ("a[.]b", "a\rb")] {
            assert_eq!(matches(source, text, ""), Some(false), "{source}");
        }
        assert_eq!(pattern("a.b", "s"), Ok("a.b".into()));
        assert_eq!(pattern("a.b[.]", "s"), Ok("a.b[.]".into()));
    }

    /// `&&`, `--` and `~~` are operators in the regex crate, and `[` opens a class.
    #[test]
    fn a_class_has_no_other_operators() {
        for (source, yes, no) in [
            ("^[a&&b]+$", "a&b", "c"),
            ("^[a~~b]+$", "a~b", "c"),
            ("^[+--]+$", "+,-", "."),
            ("^[a^]+$", "a^", "b"),
            ("^[-a]+$", "-a", "b"),
            ("^[a-]+$", "-a", "b"),
            ("^[a-c-9]+$", "b-9", "5"),
            (r"^[\w-.]+$", "a-.", "+"),
            (r"^[\[\]]+$", "[]", "a"),
            (r"^[\x30-\x{32}]+$", "012", "3"),
            (r"^[\u0030-2\U00000041]+$", "012A", "3"),
        ] {
            assert_eq!(matches(source, yes, ""), Some(true), "{source} {yes}");
            assert_eq!(matches(source, no, ""), Some(false), "{source} {no}");
        }
        for wrong in ["[a--b]", "[[a]b]", "[a[b]]", "[]", "[^]", "[]a]", "[a", "[a-[b]", "[a-[b]c]", "[a-\\d]", "[z-a]", "[\\"] {
            assert_eq!(matches(wrong, "a", ""), None, "{wrong}");
        }
    }

    #[test]
    fn escapes_have_the_sets_of_xpath() {
        for (source, yes, no) in [
            (r"^\s$", "\r", "\u{A0}"),
            (r"^[\s]$", " ", "\u{2003}"),
            (r"^\S$", "\u{A0}", "\t"),
            (r"^\i\c*$", "x:y-z.1", "1x"),
            (r"^\I\C$", "1/", "a/"),
            (r"^\p{Lu}\P{Lu}$", "Ab", "AB"),
            (r"^\pL$", "a", "1"),
            (r"^\\s$", "\\s", " "),
            (r"\bdog\b", "a dog", "dogs"),
        ] {
            assert_eq!(matches(source, yes, ""), Some(true), "{source} {yes}");
            assert_eq!(matches(source, no, ""), Some(false), "{source} {no}");
        }
        for wrong in [r"\p{IsGreek}", r"\p{isGreek}", r"[\p{^IsGreek}]", r"\p{Lu", r"\p", r"(a)\1", "a\\"] {
            assert_eq!(matches(wrong, "a", ""), None, "{wrong}");
        }
    }

    #[test]
    fn the_flag_i_keeps_a_category() {
        assert_eq!(matches(r"^\p{Lu}$", "a", "i"), Some(false));
        assert_eq!(matches(r"^\P{Lu}$", "a", "i"), Some(true));
        assert_eq!(matches(r"^\p{Lu}b$", "AB", "i"), Some(true));
    }

    /// The flag `x` takes white space away and knows no comments.
    #[test]
    fn the_flag_x_removes_white_space() {
        for (source, text) in [
            (" a b\n# c ", "ab#c"),
            (r"a\ s b", "a b"),
            ("a[ ]b", "a b"),
            (r"^\p{ L u } $", "A"),
            (r"^[\p{Lu} ] $", " "),
        ] {
            assert_eq!(matches(source, text, "x"), Some(true), "{source}");
        }
        assert_eq!(matches("^a b$", "a b", "x"), Some(false));
        assert_eq!(matches("^a b$", "a b", ""), Some(true));
    }

    #[test]
    fn a_plain_pattern_stays_as_it_is() {
        for source in ["", "^ab+(c|d)*?$", "a{2,3}.#é"] {
            assert!(matches!(pattern(source, "ims"), Ok(Cow::Borrowed(same)) if same == source));
        }
    }

    /// Nesting costs neither the stack nor quadratic time.
    #[test]
    fn a_deep_pattern_returns() {
        let deep = |n: usize| "[a-".repeat(n) + "[b]" + &"]".repeat(n);
        assert_eq!(matches(&deep(20), "a", ""), Some(false));
        assert_eq!(pattern(&deep(200_000), "").map(|p| p.len()), Ok(1_000_003));
        assert!(regex::Regex::new(&pattern(&deep(200_000), "").unwrap()).is_err());
    }

    fn replace(source: &str, text: &str, by: &str) -> Option<String> {
        let re = regex::Regex::new(source).unwrap();
        let by = replacement(by, re.captures_len() - 1)?;
        Some(re.replace_all(text, &*by).into_owned())
    }

    #[test]
    fn a_replacement_follows_xpath() {
        for (source, text, by, expected) in [
            ("^(.*?)d(.*)$", "darted", "$1c$2", "carted"),
            ("(a)", "abc", "[$12]", "[a2]bc"),
            ("(a)", "abc", "[$01]", "[a]bc"),
            ("(a)", "abc", "[$2]", "[]bc"),
            ("(a)", "abc", "[$20]", "[0]bc"),
            ("a", "abc", "[$0]", "[a]bc"),
            ("a", "abc", "[$1]", "[]bc"),
            ("a", "abc", r"\$1\\$0", r"$1\abc"),
            ("(a)|b", "abc", "<$1>", "<a><>c"),
            ("(((((((((((a)))))))))))", "a", "$11$110$12", "aa0a2"),
            ("a", "abc", "é$0日", "éa日bc"),
        ] {
            assert_eq!(replace(source, text, by).as_deref(), Some(expected), "{by}");
        }
        for wrong in ["$", "a$", "$a", "${1}", "$$", "\\", "\\1", "\\n", "$é", "\\é"] {
            assert_eq!(replacement(wrong, 1), None, "{wrong}");
        }
        assert!(matches!(replacement("a{1}", 1), Some(Cow::Borrowed("a{1}"))));
        assert!(matches!(replacement("<$1-$0>", 1), Some(Cow::Borrowed(_))));
    }
}
