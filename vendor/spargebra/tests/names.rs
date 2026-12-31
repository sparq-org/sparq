//! Every name that the SPARQL grammar allows, and no other (SPARQ-PATCHES.md §30).

#![allow(clippy::tests_outside_test_module)]

use spargebra::SparqlParser;

/// `PN_CHARS_BASE | '_'`
fn pn_chars_u(c: char) -> bool {
    matches!(u32::from(c), 0x41..=0x5A | 0x61..=0x7A | 0x5F | 0xC0..=0xD6 | 0xD8..=0xF6
        | 0xF8..=0x2FF | 0x370..=0x37D | 0x37F..=0x1FFF | 0x200C..=0x200D | 0x2070..=0x218F
        | 0x2C00..=0x2FEF | 0x3001..=0xD7FF | 0xF900..=0xFDCF | 0xFDF0..=0xFFFD
        | 0x10000..=0xEFFFF)
}

/// `[0-9] | #x00B7 | [#x0300-#x036F] | [#x203F-#x2040]`
fn further(c: char) -> bool {
    c.is_ascii_digit() || matches!(u32::from(c), 0xB7 | 0x300..=0x36F | 0x203F..=0x2040)
}

/// `first ((then | '.')* then)?`
fn dotted(name: &str, first: impl Fn(char) -> bool, then: impl Fn(char) -> bool) -> bool {
    name.starts_with(first) && name.ends_with(&then) && name.chars().skip(1).all(|c| c == '.' || then(c))
}

fn pn_prefix(name: &str) -> bool {
    name.is_empty()
        || dotted(name, |c| c != '_' && pn_chars_u(c), |c| c == '-' || pn_chars_u(c) || further(c))
}

fn blank_node_label(name: &str) -> bool {
    dotted(
        name,
        |c| c.is_ascii_digit() || pn_chars_u(c),
        |c| c == '-' || pn_chars_u(c) || further(c),
    )
}

fn pn_local(name: &str) -> bool {
    // A percent escape or an escaped character counts like a letter.
    let name = name.replace("%4f", "x").replace("\\~", "x").replace("\\.", "x");
    name.is_empty()
        || dotted(
            &name,
            |c| c == ':' || c.is_ascii_digit() || pn_chars_u(c),
            |c| c == ':' || c == '-' || pn_chars_u(c) || further(c),
        )
}

fn varname(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_digit() || pn_chars_u(c))
        && name.chars().all(|c| pn_chars_u(c) || further(c))
}

/// All texts of up to four of `parts`.
fn texts(parts: &[&str]) -> Vec<String> {
    let mut texts = vec![String::new()];
    let mut start = 0;
    for _ in 0..4 {
        let end = texts.len();
        for i in start..end {
            texts.extend(parts.iter().map(|part| format!("{}{part}", texts[i])).collect::<Vec<_>>());
        }
        start = end;
    }
    texts
}

fn parses(query: &str) -> bool {
    SparqlParser::new().parse_query(query).is_ok()
}

#[test]
fn names_follow_the_grammar() {
    let mut names = 0;
    for text in texts(&["a", "1", ".", "-", ":", "%4f", "\\~", "\\.", "\u{10400}", "\u{B7}"]) {
        let query = format!("PREFIX e: <http://e/> DESCRIBE e:{text}");
        assert_eq!(parses(&query), pn_local(&text), "e:{text}");
        names += 1;
    }
    for text in texts(&["a", "1", ".", "-", "_", "\u{10400}", "\u{B7}"]) {
        let query = format!("SELECT * {{ <e:s> <e:p> _:{text} }}");
        // The dot after a label ends the triple.
        let label = text.strip_suffix('.').unwrap_or(&text);
        assert_eq!(parses(&query), blank_node_label(label), "_:{text}");
        let query = format!("PREFIX {text}: <http://e/> SELECT * {{ {text}:s {text}:p {text}:o }}");
        assert_eq!(parses(&query), pn_prefix(&text), "{text}:");
        // Not after a predicate, where `?` can also end a property path.
        let query = format!("SELECT ?{text} {{ }}");
        assert_eq!(parses(&query), varname(&text), "?{text}");
        names += 3;
    }
    assert_eq!(names, 11_111 + 3 * 2_801);
}

#[test]
fn every_letter_of_the_grammar_is_in_names() {
    for c in (0..=0x10_FFFF).filter_map(char::from_u32).filter(|c| !c.is_ascii()) {
        // The ranges end between these, so the rest of each block is like its neighbours.
        if u32::from(c) % 0x100 > 3 && u32::from(c) > 0x3000 && u32::from(c) % 0x10 != 0xF {
            continue;
        }
        let query = format!("SELECT ?{c} {{ }}");
        assert_eq!(parses(&query), pn_chars_u(c), "U+{:04X}", u32::from(c));
    }
}

#[test]
fn a_name_keeps_all_its_dots() {
    let query = "PREFIX dbr: <http://dbpedia.org/resource/> \
        SELECT * { dbr:J._R._R._Tolkien ?p dbr:v1.0.2. ?s ?q dbr:a...b..c }";
    let text = SparqlParser::new().parse_query(query).expect(query).to_string();
    for name in ["J._R._R._Tolkien", "v1.0.2", "a...b..c"] {
        assert!(text.contains(&format!("<http://dbpedia.org/resource/{name}>")), "{text}");
    }
}
