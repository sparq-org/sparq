//! Cheap query canonicalization for the result-cache key
//! (research/concurrent-serving.md §6.3).
//!
//! sq-jluc — written while Fable 5 unavailable; re-review when Fable
//! returns.
//!
//! §6.3 prescribes the canonicalization ladder: "whitespace/prefix normalization +
//! variable renaming (Papailiou-style canonical labeling is the ceiling; **start
//! with cheap normalization, measure hit-rate delta**)". This module is exactly
//! the cheap rung — a single linear pass over the query text, no parse, no algebra:
//!
//! 1. **Whitespace normalization** — runs of ASCII whitespace collapse to one
//!    space; leading/trailing space is trimmed. Two queries that differ only in
//!    indentation or line breaks share a key.
//! 2. **Variable renaming (alpha-renaming)** — `?x`/`$x` variables are renamed to
//!    positional `?v0`, `?v1`, ... in first-occurrence order, so two queries that
//!    are identical up to a consistent variable renaming share a key. (SPARQL
//!    variable names are not semantically meaningful beyond binding identity, so
//!    this is sound for the *result rows* — `SELECT ?a WHERE { ?a ?b ?c }` and
//!    `SELECT ?x WHERE { ?x ?y ?z }` compute the same answer rows; the column
//!    *labels* differ, see the caveat below.)
//!
//! **Honest scope / caveat (load-bearing).** Column labels are part of a SPARQL
//! results document: `SELECT ?a ...` emits a `head.vars=["a"]`, `SELECT ?x ...`
//! emits `["x"]`. So alpha-renamed queries do **not** produce byte-identical
//! `sparql-results+json`. The cache value is therefore keyed *and stored* with the
//! caller's chosen result `format`, and alpha-renaming is only sound when the
//! cached bytes are post-processed to the requesting query's projection labels, OR
//! when renaming is disabled. To stay correct-by-construction in v1 this module
//! exposes BOTH a [`canonicalize`] (whitespace only — always label-safe) and a
//! [`canonicalize_renamed`] (whitespace + alpha-rename — higher hit-rate,
//! label-unsafe unless the consumer re-labels), and the cache defaults to the
//! **label-safe** whitespace-only form. The renaming form is opt-in per call so the
//! measured hit-rate delta (§6.3 "measure before going deeper") can be evaluated
//! without risking a wrong column label. String literals and IRIs are copied as
//! written: a `?x` or a `#` inside them is data, not a variable or a comment. This is
//! intentionally conservative: a missed canonicalization only costs a cache miss
//! (re-execution), never a wrong answer.
//!
//! Prefix normalization (rewriting `PREFIX`/`@prefix` declarations to a canonical
//! order, or expanding prefixed names) is the named next rung; it needs lexical
//! awareness this cheap pass deliberately avoids, and §6.3 says measure first.

/// Canonicalizes query text for cache keying: whitespace collapse only.
///
/// **Label-safe**: the projection variable names are preserved, so the cached
/// result document's `head.vars` matches the requesting query exactly. Two queries
/// that differ only in whitespace/line-breaks produce the same string. This is the
/// cache's default canonical form.
///
/// Whitespace *inside* a quoted string literal (`"..."`, `'...'`, `"""..."""`,
/// `'''...'''`) is preserved verbatim — only whitespace in the query's structural
/// text is collapsed.
pub fn canonicalize(query: &str) -> String {
    rewrite(query, false)
}

/// Canonicalizes with whitespace collapse **and** positional variable renaming
/// (alpha-renaming): `?x`/`$x` become `?v0`, `?v1`, ... in first-occurrence order.
///
/// **Higher hit-rate, but label-unsafe** — see the module-level caveat. Use only
/// when the consumer re-labels the cached bytes to the requesting query's
/// projection, or when the result format carries no column labels. The cache only
/// applies this when explicitly configured to.
pub fn canonicalize_renamed(query: &str) -> String {
    rewrite(query, true)
}

/// One linear pass. `rename` toggles alpha-renaming. The lexical contexts the cheap pass
/// must distinguish to stay sound:
/// - normal query text (collapse whitespace; rename variables),
/// - inside a string literal or an IRI (verbatim — a `?x` or `#` here is data),
/// - an escaped character of a prefixed name (`ex:a\#b`, verbatim),
/// - inside a comment (`# ... <eol>` — dropped; a `?x` in a comment must not
///   consume a rename slot or it would desync two queries that differ only in a
///   comment).
fn rewrite(query: &str, rename: bool) -> String {
    // A codepoint escape stands for its character before the text is read as tokens, so
    // it can be a quote, a `#` or whitespace anywhere. Such a query is its own key.
    if query.contains("\\u") || query.contains("\\U") {
        return query.to_owned();
    }
    let mut out = String::with_capacity(query.len());
    let mut renamer = Renamer::default();
    let bytes = query.as_bytes();
    let mut i = 0;
    // Whether we owe a single collapsed space, emitted lazily so a run of
    // whitespace (and trailing whitespace) costs at most one space and a leading
    // run costs none.
    let mut pending_space = false;

    while i < bytes.len() {
        let b = bytes[i];
        let start = i;
        match b {
            // Line comment: `# ... ` to end of line. Dropped entirely, so two queries
            // differing only in a comment canonicalize equal. The line end itself is
            // handled as whitespace next loop.
            b'#' => {
                while i < bytes.len() && !matches!(bytes[i], b'\n' | b'\r') {
                    i += 1;
                }
                continue;
            }
            // The four characters that SPARQL takes as whitespace. Collapse: remember we
            // owe a single space if anything precedes it.
            b' ' | b'\t' | b'\n' | b'\r' => {
                pending_space = !out.is_empty();
                i += 1;
                continue;
            }
            b'"' | b'\'' => i = scan_string(query, i),
            b'<' => i = scan_angle(bytes, i),
            b'?' | b'$' => i = scan_var(bytes, i),
            // `\` escapes the next character of a prefixed name.
            b'\\' => i = (i + 2).min(bytes.len()),
            _ => i += 1,
        }
        // Never inside a character: only ASCII ends a token, and an escape is followed
        // by one or more whole characters.
        while !query.is_char_boundary(i) {
            i += 1;
        }
        flush_space(&mut out, &mut pending_space);
        let token = &query[start..i];
        // A sigil without a name is the path operator `?`, not a variable.
        if rename && matches!(b, b'?' | b'$') && token.len() > 1 {
            out.push_str(&renamer.rename(token));
        } else {
            out.push_str(token);
        }
    }
    out
}

/// Emits the single owed collapsed space, if any, then clears the flag.
fn flush_space(out: &mut String, pending: &mut bool) {
    if *pending {
        out.push(' ');
        *pending = false;
    }
}

/// Scans from a `<` and returns the index just past the token: the whole IRI, or the
/// `<` alone where it is an operator. The longest token wins in SPARQL, so a text that
/// reads as an IRI is one, also in `?a<?b&&?c>?d`.
fn scan_angle(bytes: &[u8], start: usize) -> usize {
    let len = bytes[start + 1..].iter().position(|&b| {
        b <= b' '
            || matches!(
                b,
                b'<' | b'>' | b'"' | b'{' | b'}' | b'|' | b'^' | b'`' | b'\\'
            )
    });
    match len.map(|len| start + 1 + len) {
        Some(end) if bytes[end] == b'>' => end + 1,
        _ => start + 1,
    }
}

/// Scans a SPARQL string literal starting at `start` (a quote byte) and returns the
/// index just past it. Handles long quotes (`"""`/`'''`) and backslash escapes; an
/// unterminated literal scans to EOF (conservative — the engine's parser will reject
/// it, we only need a stable key).
fn scan_string(query: &str, start: usize) -> usize {
    let bytes = query.as_bytes();
    let quote = bytes[start];
    let long = [quote; 3];
    let close = if bytes[start..].starts_with(&long) {
        &long[..]
    } else {
        &long[..1]
    };
    let mut i = start + close.len();
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2; // skip the escaped char
        } else if bytes[i..].starts_with(close) {
            return i + close.len();
        } else {
            i += 1;
        }
    }
    bytes.len()
}

/// Scans a variable token starting at `start` (a `?` or `$`) and returns the index just
/// past it. The SPARQL `VARNAME` grammar is approximated by "name continues over
/// alphanumerics, `_`, and non-ASCII"; any byte that cannot be in a name ends the token.
fn scan_var(bytes: &[u8], start: usize) -> usize {
    let name = &bytes[start + 1..];
    let len = name
        .iter()
        .position(|&b| !(b == b'_' || b.is_ascii_alphanumeric() || b >= 0x80))
        .unwrap_or(name.len());
    start + 1 + len
}

/// First-occurrence positional renamer: each distinct variable token (by its
/// written name, sigil-normalized so `?x` and `$x` collapse) maps to `?v0`, `?v1`,
/// ... in the order first seen.
#[derive(Default)]
struct Renamer {
    // Small linear map: queries rarely have many distinct variables, and a Vec
    // probe beats a hash map's setup cost at this size. Keyed on the de-sigiled
    // name so `?x`/`$x` collapse.
    seen: Vec<(String, String)>,
}

impl Renamer {
    fn rename(&mut self, var: &str) -> String {
        let name = &var[1..]; // strip the sigil
        if let Some((_, canon)) = self.seen.iter().find(|(n, _)| n == name) {
            return canon.clone();
        }
        let canon = format!("?v{}", self.seen.len());
        self.seen.push((name.to_string(), canon.clone()));
        canon
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // sq-bvdyd: exercise every lexical context that can affect whether
    // a second canonicalization pass changes the cache key.
    const IDEMPOTENCE_QUERIES: [&str; 4] = [
        "  SELECT   ?x\n WHERE {\t?x ?p ?o } # trailing comment\n",
        "SELECT ?x # ignored ?comment\nWHERE { ?x ?p \"literal  ?data and $data\" }",
        "ASK { $x ?p 'literal ?x and $x' ; ?q $x .\n}",
        "",
    ];

    #[test]
    fn whitespace_collapses() {
        let a = canonicalize("SELECT  ?x\n WHERE {\t?x ?y ?z }");
        let b = canonicalize("SELECT ?x WHERE { ?x ?y ?z }");
        assert_eq!(a, b);
        assert_eq!(a, "SELECT ?x WHERE { ?x ?y ?z }");
    }

    #[test]
    fn leading_trailing_trimmed() {
        assert_eq!(canonicalize("   SELECT *  "), "SELECT *");
    }

    #[test]
    fn label_safe_keeps_var_names() {
        // The default form must NOT rename — column labels are preserved.
        assert_eq!(
            canonicalize("SELECT ?a WHERE { ?a ?b ?c }"),
            "SELECT ?a WHERE { ?a ?b ?c }"
        );
    }

    #[test]
    fn renaming_alpha_equates() {
        let a = canonicalize_renamed("SELECT ?a WHERE { ?a ?b ?c }");
        let b = canonicalize_renamed("SELECT ?x WHERE { ?x ?y ?z }");
        assert_eq!(a, b);
        assert_eq!(a, "SELECT ?v0 WHERE { ?v0 ?v1 ?v2 }");
    }

    #[test]
    fn renaming_normalizes_sigil() {
        // ?x and $x are the same variable.
        assert_eq!(
            canonicalize_renamed("SELECT ?x { $x ?y ?x }"),
            "SELECT ?v0 { ?v0 ?v1 ?v0 }"
        );
    }

    #[test]
    fn string_literal_var_is_data() {
        // A `?x` inside a string is NOT a variable — must survive verbatim and not
        // consume a rename slot.
        let q = r#"SELECT ?x { ?x ?p "has a ?y inside" }"#;
        let r = canonicalize_renamed(q);
        // The literal's `?y` is untouched; only ?x and ?p are renamed.
        assert!(r.contains(r#""has a ?y inside""#));
        assert!(r.contains("?v0")); // ?x
        assert!(r.contains("?v1")); // ?p
        assert!(!r.contains("?v2")); // ?y inside the string did NOT allocate a slot
    }

    #[test]
    fn comment_is_dropped() {
        let a = canonicalize("SELECT ?x # a comment with ?y\n WHERE { ?x ?p ?o }");
        let b = canonicalize("SELECT ?x WHERE { ?x ?p ?o }");
        assert_eq!(a, b);
    }

    #[test]
    fn long_string_literal_preserved() {
        let q = "SELECT ?x { ?x ?p \"\"\"multi\nline ?y\"\"\" }";
        let r = canonicalize_renamed(q);
        assert!(r.contains("\"\"\"multi\nline ?y\"\"\""));
    }

    #[test]
    fn escaped_quote_in_literal() {
        let q = r#"ASK { ?s ?p "a \" b" }"#;
        let r = canonicalize(q);
        assert!(r.contains(r#""a \" b""#));
    }

    #[test]
    fn canonicalize_is_idempotent() {
        for query in IDEMPOTENCE_QUERIES {
            let once = canonicalize(query);
            assert_eq!(canonicalize(&once), once, "query: {query:?}");
        }
    }

    #[test]
    fn canonicalize_renamed_is_idempotent() {
        for query in IDEMPOTENCE_QUERIES {
            let once = canonicalize_renamed(query);
            assert_eq!(canonicalize_renamed(&once), once, "query: {query:?}");
        }
    }

    /// What the parser makes of a query, as text, or `None` for a syntax error.
    fn parsed(query: &str) -> Option<String> {
        let parser = spargebra::SparqlParser::new().with_base_iri("http://e/");
        Some(format!(
            "{:?}",
            parser.expect("a valid base").parse_query(query).ok()?
        ))
    }

    /// [`parsed`] with the variables numbered in the order they appear.
    fn parsed_up_to_names(query: &str) -> Option<String> {
        const NAME: &str = "Variable { name: \"";
        let text = parsed(query)?;
        let mut parts = text.split(NAME);
        let mut out = parts.next().unwrap_or_default().to_string();
        let mut seen = Vec::new();
        for part in parts {
            let (name, rest) = part.split_once('"').expect("a closing quote");
            let number = seen.iter().position(|s| s == name).unwrap_or(seen.len());
            if number == seen.len() {
                seen.push(name.to_string());
            }
            out.push_str(&format!("{NAME}{number}\"{rest}"));
        }
        Some(out)
    }

    #[test]
    fn queries_that_differ_in_data_differ_in_the_key() {
        for (a, b) in [
            // The part of an IRI after `#` is not a comment.
            ("ASK { ?s a <http://e/n#A> }", "ASK { ?s a <http://e/n#B> }"),
            (
                "PREFIX e: <http://e/n#> ASK { ?s a e:A }",
                "PREFIX e: <http://e/n#> ASK { ?s a e:B }",
            ),
            ("ASK { ?s a <#A> }", "ASK { ?s a <#B> }"),
            // An apostrophe in an IRI or in a name does not open a string.
            (
                "ASK { <http://e/o'b> ?p 'x  y' }",
                "ASK { <http://e/o'b> ?p 'x y' }",
            ),
            (
                "PREFIX e: <http://e/> ASK { e:o\\'b ?p 'x  y' }",
                "PREFIX e: <http://e/> ASK { e:o\\'b ?p 'x y' }",
            ),
            // An escaped `#` in a name is not a comment.
            (
                "PREFIX e: <http://e/> ASK { ?s ?p e:a\\#b }",
                "PREFIX e: <http://e/> ASK { ?s ?p e:a\\#c }",
            ),
            // A comment ends at a carriage return as well.
            ("# c\rASK { ?s ?p 1 }", "# c\rASK { ?s ?p 2 }"),
            // The parser rejects the second one: a form feed is not whitespace.
            ("ASK { ?s ?p 1 }", "ASK { ?s ?p \x0C1 }"),
        ] {
            assert_ne!(parsed(a), parsed(b), "{a:?} and {b:?}");
            assert_ne!(canonicalize(a), canonicalize(b));
            assert_ne!(canonicalize_renamed(a), canonicalize_renamed(b));
        }
        // `?` and `$` in an IRI are not variables.
        for (a, b) in [
            (
                "ASK { ?s ?p <http://e/?a=$x> }",
                "ASK { ?s ?p <http://e/?b=$y> }",
            ),
            ("ASK { ?s ?p <?a> }", "ASK { ?s ?p <?b> }"),
            ("ASK { ?s ?p <$a> }", "ASK { ?s ?p <$b> }"),
        ] {
            assert_ne!(
                parsed_up_to_names(a),
                parsed_up_to_names(b),
                "{a:?} and {b:?}"
            );
            assert_ne!(canonicalize_renamed(a), canonicalize_renamed(b));
        }
    }

    #[test]
    fn iris_and_escapes_keep_the_normalization_around_them() {
        for (query, plain, renamed) in [
            (
                "ASK  { ?s  a <http://e/n#A?b='c'> # comment\n }",
                "ASK { ?s a <http://e/n#A?b='c'> }",
                "ASK { ?v0 a <http://e/n#A?b='c'> }",
            ),
            (
                "ASK  { ?s  <#f>  <> }",
                "ASK { ?s <#f> <> }",
                "ASK { ?v0 <#f> <> }",
            ),
            (
                "ASK  { ?s  e:a\\#b\\?c  \"é  ü\"@de }",
                "ASK { ?s e:a\\#b\\?c \"é  ü\"@de }",
                "ASK { ?v0 e:a\\#b\\?c \"é  ü\"@de }",
            ),
            // A string ends at the first quote that is not escaped, a long one at three.
            (
                "ASK  { 'x'  ?p  \"a\\\"  ?b\\\\\"  ,  '''c'  ?d'''  }",
                "ASK { 'x' ?p \"a\\\"  ?b\\\\\" , '''c'  ?d''' }",
                "ASK { 'x' ?v0 \"a\\\"  ?b\\\\\" , '''c'  ?d''' }",
            ),
            // An optional path step and a comparison are not variables or IRIs.
            (
                "ASK  { ?s  e:p?  ?o FILTER(?o  <  5 && 5  >  ?o) }",
                "ASK { ?s e:p? ?o FILTER(?o < 5 && 5 > ?o) }",
                "ASK { ?v0 e:p? ?v1 FILTER(?v1 < 5 && 5 > ?v1) }",
            ),
            (
                "ASK  { ?été  ?p  \\é }  ",
                "ASK { ?été ?p \\é }",
                "ASK { ?v0 ?v1 \\é }",
            ),
            ("ASK  \\", "ASK \\", "ASK \\"),
            ("ASK  {}  # to the end", "ASK {}", "ASK {}"),
            // A codepoint escape can stand for a quote or a `#`, so nothing is touched.
            (
                "ASK  { ?s ?p \\u0022 }",
                "ASK  { ?s ?p \\u0022 }",
                "ASK  { ?s ?p \\u0022 }",
            ),
            (
                "ASK  { ?s ?p \\U00000022 }",
                "ASK  { ?s ?p \\U00000022 }",
                "ASK  { ?s ?p \\U00000022 }",
            ),
        ] {
            assert_eq!(canonicalize(query), plain);
            assert_eq!(canonicalize_renamed(query), renamed);
        }
    }

    /// The characters that end the scan of an IRI: none of them can be in one.
    #[test]
    fn no_iri_holds_a_character_that_ends_the_scan() {
        assert!(parsed("ASK { ?s ?p <http://e/#a'b?c$d%20e> }").is_some());
        for c in ['<', '"', '{', '}', '|', '^', '`', '\\', ' ', '\n', '\0'] {
            let query = format!("ASK {{ ?s ?p <http://e/{c}a> }}");
            assert_eq!(parsed(&query), None, "{query:?}");
        }
    }

    /// Every text of up to four pieces after a value: equal keys mean the same query, and
    /// no key is shared by a valid and an invalid one.
    #[test]
    fn equal_keys_mean_equal_queries() {
        const PIECES: [&str; 10] = ["<", ">", "#", "'", "\"", " ", "\n", "1", "?a", "?b"];
        let mut keys = std::collections::HashMap::new();
        let mut renamed_keys = std::collections::HashMap::new();
        let mut valid = 0;
        for length in 1..=4 {
            for mut n in 0..PIECES.len().pow(length) {
                let mut text = String::new();
                for _ in 0..length {
                    text.push_str(PIECES[n % PIECES.len()]);
                    n /= PIECES.len();
                }
                let query = format!("ASK{{?a?b?c FILTER(?a{text}\n)}}");
                let meaning = parsed(&query);
                valid += usize::from(meaning.is_some());
                let first = keys
                    .entry(canonicalize(&query))
                    .or_insert_with(|| meaning.clone());
                assert_eq!(*first, meaning, "{query:?}");
                let meaning = meaning.and_then(|_| parsed_up_to_names(&query));
                let first = renamed_keys
                    .entry(canonicalize_renamed(&query))
                    .or_insert_with(|| meaning.clone());
                assert_eq!(*first, meaning, "{query:?}");
            }
        }
        assert!(valid > 100, "only {valid} valid queries");
    }
}
