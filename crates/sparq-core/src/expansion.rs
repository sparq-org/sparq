//! The bound on what long names expand to, for loaders that hold the whole document.
//!
//! Turtle and TriG write a namespace or a base once and use it any number of times, so a few
//! hundred kilobytes can stand for gigabytes of terms. Ordinary documents have only short names,
//! which one quick pass tells. Only the others are scanned and counted before they are loaded.
//! Reifiers and annotations repeat a whole triple, so many of them need the count as well.
//! `untrusted::check_untrusted` is stricter, for callers that serve other people's requests.

use oxrdf::{GraphName, NamedNode, NamedOrBlankNode, Quad, Term};
use oxttl::{TriGParser, TurtleParser};
use sparq_jsonld::rdf_text::{check_turtle, expansion_limit, repeated_text, TextBudget};
#[cfg(all(unix, feature = "mmap", feature = "parallel", not(feature = "native-ttl")))]
use sparq_jsonld::rdf_text::{check_turtle_part, part_limit};

/// Names, blank node labels and language tags of up to this many bytes are not counted. A use of one
/// takes a few bytes of the document, so what they expand it by is not much.
const SHORT_NAME: usize = 256;

/// Counts what `quad` can repeat of the document at length: its names, blank node labels and language
/// tags of more than 256 bytes, and all the text of a triple term, which a reifier or an annotation repeats. An ordinary document can
/// repeat other text any number of times, as a list of digits does. The triple terms must be known
/// to nest no deeper than `rdf_text` allows.
///
/// # Errors
///
/// `rdf_text::EXPANDS_TOO_FAR` once the budget is spent.
pub fn count_repeated(budget: &mut TextBudget, quad: &Quad) -> Result<(), &'static str> {
    // Inside a triple term, `short` is 0.
    fn triple(subject: &NamedOrBlankNode, predicate: &NamedNode, object: &Term, short: usize) -> usize {
        let long = |name: &str| if name.len() > short { name.len() } else { 0 };
        let subject = match subject {
            NamedOrBlankNode::NamedNode(name) => long(name.as_str()),
            NamedOrBlankNode::BlankNode(node) => long(node.as_str()),
        };
        let object = match object {
            Term::NamedNode(name) => long(name.as_str()),
            Term::BlankNode(node) => long(node.as_str()),
            Term::Literal(literal) => {
                long(literal.language().unwrap_or(literal.datatype().as_str()))
                    + if short == 0 { literal.value().len() } else { 0 }
            }
            Term::Triple(t) => triple(&t.subject, &t.predicate, &t.object, 0),
        };
        subject + long(predicate.as_str()) + object
    }
    let graph = match &quad.graph_name {
        GraphName::NamedNode(name) => name.as_str().len(),
        GraphName::BlankNode(node) => node.as_str().len(),
        GraphName::DefaultGraph => 0,
    };
    let graph = if graph > SHORT_NAME { graph } else { 0 };
    budget.charge(graph + triple(&quad.subject, &quad.predicate, &quad.object, SHORT_NAME))
}

/// Refuses Turtle or TriG that repeats too much text for its size, in long names or in triple terms.
/// Every other format passes, and so does a document with a syntax error, for the loader to report.
///
/// In a document with a long name, `check_turtle` also refuses short ones that come to more than the
/// limit all together, which takes a namespace of nearly 256 bytes in every few bytes.
pub(crate) fn check(document: &[u8], format: &str, base: Option<&str>) -> Result<(), String> {
    let trig = crate::is_trig_format(format);
    let base_length = base.map_or(0, str::len);
    if !(trig || crate::is_turtle_format(format)) {
        return Ok(());
    }
    let limit = expansion_limit(document.len());
    #[cfg(feature = "parallel")]
    if is_plain(document, base_length, limit) {
        return Ok(());
    }
    let seen = quick_pass(document, base_length);
    let fits = if seen.longest_name.max(seen.longest_token) > SHORT_NAME {
        !check_turtle(document, base_length)?.may_expand_too_far
    } else {
        // What one reifier repeats is not much longer than the document.
        // A name is a namespace and a local part, both short here.
        seen.reifiers.saturating_mul(document.len()) <= limit || repeated_text(document, 2 * SHORT_NAME)? <= limit
    };
    if fits {
        return Ok(());
    }
    let mut budget = TextBudget::for_document(document.len());
    macro_rules! with_base {
        ($parser:expr) => {
            match base.map_or(Ok($parser), |base| $parser.with_base_iri(base)) {
                Ok(parser) => parser,
                Err(_) => return Ok(()),
            }
        };
    }
    if trig {
        for quad in with_base!(TriGParser::new()).for_slice(document).map_while(Result::ok) {
            count_repeated(&mut budget, &quad)?;
        }
    } else {
        for triple in with_base!(TurtleParser::new()).for_slice(document).map_while(Result::ok) {
            count_repeated(&mut budget, &triple.in_graph(GraphName::DefaultGraph))?;
        }
    }
    Ok(())
}

/// At least the length of the longest base or namespace that `directives` declare, or `None` if it is
/// not short.
#[cfg(all(unix, feature = "mmap", feature = "parallel", not(feature = "native-ttl")))]
pub(crate) fn short_namespaces(directives: &[u8]) -> Option<usize> {
    let seen = quick_pass(directives, 0);
    (seen.longest_name.max(seen.longest_token) <= SHORT_NAME).then_some(seen.longest_name)
}

/// Whether [`check`] passes a Turtle document if all its parts pass here. They consist of whole
/// statements, after directives whose bases and namespaces have at most `namespace` bytes.
#[cfg(all(unix, feature = "mmap", feature = "parallel", not(feature = "native-ttl")))]
pub(crate) fn part_fits(part: &[u8], namespace: usize) -> bool {
    let limit = part_limit(part.len());
    if is_plain(part, namespace, limit) {
        return true;
    }
    let seen = quick_pass(part, namespace);
    if seen.longest_name.max(seen.longest_token) > SHORT_NAME {
        return check_turtle_part(part, namespace).is_ok_and(|shape| !shape.may_expand_too_far);
    }
    seen.reifiers.saturating_mul(part.len()) <= limit
        || repeated_text(part, 2 * SHORT_NAME).is_ok_and(|text| text <= limit)
}

/// Whether [`quick_pass`] would surely find only short names and few reifiers. That holds for most
/// documents, and this looks at whole blocks of bytes instead of one after the other. Browser builds
/// go without it to stay small.
#[cfg(feature = "parallel")]
fn is_plain(document: &[u8], base_length: usize, limit: usize) -> bool {
    use rayon::prelude::*;
    /// Fits the first cache.
    const PIECE: usize = 1 << 14;
    let pieces = document.len().div_ceil(PIECE);
    let bounds = |piece: usize| Bounds::of(document, piece * PIECE..document.len().min((piece + 1) * PIECE));
    let bounds = if pieces > 64 {
        (0..pieces).into_par_iter().with_min_len(8).map(bounds).try_reduce(Bounds::default, Bounds::and)
    } else {
        (0..pieces).map(bounds).try_fold(Bounds::default(), |all, piece| all.and(piece?))
    };
    bounds.is_some_and(|found| {
        longest_name(found.run, found.bases, base_length) <= SHORT_NAME
            && found.reifiers.saturating_mul(document.len()) <= limit
    })
}

/// What a part of a document has at most.
#[cfg(feature = "parallel")]
#[derive(Clone, Copy, Default)]
struct Bounds {
    /// The length of the longest text without a [`gap`]. Every IRI and every token is such a text.
    run: usize,
    /// The number of keywords of a base, which are also found inside of other words.
    bases: usize,
    /// The number of reifiers and annotations.
    reifiers: usize,
}

#[cfg(feature = "parallel")]
impl Bounds {
    /// How many bytes to look at together.
    const BLOCK: usize = 32;

    /// The bounds for `part` of `document`, or `None` if there is a text of more than
    /// [`SHORT_NAME`] bytes without a gap.
    fn of(document: &[u8], part: std::ops::Range<usize>) -> Option<Bounds> {
        let (start, end) = (part.start, part.end);
        // Two gaps in neighbouring blocks are not further apart than this. The same goes for the end of
        // the document after an incomplete block.
        let mut run = 2 * Self::BLOCK - 2;
        for (index, block) in document[part].as_chunks::<{ Self::BLOCK }>().0.iter().enumerate() {
            if block.iter().fold(0, |found, &byte| found | gap(byte)) == 0 {
                let (before, after) = document.split_at(start + index * Self::BLOCK);
                let before = before.iter().rev().take(SHORT_NAME + 1).take_while(|&&byte| gap(byte) == 0);
                let after = after.iter().take(SHORT_NAME + 1).take_while(|&&byte| gap(byte) == 0);
                run = run.max(before.count() + after.count());
                if run > SHORT_NAME {
                    return None;
                }
            }
        }
        // The bytes that are `n` further on. Sums of at most 240, so that they fit a byte.
        let bytes = |n: usize| document[start + n..document.len().min(end + n)].chunks(240);
        let is = |byte: u8, letter: u8| u8::from(byte | 0x20 == letter);
        let mut found = Bounds { run, bases: 0, reifiers: 0 };
        if end - start > 3 {
            for (((b, a), s), e) in bytes(0).zip(bytes(1)).zip(bytes(2)).zip(bytes(3)) {
                let ends = s.iter().zip(e).map(|(&s, &e)| is(s, b's') & is(e, b'e'));
                let bases = b.iter().zip(a).zip(ends).map(|((&b, &a), end)| is(b, b'b') & is(a, b'a') & end);
                found.bases += usize::from(bases.sum::<u8>());
            }
        }
        if end - start > 1 {
            for (open, bar) in bytes(0).zip(bytes(1)) {
                let blocks = open.iter().zip(bar).map(|(&a, &b)| u8::from(a == b'{') & u8::from(b == b'|'));
                found.reifiers += usize::from(blocks.sum::<u8>());
            }
        }
        for bytes in bytes(0) {
            found.reifiers += usize::from(bytes.iter().map(|&byte| u8::from(byte == b'~')).sum::<u8>());
        }
        Some(found)
    }

    fn and(self, other: Bounds) -> Option<Bounds> {
        Some(Bounds {
            run: self.run.max(other.run),
            bases: self.bases + other.bases,
            reifiers: self.reifiers + other.reifiers,
        })
    }
}

/// 1 if no name, blank node label, language tag or IRI can go on over this byte. Numbers instead of
/// truth values let the compiler look at many bytes at once.
#[cfg(feature = "parallel")]
fn gap(byte: u8) -> u8 {
    let is = |gap: u8| u8::from(byte == gap);
    is(b' ') | is(b'\n') | is(b'\r') | is(b'\t') | is(b'"') | is(b'<')
}

struct Seen {
    /// At least the length of the longest name, not counting its local part. A relative base adds
    /// to the one before it, and a namespace or an IRI adds to the base.
    longest_name: usize,
    /// At least the length of the longest name with a prefix, blank node label and language tag, as
    /// written. A list of objects repeats its subject, and a reifier its whole triple.
    longest_token: usize,
    /// At least the number of reifiers and annotations.
    reifiers: usize,
}

fn quick_pass(document: &[u8], base_length: usize) -> Seen {
    let mut longest = 0;
    // None of those tokens holds a space, a double quote or a `<`, so they are no longer than the
    // text between two of these.
    let (mut longest_token, mut token) = (0, 0);
    let mut reifiers = 0;
    let mut bases = 0_usize;
    let mut at = 0;
    while let Some(&byte) = document.get(at) {
        at += 1;
        match byte {
            b' ' | b'\n' | b'"' | b'\t' | b'\r' => {
                longest_token = longest_token.max(at - 1 - token);
                token = at;
            }
            b'<' => {
                longest_token = longest_token.max(at - 1 - token);
                let (length, base, inside) = iri(&document[at..]);
                longest = longest.max(length);
                bases += usize::from(base);
                reifiers += inside;
                at += length;
                token = at;
            }
            b'~' => reifiers += 1,
            b'|' if at > 1 && document[at - 2] == b'{' => reifiers += 1,
            b'b' | b'B' if is_base(document, at - 1) => bases += 1,
            _ => {}
        }
    }
    let longest_name = longest_name(longest, bases, base_length);
    Seen { longest_name, longest_token: longest_token.max(document.len() - token), reifiers }
}

/// At least the length of the longest name if no IRI has more than `iri` bytes.
fn longest_name(iri: usize, bases: usize, base_length: usize) -> usize {
    // Resolving adds at most a slash.
    (iri + 1).saturating_mul(bases.saturating_add(1)).saturating_add(base_length)
}

/// The length of the IRI that `text` starts with, or 0 if it does not close as one. The `<` before
/// it may have been in a string, and then this can run over other tokens. So the second value tells
/// whether there is the keyword of a base before a comment that hides its IRI, and the third counts
/// the reifiers and annotations.
fn iri(text: &[u8]) -> (usize, bool, usize) {
    let mut base = false;
    let mut reifiers = 0;
    for (at, &byte) in text.iter().enumerate() {
        match byte {
            b'>' => return (at, base, reifiers),
            b'<' | b'"' | b'\n' | b'\r' | b'\t' | b' ' => break,
            b'#' => base |= at >= 4 && text[at - 4..at].eq_ignore_ascii_case(b"base"),
            b'~' => reifiers += 1,
            b'|' if at > 0 && text[at - 1] == b'{' => reifiers += 1,
            _ => {}
        }
    }
    (0, false, 0)
}

/// Whether the keyword of a base directive can be at `at`.
fn is_base(document: &[u8], at: usize) -> bool {
    document.get(at..at + 4).is_some_and(|word| word.eq_ignore_ascii_case(b"base"))
        && document.get(at + 4).is_some_and(|next| b"<# \t\r\n".contains(next))
        && !(at > 0 && document[at - 1].is_ascii_alphabetic())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Graph;
    use sparq_jsonld::rdf_text::EXPANDS_TOO_FAR;

    type Load = fn(&str, &str) -> Result<Graph, String>;
    const LOADERS: [Load; 4] = [
        Graph::load_str,
        Graph::load_dataset,
        |d, f| Graph::load_str_with_base(d, f, "http://ex/"),
        |d, f| Graph::load_dataset_with_base(d, f, "http://ex/"),
    ];

    #[test]
    fn long_names_used_many_times_are_an_error_from_every_loader() {
        let long = "x".repeat(20_000);
        let names = |unit: &str| (0..20_000).map(|i| unit.replace('N', &i.to_string())).collect::<String>();
        let steps = format!("@base <{}/> . ", "x".repeat(200)).repeat(200);
        let documents = [
            format!("@prefix q: <http://q/{long}> . <a:s> <a:p> {} 1 .", names("q:N,")),
            format!("PREFIX q: <http://q/{long}> <a:s> <a:p> {} 1 .", names("\"\"^^q:N,")),
            format!("@base <http://q/{long}/> . <a:s> <a:p> {} 1 .", names("<N>,")),
            // No single IRI is long.
            format!("@base <http://q/> . {steps} <a:s> <a:p> {} 1 .", names("<N>,")),
            format!("<a:s> <a:p> '<' .\nBASE#>\n<http://q/{long}/> <a:s> <a:p> {} 1 .", names("<N>,")),
            // Nothing but namespaces.
            format!("@base <http://q/{long}/> . {}", names("@prefix pN: <N> . ")),
            // Reifiers and annotations repeat the literal, and every level of a triple term.
            format!("<a:s> <a:p> \"{long}\" {} .", names("~ _:rN ")),
            format!("<a:s> <a:p> '<', '''{long}'''{} , <a:o> .", names("~_:rN")),
            format!("<a:s> <a:p> \"{long}\" {} .", names("{| <a:q> N |} ")),
            format!(
                "@prefix q: <http://q/{}> . <a:s> <a:p> {}q:o{} {} .",
                "x".repeat(200),
                "<<( q:s q:p ".repeat(100),
                " )>>".repeat(100),
                names("~ _:rN ")
            ),
            // A list of objects repeats its subject and predicate, as they are written.
            format!("@prefix q: <a:> . q:{long} q:p {} 1 .", names("N,")),
            format!("@prefix q: <a:> . q:s q:{long} {} 1 .", names("N,")),
            format!("_:{long} <a:p> {} 1 .", names("N,")),
            // Reifiers repeat every part of the triple.
            format!("@prefix q: <a:> . q:{long} q:p q:o {} .", names("~ ")),
            format!("@prefix q: <a:> . q:s q:p q:{long} {} .", names("~")),
            format!("<a:s> <a:p> <a:o>,_:{long} {} .", names("~ _:rN ")),
            format!("<a:s> <a:p> 'x'@en{} {} .", "-abcdefgh".repeat(2_500), names("~ ")),
        ];
        for (index, document) in documents.iter().enumerate() {
            for format in ["turtle", "trig"] {
                for (loader, load) in LOADERS.iter().enumerate() {
                    let error = load(document, format).err();
                    assert_eq!(error.as_deref(), Some(EXPANDS_TOO_FAR), "{index}, {format}, {loader}");
                }
            }
        }
    }

    /// Text repeats in ordinary data too: lists of digits, long subjects, long literals.
    #[test]
    fn ordinary_documents_load_whatever_they_repeat() {
        let long = "x".repeat(300);
        let names: String = (1..20_000).map(|i| format!("q:{i},")).collect();
        for document in [
            format!("<http://ex/{long}> <a:p> ({}) .", "1 ".repeat(100_000)),
            format!("@prefix q: <http://q/{long}#> . q:s q:p {names} 0 ."),
            format!("<a:s> <a:p> \"<{}>\" .", "database base ".repeat(100_000)),
            // Many annotated triples, one of them long, and many reifiers of a short one.
            format!(
                "<a:s> <a:p> \"{}\" ~ _:r {{| <a:q> 1 |}} . {}",
                "x".repeat(50_000),
                (0..30_000).map(|i| format!("<a:s> <a:p> {i} {{| <a:q> {i} |}} . ")).collect::<String>()
            ),
            format!("<a:s> <a:p> <a:o> {} .", (0..30_000).map(|i| format!("~ _:r{i} ")).collect::<String>()),
        ] {
            for load in LOADERS {
                assert!(load(&document, "turtle").is_ok_and(|g| !g.is_empty()), "{}", &document[..40]);
            }
        }
        let digits: String = (1..20_000).map(|i| format!("{i},")).collect();
        for name in [format!("q:{}", "x".repeat(20_000)), format!("_:{}", "x".repeat(20_000))] {
            let document = format!("@prefix q: <a:> . {name} {{ q:s q:p {digits} 0 }}");
            for load in [LOADERS[1], LOADERS[3]] {
                assert_eq!(load(&document, "trig").err().as_deref(), Some(EXPANDS_TOO_FAR));
            }
        }
        assert!(Graph::load_str("<a:s> <a:p> <a:o> . oops", "turtle").is_err_and(|e| e != EXPANDS_TOO_FAR));
    }

    /// The quick pass never calls a long name short, whatever is around it.
    #[test]
    fn the_quick_pass_sees_every_long_name() {
        let parts = [
            "@base <yyyyyyyyyy/> .", "BASE#>\n<yyyyyyyyyy/>", "bAsE <yyyyyyyyyy/>", "<a> <b> '<' .", "<a> <b> \"<\" .",
            "#<\n", "#'\n", "<a> <b> '''<base>''' .", "<a> <b> <c> .", "<a> <b> 'base <', 1 .", "<a> <b> '<'.",
            "@base#<\n<yyyyyyyyyy/>.", " ",
        ];
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut below = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as usize
        };
        let (mut names, mut most) = (0, 0);
        for _ in 0..20_000 {
            let document: String = (0..=below(10)).map(|_| parts[below(parts.len())]).collect();
            let base = "http://b/";
            let bound = quick_pass(document.as_bytes(), base.len()).longest_name;
            for quad in TriGParser::new().with_base_iri(base).unwrap().for_slice(&document).map_while(Result::ok) {
                if let NamedOrBlankNode::NamedNode(name) = &quad.subject {
                    names += 1;
                    most = most.max(name.as_str().len());
                    assert!(name.as_str().len() <= bound, "{document}: {name} is longer than {bound}");
                }
            }
        }
        assert!(names > 20_000 && most > 60, "{names} {most}");
    }

    /// What passes without the quick pass would pass it as well, wherever the text stands in its block
    /// or piece.
    #[cfg(feature = "parallel")]
    #[test]
    fn plain_documents_have_only_short_names_and_few_reifiers() {
        let long = [20, 40, 50, 60, 61, 62, 63, 100, 200, 254, 255, 256, 257, 300].map(|n| "n".repeat(n));
        let parts = [
            " ", "\n", "\t", "\r", "\"", "<", ">", "<", ">", "~", "{|", "{", "|", "base", "BASE<", "base#", "base ",
            "bAse\t", "bas", "e<", "#", "a", "database ", ".",
        ];
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut below = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ((state >> 20) % n as u64) as usize
        };
        let filler = "<urn:n> 1 .".repeat(2_000);
        for document in [
            // No block of the long name is without a gap.
            format!(" <{}> {}", "n".repeat(60), "base ".repeat(4)),
            // The long name is in the first piece only.
            format!("<{}> base base {filler}", "n".repeat(100)),
        ] {
            assert!(quick_pass(document.as_bytes(), 0).longest_name > SHORT_NAME);
            assert!(!is_plain(document.as_bytes(), 0, usize::MAX), "{}", &document[..100]);
        }
        let (mut plain, mut quick) = (0, 0);
        for _ in 0..40_000 {
            let mut document = String::new();
            // Around the end of a sum or of a piece.
            let start = [30, 240, 1 << 14][below(3)] - below(30);
            document.push_str(&filler[..start]);
            for _ in 0..below(9) {
                if below(5) == 0 {
                    document.push_str(&long[below(long.len())]);
                } else {
                    document.push_str(parts[below(parts.len())]);
                }
            }
            document.push_str(&filler[..[0, 1, 2, 3, 40, 300][below(6)]]);
            let base = [0, 9, 100, 300][below(4)];
            let reifiers = below(3);
            let limit = reifiers * document.len();
            let seen = quick_pass(document.as_bytes(), base);
            let short = seen.longest_name.max(seen.longest_token) <= SHORT_NAME && seen.reifiers <= reifiers;
            quick += usize::from(short);
            if is_plain(document.as_bytes(), base, limit) {
                plain += 1;
                assert!(short, "{:?}", &document[start..]);
            }
        }
        assert!(plain * 10 > quick * 7 && quick > 10_000 && quick < 30_000, "{plain} {quick}");
    }

    /// Nor does the quick pass call a long local part, blank node label or language tag short.
    #[test]
    fn the_quick_pass_sees_every_long_token() {
        for (token, length) in [("q:x\\,y", 3), ("_:x.y", 3), ("'x'@en-abcdefgh", 11), ("''^^q:xyz", 3), ("'''\"'''@en-abc", 6)] {
            for (before, after) in [("<a:s><a:p>1,", ",2."), ("<a:s> <a:p>'<',", " ."), ("<a:s><a:p>\"\",", ",<a:o>."), ("#<\n<a:s><a:p>", "~.")] {
                let document = format!("PREFIX q:<a:>{before}{token}{after}");
                assert!(TurtleParser::new().for_slice(&document).all(|t| t.is_ok()), "{document}");
                assert!(quick_pass(document.as_bytes(), 0).longest_token >= length, "{document}");
            }
        }
    }

    /// Neither does the bound on what reifiers and annotations repeat, or the quick count of them.
    #[test]
    fn repeated_text_is_an_upper_bound() {
        let parts = [
            "~ _:r ", "~", "~<a:r>", "{| <a:q> 1 |}", "{|<a:q> '~'~|}", ", \"zzzzzzzzzzzzzzzz\"", ", '''zzzzzzzz'zzzzzzzzzz'''", ", '<'",
            ", \"<\"", ", <a:~o>", ", <<( <a:s> <a:p> \"zzzzzzzzzzzz\" )>>", ", <<( <a:s> <a:p> <<( <a:s> <a:p> 'zzzz' )>> )>>",
            "#'\n", " . <a:s> <a:p> <a:o>", ", '\\'zzzzzzzzzzzzzzzzzzz'", ", q:zzzz\\,zzzzzzzzzzzz", ",_:zzzz.zzzzzzzzzzzz",
            ", 'z'@en-zzzzzzzz-zzzzzzzz", ",'z'^^q:zzzzzzzzzzzz", " . q:zzzz%20zzzz\\~zzz q:p <a:o>", " . _:zzzzzzzzzzzzzzzz <a:p> 1",
        ];
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut below = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as usize
        };
        let mut reified = 0;
        for _ in 0..20_000 {
            let body: String = (0..below(14)).map(|_| parts[below(parts.len())]).collect();
            let document = format!("@prefix q: <a:nnnnnnnnnnnnnnnn> . <a:s> <a:p> <a:o> {body} .");
            let (mut count, mut text) = (0, 0);
            for triple in TurtleParser::new().for_slice(&document).map_while(Result::ok) {
                if triple.predicate.as_str().ends_with("#reifies") {
                    count += 1;
                    text += triple.object.to_string().len();
                }
            }
            reified += count;
            let seen = quick_pass(document.as_bytes(), 0);
            assert!(count <= seen.reifiers, "{document}");
            // A term has a few bytes of punctuation.
            let name = seen.longest_name + seen.longest_token;
            assert!(text <= repeated_text(document.as_bytes(), name).unwrap() + count * 40, "{document}");
        }
        assert!(reified > 20_000, "{reified}");
    }
}
