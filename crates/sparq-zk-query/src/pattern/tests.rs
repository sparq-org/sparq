use super::*;
use crate::{capacity::Bounds, lower::lower};
use regex::{NoExpand, RegexBuilder};

const BOUNDS: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 4,
    rows_per_table: 2,
};

fn text(s: &str) -> Term {
    Literal::new_simple_literal(s).into()
}

// Expected results from F&O 3.1 §5.6 and XSD 1.1 Appendix G. In each
// row the first input matches and the second does not.
#[test]
fn xpath_character_sets_and_flags() {
    for (pattern, flags, yes, no) in [
        ("^[A-Za-z-[eo]]+$", "", "HLL", "HeLLo"),
        ("^[a-z-[d-z-[x]]]+$", "", "abcx", "abcd"),
        ("^[^a-z-[X]]$", "", "Y", "X"),
        ("^[^a-z-[x]]$", "", "X", "x"),
        ("^[a-z-[^aeiou]]$", "", "o", "b"),
        ("^[-0-9]+$", "", "-12", "ab"),
        ("^[a-]+$", "", "a-", "b"),
        ("^[a--[a]]$", "", "-", "a"),
        ("^[a-k-z]+$", "", "a-kz", "y"),
        ("^[a-k-m-z]+$", "", "k-mz", "l"),
        ("^[a-k--[b]]+$", "", "a-k", "b"),
        ("^[a-k---[b]]+$", "", "a-k", "b"),
        ("^[---[a]]$", "", "-", "a"),
        (r"^[\d---[1]]$", "", "-", "1"),
        (r"^[\d-z]+$", "", "1-z", "a"),
        (r"^[\w-.]+$", "", "a-b.c", "_"),
        (r"^[\d-[1]]+$", "", "2", "1"),
        ("^[--]$", "", "-", "a"),
        (r"^[a\--c]$", "", "b", "d"),
        (r"^[\[\]\\]+$", "", "[]\\", "-"),
        (r"^\w+$", "", "C++", "a_b"),
        (r"^\W+$", "", "_\u{a0}\0", "+"),
        (r"x\sy", "", "x\ry", "x\u{a0}y"),
        (r"^\s+$", "", " \t\n\r", "\u{b}"),
        (r"\S", "", "\u{a0}", "\t"),
        (r"^\d+$", "", "1٢９", "Ⅲ"),
        (r"^\D$", "", "²", "٢"),
        (r"^\i\c*$", "", ":名.7-\u{b7}\u{301}", "7a"),
        (r"^\i\c*$", "", "_:𐀀\u{effff}", "\u{f0000}"),
        (r"^\I\C$", "", "3!", "_-"),
        (r"^\C$", "", "!", ":"),
        (r"^\I$", "", "-", ":"),
        (r"^\p{Lu}$", "i", "A", "a"),
        (r"^\P{Lu}$", "i", "a", "A"),
        (r"^[\p{Lu}a]$", "i", "a", "b"),
        (r"^\p{Sm}$", "", "+", "_"),
        (r"^x.y$", "", "x😀y", "x\ry"),
        ("^x.y$", "", "x\u{2028}y", "x\ny"),
        ("^x..y$", "ss", "x\r\ny", "x\ny"),
        ("a#b", "x", "a#b", "a b"),
        ("^ a[ ] \t b\r\n $", "xx", "a b", "ab"),
        (r"hello\ sworld", "x", "hello world", "helloworld"),
        (r"\[ a \]", "x", "[a]", "[ a ]"),
        ("^a\u{a0}b$", "x", "a\u{a0}b", "ab"),
        ("a .^$", "ssmmxxqqii", "A .^$", "A.^$"),
        (r"\b{", "q", r"x\b{y", "b{"),
        ("k", "i", "K", "q"),
        ("^[A-Z-[IO]]$", "i", "K", "o"),
        ("^[^Q]$", "i", "r", "q"),
        // Case variants share a lower or an upper case, in one step only.
        ("^[a-z]+$", "i", "ıſ\u{212a}", "é"),
        ("^[^a-z]$", "i", "é", "ı"),
        ("^ı$", "i", "i", "İ"),
        ("^ϑ$", "i", "θ", "ϴ"),
        ("^θ+$", "i", "ϑϴΘ", "o"),
        ("^\u{390}$", "i", "\u{1fd3}", "ι"),
        ("^ß$", "i", "ẞ", "s"),
        ("^(?:ab|c){2,3}?$", "", "abc", "ab"),
        ("^(ab)?c{2,}$", "", "abccc", "abc"),
        ("^a{2}$", "", "aa", "a"),
        ("^a{0001,02}$", "", "aa", "aaa"),
        ("^a{0}b$", "", "b", "ab"),
        (r"^\^\$\|\.\?\*\+\(\)\{\}\-$", "", "^$|.?*+(){}-", "a"),
        (r"^\n\r\t$", "", "\n\r\t", "nrt"),
        ("^a$", "", "a", "a\n"),
        ("^a$", "m", "b\na\n", "b\ra\r"),
        ("^$", "m", "a\n\n", "a\n"),
        ("^$", "m", "", "a"),
        (r"\n^", "m", "a\nb", "a\n"),
        (r"\n$", "m", "\n\n", "a\n"),
        (r"\n$", "", "a\n", "a\nb"),
    ] {
        let (dfa, _) = compile(TermOp::Regex, &[&text(pattern), &text(flags)]).unwrap();
        assert!(dfa.valid, "{pattern:?} {flags}");
        assert!(dfa.search(yes), "{pattern:?} {flags} on {yes:?}");
        assert!(!dfa.search(no), "{pattern:?} {flags} on {no:?}");
    }
}

#[test]
fn case_variants_follow_the_definition() {
    let table = xpath::case_variants();
    assert!(table.windows(2).all(|w| w[0] < w[1]));
    let same = |a: char, b: char| {
        a.to_lowercase().eq(b.to_lowercase()) || a.to_uppercase().eq(b.to_uppercase())
    };
    let cased: std::collections::BTreeSet<_> = table.iter().map(|&(a, _)| a).collect();
    // Every character outside the table is its own only variant.
    let mut images = std::collections::HashSet::new();
    for c in ('\0'..=char::MAX).filter(|c| !cased.contains(c)) {
        for (upper, image) in [
            (false, c.to_lowercase().collect::<String>()),
            (true, c.to_uppercase().collect()),
        ] {
            assert!(images.insert((upper, image)), "{c:?}");
        }
    }
    for &a in &cased {
        let expected = cased.iter().filter(|&&b| a != b && same(a, b));
        let first = table.partition_point(|&(c, _)| c < a);
        let actual = table[first..].iter().take_while(|&&(c, _)| c == a);
        assert!(actual.map(|(_, b)| b).eq(expected), "{a:?}");
    }
}

#[test]
fn classes_are_charged_before_the_automaton_is_built() {
    for (piece, count, flags) in [
        ("[ -\u{10ffff}]", 80_000, "i"),
        (r"\w", 500_000, ""),
        (r"[^\w]", 200_000, "i"),
        ("a", 1_000_000, "iq"),
        ("a", 1_000_000, "i"),
    ] {
        let pattern = piece.repeat(count);
        assert!(
            matches!(xpath::parse(&pattern, flags), Err(Error::Capacity(_))),
            "{piece:?}"
        );
    }
}

#[test]
fn every_xsd_category_and_its_complement() {
    // One member of each two-letter category, including the two
    // singleton categories. Each also belongs to its one-letter family.
    for (name, c) in [
        ("Lu", 'A'),
        ("Ll", 'a'),
        ("Lt", 'ǅ'),
        ("Lm", 'ʰ'),
        ("Lo", '名'),
        ("Mn", '\u{301}'),
        ("Mc", '\u{903}'),
        ("Me", '\u{20dd}'),
        ("Nd", '7'),
        ("Nl", 'Ⅲ'),
        ("No", '²'),
        ("Pc", '_'),
        ("Pd", '-'),
        ("Ps", '('),
        ("Pe", ')'),
        ("Pi", '«'),
        ("Pf", '»'),
        ("Po", '!'),
        ("Zs", ' '),
        ("Zl", '\u{2028}'),
        ("Zp", '\u{2029}'),
        ("Sm", '+'),
        ("Sc", '$'),
        ("Sk", '^'),
        ("So", '😀'),
        ("Cc", '\n'),
        ("Cf", '\u{200d}'),
        ("Co", '\u{e000}'),
        ("Cn", '\u{ffff}'),
    ] {
        let input = text(&c.to_string());
        for (prefix, category, expected) in [
            ("p", name, true),
            ("P", name, false),
            ("p", &name[..1], true),
        ] {
            let pattern = format!(r"\{prefix}{{{category}}}");
            assert_eq!(
                evaluate(TermOp::Regex, &input, &[&text(&pattern)]),
                Ok(Some(Literal::from(expected).into())),
                "{pattern} on {c:?}"
            );
        }
    }
}

#[test]
fn nesting_at_the_bound_reaches_the_thompson_compiler() {
    let nested = format!("{}a{}", "(".repeat(64), ")*".repeat(64));
    let (dfa, _) = compile(TermOp::Regex, &[&text(&nested)]).unwrap();
    assert!(dfa.valid && dfa.search(""));
}

#[test]
fn search_coalesces_equivalent_byte_classes_and_accepting_states() {
    let (dfa, _) = compile(TermOp::Regex, &[&text("[a-z-[aeiou]]")]).unwrap();
    // The disjoint ranges reduce to consonants, other bytes and EOF.
    assert_eq!(dfa.edges.len(), 2);
    assert_eq!(dfa.edges[0].len(), 3);
    let class = |c: u8| dfa.classes[c as usize];
    assert_eq!(class(b'b'), class(b'z'));
    assert_eq!(class(b'e'), class(b'!'));
    assert_ne!(class(b'b'), class(b'e'));
    assert!(!dfa.classes[..END].contains(&dfa.classes[END]));
}

#[test]
fn xpath_errors_are_row_errors() {
    for pattern in [
        r"(?i)a",
        r"(?=a)",
        r"(?<!a)",
        r"(?P<x>.)",
        r"\b",
        r"\x41",
        r"\h",
        r"\0",
        r"\A",
        r"\#",
        r"\ ",
        r"\pL",
        r"\p{Cs}",
        r"\p{Letter}",
        r"\P{lu}",
        r"\p{Is}",
        r"\p{IsLatin_1}",
        r"\p{Greek}",
        r"\",
        "a{,3}",
        "a**",
        "a+*",
        "a???",
        "a{2,1}",
        "a{99999999999,1}",
        "a{99999999999}*",
        "a{}",
        "a{3",
        "a{3,,}",
        "{",
        "}",
        "]",
        "[",
        "[]",
        "[^]",
        "[[]",
        "[a[b]",
        "[b-a]",
        "[--z]",
        "[a-k--z]",
        "[a--]",
        r"[\d--z]",
        "[a--z]",
        "[a-[b]c]",
        r"[a-\d]",
        r"[\1]",
        r"\1",
        r"(a)\2",
        r"(\1)",
        r"(?:a)\1",
        r"(a)\1\2",
        r"(\2(b))",
        r"()()()()()()()()()(\10)",
        r"()\1(",
        r"\p{IsBasicLatin}**",
        "(",
        ")",
        "a|*",
    ] {
        let args = [&text(pattern)];
        check(TermOp::Regex, &[text(pattern)]).unwrap();
        assert_eq!(
            evaluate(TermOp::Regex, &text("a"), &args),
            Ok(None),
            "{pattern:?}"
        );
    }
    for flags in ["g", "Iq", " ", "qi!"] {
        for op in [TermOp::Regex, TermOp::Replace] {
            let args = [text("a"), text("-"), text(flags)];
            let mut extra = vec![&args[0], &args[2]];
            if op == TermOp::Replace {
                extra.insert(1, &args[1]);
            }
            assert_eq!(evaluate(op, &text("a"), &extra), Ok(None));
        }
    }
    for pattern in ["", "^", "a*", "b{0,4}", "a|", "(?:a?)?", "^$"] {
        assert_eq!(
            evaluate(TermOp::Replace, &text("ab"), &[&text(pattern), &text("r")]),
            Ok(None)
        );
    }
    for replacement in ["$", "$a", "\\", r"\q", r"\\$", "$3$"] {
        let args = [&text("a"), &text(replacement)];
        assert_eq!(
            evaluate(TermOp::Replace, &text("a"), &args),
            Ok(None),
            "{replacement:?}"
        );
    }
}

#[test]
fn replacements_are_literal_bytes_at_leftmost_first_ends() {
    for (pattern, replacement, flags, input, expected) in [
        (r"\+", r"\\", "", "C++", r"C\\"),
        (r"\+", r"\$", "", "C++", "C$$"),
        ("x", r"\$0\\", "", "x", "$0\\"),
        ("x", "$", "q", "x", "$"),
        (".", r"$1\q", "q", "a.b", r"a$1\qb"),
        ("x", "\\", "iq", "X", "\\"),
        ("a.*a", "*", "", "abracadabra", "*"),
        ("a.*?a", "*", "", "abracadabra", "*c*bra"),
        ("a|aa", "x", "", "aa", "xx"),
        ("aa|a", "x", "", "aa", "x"),
        ("a+?", "b", "", "AAAA", "AAAA"),
        ("a+?", "b", "i", "AAAA", "bbbb"),
        ("(?:ab)??a", "x", "", "aba", "xbx"),
        ("a{1,2}?", "x", "", "aaa", "xxx"),
        ("a+", "", "", "éa😀aa", "é😀"),
        ("^a", "x", "m", "aa\na\n", "xa\nx\n"),
        (r"\n$", "-", "m", "a\n\nb\n", "a-\nb\n"),
        ("[a-[a]]", "x", "", "a", "a"),
    ] {
        let args = [&text(pattern), &text(replacement), &text(flags)];
        assert_eq!(
            evaluate(TermOp::Replace, &text(input), &args),
            Ok(Some(text(expected))),
            "{pattern:?}, {replacement:?}, {flags:?} on {input:?}"
        );
    }
    let tagged = |s| crate::lexical::tagged(s, Some("fr"));
    assert_eq!(
        evaluate(TermOp::Replace, &tagged("été"), &[&text("é"), &text("à")]),
        Ok(Some(tagged("àtà")))
    );
}

#[test]
fn only_strings_are_public_arguments() {
    for bad in [
        Literal::from(3).into(),
        crate::lexical::tagged("i", Some("en")),
    ] {
        let a = text("a");
        let flags = text("i");
        for (op, mut args) in [
            (TermOp::Regex, vec![&a, &flags]),
            (TermOp::Replace, vec![&a, &a, &flags]),
        ] {
            assert!(evaluate(op, &a, &args).unwrap().is_some());
            for i in 0..args.len() {
                let good = std::mem::replace(&mut args[i], &bad);
                assert_eq!(evaluate(op, &a, &args), Ok(None));
                args[i] = good;
            }
        }
    }
    let iri: Term = oxrdf::NamedNode::new("urn:pattern").unwrap().into();
    assert_eq!(
        check(TermOp::Regex, &[iri]),
        Err(Error::Unsupported("regular expression literal".into()))
    );
    assert_eq!(
        evaluate(TermOp::Regex, &Literal::from(3).into(), &[&text("3")]),
        Ok(None)
    );
}

#[test]
fn private_calls_emit_decoded_bytes_or_an_invalid_table() {
    for (call, expected) in [
        (
            r#"REPLACE(?x, "a", "\\$\\\\")"#,
            "valid: true }, [36, 92], 2)",
        ),
        (r#"REPLACE(?x, "a", "")"#, "valid: true }, [0], 0)"),
        (r#"REPLACE(?x, "3", 4)"#, "valid: false }, [0], 0)"),
        (r#"REGEX(?x, 3)"#, "valid: false })"),
        (r#"REGEX(?x, "a", "i"@en)"#, "valid: false })"),
        (r#"REGEX(?x, "(?i)a")"#, "valid: false })"),
    ] {
        let query = format!("SELECT ({call} AS ?r) {{ ?s <urn:p> ?x }}");
        let plan = lower(&query, BOUNDS).unwrap();
        let package = crate::codegen::generate_suite_fixture(&plan).unwrap();
        let source = &package.files[&format!("{}/src/main.nr", package.name)];
        assert!(source.contains(expected), "{call} should emit {expected}");
    }
}

#[test]
fn named_refusals_reach_lowering_including_public_folding() {
    for (function, why) in [
        (r#"REGEX(?x, "(a)\\1")"#, "back-reference"),
        (r#"REGEX(?x, "(?:x)((a)\\2)")"#, "back-reference"),
        (r#"REGEX(?x, "(a)\\10")"#, "back-reference"),
        (r#"REGEX(?x, "()()()()()()()()()()\\10")"#, "back-reference"),
        (r#"REPLACE(?x, "\\p{IsBasicLatin}", "x")"#, "Unicode block"),
        (
            r#"REGEX(?x, "[\\P{IsLatin-1Supplement}]")"#,
            "Unicode block",
        ),
        (r#"REPLACE(?x, "a", "$0")"#, "arguments"),
        (r#"REPLACE(?x, "(a)", "$12")"#, "arguments"),
        (r#"REGEX(?x, "a{99999999999}")"#, "DFA"),
    ] {
        for (call, source) in [
            (function.to_owned(), "?s <urn:p> ?x"),
            (function.to_owned(), r#"VALUES ?x { "a" }"#),
            (function.replace("?x", "\"a\""), ""),
        ] {
            let query = format!("SELECT ({call} AS ?r) {{ {source} }}");
            let error = if why == "DFA" {
                capacity()
            } else {
                Error::Unsupported(format!("regular expression {why}"))
            };
            assert_eq!(lower(&query, BOUNDS).unwrap_err(), error, "{query}");
        }
    }
}

#[test]
fn determinization_refuses_exponential_public_patterns() {
    let deep = format!("{}a{}", "(".repeat(2000), ")".repeat(2000));
    let nested = format!("{}[a]{}", "[a-".repeat(1000), "]".repeat(1000));
    for pattern in [
        "[01]*1[01]{18}",
        r"^\w{1,255}$",
        r"(\w{1,100} ?){1,4}",
        "(((a{1,100}){1,100}){1,100}){1,100}",
        "a{99999999999}",
        "a{4294967295}",
        "^a{4096}$",
        &deep,
        &nested,
    ] {
        let literal = text(pattern);
        for call in [
            format!("REGEX(?x, {literal})"),
            format!("REPLACE(?x, {literal}, \"r\")"),
        ] {
            let query = format!("SELECT ({call} AS ?y) {{ ?s <urn:p> ?x }}");
            assert_eq!(lower(&query, BOUNDS).unwrap_err(), capacity(), "{pattern}");
        }
    }
}

#[test]
fn work_and_table_limits_are_independent_of_the_state_limit() {
    // Unanchored search keeps all the partial runs alive simultaneously.
    let long = text("a{1200}b");
    assert_eq!(
        check(TermOp::Regex, std::slice::from_ref(&long)),
        Err(capacity())
    );
    assert_eq!(check(TermOp::Replace, &[long, text("x")]), Ok(()));

    // A long chain followed by distinct letters uses few states but
    // needs a different transition column for every letter.
    let alphabet = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789!%&,:;@~";
    let wide = text(&format!("^a{{3700}}{alphabet}"));
    assert_eq!(check(TermOp::Regex, &[wide]), Err(capacity()));
    assert_eq!(check(TermOp::Regex, &[text("^a{3700}b")]), Ok(()));
}

// Generate small patterns and UTF-8 strings in the intersection of the
// two dialects. No CR for dot, no final LF in multiline mode.
struct Sample(u64);

impl Sample {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }

    fn pick<'a>(&mut self, values: &[&'a str]) -> &'a str {
        values[self.below(values.len())]
    }

    fn pattern(&mut self, depth: usize) -> String {
        let mut result = String::new();
        for branch in 0..=self.below(2) {
            if branch > 0 {
                result.push('|');
            }
            if self.below(5) == 0 {
                result.push('^');
            }
            for _ in 0..=self.below(3) {
                if depth > 0 && self.below(4) == 0 {
                    result.push_str(self.pick(&["(", "(?:"]));
                    result.push_str(&self.pattern(depth - 1));
                    result.push(')');
                } else {
                    result.push_str(self.pick(&[
                        "a", "b", "é", "κ", "k", "😀", "[a-c]", "[^x]", "[01]", ".", r"\.", r"\+",
                        r"\n",
                    ]));
                }
                result.push_str(self.pick(&[
                    "", "", "", "?", "*", "+", "??", "*?", "+?", "{1,2}", "{0,2}?", "{2,}",
                ]));
            }
            if self.below(5) == 0 {
                result.push('$');
            }
        }
        result
    }

    fn input(&mut self) -> String {
        (0..self.below(18))
            .map(|_| {
                self.pick(&[
                    "a", "a", "b", "c", "K", "K", "x", "κ", "Κ", "é", "😀", "0", "1", "\n", ".",
                    "+",
                ])
            })
            .collect()
    }
}

fn compare(pattern: &str, flags: &str, input: &[String]) {
    let source = if flags.contains('q') {
        regex::escape(pattern)
    } else {
        pattern.to_owned()
    };
    let oracle = RegexBuilder::new(&source)
        .case_insensitive(flags.contains('i'))
        .multi_line(flags.contains('m'))
        .dot_matches_new_line(flags.contains('s'))
        .build()
        .unwrap();
    let hir = xpath::parse(pattern, flags).unwrap().unwrap();
    let search = dfa::compile(&hir, true).unwrap();
    let anchored = dfa::compile(&hir, false).unwrap();
    assert_eq!(anchored.search(""), oracle.is_match(""), "{pattern}");
    for s in input {
        let case = format!("{pattern:?} {flags} on {s:?}");
        assert_eq!(search.search(s), oracle.is_match(s), "{case}");
        // Check all starts, including ones an earlier match would skip.
        let spans = anchored.ends(s);
        for (i, end) in spans.into_iter().enumerate() {
            let expected = if s.is_char_boundary(i) {
                oracle
                    .find_at(s, i)
                    .filter(|m| m.start() == i)
                    .map_or(0, |m| m.end() + 1)
            } else {
                0
            };
            assert_eq!(end, expected, "{case} at {i}");
        }
        if !oracle.is_match("") {
            let replacement = "π$\\";
            assert_eq!(
                anchored.substitute(s, replacement),
                oracle.replace_all(s, NoExpand(replacement)),
                "{case}"
            );
        }
    }
}

#[test]
fn public_automata_have_engine_match_ends() {
    for (pattern, flags) in [
        ("^a", ""),
        ("a+", "i"),
        ("^.*$", "m"),
        ("a|aa", ""),
        ("aa|a", ""),
        (r"\d+?", ""),
        ("a?b*", ""),
        ("(ab|c)*", ""),
        ("a.b", "q"),
        ("κ", "i"),
        ("", ""),
        ("(a?)*b", ""),
        ("(a*?)*?b", ""),
        ("(a|ab)+?c", ""),
        ("(ab|a)+b", ""),
    ] {
        compare(
            pattern,
            flags,
            &["aaac123\nab", "ab\nx", "Κρκ", "", "a.b", "０１２3"].map(String::from),
        );
    }
    let mut random = Sample(0x5e1e_c7ed_0011_3311);
    for _ in 0..200 {
        let pattern = random.pattern(2);
        let flags = random.pick(&["", "i", "s", "is", "m", "im"]);
        let mut inputs: Vec<_> = (0..10).map(|_| random.input()).collect();
        if flags.contains('m') {
            for text in &mut inputs {
                if text.ends_with('\n') {
                    text.push('a');
                }
            }
        }
        compare(&pattern, flags, &inputs);
    }
}
