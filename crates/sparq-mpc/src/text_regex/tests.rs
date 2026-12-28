use super::*;
use crate::compare::open_verdict;

fn try_compile(source: &str) -> Result<Pattern, MpcError> {
    pattern::check_headroom(source);
    Pattern::compile(source)
}

fn random_pattern(source: &str) -> Option<Pattern> {
    match try_compile(source) {
        Ok(pattern) => Some(pattern),
        Err(error) => {
            let message = error.to_string();
            assert!(
                ["MAX_STEPS", "MAX_RAW_STATES", "MAX_WORK", "MAX_STATES"]
                    .iter()
                    .any(|limit| message.contains(limit)),
                "unexpected refusal for {source:?}: {error}"
            );
            None
        }
    }
}

fn compile(pattern: &str) -> Pattern {
    try_compile(pattern).unwrap_or_else(|e| panic!("{pattern:?}: {e}"))
}

/// Shares the texts, runs the pattern on them and opens the answers.
fn run(
    backend: &ShamirBackend,
    pattern: &Pattern,
    strategy: Strategy,
    texts: &[(&str, usize)],
) -> (Vec<bool>, CommCounter) {
    let mut dealer = backend.dealer();
    let shared: Vec<SharedText> = texts
        .iter()
        .map(|(text, capacity)| SharedText::share(&mut dealer, text, *capacity).unwrap())
        .collect();
    let found = matches(backend, &shared, pattern, strategy).unwrap();
    let answers = found
        .verdicts
        .iter()
        .map(|verdict| open_verdict(backend, verdict).unwrap())
        .collect();
    (answers, found.cost)
}

/// Random patterns of the subset, each also in the syntax of the `regex` crate.
struct Generator(u64);

const LETTERS: [&str; 14] = [
    "a", "a", "a", "b", "b", "c", "-", ".", "\n", " ", "é", "è", "€", "😀",
];

impl Generator {
    fn below(&mut self, bound: u64) -> u64 {
        // SplitMix64.
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) % bound
    }

    fn text(&mut self) -> String {
        (0..self.below(9))
            .map(|_| LETTERS[self.below(LETTERS.len() as u64) as usize])
            .collect()
    }

    fn letter(&mut self) -> String {
        let letter = LETTERS[self.below(LETTERS.len() as u64) as usize];
        let escape = if "-.".contains(letter) { "\\" } else { "" };
        format!("{escape}{letter}")
    }

    fn class(&mut self) -> (String, String) {
        let negated = if self.below(3) == 0 { "^" } else { "" };
        let mut ours = format!("[{negated}");
        let mut theirs = ours.clone();
        let hyphen = self.below(6);
        if hyphen == 0 {
            ours.push('-');
            theirs.push('-');
        }
        for _ in 0..=self.below(3) {
            match self.below(6) {
                0 => {
                    let ranges = [
                        "a-b",
                        "b-é",
                        "\\--.",
                        "é-€",
                        "\\t-a",
                        "€-😀",
                        "ß-\u{10FFFF}",
                    ];
                    let range = ranges[self.below(ranges.len() as u64) as usize];
                    ours.push_str(range);
                    theirs.push_str(range);
                }
                1 => {
                    ours.push_str("\\s");
                    theirs.push_str(" \\t\\n\\r");
                }
                2 => {
                    ours.push_str("\\S");
                    theirs.push_str("[^ \\t\\n\\r]");
                }
                _ => {
                    let letter = self.letter();
                    ours.push_str(&letter);
                    theirs.push_str(&letter);
                }
            }
        }
        if hyphen == 1 {
            ours.push('-');
            theirs.push('-');
        }
        (ours + "]", theirs + "]")
    }

    fn atom(&mut self, depth: u32) -> (String, String) {
        match self.below(if depth == 0 { 10 } else { 14 }) {
            0 => (".".into(), ".".into()),
            1 => ("^".into(), "^".into()),
            2 => ("$".into(), "$".into()),
            3 => ("\\s".into(), "[ \\t\\n\\r]".into()),
            4 | 5 => self.class(),
            6..=9 => {
                let letter = self.letter();
                (letter.clone(), letter)
            }
            _ => {
                let (ours, theirs) = self.pattern(depth - 1);
                (format!("({ours})"), format!("({theirs})"))
            }
        }
    }

    fn pattern(&mut self, depth: u32) -> (String, String) {
        let mut ours = String::new();
        let mut theirs = String::new();
        for branch in 0..=self.below(5) / 3 {
            if branch > 0 {
                ours.push('|');
                theirs.push('|');
            }
            for _ in 0..self.below(5) {
                let atom = self.atom(depth);
                let quantifiers = [
                    "", "", "", "", "", "?", "*", "+", "{2}", "{0}", "{1,}", "{0,2}", "{1,3}",
                    "??", "*?", "+?", "{2}?",
                ];
                let quantifier = quantifiers[self.below(quantifiers.len() as u64) as usize];
                ours.push_str(&(atom.0 + quantifier));
                theirs.push_str(&(atom.1 + quantifier));
            }
        }
        (ours, theirs)
    }
}

#[test]
fn random_automata_agree_with_the_regex_crate() {
    let mut random = Generator(1);
    let texts: Vec<String> = (0..300).map(|_| random.text()).collect();
    let (mut compiled, mut matched, mut missed) = (0, 0, 0);
    for _ in 0..500 {
        let (ours, theirs) = random.pattern(2);
        // A large automaton is refused, not cut short.
        let Some(pattern) = random_pattern(&ours) else {
            continue;
        };
        compiled += 1;
        let reference = regex::Regex::new(&theirs).unwrap();
        for text in &texts {
            let expected = reference.is_match(text);
            assert_eq!(pattern.is_match(text), expected, "{ours:?} on {text:?}");
            *if expected { &mut matched } else { &mut missed } += 1;
        }
    }
    assert!(compiled > 450, "{compiled} patterns compiled");
    assert!(matched > 20_000 && missed > 20_000, "{matched} {missed}");
}

#[test]
fn random_runs_on_shares_agree_with_the_regex_crate() {
    let mut random = Generator(2);
    for n in [3, 5] {
        let backend = ShamirBackend::new_seeded(n, 77).unwrap();
        let mut answers_seen = [0, 0];
        let mut patterns = 0;
        while patterns < 10 {
            let (ours, theirs) = random.pattern(1);
            let Some(pattern) = random_pattern(&ours) else {
                continue;
            };
            if !(3..=12).contains(&pattern.states()) {
                continue;
            }
            patterns += 1;
            let reference = regex::Regex::new(&theirs).unwrap();
            let texts: Vec<String> = (0..4).map(|_| random.text()).collect();
            // Some texts fill their capacity.
            let padded: Vec<(&str, usize)> = texts
                .iter()
                .map(|text| (text.as_str(), text.len() + random.below(3) as usize))
                .collect();
            let expected: Vec<bool> = texts.iter().map(|t| reference.is_match(t)).collect();
            for &answer in &expected {
                answers_seen[usize::from(answer)] += 1;
            }
            for strategy in Strategy::ALL {
                let (answers, _) = run(&backend, &pattern, strategy, &padded);
                assert_eq!(answers, expected, "{strategy:?} {ours:?} on {padded:?}");
            }
        }
        assert!(
            answers_seen.iter().all(|&seen| seen >= 8),
            "{answers_seen:?}"
        );
    }
}

#[test]
fn utf8_boundaries_agree_with_the_regex_crate() {
    let characters = [
        '\u{007f}',
        '\u{0080}',
        '\u{07ff}',
        '\u{0800}',
        '\u{d7ff}',
        '\u{e000}',
        '\u{ffff}',
        '\u{10000}',
        '\u{10ffff}',
        '-',
        'a',
        '\n',
    ];
    for source in ["^.$", "^[^a]$", "^[\u{07ff}-\u{0800}]$", "^[\u{d7ff}-]$"] {
        let reference = regex::Regex::new(source).unwrap();
        let pattern = compile(source);
        for c in characters {
            let text = c.to_string();
            assert_eq!(
                pattern.is_match(&text),
                reference.is_match(&text),
                "{source:?} on U+{:04X}",
                c as u32
            );
        }
    }
}

#[test]
fn work_limit_refuses_a_large_reachable_set_per_byte_class() {
    // Every other ASCII character starts a class. Escape the literal backslash.
    let class: String = (0u8..128).step_by(2).map(char::from).collect();
    let class = class.replace('\\', "\\\\");
    let source = format!("a[ab]{{8}}$|(d?){{1000}}(d?){{550}}e$|[{class}]$");
    let error = Pattern::compile(&source).unwrap_err();
    assert!(error.to_string().contains("MAX_WORK"), "{error}");
}

#[test]
fn the_state_limit_includes_partial_utf8_characters() {
    assert!(compile("^.{15}$").is_match(&"😀".repeat(15)));
    let error = try_compile("^.{16}$").unwrap_err();
    assert!(error.to_string().contains("MAX_STATES"), "{error}");
}

/// These patterns have the same meaning in XPath 2.0 and the reference library.
#[test]
fn matches_stop_at_the_end_of_the_text_on_shares() {
    let backend = ShamirBackend::new_seeded(3, 86).unwrap();
    let texts = [
        ("", 0),
        ("", 3),
        ("a", 1),
        ("a", 4),
        ("aa", 2),
        ("ab", 3),
        ("ba", 2),
        ("a\n", 2),
        ("\n", 3),
        ("\r", 3),
        ("é", 2),
        ("aé", 5),
        ("😀", 4),
    ];
    for source in [
        "",
        "^$",
        "^.$",
        "a.$",
        "a[^b]$",
        "[^a]$",
        "^a+$",
        "a$",
        "aé$",
        "^\\r$",
        "^\\n$",
        "a{6}",
        "a$b|b^a",
        "(a$|^b)a",
        "^((a?){1,2}){2}$",
    ] {
        let reference = regex::Regex::new(source).unwrap();
        let pattern = compile(source);
        let expected: Vec<_> = texts
            .iter()
            .map(|(text, _)| reference.is_match(text))
            .collect();
        for ((text, _), &answer) in texts.iter().zip(&expected) {
            assert_eq!(pattern.is_match(text), answer, "{source:?} on {text:?}");
        }
        for strategy in Strategy::ALL {
            let (answers, _) = run(&backend, &pattern, strategy, &texts);
            assert_eq!(answers, expected, "{source:?} with {strategy:?}");
        }
    }
}

#[test]
fn repetition_and_state_limits_apply_at_each_stage() {
    // The inner group can match the empty string. Its expansion still consumes steps.
    assert!(compile("^(a{0}){1000}$").is_match(""));
    for source in ["((a{0}){1000}){1000}", "((a?){1000}){1000}"] {
        let error = try_compile(source).unwrap_err().to_string();
        assert!(error.contains("MAX_STEPS"), "{source}: {error}");
    }

    // Remember whether each of the last k+1 letters was 'a'. There are 2^(k+1) states.
    assert_eq!(compile("a[ab]{6}$").states(), 128);
    for (source, limit) in [
        ("a[ab]{7}$", "MAX_STATES"),
        ("a[ab]{9}$", "MAX_STATES"),
        ("a[ab]{10}$", "MAX_RAW_STATES"),
    ] {
        let error = try_compile(source).unwrap_err().to_string();
        assert!(error.contains(limit), "{source}: {error}");
    }
}

#[test]
fn costs_count_reduced_entries_and_one_lookup_per_byte_position() {
    let backend = ShamirBackend::new_seeded(3, 87).unwrap();
    // Three states. The rejecting state never changes, so only two rows need work.
    let pattern = compile("^a$");
    for (strategy, reductions) in [(Strategy::Run, 7), (Strategy::Tree, 9)] {
        // The run computes 2 + 2 + 2 + 1 entries. The tree computes (2 + 4) + 2 + 1.
        let (_, cost) = run(&backend, &pattern, strategy, &[("a", 5), ("", 1), ("", 0)]);
        assert_eq!(cost.field_elements_shared, 6 * 256 * 3);
        assert_eq!(cost.field_elements_opened, 6);
        assert_eq!(cost.multiplications, reductions);
        assert_eq!(cost.field_elements_reshared, reductions * 3 * 3);
    }
}

/// What the table of the module docs says, against answers written down by hand.
#[test]
fn the_syntax_has_the_meaning_of_xpath() {
    let cases: &[(&str, &[&str], &[&str])] = &[
        ("", &["", "a"], &[]),
        ("b", &["b", "abc"], &["", "ac"]),
        ("^b", &["b", "bc"], &["ab", "a\nb"]),
        ("b$", &["b", "ab"], &["ba", "b\n"]),
        ("^$", &[""], &["a", "\n"]),
        ("$^", &[""], &["a"]),
        ("^.$", &["a", "€", "😀", "\r"], &["", "\n", "ab", "éé"]),
        ("^[^a]$", &["b", "\n", "é", "😀"], &["a", "", "bb"]),
        ("^[à-é]$", &["à", "è", "é"], &["ê", "ß", "a", "\u{300}"]),
        ("^é{2}$", &["éé"], &["é", "ééé"]),
        ("^\\s$", &[" ", "\t", "\n", "\r"], &["\u{a0}", "\u{b}", "s"]),
        ("^[\\S]$", &["\u{a0}", "s"], &[" ", "\n"]),
        ("^(ab|c)+$", &["ab", "cab", "abab"], &["", "a", "abb"]),
        ("^a{2,3}$", &["aa", "aaa"], &["a", "aaaa"]),
        ("^a{2,}$", &["aa", "aaaaa"], &["a"]),
        ("^(|a)b??$", &["", "a", "ab", "b"], &["ba", "aa"]),
        (
            "^[-a]\\.\\\\[b\\]]$",
            &["-.\\b", "a.\\]"],
            &["a,\\b", "a.b"],
        ),
        ("^[a^]$", &["a", "^"], &["b"]),
        ("a$b", &[], &["ab", "a", "b"]),
        ("^(a*)*b$", &["b", "aab"], &["", "a"]),
        ("a&&b~~#", &["a&&b~~#"], &["a", "b"]),
    ];
    for (pattern, matching, others) in cases {
        let compiled = compile(pattern);
        for text in *matching {
            assert!(compiled.is_match(text), "{pattern:?} on {text:?}");
        }
        for text in *others {
            assert!(!compiled.is_match(text), "{pattern:?} on {text:?}");
        }
    }
}

#[test]
fn everything_outside_the_subset_is_refused() {
    let nested = "(".repeat(65) + &")".repeat(65);
    let long = "a".repeat(MAX_PATTERN_BYTES + 1);
    for (pattern, reason) in [
        ("\\d", "`\\d` is not supported"),
        ("[\\w]", "`\\w` is not supported"),
        ("\\p{L}", "`\\p` is not supported"),
        ("(a)\\1", "`\\1` is not supported"),
        ("\\b", "`\\b` is not supported"),
        ("\\/", "`\\/` is not supported"),
        ("(?i)a", "`(?`"),
        ("(?:a)", "`(?`"),
        ("[a-z-[b]]", "in the middle"),
        ("[a-[b]]", "inside a class"),
        ("[[:alpha:]]", "inside a class"),
        ("[]", "empty"),
        ("[^]", "empty"),
        ("[a", "not closed"),
        ("[a-", "not closed"),
        ("[b-a]", "later character"),
        ("[a-\\s]", "later character"),
        ("[a-c-e]", "in the middle"),
        ("[+--]", "ends in `-`"),
        ("*a", "follows nothing"),
        ("a|*", "follows nothing"),
        ("a**", "follows a quantifier"),
        ("a*??", "follows a quantifier"),
        ("a{2}{3}", "follows a quantifier"),
        ("a{,3}", "not followed by a number"),
        ("a{}", "not followed by a number"),
        ("a{2", "is not followed by `n}`"),
        ("a{3,2}", "wrong order"),
        ("a{1001}", "above 1000"),
        ("a}", "`}` or `]`"),
        ("a]", "`}` or `]`"),
        ("(a", "not closed"),
        ("a)", "closes no group"),
        ("a\\", "followed by nothing"),
        (nested.as_str(), "nested deeper"),
        (long.as_str(), "MAX_PATTERN_BYTES"),
        ("((a{1000}){1000}){1000}", "too large"),
        ("((){1000}){1000}", "too large"),
        ("a.{200}", "too many states"),
        ("^a{200}", "MAX_STATES"),
    ] {
        let refusal = try_compile(pattern).unwrap_err().to_string();
        assert!(refusal.contains(reason), "{pattern:?}: {refusal}");
        assert!(refusal.contains("the pattern is refused"), "{refusal}");
    }
}

#[test]
fn the_automaton_is_the_smallest() {
    for (pattern, states, classes) in [
        // Always a match, never a match.
        ("", 1, 1),
        ("a$b", 1, 1),
        ("a", 2, 2),
        // The padding is a class of its own once a byte leads back.
        ("aa", 3, 3),
        ("^aa", 4, 3),
        ("^(a|b)c", 4, 4),
        ("^(aa|ab)$", 4, 4),
        ("(a|aa|b|ba|bb)", 2, 2),
    ] {
        let compiled = compile(pattern);
        assert_eq!(
            (compiled.states(), compiled.classes()),
            (states, classes),
            "{pattern:?}"
        );
    }
}

/// The estimate counts what a run counts, and the rounds are those of the module docs.
#[test]
fn a_run_costs_what_the_estimate_says() {
    for n in [3, 5] {
        let backend = ShamirBackend::new_seeded(n, 78).unwrap();
        for pattern in ["", "a", "aab", "^a.b$", "^(ab|c)+$"].map(compile) {
            for capacities in [&[0][..], &[1], &[2], &[3], &[7], &[8], &[1, 5, 0, 4], &[]] {
                let texts: Vec<(&str, usize)> = capacities.iter().map(|&c| ("", c)).collect();
                let estimates =
                    estimates(&backend, &NetemProfile::wan(), &pattern, capacities).unwrap();
                assert_eq!(estimates.len(), 2);
                for estimate in estimates {
                    let (_, cost) = run(&backend, &pattern, estimate.strategy, &texts);
                    assert_eq!(cost, estimate.cost, "{pattern:?} {capacities:?}");
                    let longest = capacities.iter().copied().max().unwrap_or(0) as u64;
                    let rounds = match (pattern.states(), longest, estimate.strategy) {
                        (1, ..) | (_, 0, _) => 0,
                        (_, c, Strategy::Run) => c,
                        (_, c, Strategy::Tree) => 1 + u64::from(c.next_power_of_two().ilog2()),
                    };
                    assert_eq!(cost.total_rounds().unwrap(), rounds, "{capacities:?}");
                }
            }
        }
    }
}

/// Texts of any length and content, with the answers yes and no, give the same rounds with the
/// same number of openings and reductions, and the same number of dealt sharings.
#[test]
fn the_operations_depend_on_public_sizes_only() {
    let backend = ShamirBackend::new_seeded(3, 79).unwrap();
    let pattern = compile("^(ab|c)+$");
    for strategy in Strategy::ALL {
        let trace = |text: &str| {
            let mut session = Session::new(&backend).unwrap();
            let shared = SharedText::share(session.dealer(), text, 6).unwrap();
            let verdicts = evaluate(&mut session, &[shared], &pattern, strategy).unwrap();
            let answer = open_verdict(&backend, &verdicts[0]).unwrap();
            let dealt = session.dealer().dealt;
            (answer, (session.rounds.clone(), session.cost(), dealt))
        };
        let first = trace("");
        assert!(!first.0);
        assert!(first.1 .0.len() > 2);
        for (text, answer) in [
            ("ababab", true),
            ("c", true),
            ("zzzzzz", false),
            ("ababa", false),
            ("\0é€", false),
        ] {
            assert_eq!(trace(text), (answer, first.1.clone()), "{text:?}");
        }
    }
}

/// Everything that is opened is masked: no value repeats between places or runs, although the
/// text is the same letter throughout.
#[test]
fn every_place_is_opened_under_a_mask_of_its_own() {
    let backend = ShamirBackend::new_seeded(3, 80).unwrap();
    let mut session = Session::new(&backend).unwrap();
    let shared = SharedText::share(session.dealer(), "aaaaaaaa", 10).unwrap();
    for _ in 0..3 {
        evaluate(
            &mut session,
            std::slice::from_ref(&shared),
            &compile("ab"),
            Strategy::Tree,
        )
        .unwrap();
    }
    let mut opened: Vec<u64> = session.opened.iter().map(|value| value.value()).collect();
    assert_eq!(opened.len(), 30);
    opened.sort_unstable();
    opened.dedup();
    assert_eq!(opened.len(), 30);
}

#[test]
fn the_network_decides_the_strategy() {
    let backend = ShamirBackend::new_seeded(3, 81).unwrap();
    let pattern = compile("^a[bc]+d");
    let first = |network: NetemProfile, capacity| {
        let ranked = estimates(&backend, &network, &pattern, &[capacity]).unwrap();
        assert!(ranked[0].network_time <= ranked[1].network_time);
        ranked[0].strategy
    };
    assert_eq!(first(NetemProfile::wan(), 40), Strategy::Tree);
    // Without a delay only the bytes count.
    let mut slow = NetemProfile::wan();
    slow.delay_ms = 0;
    assert_eq!(first(slow.clone(), 40), Strategy::Run);
    assert_eq!(first(NetemProfile::loopback(), 40), Strategy::Run);

    let shared = SharedText::share(&mut backend.dealer(), "abcbd", 12).unwrap();
    for network in [NetemProfile::wan(), slow] {
        let expected = estimates(&backend, &network, &pattern, &[12]).unwrap()[0];
        let found = matches_on(&backend, &network, std::slice::from_ref(&shared), &pattern);
        let found = found.unwrap();
        assert_eq!(found.cost, expected.cost);
        assert!(open_verdict(&backend, &found.verdicts[0]).unwrap());
    }
}

#[test]
fn place_share_limit_counts_every_party_and_text() {
    let backend = ShamirBackend::new_seeded(1024, 82).unwrap();
    let network = NetemProfile::wan();
    let small = compile("a");
    assert!(estimates(&backend, &network, &small, &[16, 16]).is_ok());
    for capacities in [&[16, 17][..], &[usize::MAX], &[usize::MAX, 1]] {
        let error = estimates(&backend, &network, &small, capacities).unwrap_err();
        assert!(error.to_string().contains("MAX_PLACE_SHARES"), "{error}");
    }
    let text = SharedText {
        symbols: vec![Vec::new(); 33],
    };
    for strategy in Strategy::ALL {
        let error = matches(&backend, std::slice::from_ref(&text), &small, strategy).unwrap_err();
        assert!(error.to_string().contains("MAX_PLACE_SHARES"), "{error}");
    }
    let fewer = ShamirBackend::new_seeded(3, 82).unwrap();
    assert!(estimates(&fewer, &network, &small, &[16, 17]).is_ok());
    // A one-state pattern reads no positions.
    assert!(estimates(&backend, &network, &compile(""), &[33]).is_ok());
}

#[test]
fn reduction_share_limit_counts_every_round_party_and_text() {
    let backend = ShamirBackend::new_seeded(1024, 82).unwrap();
    let network = NetemProfile::wan();
    let pattern = compile("^a{88}$");
    // The tree needs 90² + 90 + 1 + 1 reductions, exactly 8192 per party.
    let at_limit = [5, 3, 2, 2];
    let tree = cost_of(&backend, Strategy::Tree, &pattern, &at_limit).unwrap();
    assert_eq!(tree.multiplications, 8192);
    let over = [5, 3, 2, 2, 2];
    let left = estimates(&backend, &network, &pattern, &over).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].strategy, Strategy::Run);
    let fewer = ShamirBackend::new_seeded(3, 82).unwrap();
    assert_eq!(
        estimates(&fewer, &network, &pattern, &over).unwrap().len(),
        2
    );

    let large = compile("^a{100}$");
    let shared = SharedText::share(&mut fewer.dealer(), "a", 1000).unwrap();
    let error = matches(&fewer, &[shared], &large, Strategy::Tree).unwrap_err();
    assert!(
        error.to_string().contains("MAX_REDUCTION_SHARES"),
        "{error}"
    );
}

#[test]
fn a_text_that_is_not_shared_among_these_parties_is_refused() {
    let backend = ShamirBackend::new_seeded(3, 83).unwrap();
    let mut shared = SharedText::share(&mut backend.dealer(), "ab", 3).unwrap();
    shared.symbols[2].swap(0, 1);
    for pattern in ["", "a"].map(compile) {
        let found = matches(
            &backend,
            std::slice::from_ref(&shared),
            &pattern,
            Strategy::Run,
        );
        assert!(found.is_err());
    }
}

// An empty pattern has one state. The lookup never reads the malformed symbol.
fn out_of_range_point(backend: &ShamirBackend) -> SharedText {
    let mut text = SharedText::share(&mut backend.dealer(), "a", 2).unwrap();
    text.symbols[1][2].x = 4;
    text
}

#[test]
fn matches_refuses_an_out_of_range_point() {
    let backend = ShamirBackend::new_seeded(3, 84).unwrap();
    let texts = [out_of_range_point(&backend)];
    for strategy in Strategy::ALL {
        let refusal = matches(&backend, &texts, &compile(""), strategy).unwrap_err();
        assert!(matches!(refusal, MpcError::Protocol(ref msg) if msg.contains("1..=3")));
    }
}

#[test]
fn matches_on_refuses_an_out_of_range_point() {
    let backend = ShamirBackend::new_seeded(3, 85).unwrap();
    let texts = [out_of_range_point(&backend)];
    let refusal = matches_on(&backend, &NetemProfile::lan(), &texts, &compile("")).unwrap_err();
    assert!(matches!(refusal, MpcError::Protocol(ref msg) if msg.contains("1..=3")));
}
