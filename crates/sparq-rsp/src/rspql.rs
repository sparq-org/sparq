//! RSP-QL surface-syntax parser (sq-9u1, extended sq-2n1q3.2).
//!
//! The crate's public API is *programmatic*: you build a [`WindowSpec`] in Rust
//! and register plain SPARQL ([`ContinuousQuery`](crate::ContinuousQuery) etc.).
//! This module adds the **RSP-QL textual query language** — the streaming SPARQL
//! extension that names streams, declares windows over them, and references those
//! windows inside the `WHERE` clause — parsing it into the crate's existing
//! continuous-query / window representation. It is the front end for
//! [`ContinuousMultiQuery`](crate::ContinuousMultiQuery) (multi-window joins).
//!
//! # The supported subset
//!
//! ```text
//! PREFIX ... BASE ...
//! REGISTER [RSTREAM|ISTREAM|DSTREAM] <output-stream-iri> AS
//! PREFIX ... BASE ...
//! SELECT ...                       -- any spargebra-parseable SELECT projection
//! FROM NAMED WINDOW <w1> ON <s1> [RANGE <dur> STEP <dur> [T0 <dur>] [MAXDELAY <dur>]]
//! FROM NAMED WINDOW <w2> ON <s2> [TUMBLING RANGE <dur> [T0 <dur>] [MAXDELAY <dur>]]
//! FROM NAMED WINDOW <w3> ON <s3> [SLIDING RANGE <dur> STEP <dur> [T0 <dur>] [MAXDELAY <dur>]]
//! WHERE {
//!   WINDOW <w1> { ?s :p ?o }       -- a graph pattern scoped to window <w1>
//!   WINDOW <w2> { ?s :q ?x }       -- joined with <w2>'s pattern (shared vars)
//!   ...                            -- (plus any default-graph BGP / FILTER / …)
//! }
//! ```
//!
//! ## What is parsed
//!
//! * **`REGISTER [R2S] <out> AS`** — the registration header. The optional
//!   relation-to-stream operator (`RSTREAM` default / `ISTREAM` / `DSTREAM` /
//!   `STREAM`) maps onto [`R2S`](crate::R2S); the output-stream IRI is retained as
//!   metadata ([`RspqlQuery::output_stream`]).
//! * **`FROM NAMED WINDOW <w> ON <stream> [<window-op>]`** — one *physical*
//!   window declaration. Three textual window-operator forms are accepted:
//!   - `RANGE r [STEP s]` — the W3C-community form; `STEP` defaults to `r`
//!     (tumbling) when omitted.
//!   - `TUMBLING RANGE r` — explicit tumbling-window keyword (equivalent to
//!     `RANGE r`, i.e. `step = range`). Brackets optional: `[TUMBLING RANGE r]`.
//!   - `SLIDING RANGE r STEP s` — explicit sliding-window keyword; `STEP` is
//!     required (rejected with a clear error if omitted). Brackets optional.
//!
//!   Durations are ISO-8601 (`PT10S`, `PT1M30S`, `PT2H`) or a bare integer
//!   (logical ticks — the crate's native `u64` timestamp scale). Every window is
//!   bound to its `<stream>` so a push routes to the windows over that stream.
//!   With the default-off `window-origin` feature, time-window declarations may
//!   append `T0 <dur>` and then `MAXDELAY <dur>` in that fixed order. These set
//!   the window origin and lateness tolerance; either clause may be omitted.
//! * **`WHERE { WINDOW <w> { … } … }`** — the window graph patterns. Each
//!   `WINDOW <w>` is rewritten to a standard SPARQL `GRAPH <w>` pattern; the
//!   engine then evaluates it against the per-window materialised named graph
//!   (see [`ContinuousMultiQuery`](crate::ContinuousMultiQuery)). Everything
//!   *inside* the braces — BGPs, FILTERs, OPTIONAL, nested patterns — is left
//!   untouched for spargebra to parse, so the full embedded SPARQL algebra is
//!   supported without re-implementing a SPARQL parser here.
//!
//! ## Scoped out — fail closed with a clear error (NOT silently dropped)
//!
//! * **`ROWS n`** — count-window textual form: rejected with
//!   `"ROWS (count) windows are not supported in the RSP-QL textual surface
//!   grammar; use the programmatic WindowSpec::count builder"`. The programmatic
//!   [`WindowSpec::count`](crate::WindowSpec::count) builder is the supported path.
//! * **`NOW`-relative window bounds** (`NOW-PT10S TO NOW` etc.) — rejected with
//!   `"NOW-relative window bounds … are not supported; use RANGE/STEP"`.
//! * **`SLIDING RANGE r` without a `STEP`** — rejected with
//!   `"SLIDING window declaration requires a STEP duration"`.
//! * **`TUMBLING RANGE r STEP s`** — rejected with a clear error: `TUMBLING`
//!   implies `step == range`; a contradictory `STEP` clause is not allowed.
//!   Use `SLIDING RANGE r STEP s` for an explicit sliding step.
//! * **Named-window *variables*** (`FROM NAMED WINDOW ?w …`, `WINDOW ?w { … }`)
//!   — RSP-QL permits a window variable ranging over declared windows; we
//!   require a concrete window IRI (the common case). A `WINDOW ?w` is rejected
//!   with a clear error. (The window/stream IRIs may be written as `<…>` IRIs OR
//!   as prefixed names — `ex:w1`, `:w1` — resolved as in SPARQL against the `PREFIX` /
//!   `BASE` declarations, which may stand before `REGISTER` or at the start of the
//!   body.)
//! * **Windows that never move**: a `RANGE` or `STEP` of 0, and durations with more seconds
//!   than there are timestamps, are errors.
//! * **Stream-graph `GRAPH`** vs **`WINDOW`**: a literal `GRAPH` clause in the
//!   `WHERE` is passed through to spargebra unchanged (it is ordinary SPARQL).
//!   Only `WINDOW` is RSP-QL.

use oxrdf::NamedNode;
use spargebra::term::NamedNodePattern;
use spargebra::{Query, SparqlParser};

use crate::query::R2S;
use crate::window::WindowSpec;

/// One parsed RSP-QL window declaration: its IRI, the stream it reads, and the
/// [`WindowSpec`] (S2R operator) it applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowDecl {
    /// The window IRI (`FROM NAMED WINDOW <this> …`); also the named-graph key
    /// the `WHERE`'s `WINDOW <this> { … }` resolves against.
    pub window: NamedNode,
    /// The stream IRI this window reads (`… ON <this>`). Pushes tagged with this
    /// stream feed this window.
    pub stream: NamedNode,
    /// The S2R window operator (`RANGE … STEP …`).
    pub spec: WindowSpec,
}

/// A parsed RSP-QL query: the registration metadata, the window declarations,
/// and the rewritten query text for subsequent SPARQL parsing.
#[derive(Debug, Clone)]
pub struct RspqlQuery {
    /// The `REGISTER <R2S> <output-stream> AS` output-stream IRI, if present.
    pub output_stream: Option<NamedNode>,
    /// The relation-to-stream operator from the `REGISTER` header (default
    /// [`R2S::RStream`]).
    pub r2s: R2S,
    /// Every `FROM NAMED WINDOW … ON … [RANGE … STEP …]` declaration, in source
    /// order.
    pub windows: Vec<WindowDecl>,
    /// The embedded SPARQL query with the RSP-QL extensions removed: the
    /// `REGISTER` header and `FROM NAMED WINDOW` clauses are stripped and every
    /// `WINDOW <w> { … }` is rewritten to `GRAPH <w> { … }`. Registration validates
    /// the resulting SPARQL.
    pub sparql: String,
}

impl RspqlQuery {
    /// Parses an optional `REGISTER` header and one or more `FROM NAMED WINDOW`
    /// declarations. Bare integers are ticks. ISO durations use whole days, hours,
    /// minutes and seconds and are converted to seconds. `STEP` defaults to `RANGE`.
    /// `SLIDING` requires `STEP` and `TUMBLING` forbids it. `T0` and `MAXDELAY` require
    /// `window-origin`. Without it, unbracketed options can remain in the SPARQL text.
    ///
    /// # Errors
    /// Rejects malformed headers, missing or duplicate window declarations, unsupported
    /// window operators and window variables. Does not validate the embedded SPARQL.
    pub fn parse(text: &str) -> Result<RspqlQuery, String> {
        let text = without_comments(text);
        // Prefixes may be declared before REGISTER and after it.
        let (prologue, rest) = split_prologue(&text);
        let (output, r2s, rest) = parse_register(rest)?;
        let (more, body) = split_prologue(rest);
        let prologue = format!("{prologue}{more}");
        let output_stream = match output {
            Some(name) => Some(resolve(name, &prologue).ok_or(NO_OUTPUT_STREAM)?),
            None => None,
        };
        let (windows, body) = parse_window_decls(body, &prologue)?;
        if windows.is_empty() {
            return Err("RSP-QL query declares no FROM NAMED WINDOW".into());
        }
        // Reject duplicate window IRIs: two declarations of the same window
        // would make `WINDOW <w>` ambiguous (and clash as a named-graph key).
        for (i, w) in windows.iter().enumerate() {
            if windows[..i].iter().any(|p| p.window == w.window) {
                return Err(format!(
                    "window <{}> declared more than once",
                    w.window.as_str()
                ));
            }
        }
        let sparql = prologue + &rewrite_window_to_graph(&body)?;
        Ok(RspqlQuery {
            output_stream,
            r2s,
            windows,
            sparql,
        })
    }
}

const NO_OUTPUT_STREAM: &str =
    "REGISTER must name an output stream IRI: `REGISTER [R2S] <iri> AS …`";

/// Parses the optional `REGISTER [R2S] <out> AS` header, returning the name of the output
/// stream as it is written, the R2S operator, and the remaining text (the SPARQL body,
/// possibly still carrying `FROM NAMED WINDOW` clauses). A query with no `REGISTER`
/// header is accepted (the whole text is the body).
fn parse_register(text: &str) -> Result<(Option<&str>, R2S, &str), String> {
    let mut r2s = R2S::RStream;
    let Some(rest) = keyword_prefix(text.trim_start(), "REGISTER") else {
        return Ok((None, r2s, text));
    };
    let mut rest = rest.trim_start();
    // Optional R2S operator. The W3C-community grammar writes `REGISTER STREAM`
    // (the default RSTREAM); we also accept `REGISTER RSTREAM/ISTREAM/DSTREAM`.
    for (kw, op) in [
        ("STREAM", R2S::RStream),
        ("RSTREAM", R2S::RStream),
        ("ISTREAM", R2S::IStream),
        ("DSTREAM", R2S::DStream),
    ] {
        if let Some(after) = keyword_prefix(rest, kw) {
            r2s = op;
            rest = after.trim_start();
            break;
        }
    }
    let (name, rest) = take_name(rest).ok_or(NO_OUTPUT_STREAM)?;
    let rest = keyword_prefix(rest.trim_start(), "AS")
        .ok_or("expected `AS` after the REGISTER output stream")?;
    Ok((Some(name), r2s, rest))
}

/// Splits the SELECT/ASK/CONSTRUCT-prefixed body into the `FROM NAMED WINDOW`
/// declarations and the residual SPARQL (header + WHERE) with those clauses
/// removed. Window declarations may appear in their SPARQL-standard position
/// (between the projection and the `WHERE`).
fn parse_window_decls(body: &str, prologue: &str) -> Result<(Vec<WindowDecl>, String), String> {
    let mut windows = Vec::new();
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    loop {
        match find_keyword(rest, "FROM") {
            Some(idx) => {
                // A `FROM` — but only `FROM NAMED WINDOW` is ours; a plain `FROM`
                // / `FROM NAMED` dataset clause is passed through to spargebra.
                let after_from = &rest[idx + "FROM".len()..];
                let after_from_ws = after_from.trim_start();
                let named = keyword_prefix(after_from_ws, "NAMED");
                let window_after = named.and_then(|a| keyword_prefix(a.trim_start(), "WINDOW"));
                match window_after {
                    Some(window_clause) => {
                        // Emit everything up to the FROM, then consume the clause.
                        out.push_str(&rest[..idx]);
                        out.push(' ');
                        let (decl, after_decl) = parse_one_window_decl(window_clause, prologue)?;
                        windows.push(decl);
                        rest = after_decl;
                    }
                    None => {
                        // Not a window clause: copy through `FROM` and continue
                        // scanning after it.
                        out.push_str(&rest[..idx + "FROM".len()]);
                        rest = after_from;
                    }
                }
            }
            None => {
                out.push_str(rest);
                break;
            }
        }
    }
    Ok((windows, out))
}

/// Parses one `<w> ON <stream> [RANGE r STEP s]` declaration (the `FROM NAMED
/// WINDOW` keywords already consumed), returning it and the text after it. The
/// window/stream IRIs may be `<…>` IRIs or prefixed names (`ex:w1`, `:w1`).
fn parse_one_window_decl<'a>(
    clause: &'a str,
    prologue: &str,
) -> Result<(WindowDecl, &'a str), String> {
    let clause = clause.trim_start();
    if clause.starts_with(['?', '$']) {
        return Err(
            "window VARIABLES (FROM NAMED WINDOW ?w …) are not supported; \
                    name a concrete window IRI"
                .into(),
        );
    }
    let (window, rest) =
        take_iri(clause, prologue).ok_or("FROM NAMED WINDOW must be followed by a window IRI")?;
    let rest = keyword_prefix(rest.trim_start(), "ON")
        .ok_or("expected `ON <stream>` after the window IRI")?;
    let (stream, rest) = take_iri(rest.trim_start(), prologue)
        .ok_or("FROM NAMED WINDOW <w> ON must be followed by a stream IRI")?;
    let (spec, rest) = parse_window_spec(rest.trim_start())?;
    Ok((
        WindowDecl {
            window,
            stream,
            spec,
        },
        rest,
    ))
}

/// Parses the window operator. Accepted forms (brackets optional in all cases):
///
/// - `[RANGE r [STEP s] [T0 t0] [MAXDELAY d]]` — W3C-community form; `STEP`
///   defaults to `r` (tumbling).
/// - `[TUMBLING RANGE r [T0 t0] [MAXDELAY d]]` — explicit tumbling keyword;
///   equivalent to `RANGE r`.
/// - `[SLIDING RANGE r STEP s [T0 t0] [MAXDELAY d]]` — explicit sliding
///   keyword; `STEP` is required.
///
/// `T0` and `MAXDELAY` require the default-off `window-origin` feature and must
/// occur in that order. Both use the same duration lexer as `RANGE` and `STEP`.
///
/// Rejected with a clear error (fail-closed, never silently mis-parsed):
///
/// - `ROWS n` — count-window textual form; use the programmatic
///   `WindowSpec::count` builder instead.
/// - `NOW …` — NOW-relative window bounds; use `RANGE/STEP`.
/// - `SLIDING RANGE r` without `STEP` — `STEP` is required for `SLIDING`.
/// - `TUMBLING RANGE r STEP s` — `STEP` is contradictory with `TUMBLING`
///   (tumbling implies `step == range`); use `SLIDING RANGE r STEP s` instead.
///
/// Returns the parsed [`WindowSpec`] and the text after the operator.
fn parse_window_spec(text: &str) -> Result<(WindowSpec, &str), String> {
    let text = text.trim_start();
    // Optional opening bracket.
    let (bracketed, text) = match text.strip_prefix('[') {
        Some(inner) => (true, inner.trim_start()),
        None => (false, text),
    };

    // ROWS n — count-window textual form: not supported in the surface grammar.
    // Fail closed so callers get a diagnostic, not a mis-parse.
    if keyword_prefix(text, "ROWS").is_some() {
        #[cfg(feature = "window-origin")]
        if let Some(after_rows) = keyword_prefix(text, "ROWS") {
            if let Ok((_, after_count)) = take_duration_for(after_rows.trim_start(), "ROWS") {
                let after_count = after_count.trim_start();
                if keyword_prefix(after_count, "T0").is_some()
                    || keyword_prefix(after_count, "MAXDELAY").is_some()
                {
                    return Err(
                        "T0 and MAXDELAY apply to time windows only; they cannot be attached to a ROWS count window"
                            .into(),
                    );
                }
            }
        }
        return Err(
            "ROWS (count) windows are not supported in the RSP-QL textual surface grammar; \
             use the programmatic `WindowSpec::count` builder instead"
                .into(),
        );
    }

    // NOW-relative window bounds — not supported; fail closed with a clear hint.
    if keyword_prefix(text, "NOW").is_some() {
        return Err(
            "NOW-relative window bounds (e.g. NOW-PT10S TO NOW) are not supported in this parser; \
             express windows as `RANGE <dur> [STEP <dur>]`"
                .into(),
        );
    }

    // TUMBLING RANGE r — explicit tumbling keyword (step == range).
    // SLIDING RANGE r STEP s — explicit sliding keyword (STEP required).
    // Track both flags: explicit_tumbling lets us reject TUMBLING + STEP.
    let (explicit_tumbling, explicit_sliding, text) =
        if let Some(after) = keyword_prefix(text, "TUMBLING") {
            // TUMBLING: semantically identical to plain RANGE r (step = range).
            // An explicit STEP is contradictory and must be rejected (see below).
            (true, false, after.trim_start())
        } else if let Some(after) = keyword_prefix(text, "SLIDING") {
            // SLIDING: a STEP is mandatory — reject without it (see below).
            (false, true, after.trim_start())
        } else {
            (false, false, text)
        };

    let rest = keyword_prefix(text, "RANGE").ok_or(
        "window declaration needs a `[RANGE <dur> [STEP <dur>]]`, \
         `[TUMBLING RANGE <dur>]`, or `[SLIDING RANGE <dur> STEP <dur>]` operator",
    )?;
    let (range, rest) = take_step(rest, "RANGE")?;
    let rest_ws = rest.trim_start();
    let (spec, rest) = if let Some(after_step) = keyword_prefix(rest_ws, "STEP") {
        // TUMBLING with an explicit STEP is contradictory: tumbling
        // means step == range by definition. Reject rather than silently accepting
        // an inconsistent spec.
        if explicit_tumbling {
            return Err("TUMBLING windows have step == range implicitly; \
                 a STEP clause is not allowed with TUMBLING — \
                 use SLIDING RANGE <dur> STEP <dur> for an explicit step"
                .into());
        }
        let (step, rest) = take_step(after_step, "STEP")?;
        (WindowSpec::time(range, step), rest)
    } else if explicit_sliding {
        // SLIDING without STEP is a user error — STEP defines the slide interval.
        return Err("SLIDING window declaration requires a STEP duration: \
             `SLIDING RANGE <dur> STEP <dur>`"
            .into());
    } else {
        // No STEP and not a SLIDING keyword: tumbling (step == range).
        (WindowSpec::time(range, range), rest_ws)
    };
    // sq-ayn0i: this call is compiled out entirely by default so the
    // established parser's returned spec, residual text, and errors stay exact.
    #[cfg(feature = "window-origin")]
    let (spec, rest) = parse_window_origin_clauses(spec, rest)?;
    // Consume the matching closing bracket if we opened one.
    let rest = rest.trim_start();
    if bracketed {
        let rest = rest
            .strip_prefix(']')
            .ok_or("unterminated window operator: expected a closing `]`")?;
        Ok((spec, rest))
    } else {
        Ok((spec, rest))
    }
}

/// Parses the default-off time-window origin and lateness clauses. Clauses are
/// optional but ordered: `T0` must precede `MAXDELAY` when both are present.
#[cfg(feature = "window-origin")]
fn parse_window_origin_clauses(
    mut spec: WindowSpec,
    rest: &str,
) -> Result<(WindowSpec, &str), String> {
    let mut rest = rest.trim_start();
    let mut saw_t0 = false;
    let mut saw_max_delay = false;

    if let Some(after_t0) = keyword_prefix(rest, "T0") {
        let (t0, after_t0) = take_duration_for(after_t0.trim_start(), "T0")?;
        spec = spec.with_t0(t0);
        saw_t0 = true;
        rest = after_t0.trim_start();
    }

    if let Some(after_max_delay) = keyword_prefix(rest, "MAXDELAY") {
        let (max_delay, after_max_delay) =
            take_duration_for(after_max_delay.trim_start(), "MAXDELAY")?;
        spec = spec.with_max_delay(max_delay);
        saw_max_delay = true;
        rest = after_max_delay.trim_start();
    }

    if keyword_prefix(rest, "T0").is_some() {
        return Err(if saw_t0 {
            "duplicate T0 clause in window declaration".into()
        } else {
            "T0 must precede MAXDELAY in a window declaration".into()
        });
    }
    if keyword_prefix(rest, "MAXDELAY").is_some() {
        return Err(if saw_max_delay {
            "duplicate MAXDELAY clause in window declaration".into()
        } else {
            "MAXDELAY clause is out of order in window declaration".into()
        });
    }

    Ok((spec, rest))
}

/// Rewrites every `WINDOW <iri>` in the SPARQL body to `GRAPH <iri>` so spargebra parses the
/// per-window pattern as a named-graph pattern. A `WINDOW ?var` is rejected (window
/// variables are out of scope).
fn rewrite_window_to_graph(body: &str) -> Result<String, String> {
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while !rest.is_empty() {
        let (token, after) = rest.split_at(token_len(rest));
        if token.eq_ignore_ascii_case("WINDOW") {
            if after.trim_start().starts_with(['?', '$']) {
                return Err("WINDOW variables (WINDOW ?w { … }) are not supported; \
                            reference a concrete window IRI"
                    .into());
            }
            out.push_str("GRAPH");
        } else {
            out.push_str(token);
        }
        rest = after;
    }
    Ok(out)
}

// ----------------------------------------------------------------- tokenizing

/// The length of the first token of `s`: a name, a word, an IRI, a string or a comment as in
/// SPARQL, or else one character.
fn token_len(s: &str) -> usize {
    match s.chars().next() {
        None => 0,
        // Otherwise it is a comparison.
        Some('<') => iri_len(s).unwrap_or(1),
        Some('"' | '\'') => string_len(s),
        Some('#') => s.find(['\n', '\r']).unwrap_or(s.len()),
        // A variable, or a language tag with its hyphens. No keyword follows a minus sign,
        // so it does no harm after a variable. A `?` can also stand alone, after a path.
        Some('?' | '$' | '@') => 1 + run_len(&s[1..], |c| is_word_char(c) || c == '-'),
        Some(c) if c == ':' || is_word_char(c) => {
            let label = run_len(s, is_name_char);
            if s[label..].starts_with(':') {
                label + 1 + local_name_len(&s[label + 1..])
            } else {
                run_len(s, is_word_char)
            }
        }
        Some(c) => c.len_utf8(),
    }
}

fn run_len(s: &str, belongs: impl Fn(char) -> bool) -> usize {
    s.find(|c| !belongs(c)).unwrap_or(s.len())
}

/// What a variable or a keyword consists of.
fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii()
}

/// What a prefix consists of.
fn is_name_char(c: char) -> bool {
    is_word_char(c) || matches!(c, '-' | '.')
}

/// The length of what follows the colon in a prefixed name.
fn local_name_len(s: &str) -> usize {
    let mut chars = s.char_indices();
    while let Some((at, c)) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if !(is_name_char(c) || matches!(c, ':' | '%')) {
            return at;
        }
    }
    s.len()
}

/// The length of the `<…>` at the start of `s`, if it is one.
fn iri_len(s: &str) -> Option<usize> {
    let ends = |c: char| c <= ' ' || matches!(c, '<' | '>' | '"' | '{' | '}' | '|' | '^' | '`');
    let end = 1 + s[1..].find(ends)?;
    s[end..].starts_with('>').then_some(end + 1)
}

/// The length of the short or long string at the start of `s`.
fn string_len(s: &str) -> usize {
    let long = &s[..1].repeat(3);
    let quotes = if s.starts_with(long) { long } else { &s[..1] };
    let mut chars = s[quotes.len()..].char_indices();
    while let Some((at, c)) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if s[quotes.len() + at..].starts_with(quotes) {
            return at + 2 * quotes.len();
        }
    }
    s.len()
}

/// Leaves out the comments.
fn without_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while !rest.is_empty() {
        let (token, after) = rest.split_at(token_len(rest));
        if !token.starts_with('#') {
            out.push_str(token);
        }
        rest = after;
    }
    out
}

/// If the first token of `s` is `kw` (ASCII case-insensitive), returns the remainder.
fn keyword_prefix<'a>(s: &'a str, kw: &str) -> Option<&'a str> {
    let (token, after) = s.split_at(token_len(s));
    token.eq_ignore_ascii_case(kw).then_some(after)
}

/// Finds the byte offset of the next token that is `kw` (case insensitive).
fn find_keyword(s: &str, kw: &str) -> Option<usize> {
    let mut rest = s;
    while !rest.is_empty() {
        if keyword_prefix(rest, kw).is_some() {
            return Some(s.len() - rest.len());
        }
        rest = &rest[token_len(rest)..];
    }
    None
}

/// Splits after the `PREFIX` and `BASE` declarations at the start.
fn split_prologue(s: &str) -> (&str, &str) {
    let mut rest = s;
    while let Some(after) = declaration(rest.trim_start()) {
        rest = after;
    }
    s.split_at(s.len() - rest.len())
}

/// Returns what follows one `PREFIX` or `BASE` declaration.
fn declaration(s: &str) -> Option<&str> {
    let iri = match keyword_prefix(s, "PREFIX") {
        Some(after) => {
            let after = after.trim_start();
            &after[token_len(after)..]
        }
        None => keyword_prefix(s, "BASE")?,
    };
    let iri = iri.trim_start();
    iri.starts_with('<').then(|| &iri[token_len(iri)..])
}

/// Splits a leading `<iri>` or prefixed name from what follows.
fn take_name(s: &str) -> Option<(&str, &str)> {
    let (name, rest) = s.split_at(token_len(s));
    let is_name = name.contains(':') || name.starts_with('<');
    is_name.then_some((name, rest))
}

/// What a `<iri>` or prefixed name means after these `PREFIX` and `BASE` declarations. The
/// SPARQL parser says so: the engine looks for the same name in the patterns.
fn resolve(name: &str, prologue: &str) -> Option<NamedNode> {
    let query = format!("{prologue}\nCONSTRUCT {{ [] {name} [] }} {{}}");
    let query = SparqlParser::new().parse_query(&query).ok()?;
    let Query::Construct { template, .. } = query else {
        return None;
    };
    let NamedNodePattern::NamedNode(iri) = template.into_iter().next()?.predicate else {
        return None;
    };
    Some(iri)
}

/// Parses a leading `<iri>` or prefixed name, returning what it means and the remaining
/// text. `None` if there is none, its prefix is undeclared or the IRI is invalid.
fn take_iri<'a>(s: &'a str, prologue: &str) -> Option<(NamedNode, &'a str)> {
    let (name, rest) = take_name(s.trim_start())?;
    Some((resolve(name, prologue)?, rest))
}

/// Parses the duration after `RANGE` or `STEP`, by which a window has to move on.
fn take_step<'a>(s: &'a str, clause: &str) -> Result<(u64, &'a str), String> {
    match take_duration_for(s, clause)? {
        (0, _) => Err(format!("{clause} must be longer than 0")),
        found => Ok(found),
    }
}

/// Parses a leading duration token — ISO-8601 (`PT10S`, `PT1M30S`, `PT2H`,
/// `P1D`) or a bare unsigned integer (logical ticks) — into a `u64` count on
/// the stream's timestamp scale (ISO-8601 resolves to SECONDS). Returns the
/// value and the remaining text.
fn take_duration_for<'a>(s: &'a str, clause: &str) -> Result<(u64, &'a str), String> {
    let s = s.trim_start();
    let end = s
        .find(|c: char| c.is_whitespace() || c == '{' || c == ']' || c == '[')
        .unwrap_or(s.len());
    let (tok, rest) = s.split_at(end);
    if tok.is_empty() {
        return Err(format!("expected a duration after {clause}"));
    }
    let value = parse_duration_token(tok)?;
    Ok((value, rest))
}

/// ISO-8601 duration (seconds resolution) or a bare integer. Kept deliberately
/// small: the crate's timestamps are application `u64`s, so ISO durations are
/// only a convenience that resolves to a second count.
fn parse_duration_token(tok: &str) -> Result<u64, String> {
    // Bare integer: logical ticks on whatever scale the embedder pushes.
    if let Ok(n) = tok.parse::<u64>() {
        return Ok(n);
    }
    let no_duration =
        || format!("not a duration: `{tok}` (want ISO-8601 like PT10S or an integer)");
    let upper = tok.to_ascii_uppercase();
    let body = upper.strip_prefix('P').ok_or_else(no_duration)?;
    // The date part, and the time part after the `T`. At least the last one that is there
    // has to say something.
    let (date_part, time_part) = match body.split_once('T') {
        Some((date, time)) => (date, Some(time)),
        None => (body, None),
    };
    if time_part.unwrap_or(date_part).is_empty() {
        return Err(no_duration());
    }
    // Only whole days: years, months and weeks are calendar-relative and have no fixed
    // second count, so they are rejected.
    let days = add_components(tok, 0, date_part, |unit| match unit {
        'D' => Ok(86_400),
        'Y' | 'M' | 'W' => Err(format!(
            "duration `{tok}`: years/months/weeks have no fixed second \
             count — use days (D), hours/minutes/seconds, or a bare integer"
        )),
        _ => Err(format!("bad duration unit `{unit}` in `{tok}`")),
    })?;
    add_components(tok, days, time_part.unwrap_or(""), |unit| match unit {
        'H' => Ok(3_600),
        'M' => Ok(60),
        'S' => Ok(1),
        _ => Err(format!("bad time-duration unit `{unit}` in `{tok}`")),
    })
}

/// Adds up numbers that are each followed by a unit. `seconds` says how long a unit is.
fn add_components(
    tok: &str,
    mut total: u64,
    components: &str,
    seconds: impl Fn(char) -> Result<u64, String>,
) -> Result<u64, String> {
    let mut rest = components;
    while !rest.is_empty() {
        let (number, unit) = rest.split_at(run_len(rest, |c| c.is_ascii_digit()));
        let Some(unit_char) = unit.chars().next() else {
            return Err(format!("dangling number in duration `{tok}`"));
        };
        let number: u64 = number
            .parse()
            .map_err(|_| format!("bad duration component in `{tok}`"))?;
        total = number
            .checked_mul(seconds(unit_char)?)
            .and_then(|part| total.checked_add(part))
            .ok_or_else(|| format!("duration `{tok}` is too long"))?;
        rest = &unit[unit_char.len_utf8()..];
    }
    Ok(total)
}

#[cfg(test)]
#[cfg(feature = "window-origin")]
mod window_origin_tests {
    use super::*;

    fn query(operator: &str) -> String {
        format!(
            "SELECT * WHERE {{ WINDOW <http://ex/w> {{ ?s ?p ?o }} }}\n\
             FROM NAMED WINDOW <http://ex/w> ON <http://ex/s> {operator}"
        )
    }

    #[test]
    fn parses_t0_and_maxdelay_exactly() {
        let parsed = RspqlQuery::parse(&query("RANGE 10 STEP 5 T0 100 MAXDELAY 3")).unwrap();
        assert_eq!(
            parsed.windows[0].spec,
            WindowSpec::time(10, 5).with_t0(100).with_max_delay(3)
        );
    }

    #[test]
    fn parses_t0_without_maxdelay() {
        let parsed = RspqlQuery::parse(&query("RANGE PT10S STEP PT5S T0 PT1M")).unwrap();
        assert_eq!(parsed.windows[0].spec, WindowSpec::time(10, 5).with_t0(60));
    }

    #[test]
    fn parses_maxdelay_without_t0() {
        let parsed = RspqlQuery::parse(&query("RANGE 10 STEP 5 MAXDELAY 3")).unwrap();
        assert_eq!(
            parsed.windows[0].spec,
            WindowSpec::time(10, 5).with_max_delay(3)
        );
    }

    #[test]
    fn parses_sliding_and_bracketed_clauses() {
        let parsed =
            RspqlQuery::parse(&query("[SLIDING RANGE 10 STEP 5 T0 100 MAXDELAY 3]")).unwrap();
        assert_eq!(
            parsed.windows[0].spec,
            WindowSpec::time(10, 5).with_t0(100).with_max_delay(3)
        );
    }

    #[test]
    fn declaration_without_new_clauses_is_unchanged() {
        let parsed = RspqlQuery::parse(&query("RANGE 10 STEP 5")).unwrap();
        assert_eq!(parsed.windows[0].spec, WindowSpec::time(10, 5));
    }

    #[test]
    fn rejects_origin_clauses_on_rows_without_panicking() {
        for operator in ["ROWS 10 T0 100", "ROWS 10 MAXDELAY 3"] {
            let error = RspqlQuery::parse(&query(operator)).unwrap_err();
            assert_eq!(
                error,
                "T0 and MAXDELAY apply to time windows only; they cannot be attached to a ROWS count window"
            );
        }
    }

    #[test]
    fn rejects_duplicate_clauses() {
        let t0_error = RspqlQuery::parse(&query("RANGE 10 STEP 5 T0 100 T0 200")).unwrap_err();
        assert_eq!(t0_error, "duplicate T0 clause in window declaration");

        let max_delay_error =
            RspqlQuery::parse(&query("RANGE 10 STEP 5 MAXDELAY 3 MAXDELAY 4")).unwrap_err();
        assert_eq!(
            max_delay_error,
            "duplicate MAXDELAY clause in window declaration"
        );
    }

    #[test]
    fn rejects_reversed_clause_order() {
        let error = RspqlQuery::parse(&query("RANGE 10 STEP 5 MAXDELAY 3 T0 100")).unwrap_err();
        assert_eq!(error, "T0 must precede MAXDELAY in a window declaration");
    }

    #[test]
    fn rejects_malformed_clause_durations() {
        let t0_error = RspqlQuery::parse(&query("RANGE 10 STEP 5 T0 bogus")).unwrap_err();
        assert!(
            t0_error.contains("not a duration: `bogus`"),
            "got: {t0_error}"
        );

        let max_delay_error =
            RspqlQuery::parse(&query("RANGE 10 STEP 5 MAXDELAY PT1X")).unwrap_err();
        assert!(
            max_delay_error.contains("bad time-duration unit `X`"),
            "got: {max_delay_error}"
        );
    }
}

#[cfg(all(test, not(feature = "window-origin")))]
mod window_origin_default_tests {
    use super::*;

    #[test]
    fn new_unbracketed_clauses_preserve_the_existing_residual_sparql() {
        let query = "SELECT * WHERE { WINDOW <http://ex/w> { ?s ?p ?o } }\n\
                     FROM NAMED WINDOW <http://ex/w> ON <http://ex/s> \
                     RANGE 10 STEP 5 T0 100 MAXDELAY 3";
        let parsed = RspqlQuery::parse(query).unwrap();
        assert_eq!(parsed.windows[0].spec, WindowSpec::time(10, 5));
        assert!(parsed.sparql.contains("T0 100 MAXDELAY 3"));
        let downstream_error = sparq_engine::PreparedQuery::parse(&parsed.sparql).unwrap_err();
        assert_eq!(
            downstream_error,
            "error at 2:8: expected one of HAVING, OFFSET, VALUES"
        );
    }

    #[test]
    fn bracketed_new_clauses_keep_the_existing_exact_error() {
        let query = "SELECT * WHERE { WINDOW <http://ex/w> { ?s ?p ?o } }\n\
                     FROM NAMED WINDOW <http://ex/w> ON <http://ex/s> \
                     [RANGE 10 STEP 5 T0 100 MAXDELAY 3]";
        assert_eq!(
            RspqlQuery::parse(query).unwrap_err(),
            "unterminated window operator: expected a closing `]`"
        );
    }
}
