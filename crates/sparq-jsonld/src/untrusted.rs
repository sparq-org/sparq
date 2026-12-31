//! Bounds for JSON-LD from an untrusted source, checked iteratively before a JSON-LD processor
//! that recurses runs on it.
//!
//! A recursive JSON-LD processor (such as `oxjsonld`) spends stack in two ways a document
//! controls: once per level of array and object nesting, and once per link of a chain of term
//! definitions in one `@context`, where each term's IRI is written with the next term
//! (`{"t0": "t1:x", "t1": "t2:x", …}`), since defining a term first defines the term it names.
//! (A long run of `null`s in a type-scoped `@context` array, and an `@import` that splits a
//! chain across two documents, are refused too.)
//! Neither needs a large document: about a thousand levels or links, a few dozen kilobytes,
//! overflow a 1 MiB wasm stack or a 2 MiB native thread stack. An overflow aborts a native
//! process and leaves a wasm instance unusable, so [`check_untrusted_jsonld`] measures both,
//! without recursion, and refuses a document past [`MAX_UNTRUSTED_NESTING`] in either.
//!
//! It also refuses a document that would make `oxjsonld` hold memory or do work out of proportion to
//! its size: one long prefix, `@vocab` or `@id` written out for thousands of keys, a large value deep
//! inside other objects, each of which buffers it, or one large context copied for every object that
//! adds to it. And it refuses the few shapes on which `oxjsonld` panics.
//!
//! `oxjsonld` holds everything that a top-level object expands to before it yields the first quad, so
//! the check before parsing has to cover all of it. [`limited`] counts what the parser yields as
//! well, which stops a top-level array early if that check fell short.
//!
//! This crate's own processor keeps its own limits. The Solid server still runs the check before it,
//! so that a hostile document is refused before anything is expanded.

use std::collections::HashMap;
use std::fmt;

use crate::fx::FxSet;
use crate::json::{hex4, JsonParseError, NestingCheck, MAX_UNTRUSTED_NESTING, NESTS_TOO_DEEPLY};
use crate::rdf_text::{expansion_limit, EXPANDS_TOO_FAR};

mod expansion;

const CHAINS_TOO_FAR: &str = "term definitions in @context chain more than 128 deep";
const TOO_MANY_CONTEXTS: &str = "a @context array holds more than 128 entries";
const IMPORTS: &str = "@import is not accepted in untrusted JSON-LD";
const CONTEXTS_TOO_LARGE: &str = "the @context definitions take too much work for the size of the document";
const TOO_COSTLY: &str = "the JSON-LD document takes too much memory or time to expand for its size";
const GRAPH_LIST: &str = "@list and @set are not accepted as the value of an @graph container";
const COMPOSED_KEYWORD: &str = "a @context with an empty term IRI, or that puts a keyword together from parts, is not accepted";
const _: () = assert!(MAX_UNTRUSTED_NESTING == 128);

/// Whether the message of an error from [`check_untrusted_jsonld`], or the
/// [`limit_message`](crate::JsonLdError::limit_message) of one from this crate's processor, names a
/// limit that the document passed, and not a syntax error. Such a message quotes nothing from the document.
#[must_use]
pub fn is_limit(message: &str) -> bool {
    [
        NESTS_TOO_DEEPLY,
        CHAINS_TOO_FAR,
        TOO_MANY_CONTEXTS,
        IMPORTS,
        CONTEXTS_TOO_LARGE,
        TOO_COSTLY,
        GRAPH_LIST,
        COMPOSED_KEYWORD,
        EXPANDS_TOO_FAR,
    ]
    .contains(&message)
        || crate::error::LIMITS.contains(&message)
}

/// The text of a statement that [`limited`] leaves out: punctuation, and the datatype of a number.
const STATEMENT: usize = 64;

/// Passes on the statements of a document of `length` bytes that has passed
/// [`check_untrusted_jsonld`], and ends with an error for which [`is_limit`] holds once their terms
/// have more text than such a document may expand to. Any other error is that of `statements`.
pub fn limited<T, E, I>(length: usize, statements: I) -> impl Iterator<Item = Result<T, String>>
where
    T: fmt::Display,
    E: fmt::Display,
    I: IntoIterator<Item = Result<T, E>>,
{
    let mut left = Some(expansion_limit(length));
    let mut statements = statements.into_iter();
    std::iter::from_fn(move || {
        let budget = left?;
        let statement = match statements.next()? {
            Ok(statement) => statement,
            Err(e) => return Some(Err(e.to_string())),
        };
        let mut count = Count { bytes: 0, limit: budget.saturating_add(STATEMENT) };
        if fmt::Write::write_fmt(&mut count, format_args!("{statement}")).is_err() {
            left = None;
            return Some(Err(EXPANDS_TOO_FAR.to_owned()));
        }
        left = Some(budget - count.bytes.saturating_sub(STATEMENT));
        Some(Ok(statement))
    })
}

/// Counts the text written to it, up to a limit.
struct Count {
    bytes: usize,
    limit: usize,
}

impl fmt::Write for Count {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.bytes = self.bytes.saturating_add(text.len());
        if self.bytes > self.limit { Err(fmt::Error) } else { Ok(()) }
    }
}

/// How much recursion a JSON-LD document can make a processor do, as [`check_untrusted_jsonld`]
/// measured it. Both are upper bounds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecursionCost {
    /// The deepest array and object nesting.
    pub nesting: usize,
    /// The longest chain of term definitions that defining one term can set off, through
    /// prefixes, term-valued IRIs and the scoped contexts inside term definitions.
    pub term_chain: usize,
}

impl RecursionCost {
    /// Both kinds together: the processor can be inside a term-definition chain while it is
    /// at the deepest nesting, so a caller that sums the cost of several documents processed
    /// inside one another (a document and the remote contexts it loads) adds these.
    #[must_use]
    pub fn total(self) -> usize {
        self.nesting + self.term_chain
    }
}

/// Check JSON-LD from an untrusted source before a recursive JSON-LD processor runs on it:
/// arrays and objects may nest at most [`MAX_UNTRUSTED_NESTING`] deep, the term definitions in
/// its `@context` objects may chain at most [`MAX_UNTRUSTED_NESTING`] long, a `@context` array
/// may hold at most [`MAX_UNTRUSTED_NESTING`] entries, and no context may use `@import` (which
/// merges another document's terms into it, where neither document alone shows the chain).
///
/// The chain is an over-estimate: it follows every term a definition could name (its prefix,
/// a whole-term IRI, the `@id`, `@type` and `@reverse` of an expanded definition, and every
/// term of a scoped context it carries) and counts a cycle as all of its terms, so a real
/// context (whose chains are a handful of links) is never near the bound. Remote contexts are
/// not followed: check each one fetched the same way and add the costs.
///
/// A small document without `@context` (nor a `\u` escape, which can spell it) only gets a scan. Any
/// other is parsed, decoding strings exactly as JSON does, keeping duplicate keys (each adds its own
/// definitions) and costing linear time; one that does not parse is refused.
///
/// The text that the document expands to, the memory that `oxjsonld` holds for it, and the work of
/// buffering nested objects and copying contexts are bounded in proportion to its size, with a floor
/// that ordinary documents of a few megabytes stay below. These are estimates, with constants
/// measured for `oxjsonld` 0.2. A growing buffer can for a moment take somewhat more than they say.
///
/// It also refuses a list or a set directly inside an `@graph` container, on which `oxjsonld` panics,
/// and a context that puts a keyword together from parts (`@vocab` or a prefix that ends in `@`, or in
/// `:@` and letters), since the names in the document then do not show which keywords it uses.
///
/// # Errors
///
/// A [`JsonParseError`] naming the bound that was passed, or the parse failure.
pub fn check_untrusted_jsonld(bytes: &[u8]) -> Result<RecursionCost, JsonParseError> {
    check_untrusted_jsonld_with_base(bytes, 0)
}

/// [`check_untrusted_jsonld`] for a document whose relative IRIs are resolved against a base IRI of
/// `base_length` bytes, which every one of them can repeat.
///
/// # Errors
///
/// As for [`check_untrusted_jsonld`].
pub fn check_untrusted_jsonld_with_base(bytes: &[u8], base_length: usize) -> Result<RecursionCost, JsonParseError> {
    check_untrusted_jsonld_with_contexts(bytes, base_length, &[])
}

/// [`check_untrusted_jsonld_with_base`] for a document that is read with a loader of remote contexts,
/// which can only return the context documents in `remote`, each with its URL.
///
/// Definitions from any of them can act on any other, so the text, memory and work are those of all
/// together. The recursion is that of the document alone: check each context document by itself too,
/// and add the costs.
///
/// # Errors
///
/// As for [`check_untrusted_jsonld`].
pub fn check_untrusted_jsonld_with_contexts(
    bytes: &[u8],
    base_length: usize,
    remote: &[(&str, &[u8])],
) -> Result<RecursionCost, JsonParseError> {
    let mut nesting = NestingCheck::new(MAX_UNTRUSTED_NESTING);
    nesting.feed(bytes)?;
    let mut cost = RecursionCost {
        nesting: nesting.deepest(),
        term_chain: 0,
    };
    if !contains(bytes, b"@context") && !contains(bytes, b"\\u") && expansion::fits(bytes, base_length, cost.nesting) {
        return Ok(cost);
    }
    let document = parse_bytes(bytes)?;
    let refused = |message: &str| JsonParseError { message: message.to_owned(), position: 0 };
    let mut contexts = contexts_in(&document).map_err(refused)?;
    cost.term_chain = longest_term_chain(&contexts);
    if cost.term_chain > MAX_UNTRUSTED_NESTING {
        return Err(refused(CHAINS_TOO_FAR));
    }
    let mut length = bytes.len();
    let mut loaded = Vec::with_capacity(remote.len());
    for &(url, context) in remote {
        NestingCheck::new(MAX_UNTRUSTED_NESTING).feed(context)?;
        length = length.saturating_add(context.len());
        loaded.push((url, parse_bytes(context)?));
    }
    for (_, context) in &loaded {
        contexts.extend(contexts_in(context).map_err(refused)?);
    }
    expansion::check(&document, &contexts, &loaded, length, base_length).map_err(refused)?;
    Ok(cost)
}

const REPEATED_KEY: &str = "an object has the same key twice";

/// Check that no object in a JSON text has the same key twice, comparing keys after their escapes.
///
/// JSON-LD does not allow it, but the parser of this crate keeps the last of the two, as most JSON
/// parsers do. Run this where leaving out the other unnoticed would matter, as in access rules. It
/// does not check the syntax any further than it has to, and holds only the keys of open objects.
///
/// # Errors
///
/// A [`JsonParseError`] at the end of the second key, or for a malformed string.
pub fn check_unique_keys(bytes: &[u8]) -> Result<(), JsonParseError> {
    let mut open: Vec<Option<FxSet<String>>> = Vec::new();
    let mut at_key = false;
    let mut pos = 0;
    while let Some(&byte) = bytes.get(pos) {
        match byte {
            b'"' => {
                let (string, end) = decode_string(bytes, pos)?;
                pos = end;
                if let (true, Some(Some(keys))) = (at_key, open.last_mut()) {
                    if !keys.insert(string) {
                        return Err(JsonParseError { message: REPEATED_KEY.to_owned(), position: pos });
                    }
                }
                at_key = false;
                continue;
            }
            b'{' => {
                open.push(Some(FxSet::default()));
                at_key = true;
            }
            b'[' => {
                open.push(None);
                at_key = false;
            }
            b'}' | b']' => {
                open.pop();
                at_key = false;
            }
            b',' => at_key = matches!(open.last(), Some(Some(_))),
            _ => {}
        }
        pos += 1;
    }
    Ok(())
}

fn parse_bytes(bytes: &[u8]) -> Result<Value, JsonParseError> {
    let text = std::str::from_utf8(bytes).map_err(|e| JsonParseError {
        message: "JSON-LD is not UTF-8".to_string(),
        position: e.valid_up_to(),
    })?;
    parse(text)
}

/// A JSON value with only what the chain measurement needs: strings decoded, other scalars
/// dropped, and every object member kept in order, duplicates included.
enum Value {
    Str(String),
    Scalar,
    Arr(Vec<Value>),
    Obj(Vec<(String, Value)>),
}

/// An open container while [`parse`] reads its members.
enum Open {
    Arr(Vec<Value>),
    Obj(Vec<(String, Value)>, Option<String>),
}

/// Parse `text` into a [`Value`] with an explicit stack (the caller has already bounded the
/// nesting). It reads RFC 8259 JSON. Where it is laxer than that (number and literal spelling,
/// stray commas, trailing text), the real parser refuses the document anyway; strings and keys
/// are decoded exactly, so it sees the same terms the real parser does.
fn parse(text: &str) -> Result<Value, JsonParseError> {
    let bytes = text.as_bytes();
    let error = |message: &str, position: usize| JsonParseError {
        message: message.to_string(),
        position,
    };
    let mut pos = usize::from(bytes.starts_with(b"\xEF\xBB\xBF")) * 3;
    let mut stack: Vec<Open> = Vec::new();
    loop {
        while matches!(bytes.get(pos), Some(b' ' | b'\t' | b'\n' | b'\r' | b',' | b':')) {
            pos += 1;
        }
        let Some(&byte) = bytes.get(pos) else {
            return Err(error("unexpected end of JSON", pos));
        };
        let value = match byte {
            b'{' => {
                pos += 1;
                stack.push(Open::Obj(Vec::new(), None));
                continue;
            }
            b'[' => {
                pos += 1;
                stack.push(Open::Arr(Vec::new()));
                continue;
            }
            b'}' | b']' => {
                pos += 1;
                match (stack.pop(), byte) {
                    (Some(Open::Obj(members, None)), b'}') => Value::Obj(members),
                    (Some(Open::Arr(items)), b']') => Value::Arr(items),
                    _ => return Err(error("mismatched bracket", pos - 1)),
                }
            }
            b'"' => {
                let (string, end) = decode_string(bytes, pos)?;
                pos = end;
                if let Some(Open::Obj(_, pending @ None)) = stack.last_mut() {
                    *pending = Some(string);
                    continue;
                }
                Value::Str(string)
            }
            b'-' | b'+' | b'.' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' => {
                while matches!(bytes.get(pos), Some(b'-' | b'+' | b'.' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z')) {
                    pos += 1;
                }
                Value::Scalar
            }
            _ => return Err(error("unexpected character", pos)),
        };
        match stack.last_mut() {
            None => return Ok(value),
            Some(Open::Arr(items)) => items.push(value),
            Some(Open::Obj(members, pending)) => match pending.take() {
                Some(key) => members.push((key, value)),
                None => return Err(error("object member without a key", pos)),
            },
        }
    }
}

/// Decode the JSON string starting at the quote at `start`, returning it and the offset just
/// past its closing quote.
fn decode_string(bytes: &[u8], start: usize) -> Result<(String, usize), JsonParseError> {
    let error = |message: &str, position: usize| JsonParseError {
        message: message.to_string(),
        position,
    };
    let hex = |at: usize| -> Result<u32, JsonParseError> {
        let digits = bytes.get(at..at + 4).ok_or_else(|| error("short \\u escape", at))?;
        hex4(digits).ok_or_else(|| error("bad \\u escape", at))
    };
    let mut out = Vec::new();
    let mut pos = start + 1;
    loop {
        match bytes.get(pos) {
            None => return Err(error("unterminated string", start)),
            Some(b'"') => {
                let string = String::from_utf8(out).map_err(|_| error("string is not UTF-8", start))?;
                return Ok((string, pos + 1));
            }
            Some(b'\\') => {
                let escape = *bytes.get(pos + 1).ok_or_else(|| error("unterminated escape", pos))?;
                pos += 2;
                let decoded = match escape {
                    b'"' => '"',
                    b'\\' => '\\',
                    b'/' => '/',
                    b'b' => '\u{8}',
                    b'f' => '\u{c}',
                    b'n' => '\n',
                    b'r' => '\r',
                    b't' => '\t',
                    b'u' => {
                        let high = hex(pos)?;
                        pos += 4;
                        let code = if (0xD800..0xDC00).contains(&high) {
                            if bytes.get(pos..pos + 2) != Some(b"\\u") {
                                return Err(error("unpaired surrogate", pos));
                            }
                            let low = hex(pos + 2)?;
                            if !(0xDC00..0xE000).contains(&low) {
                                return Err(error("unpaired surrogate", pos));
                            }
                            pos += 6;
                            0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00)
                        } else {
                            high
                        };
                        char::from_u32(code).ok_or_else(|| error("unpaired surrogate", pos))?
                    }
                    _ => return Err(error("bad escape", pos - 1)),
                };
                let mut buffer = [0; 4];
                out.extend_from_slice(decoded.encode_utf8(&mut buffer).as_bytes());
            }
            Some(&byte) => {
                out.push(byte);
                pos += 1;
            }
        }
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|window| window == needle)
}

/// The context objects a `@context` value holds: an object, or the objects in an array.
fn context_objects(value: &Value) -> Vec<&[(String, Value)]> {
    match value {
        Value::Obj(members) => vec![members.as_slice()],
        Value::Arr(items) => items
            .iter()
            .filter_map(|item| match item {
                Value::Obj(members) => Some(members.as_slice()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Whether `value` has the form of a keyword, which a processor never expands.
fn is_keyword(value: &str) -> bool {
    value.len() > 1 && value.starts_with('@') && value[1..].bytes().all(|b| b.is_ascii_alphabetic())
}

/// Every term a processor could have to define before it can finish defining a term whose
/// definition mentions `value`: the whole value (a term used as an IRI) and the prefix of a
/// compact IRI (also past an empty prefix, as term keys are split).
fn named_terms(value: &str) -> impl Iterator<Item = &str> {
    let keyword = is_keyword(value);
    let prefix = value.split_once(':').map(|(prefix, _)| prefix);
    let after_empty = value
        .strip_prefix(':')
        .and_then(|rest| rest.split_once(':'))
        .map(|(prefix, _)| prefix);
    [Some(value), prefix, after_empty]
        .into_iter()
        .flatten()
        .filter(move |_| !keyword)
}

/// The members of an object, in order.
type Members = [(String, Value)];

/// Every context object in the document, those inside term definitions included, each before the
/// ones inside it. Found by an explicit-stack walk.
fn contexts_in(document: &Value) -> Result<Vec<&Members>, &'static str> {
    let mut contexts: Vec<&[(String, Value)]> = Vec::new();
    let mut pending = vec![document];
    while let Some(value) = pending.pop() {
        match value {
            Value::Obj(members) => {
                for (key, member) in members {
                    if key == "@context" {
                        // A processor applies the entries of a context array one after another,
                        // and each `null` among them (in a type-scoped context) wraps the
                        // previous context once more, a list it later drops recursively.
                        if let Value::Arr(items) = member {
                            if items.len() > MAX_UNTRUSTED_NESTING {
                                return Err(TOO_MANY_CONTEXTS);
                            }
                        }
                        for context in context_objects(member) {
                            // `@import` merges another document's terms into this context
                            // before any is defined, so a chain could alternate between two
                            // documents that each measure short on their own.
                            if context.iter().any(|(key, _)| key == "@import") {
                                return Err(IMPORTS);
                            }
                            contexts.push(context);
                        }
                    }
                    pending.push(member);
                }
            }
            Value::Arr(items) => pending.extend(items),
            Value::Str(_) | Value::Scalar => {}
        }
    }
    Ok(contexts)
}

/// The prefix of a compact-IRI term key, which has to be defined before it (past an empty prefix
/// too).
fn key_prefix(key: &str) -> Option<&str> {
    match key.split_once(':') {
        Some(("", rest)) => rest.split_once(':').map(|(prefix, _)| prefix),
        Some((prefix, _)) => Some(prefix),
        None => None,
    }
}

/// The longest chain of term definitions in any of a document's contexts (see
/// [`check_untrusted_jsonld`]), found without recursion.
fn longest_term_chain(contexts: &[&Members]) -> usize {
    // A node is one term of one context object.
    let mut first_node = Vec::with_capacity(contexts.len());
    let mut node_count = 0;
    let mut index_of: HashMap<*const [(String, Value)], usize> = HashMap::new();
    for (index, context) in contexts.iter().enumerate() {
        first_node.push(node_count);
        index_of.insert(*context as *const _, index);
        node_count += context.len();
    }
    let mut edges: Vec<Vec<usize>> = vec![Vec::new(); node_count];
    for (index, context) in contexts.iter().enumerate() {
        let base = first_node[index];
        let mut position_of: HashMap<&str, usize> = HashMap::with_capacity(context.len());
        for (position, (key, _)) in context.iter().enumerate() {
            position_of.insert(key.as_str(), position);
        }
        for (position, (key, definition)) in context.iter().enumerate() {
            let node = base + position;
            let mut mentions: Vec<&str> = Vec::new();
            match definition {
                Value::Str(iri) => mentions.push(iri),
                Value::Obj(members) => {
                    for (member, value) in members {
                        if member == "@context" {
                            for scoped in context_objects(value) {
                                let scoped_base = first_node[index_of[&(scoped as *const _)]];
                                edges[node].extend(scoped_base..scoped_base + scoped.len());
                            }
                        } else if let Value::Str(iri) = value {
                            mentions.push(iri);
                        }
                    }
                }
                Value::Arr(_) | Value::Scalar => {}
            }
            let named = mentions.into_iter().flat_map(named_terms).chain(key_prefix(key));
            for term in named {
                if let Some(&target) = position_of.get(term) {
                    if target != position {
                        edges[node].push(base + target);
                    }
                }
            }
        }
    }
    longest_paths(&edges, &vec![1; edges.len()], 1).into_iter().max().unwrap_or(0)
}

/// The weight of the longest path from each node of a directed graph, counting each strongly
/// connected component it enters as all of its nodes (a sound upper bound on the depth of a
/// recursion that follows edges and never re-enters a node it is already inside), `laps` times
/// over if it is a cycle. Tarjan's algorithm, iteratively; it emits each component after every
/// component reachable from it, so their path lengths are known when it is emitted.
fn longest_paths(edges: &[Vec<usize>], weights: &[usize], laps: usize) -> Vec<usize> {
    const UNVISITED: usize = usize::MAX;
    let n = edges.len();
    let mut order = vec![UNVISITED; n];
    let mut low = vec![0; n];
    let mut on_stack = vec![false; n];
    let mut component = vec![UNVISITED; n];
    let mut component_length: Vec<usize> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    let mut next_order = 0;
    for root in 0..n {
        if order[root] != UNVISITED {
            continue;
        }
        // (node, index of the next edge to follow)
        let mut call: Vec<(usize, usize)> = vec![(root, 0)];
        order[root] = next_order;
        low[root] = next_order;
        next_order += 1;
        stack.push(root);
        on_stack[root] = true;
        while let Some(&mut (node, ref mut next)) = call.last_mut() {
            if let Some(&target) = edges[node].get(*next) {
                *next += 1;
                if order[target] == UNVISITED {
                    order[target] = next_order;
                    low[target] = next_order;
                    next_order += 1;
                    stack.push(target);
                    on_stack[target] = true;
                    call.push((target, 0));
                } else if on_stack[target] {
                    low[node] = low[node].min(order[target]);
                }
                continue;
            }
            call.pop();
            if let Some(&(parent, _)) = call.last() {
                low[parent] = low[parent].min(low[node]);
            }
            if low[node] != order[node] {
                continue;
            }
            let id = component_length.len();
            let mut members = Vec::new();
            while let Some(member) = stack.pop() {
                on_stack[member] = false;
                component[member] = id;
                members.push(member);
                if member == node {
                    break;
                }
            }
            let onward = members
                .iter()
                .flat_map(|&member| edges[member].iter())
                .map(|&target| component[target])
                .filter(|&target| target != id)
                .map(|target| component_length[target])
                .max()
                .unwrap_or(0);
            let own = members.iter().fold(0usize, |sum, &member| sum.saturating_add(weights[member]));
            let own = if members.len() > 1 { own.saturating_mul(laps) } else { own };
            component_length.push(own.saturating_add(onward));
        }
    }
    component.into_iter().map(|id| component_length[id]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chain(links: usize) -> String {
        let mut context = String::new();
        for i in 0..links {
            context.push_str(&format!("\"t{i}\":\"t{}:x\",", i + 1));
        }
        context.push_str(&format!("\"t{links}\":\"http://e.example/\""));
        format!("{{\"@context\":{{{context}}},\"t0\":1}}")
    }

    #[test]
    fn a_prefix_chain_is_measured_and_refused_past_the_bound() {
        assert_eq!(check_untrusted_jsonld(chain(10).as_bytes()).unwrap().term_chain, 11);
        let at = chain(MAX_UNTRUSTED_NESTING - 1);
        assert_eq!(
            check_untrusted_jsonld(at.as_bytes()).unwrap().term_chain,
            MAX_UNTRUSTED_NESTING
        );
        let err = check_untrusted_jsonld(chain(MAX_UNTRUSTED_NESTING).as_bytes()).unwrap_err();
        assert!(err.message.contains("chain"), "{}", err.message);
        assert!(check_untrusted_jsonld(chain(100_000).as_bytes()).is_err());
    }

    #[test]
    fn every_way_a_definition_names_a_term_counts() {
        let id_chain = (0..300)
            .map(|i| format!("\"t{i}\":{{\"@id\":\"t{}\"}}", i + 1))
            .collect::<Vec<_>>()
            .join(",");
        let doc = format!("{{\"@context\":{{{id_chain},\"t300\":\"http://e.example/x\"}}}}");
        assert!(check_untrusted_jsonld(doc.as_bytes()).is_err(), "whole-term @id");
        let type_chain = (0..300)
            .map(|i| format!("\"t{i}\":{{\"@id\":\"http://e.example/{i}\",\"@type\":\"t{}:x\"}}", i + 1))
            .collect::<Vec<_>>()
            .join(",");
        let doc = format!("{{\"@context\":[{{{type_chain},\"t300\":\"http://e.example/\"}}]}}");
        assert!(check_untrusted_jsonld(doc.as_bytes()).is_err(), "@type, context array");
        let key_chain = (0..300)
            .map(|i| format!("\"t{}:x{i}\":\"http://e.example/{i}\",\"t{i}\":\"t{}:y\"", i + 1, i + 1))
            .collect::<Vec<_>>()
            .join(",");
        let doc = format!("{{\"@context\":{{{key_chain}}}}}");
        assert!(check_untrusted_jsonld(doc.as_bytes()).is_err(), "compact-IRI keys");
        // An escaped key still spells @context.
        let escaped = chain(300).replacen("@context", "\\u0040context", 1);
        assert!(check_untrusted_jsonld(escaped.as_bytes()).is_err(), "escaped @context");
    }

    #[test]
    fn scoped_contexts_add_to_the_chain_that_reaches_them() {
        // Each level: a 40-link chain whose last term carries the next level's context.
        fn level(depth: usize) -> String {
            let mut terms: Vec<String> = (0..40)
                .map(|i| format!("\"d{depth}t{i}\":\"d{depth}t{}:x\"", i + 1))
                .collect();
            let last = if depth == 0 {
                "\"http://e.example/\"".to_string()
            } else {
                format!("{{\"@id\":\"http://e.example/\",\"@context\":{}}}", level(depth - 1))
            };
            terms.push(format!("\"d{depth}t40\":{last}"));
            format!("{{{}}}", terms.join(","))
        }
        let doc = format!("{{\"@context\":{}}}", level(2));
        let cost = check_untrusted_jsonld(doc.as_bytes()).unwrap();
        assert!(cost.term_chain >= 3 * 41, "{cost:?}");
        let doc = format!("{{\"@context\":{}}}", level(4));
        assert!(check_untrusted_jsonld(doc.as_bytes()).is_err());
    }

    #[test]
    fn cycles_count_every_term_in_them_and_end() {
        let ring = (0..200)
            .map(|i| format!("\"t{i}\":\"t{}:x\"", (i + 1) % 200))
            .collect::<Vec<_>>()
            .join(",");
        let doc = format!("{{\"@context\":{{{ring}}}}}");
        assert!(check_untrusted_jsonld(doc.as_bytes()).is_err());
        let small = r#"{"@context":{"a":"b:x","b":"a:y"},"a":1}"#;
        assert_eq!(check_untrusted_jsonld(small.as_bytes()).unwrap().term_chain, 2);
    }

    #[test]
    fn real_shaped_contexts_pass() {
        let terms = (0..5_000)
            .map(|i| format!("\"T{i}\":{{\"@id\":\"schema:T{i}\",\"@type\":\"@id\"}}"))
            .collect::<Vec<_>>()
            .join(",");
        let doc = format!(
            "{{\"@context\":{{\"schema\":\"https://schema.org/\",\"@vocab\":\"schema:\",{terms}}},\"T1\":\"x\"}}"
        );
        let cost = check_untrusted_jsonld(doc.as_bytes()).unwrap();
        assert_eq!(cost.term_chain, 2);
        assert_eq!(cost.nesting, 3);
        // No context, no parse: the nesting scan alone.
        let plain = br#"{"@id":"http://e.example/a","http://e.example/p":[{"@value":"x"}]}"#;
        assert_eq!(
            check_untrusted_jsonld(plain).unwrap(),
            RecursionCost { nesting: 3, term_chain: 0 }
        );
    }

    #[test]
    fn malformed_json_naming_a_context_is_refused() {
        assert!(check_untrusted_jsonld(br#"{"@context":{"a":"b"}"#).is_err());
        assert!(check_untrusted_jsonld(b"{\"@context\":\"\xff\"}").is_err());
        // Without a context the real parser decides.
        assert!(check_untrusted_jsonld(br#"{"a":"b""#).is_ok());
    }

    #[test]
    fn many_keys_cost_linear_time() {
        // 150,000 terms (about 2 MiB) with no chains: measured quickly, not refused.
        let terms = (0..150_000).map(|i| format!("\"k{i}\":\"http://e.example/{i}\"")).collect::<Vec<_>>().join(",");
        let doc = format!("{{\"@context\":{{{terms}}}}}");
        let started = std::time::Instant::now();
        assert_eq!(check_untrusted_jsonld(doc.as_bytes()).unwrap().term_chain, 1);
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "{:?}", started.elapsed());
    }

    #[test]
    fn strings_decode_as_json_does() {
        let (decoded, end) = decode_string(br#""a\"b\u0040c\ud83d\ude00\n" tail"#, 0).unwrap();
        assert_eq!(decoded, "a\"b@c\u{1F600}\n");
        assert_eq!(end, 27);
        assert!(decode_string(br#""\ud800x""#, 0).is_err());
        assert!(decode_string(br#""\q""#, 0).is_err());
        // Duplicate keys each count: the later definition is the one a processor keeps, the
        // earlier one only adds edges.
        let doc = r#"{"@context":{"a":"http://e.example/","a":"b:x","b":"http://e.example/"}}"#;
        assert_eq!(check_untrusted_jsonld(doc.as_bytes()).unwrap().term_chain, 2);
    }

    #[test]
    fn repeated_keys_are_found_in_every_object() {
        for doc in [
            r#"{"a":1,"a":2}"#,
            r#"{"@id":"urn:s","b":["a",{"a":"a","c":[],"\u0061":{}}]}"#,
            r#"[{"a":{"b":{}},"c":"\"{","a":1}]"#,
            r#"{"@context":{"t":"urn:t","t":"urn:u"}}"#,
        ] {
            assert_eq!(check_unique_keys(doc.as_bytes()).unwrap_err().message, REPEATED_KEY, "{doc}");
        }
        for doc in [
            "",
            r#"{"a":"a","b":["a","a",{"a":{"a":"b"}},{"a":1}],"A":"b","c":"},{\"a\":1"}"#,
            r#""a""#,
        ] {
            assert_eq!(check_unique_keys(doc.as_bytes()), Ok(()), "{doc}");
        }
    }

    #[test]
    fn a_limit_is_told_from_a_syntax_error() {
        let imports = check_untrusted_jsonld(br#"{"@context":{"@import":"http://e/"}}"#).unwrap_err();
        assert!(is_limit(&imports.message));
        let syntax = check_untrusted_jsonld(br#"{"@context":{]"#).unwrap_err();
        assert!(!is_limit(&syntax.message));
        assert_eq!(syntax.position, 13);
    }

    #[test]
    fn the_cost_of_a_document_is_its_nesting_and_its_chain() {
        let document = "\u{feff}{\"@context\":{\"a\":\"b:x\",\"b\":\"c:x\",\"c\":\"http://e/\"},\"a\":[[1]]}";
        let cost = check_untrusted_jsonld(document.as_bytes()).unwrap();
        assert_eq!(cost, RecursionCost { nesting: 3, term_chain: 3 });
        assert_eq!(RecursionCost { nesting: 5, ..cost }.total(), 8);
    }

    #[test]
    fn statements_may_have_as_much_text_as_the_limit() {
        let text = |over: usize| "x".repeat(expansion_limit(9) + STATEMENT + over);
        let ends = |statement: String| {
            let mut left = limited(9, [Ok::<_, String>(statement)]);
            (left.next().unwrap(), left.next())
        };
        assert_eq!(ends(text(0)), (Ok(text(0)), None));
        assert_eq!(ends(text(1)), (Err(EXPANDS_TOO_FAR.to_owned()), None));
    }

    #[test]
    fn keys_are_compared_after_every_escape() {
        for (escape, code) in [
            (r#"\""#, "0022"),
            (r"\\", "005c"),
            (r"\/", "002f"),
            (r"\b", "0008"),
            (r"\f", "000C"),
            (r"\n", "000a"),
            (r"\r", "000D"),
            (r"\t", "0009"),
        ] {
            let twice = format!(r#"{{"x{escape}y":1,"x\u{code}y":2}}"#);
            assert_eq!(check_unique_keys(twice.as_bytes()).unwrap_err().message, REPEATED_KEY, "{twice}");
            let once = format!(r#"{{"x{escape}y":1,"xy":2,"x{escape}":3}}"#);
            assert_eq!(check_unique_keys(once.as_bytes()), Ok(()), "{once}");
        }
    }

    #[test]
    fn a_path_counts_every_member_of_a_cycle_on_it() {
        // 0 leads to a cycle of 1 and 2, which leads to 3.
        let edges = [vec![1], vec![2], vec![1, 3], vec![]];
        assert_eq!(longest_paths(&edges, &[7, 2, 3, 5], 1), [17, 10, 10, 5]);
        assert_eq!(longest_paths(&edges, &[7, 2, 3, 5], 2), [22, 15, 15, 5]);
        // The same with the cycle first.
        let edges = [vec![1], vec![0, 2], vec![], vec![1]];
        assert_eq!(longest_paths(&edges, &[2, 3, 5, 7], 1), [10, 10, 5, 17]);
    }

    #[test]
    fn a_keyword_is_an_at_sign_and_letters() {
        for (value, expected) in [
            ("@id", true),
            ("@x", true),
            ("@", false),
            ("", false),
            ("id", false),
            ("i@", false),
            ("@id1", false),
            ("@id:x", false),
            ("@@id", false),
        ] {
            assert_eq!(is_keyword(value), expected, "{value}");
        }
    }

    #[test]
    fn a_unicode_escape_has_four_hex_digits() {
        assert_eq!(check_unique_keys(br#"{"\u0061":1,"b":2}"#), Ok(()));
        assert!(check_unique_keys(br#"{"\u+061":1,"b":2}"#).is_err());
        assert!(check_untrusted_jsonld(br#"{"@\u+063ontext":{}}"#).is_err());
        assert_eq!(check_unique_keys(br#"["\q"]"#).unwrap_err().position, 3);
    }

    #[test]
    fn long_context_arrays_and_import_are_refused() {
        let nulls = vec!["null"; 250_000].join(",");
        let doc = format!(
            "{{\"@context\":{{\"T\":{{\"@id\":\"http://e.example/T\",\"@context\":[{nulls}]}}}},\"@type\":\"T\"}}"
        );
        assert!(check_untrusted_jsonld(doc.as_bytes()).unwrap_err().message.contains("entries"));
        let short = vec!["null"; MAX_UNTRUSTED_NESTING].join(",");
        let doc = format!("{{\"@context\":[{short}]}}");
        assert!(check_untrusted_jsonld(doc.as_bytes()).is_ok());
        let doc = r#"{"@context":{"@import":"https://e.example/i","t0":"u0:x"}}"#;
        assert!(check_untrusted_jsonld(doc.as_bytes()).unwrap_err().message.contains("@import"));
        let doc = r#"{"@context":[{"@vers\u0069on":1.1,"@\u0069mport":"https://e.example/i"}]}"#;
        assert!(check_untrusted_jsonld(doc.as_bytes()).is_err(), "escaped @import");
    }

    fn refused(document: &str) -> bool {
        match check_untrusted_jsonld(document.as_bytes()) {
            Ok(_) => false,
            Err(e) => {
                assert!(is_limit(&e.message), "{}", e.message);
                true
            }
        }
    }

    fn listed(n: usize, item: impl Fn(usize) -> String) -> String {
        (0..n).map(item).collect::<Vec<_>>().join(",")
    }

    #[test]
    fn a_long_iri_used_many_times_is_refused() {
        let long = format!("http://x/{}/", "a".repeat(20_000));
        let keys = listed(50_000, |i| format!("\"k{i}\":1"));
        for document in [
            format!("{{\"@context\":{{\"@vocab\":\"{long}\"}},{keys}}}"),
            format!("{{\"@id\":\"{long}\",{keys}}}"),
            format!("{{\"@context\":{{\"i\":\"@id\",\"j\":\"i\",\"@vocab\":\"http://v/\"}},\"j\":\"{long}\",{keys}}}"),
            format!("{{\"@id\":\"{long}\",\"@graph\":[{}]}}", listed(50_000, |_| "{\"http://p\":1}".to_owned())),
            format!("{{\"@context\":{{\"p\":\"{long}\"}},{}}}", listed(50_000, |i| format!("\"p:{i}\":1"))),
            format!("{{\"@context\":{{\"@language\":\"{long}\"}},\"http://p\":[{}]}}", listed(50_000, |_| "\"a\"".to_owned())),
            format!("{{\"@context\":{{\"p\":\"{long}\",{}}}}}", listed(50_000, |i| format!("\"t{i}\":\"p:{i}\""))),
            format!("{{\"@context\":[{{\"@vocab\":\"{long}\"}},{{{}}}]}}", listed(50_000, |i| format!("\"t{i}\":\"x{i}\""))),
            format!("{{\"@context\":{{\"@vocab\":\"{long}\",\"p\":\"x/\"}},{}}}", listed(50_000, |i| format!("\"p:{i}\":1"))),
            format!("{{\"@context\":{{\"@base\":\"{long}\"}},\"http://p\":[{}]}}", listed(50_000, |i| format!("{{\"@id\":\"{i}\"}}"))),
        ] {
            assert!(refused(&document), "{:.60} ... {:.60}", document, &document[document.len() - 60..]);
        }
        let ids = format!("{{\"http://p\":[{}]}}", listed(50_000, |i| format!("{{\"@id\":\"{i}\"}}")));
        assert!(check_untrusted_jsonld_with_base(ids.as_bytes(), 50).is_ok());
        assert!(check_untrusted_jsonld_with_base(ids.as_bytes(), 20_000).is_err());
    }

    #[test]
    fn terms_that_extend_each_other_across_contexts_are_refused() {
        // Each context makes the term about 5,000 bytes longer.
        let part = "a".repeat(5_000);
        let steps = listed(120, |i| {
            let (this, last) = (i % 2, (i + 1) % 2);
            format!("{{\"t{this}\":\"t{last}:{part}\"}}")
        });
        let keys = listed(50_000, |i| format!("\"t1:{i}\":1"));
        assert!(refused(&format!("{{\"@context\":[{{\"t1\":\"http://x/\"}},{steps}],{keys}}}")));
        // Two contexts are enough if they are used in turn.
        let turn = |i: usize| format!("\"s{i}\":{{\"@id\":\"u:s\",\"@context\":{{\"t{i}\":\"t{}:{part}\"}}}}", 1 - i);
        let context = format!("{{\"t0\":\"http://x/\",\"t1\":\"http://x/\",{},{}}}", turn(0), turn(1));
        let document = |turns: usize| {
            format!("{{\"@context\":{context},\"u:p\":{}{{{}}}{}}}", "{\"s0\":{\"s1\":".repeat(turns), listed(500, |i| format!("\"t1:{i}\":1")), "}}".repeat(turns))
        };
        assert!(refused(&document(50)));
    }

    #[test]
    fn a_large_context_copied_many_times_is_refused() {
        let terms = listed(20_000, |i| format!("\"t{i}\":\"http://x/{i}\""));
        let scoped = "{\"@id\":\"http://x/s\",\"@context\":{\"q\":\"http://q\"}}";
        let nested = format!("{}1{}", "{\"@context\":{\"z\":\"http://z/\"},\"t1\":".repeat(60), "}".repeat(60));
        for (extra, graph) in [
            (String::new(), listed(20_000, |_| "{\"@context\":{},\"t1\":1}".to_owned())),
            (String::new(), listed(1, |_| nested.clone())),
            (format!(",\"s\":{scoped}"), listed(20_000, |_| "{\"s\":{\"q\":1}}".to_owned())),
            (format!(",\"s\":{scoped}"), format!("{{\"s\":[{}]}}", listed(20_000, |_| "1".to_owned()))),
            (format!(",\"S\":{scoped}"), listed(20_000, |_| "{\"@type\":\"S\"}".to_owned())),
            (format!(",\"a\":\"@type\",\"S\":{scoped}"), listed(20_000, |_| "{\"a\":[\"S\"]}".to_owned())),
            // Checking a definition's own context copies the context around it.
            (format!(",{}", listed(5_000, |i| format!("\"s{i}\":{scoped}"))), String::new()),
        ] {
            assert!(refused(&format!("{{\"@context\":{{{terms}{extra}}},\"@graph\":[{graph}]}}")), "{extra:.60} {graph:.60}");
        }
    }

    #[test]
    fn a_long_name_repeats_through_every_keyword() {
        let long = format!("http://x/{}/", "a".repeat(20_000));
        let ones = listed(50_000, |_| "1".to_owned());
        let keys = listed(50_000, |i| format!("\"http://p/{i}\":1"));
        let nodes = listed(50_000, |i| format!("{{\"@id\":\"urn:{i}\"}}"));
        let empty = listed(50_000, |i| format!("\"k{i}\":[]"));
        let term = |definition: &str, value: &str| {
            format!("{{\"@context\":{{\"@vocab\":\"http://v/\",\"s\":\"@set\",\"p\":{{\"@id\":\"u:p\",{definition}}}}},\"p\":{value}}}")
        };
        for document in [
            format!("{{\"@id\":\"{long}\",\"http://p\":{{\"@set\":[{ones}]}}}}"),
            format!("{{\"{long}\":{{\"@set\":[{ones}]}}}}"),
            format!("{{\"@id\":\"{long}\",\"http://p\":{{\"@list\":[{ones}]}}}}"),
            format!("{{\"@id\":\"{long}\",\"@nest\":{{{keys}}}}}"),
            format!("{{\"@context\":{{\"n\":\"@nest\"}},\"@id\":\"{long}\",\"n\":{{{keys}}}}}"),
            format!("{{\"@id\":\"{long}\",\"@reverse\":{{\"http://p\":[{nodes}]}}}}"),
            format!("{{\"@id\":\"{long}\",\"@graph\":[{{\"@included\":[{{\"http://p\":[{ones}]}}]}}]}}"),
            term(&format!("\"@type\":\"{long}\""), &format!("{{\"@set\":[{ones}]}}")),
            term(&format!("\"@type\":\"{long}\""), &format!("{{\"s\":[{ones}]}}")),
            term(&format!("\"@language\":\"{long}\""), &format!("{{\"@set\":[{}]}}", listed(50_000, |_| "\"a\"".to_owned()))),
            term("\"@container\":\"@id\"", &format!("{{\"{long}\":[{}]}}", listed(50_000, |_| "{\"q\":1}".to_owned()))),
            term("\"@container\":\"@index\",\"@index\":\"idx\"", &format!("{{\"{long}\":[{}]}}", listed(50_000, |_| "{}".to_owned()))),
            term("\"@container\":\"@language\"", &format!("{{\"{long}\":[{}]}}", listed(50_000, |_| "\"a\"".to_owned()))),
            // Even a property without a value is written out once.
            format!("{{\"@context\":{{\"@vocab\":\"{long}\"}},{empty}}}"),
        ] {
            assert!(refused(&document), "{:.60} ... {:.60}", document, &document[document.len() - 60..]);
        }
    }

    #[test]
    fn a_colon_alone_does_not_make_an_iri_absolute() {
        let long = format!("http://x/{}/", "a".repeat(20_000));
        let step = format!("{{\"@base\":\"{}/:/\"}}", "b".repeat(8_000));
        let chain = format!("{{\"@base\":\"http://x/\"}},{}", listed(60, |_| step.clone()));
        let keys = |start: &str| listed(50_000, |i| format!("\"{start}{i}>\":1"));
        for document in [
            format!("{{\"@context\":{{\"@vocab\":\"{long}\"}},{}}}", keys("/:")),
            format!("{{\"@context\":{{\"@vocab\":\"{long}\"}},{}}}", keys("1:")),
            // A scheme, but no IRI for the `<`.
            format!("{{\"@context\":{{\"@vocab\":\"{long}\"}},{}}}", keys("a:<")),
            format!("{{\"@context\":{{\"@base\":\"{long}\"}},\"http://p\":[{}]}}", listed(50_000, |i| format!("{{\"@id\":\"x/:{i}\"}}"))),
            format!("{{\"@context\":[{chain}],\"http://p\":[{}]}}", listed(2_000, |i| format!("{{\"@id\":\"{i}\"}}"))),
        ] {
            assert!(refused(&document), "{:.60} ... {:.60}", document, &document[document.len() - 60..]);
        }
        let urns = listed(20_000, |i| format!("\"urn:x:{i}\":1"));
        assert!(!refused(&format!("{{\"@context\":{{\"@vocab\":\"http://x/{}\"}},{urns}}}", "a".repeat(5_000))));
    }

    #[test]
    fn lists_and_sets_in_a_graph_container_are_refused() {
        let terms = "\"l\":\"@list\",\"k\":\"l\",\"q\":{\"@id\":\"u:q\",\"@container\":";
        for (container, value) in [
            ("\"@graph\"", "{\"@list\":[1]}"),
            ("[\"@graph\",\"@set\"]", "[{\"@set\":[1]}]"),
            ("\"@graph\"", "{\"@index\":\"i\",\"k\":[1]}"),
            ("\"@graph\"", "{\"@context\":{\"own\":\"@list\"},\"own\":[1]}"),
            ("[\"@graph\",\"@id\"]", "{\"u:p\":{\"@list\":[1]}}"),
            ("[\"@graph\",\"@index\"]", "{\"u:p\":[{\"l\":[1]}]}"),
        ] {
            let document = format!("{{\"@context\":{{{terms}{container}}}}},\"q\":{value}}}");
            assert!(refused(&document), "{document}");
        }
        for context in [
            // `list` becomes `@list`, and so does `p:ist`.
            "{\"@vocab\":\"@\",\"q\":{\"@id\":\"u:q\",\"@container\":\"@graph\"}}",
            "{\"e\":{\"@id\":\"\",\"@prefix\":true},\"p\":{\"@id\":\"e:@l\",\"@prefix\":true},\"q\":{\"@id\":\"u:q\",\"@container\":\"@graph\"}}",
            // The key of the map is added as a member of each graph, here as a value.
            "[{\"i\":\"u:i\",\"q\":{\"@id\":\"u:q\",\"@container\":[\"@graph\",\"@index\"],\"@index\":\"i\"}},{\"i\":\"@value\"}]",
        ] {
            assert!(refused(&format!("{{\"@context\":{context},\"q\":{{\"k\":{{\"u:p\":1}}}}}}")), "{context}");
        }
        // A term that has a list term in its own context is not a list.
        let scoped = "{\"@context\":{\"q\":{\"@id\":\"u:q\",\"@container\":[\"@graph\",\"@id\"],\"@context\":{\"l\":\"@list\"}}},\"u:p\":1}";
        assert!(!refused(scoped));
        let map = "{\"@context\":{\"q\":{\"@id\":\"u:q\",\"@container\":[\"@graph\",\"@id\"]}},\"q\":{\"@context\":{\"@list\":[1]}}}";
        assert!(refused(map));
        for value in ["{\"u:p\":{\"@list\":[1]}}", "[{\"@id\":\"u:x\",\"u:p\":1}]", "1", "{\"@value\":1}"] {
            assert!(!refused(&format!("{{\"@context\":{{{terms}\"@graph\"}}}},\"q\":{value}}}")), "{value}");
        }
    }

    #[test]
    fn a_context_document_acts_on_the_document_that_loads_it() {
        let remote = "{\"@context\":{\"l\":\"@list\",\"q\":{\"@id\":\"u:q\",\"@container\":\"@graph\"}}}";
        let document = "{\"@context\":\"http://c/\",\"q\":{\"l\":[1]}}";
        let check = |document: &str, remote: &str| {
            let remote = [("http://c/", remote.as_bytes())];
            check_untrusted_jsonld_with_contexts(document.as_bytes(), 0, &remote).map_err(|e| e.message)
        };
        assert_eq!(check(document, remote), Err(GRAPH_LIST.to_owned()));
        assert!(check("{\"@context\":\"http://c/\",\"q\":{\"u:p\":1}}", remote).is_ok());

        let vocabulary = format!("{{\"@context\":{{\"@vocab\":\"http://x/{}\"}}}}", "a".repeat(20_000));
        let keys = listed(50_000, |i| format!("\"k{i}\":1"));
        assert_eq!(check(&format!("{{\"@context\":\"http://c/\",{keys}}}"), &vocabulary), Err(EXPANDS_TOO_FAR.to_owned()));
        assert!(check(&format!("{{{keys}}}"), &vocabulary).is_ok());

        // Each context loads the next one many times, and the last one itself.
        let urls = ["http://c/0", "http://c/1", "http://c/2", "http://c/3"];
        let bodies: Vec<String> = (0..4)
            .map(|i| format!("{{\"@context\":[{}]}}", vec![format!("\"{}\"", urls[(i + 1).min(3)]); 100].join(",")))
            .collect();
        let remote: Vec<(&str, &[u8])> = urls.iter().zip(&bodies).map(|(url, body)| (*url, body.as_bytes())).collect();
        let error = check_untrusted_jsonld_with_contexts(b"{\"@context\":\"http://c/0\"}", 0, &remote).unwrap_err();
        assert_eq!(error.message, CONTEXTS_TOO_LARGE);
    }

    #[test]
    fn a_large_value_deep_inside_objects_is_refused() {
        let nested = |depth: usize, items: usize| {
            format!("{}[{}]{}", "{\"u:p\":".repeat(depth), listed(items, |_| "1".to_owned()), "}".repeat(depth))
        };
        assert!(refused(&nested(125, 500_000)));
        assert!(refused(&nested(30, 500_000)));
        assert!(refused(&nested(125, 50_000)));
        // Little memory, but every token is copied 120 times.
        assert!(refused(&format!("[{}]", listed(200, |_| nested(120, 1_000)))));
        assert!(!refused(&nested(1, 500_000)));
        assert!(!refused(&nested(3, 350_000)));
        assert!(!refused(&nested(125, 10_000)));
    }

    #[test]
    fn null_contexts_do_not_pile_up_errors_for_protected_terms() {
        let terms = listed(4_000, |i| format!("\"{i}\":null"));
        let document = |protected: &str, null: usize| {
            let nodes = listed(null, |_| "{\"@context\":null}".to_owned());
            format!("{{\"@context\":{{{protected}\"@vocab\":\"u:\",{terms}}},\"@graph\":[{nodes}]}}")
        };
        assert!(refused(&document("\"@protected\":true,", 1_000)));
        assert!(refused(&document("\"@protected\":true,", 50_000)));
        // One is an error that the parser reports itself.
        assert!(!refused(&document("\"@protected\":true,", 1)));
        assert!(!refused(&document("", 400)));
    }

    #[test]
    fn a_relative_vocabulary_can_expand_a_name_twice() {
        let long = "a".repeat(1_000);
        let document = |vocabulary: &str, name: &str| {
            let names = listed(100_000, |_| format!("\"{name}\""));
            format!("{{\"@context\":{{\"@vocab\":\"{vocabulary}\",\"w1\":\"http://x/{long}\",\"p\":{{\"@id\":\"u:p\",\"@type\":\"@vocab\"}}}},\"p\":[{names}]}}")
        };
        // `w1:x` comes out of the first expansion, and is expanded as a compact IRI.
        assert!(refused(&document("w", "1:x")));
        assert!(refused(&document("w", "1:x").replace("\"p\":[", "\"p\":{\"@set\":[").replace("]}", "]}}")));
        assert!(!refused(&document("http://v/", "1:x")));
        // Vocabularies relative to the document are ordinary.
        for vocabulary in ["#", "", "terms/"] {
            let context = format!("{{\"@vocab\":\"{vocabulary}\",\"name\":\"http://schema.org/name\"}}");
            assert!(!refused(&format!("{{\"@context\":{context},\"@id\":\"a\",\"name\":\"n\",\"knows\":{{\"@id\":\"b\"}}}}")));
        }
    }

    #[test]
    fn a_relative_term_can_expand_a_name_twice() {
        let long = "a".repeat(100_000);
        let document = |context: &str, name: &str| {
            let names = listed(9_000, |_| format!("\"{name}\""));
            format!("{{\"@context\":{{{context},\"w1\":{{\"@id\":\"http://x/{long}/\",\"@prefix\":true}},\"p\":{{\"@id\":\"u:p\",\"@type\":\"@vocab\"}}}},\"p\":[{names}]}}")
        };
        // `x:1:z` becomes `w1:z`, which is expanded as a compact IRI.
        let prefix = "\"x\":{\"@id\":\"w\",\"@prefix\":true}";
        assert!(refused(&document(prefix, "x:1:z")));
        assert!(refused(&document(
            &format!("{prefix},\"t\":\"x:1:z\""),
            "t"
        )));
        assert!(refused(&document("\"x\":\"w\",\"@vocab\":\"x:1:\"", "z")));
        assert!(!refused(&document(
            "\"x\":{\"@id\":\"http://w/\",\"@prefix\":true}",
            "x:1:z"
        )));
        // Terms relative to a vocabulary are ordinary.
        let context = "{\"@vocab\":\"http://schema.org/\",\"label\":\"name\",\"knows\":{\"@id\":\"knows\",\"@type\":\"@id\"}}";
        let nodes = listed(5_000, |i| {
            format!("{{\"@id\":\"http://x/{i}\",\"label\":\"n\",\"knows\":\"http://x/1\"}}")
        });
        assert!(!refused(&format!(
            "{{\"@context\":{context},\"@graph\":[{nodes}]}}"
        )));
    }

    #[test]
    fn entries_of_a_context_array_count_as_errors() {
        let document = |entry: &str, uses: usize| {
            let entries = listed(128, |_| entry.to_owned());
            let nodes = listed(uses, |_| "{\"@type\":\"T\"}".to_owned());
            format!("{{\"@context\":{{\"T\":{{\"@id\":\"u:T\",\"@context\":[{entries}]}}}},\"@graph\":[{nodes}]}}")
        };
        for entry in ["\"u\"", "1", "[]"] {
            assert!(refused(&document(entry, 75_000)), "{entry}");
            assert!(!refused(&document(entry, 10)), "{entry}");
        }
        // Each term in the context has its own such array.
        let entries = listed(128, |_| "\"u\"".to_owned());
        let terms = listed(60, |i| {
            format!("\"t{i}\":{{\"@id\":\"u:{i}\",\"@context\":[{entries}]}}")
        });
        let nodes = listed(240, |_| "{\"@type\":\"T\"}".to_owned());
        assert!(refused(&format!("{{\"@context\":{{\"T\":{{\"@id\":\"u:T\",\"@context\":{{{terms}}}}}}},\"@graph\":[{nodes}]}}")));
    }

    #[test]
    fn contexts_that_compose_a_keyword_are_refused() {
        for context in [
            "{\"@vocab\":\"@\"}",
            "{\"e\":{\"@id\":\"\",\"@prefix\":true},\"p\":{\"@id\":\"e:@i\",\"@prefix\":true}}",
            "{\"T\":{\"@id\":\"u:T\",\"@context\":{\"@vocab\":\"@\"}}}",
        ] {
            let error = check_untrusted_jsonld(format!("{{\"@context\":{context},\"id\":\"x\"}}").as_bytes()).unwrap_err();
            assert_eq!(error.message, COMPOSED_KEYWORD, "{context}");
        }
        assert!(!refused("{\"@context\":{\"id\":\"@id\",\"at\":\"mailto:a@b.example\",\"h\":\"http://x/@me\"},\"id\":\"u:x\"}"));
    }

    #[test]
    fn errors_in_scoped_contexts_are_counted() {
        // Each entry of `@container` is an error, each time that the context is applied.
        let document = |entries: usize, uses: usize| {
            let own = format!("{{\"a\":{{\"@id\":\"u:a\",\"@container\":[{}]}}}}", listed(entries, |_| "1".to_owned()));
            let nodes = listed(uses, |_| "{\"T\":1}".to_owned());
            format!("{{\"@context\":{{\"T\":{{\"@id\":\"u:T\",\"@context\":{own}}}}},\"@graph\":[{nodes}]}}")
        };
        assert!(!refused(&document(1_000, 300)));
        assert!(refused(&document(1_000, 3_000)));
        // Each context around one quotes it again.
        let deep = (0..50).fold(format!("{{\"a\":{{\"@container\":[{}]}}}}", listed(1_000, |_| "1".to_owned())), |own, _| {
            format!("{{\"T\":{{\"@id\":\"u:T\",\"@context\":{own}}}}}")
        });
        assert!(refused(&format!("{{\"@context\":{deep},\"@graph\":[{}]}}", listed(100, |_| "{\"T\":1}".to_owned()))));
    }

    #[test]
    fn contexts_used_by_many_nodes_pass() {
        let terms = listed(1_000, |i| format!("\"t{i}\":{{\"@id\":\"http://ex/ns#t{i}\"}}"));
        let scoped = listed(100, |i| {
            let own = listed(10, |j| format!("\"q{i}_{j}\":{{\"@id\":\"http://ex/ns#q{i}_{j}\"}}"));
            format!("\"s{i}\":{{\"@id\":\"http://ex/ns#s{i}\",\"@context\":{{{own}}}}}")
        });
        let nodes = listed(3_000, |i| {
            let s = i % 100;
            format!("{{\"@id\":\"http://ex/n{i}\",\"t{}\":\"v\",\"s{s}\":{{\"@id\":\"http://ex/m{i}\",\"q{s}_1\":\"w\"}}}}", i % 1_000)
        });
        assert!(!refused(&format!("{{\"@context\":{{\"@vocab\":\"http://ex/ns#\",{terms},{scoped}}},\"@graph\":[{nodes}]}}")));

        let classes = listed(12, |c| {
            let own = listed(20, |p| format!("\"p{c}_{p}\":{{\"@id\":\"https://www.w3.org/2018/credentials#p{c}_{p}\",\"@type\":\"@id\"}}"));
            format!("\"C{c}\":{{\"@id\":\"https://www.w3.org/2018/credentials#C{c}\",\"@context\":{{\"@protected\":true,\"id\":\"@id\",\"type\":\"@type\",{own}}}}}")
        });
        let nodes = listed(500, |i| {
            let c = i % 11;
            format!("{{\"id\":\"urn:uuid:{i}\",\"type\":[\"C{c}\",\"C{}\"],\"p{c}_1\":\"urn:x:{i}\",\"http://e/subject\":{{\"id\":\"did:key:{i}\",\"type\":\"C3\",\"p3_2\":\"urn:y\"}}}}", c + 1)
        });
        assert!(!refused(&format!("{{\"@context\":{{\"@protected\":true,\"id\":\"@id\",\"type\":\"@type\",{classes}}},\"@graph\":[{nodes}]}}")));

        let zeros = listed(340_000, |_| "0".to_owned());
        let id = "http://www.example.org/some/data/series/with/long/name/2026";
        assert!(!refused(&format!("{{\"@context\":{{\"v\":{{\"@id\":\"http://v/v\",\"@container\":\"@index\"}}}},\"@id\":\"{id}\",\"v\":{{\"a\":[{zeros}]}}}}")));
    }

    #[test]
    fn ordinary_nested_documents_pass() {
        let ring = listed(100, |i| format!("[{}.2503,{}.8751]", i % 180, i % 90));
        let features = listed(600, |i| format!("{{\"type\":\"Feature\",\"properties\":{{\"name\":\"n{i}\"}},\"geometry\":{{\"type\":\"Polygon\",\"coordinates\":[[{ring}]]}}}}"));
        let context = "{\"@vocab\":\"https://purl.org/geojson/vocab#\",\"type\":\"@type\",\"coordinates\":{\"@container\":\"@list\"}}";
        assert!(!refused(&format!("{{\"@context\":{context},\"type\":\"FeatureCollection\",\"features\":[{features}]}}")));

        // 16 levels of categories, two to a level at the top, with 48 products in each of the last.
        let products = listed(48, |i| format!("{{\"@type\":\"Product\",\"sku\":\"{i}\",\"name\":\"Product {i}\",\"offers\":{{\"@type\":\"Offer\",\"price\":{i}}}}}"));
        let catalogue = (0..16).fold(format!("[{products}]"), |inside, level| {
            let category = format!("{{\"@type\":\"Category\",\"name\":\"Level {level}\",\"items\":{inside}}}");
            if level < 8 { format!("[{category},{category}]") } else { category }
        });
        assert!(catalogue.len() > 1_000_000, "{}", catalogue.len());
        assert!(!refused(&format!("{{\"@context\":{{\"@vocab\":\"https://schema.org/\"}},\"items\":{catalogue}}}")));
    }

    #[test]
    fn statements_are_counted_as_they_are_read() {
        let read = |length: usize, statements: Vec<Result<String, &str>>| limited(length, statements).collect::<Vec<_>>();
        assert_eq!(read(0, vec![Ok("a".to_owned()), Err("bad")]), [Ok("a".to_owned()), Err("bad".to_owned())]);
        let half = "x".repeat(expansion_limit(10) / 2 + 100);
        let found = read(10, vec![Ok(half.clone()), Ok(half.clone()), Ok("a".to_owned())]);
        assert_eq!(found.len(), 2);
        assert!(found[0].is_ok() && found[1].as_ref().is_err_and(|e| is_limit(e)));
        assert!(limited(0, (0..1_000_000).map(Ok::<_, String>)).all(|n| n.is_ok()));
    }

    #[test]
    fn ordinary_large_documents_pass() {
        let people = listed(20_000, |i| {
            format!("{{\"@context\":{{\"name\":\"http://xmlns.com/foaf/0.1/name\"}},\"@id\":\"http://e.example/{i}\",\"@type\":\"Person\",\"name\":\"n{i}\"}}")
        });
        assert!(!refused(&format!("[{people}]")));
        let terms = listed(2_800, |i| format!("\"Term{i}\":{{\"@id\":\"schema:Term{i}\",\"@type\":\"@id\"}}"));
        let context = format!("{{\"id\":\"@id\",\"type\":\"@type\",\"schema\":\"https://schema.org/\",\"@vocab\":\"https://schema.org/\",{terms},\"Person\":{{\"@id\":\"schema:Person\",\"@context\":{{\"nick\":\"schema:nick\"}}}}}}");
        let nodes = listed(200, |i| format!("{{\"id\":\"urn:{i}\",\"type\":\"Person\",\"Term1\":{{\"Term2\":\"x\"}}}}"));
        assert!(!refused(&format!("{{\"@context\":{context},\"@graph\":[{nodes}]}}")));
        assert!(!refused(&format!("{{\"@context\":{{\"n\":\"http://e.example/n\"}},\"@id\":\"http://e.example/a\",\"n\":[{}]}}", listed(400_000, |_| "1".to_owned()))));
        let list = "\"@id\":\"http://e.example/n\",\"@container\":\"@list\"";
        let id = format!("http://e.example/{}", "a".repeat(70));
        for item in ["1", "2.5"] {
            assert!(!refused(&format!("{{\"@context\":{{\"n\":{{{list}}}}},\"@id\":\"{id}\",\"n\":[{}]}}", listed(60_000, |_| item.to_owned()))));
        }
        let numbers = format!("{{\"@id\":\"{id}\",\"http://e.example/p\":[{}]}}", listed(524_000, |_| "7".to_owned()));
        assert!(!refused(&numbers) && numbers.len() < 1 << 20);
        let text = "x".repeat(500_000);
        assert!(!refused(&format!("{{\"@id\":\"urn:a\",\"http://p\":\"{text}\",\"http://q\":[{}]}}", listed(20_000, |i| i.to_string()))));
    }

    #[test]
    fn nesting_past_the_bound_is_refused_first() {
        let deep = format!("{}1{}", "[".repeat(1_000), "]".repeat(1_000));
        assert!(check_untrusted_jsonld(deep.as_bytes()).unwrap_err().message.contains("nest"));
    }
}
