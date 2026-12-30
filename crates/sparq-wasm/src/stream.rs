//! The opt-in `StoreLoader` binding (feature `stream-ingest`): builds a [`Store`] from byte
//! chunks, so a `fetch` body can be parsed as it arrives instead of being held whole.
//!
//! No parser is written here. Turtle, TriG and N-Quads run through `oxttl`'s push parsers,
//! which keep the prefixes, the blank node scope and the unfinished token between chunks.
//! N-Triples runs through sparq-core's line parser on complete lines; the unfinished last
//! line is carried over. Between two pushes the loader holds that unfinished token or line,
//! at most three bytes of a split UTF-8 character, and the parsed terms and triples.
//!
//! Every format refuses triple terms nested more than 128 deep, as the N-Triples parser does, and
//! Turtle and TriG refuse long names and triple terms that repeat too much text for the size of the
//! document.

use std::collections::HashMap;

use oxrdf::{GraphName, NamedOrBlankNode, Quad, Term};
use sparq_core::dict::{Dict, Id};
use sparq_core::expansion::count_repeated;
use sparq_core::Graph;
use sparq_jsonld::rdf_text::{TextBudget, TripleTermNesting, EXPANDS_TOO_FAR, NESTS_TOO_DEEPLY};
use wasm_bindgen::prelude::*;

use crate::Store;

/// Builds a [`Store`] from the chunks of one RDF document.
///
/// ```js
/// const loader = new StoreLoader("turtle", response.url);
/// for await (const chunk of response.body) loader.push(chunk); // Uint8Array
/// const store = loader.finish();
/// ```
///
/// A chunk may end anywhere, also inside a token or a UTF-8 character: the store is the one
/// `Store.load` builds from the whole document. Triple terms may nest 128 deep. `Store.load`
/// may refuse other nesting in Turtle, such as that of collections, where this does not. This
/// refuses a `"""` or `'''` string inside a triple term, which `Store.load` may accept.
#[wasm_bindgen]
pub struct StoreLoader {
    state: State,
}

enum State {
    Loading(Box<Ingest>),
    /// The first error; every later call reports it again.
    Failed(String),
    Finished,
}

#[wasm_bindgen]
impl StoreLoader {
    /// Starts a document of `format`: `"turtle"` | `"trig"` | `"ntriples"` | `"nquads"`, or
    /// one of the aliases `Store.load` takes. JSON-LD needs its whole document, so it is
    /// refused here.
    ///
    /// `base` is the IRI that relative IRIs resolve against, usually the document's URL (see
    /// `Store.loadWithBase`). With `dataset` true, named graphs are kept as `Store.loadDataset`
    /// keeps them; otherwise their triples go into the default graph.
    #[wasm_bindgen(constructor)]
    pub fn new(
        format: &str,
        base: Option<String>,
        dataset: Option<bool>,
    ) -> Result<StoreLoader, JsError> {
        Self::start(format, base.as_deref(), dataset.unwrap_or(false)).map_err(|e| JsError::new(&e))
    }

    /// Parses the next chunk of the document.
    ///
    /// Throws on a syntax error or invalid UTF-8. The loader is then spent: every later call
    /// throws the same error, so a partial document never becomes a store.
    pub fn push(&mut self, chunk: &[u8]) -> Result<(), JsError> {
        self.advance(chunk).map_err(|e| JsError::new(&e))
    }

    /// Ends the document and returns its store.
    ///
    /// Throws if the document stops in the middle of a statement or a UTF-8 character, if an
    /// earlier `push` threw, or if the loader has already finished.
    pub fn finish(&mut self) -> Result<Store, JsError> {
        self.end().map_err(|e| JsError::new(&e))
    }
}

// `JsError` exists only on wasm, so everything below reports plain strings.
impl StoreLoader {
    fn start(format: &str, base: Option<&str>, dataset: bool) -> Result<Self, String> {
        let ingest = Ingest::new(format, base, dataset)?;
        Ok(StoreLoader {
            state: State::Loading(Box::new(ingest)),
        })
    }

    fn advance(&mut self, chunk: &[u8]) -> Result<(), String> {
        let result = match &mut self.state {
            State::Loading(ingest) => ingest.push(chunk),
            State::Failed(error) => return Err(error.clone()),
            State::Finished => return Err("this StoreLoader has already finished".to_owned()),
        };
        if let Err(error) = &result {
            self.state = State::Failed(error.clone());
        }
        result
    }

    fn end(&mut self) -> Result<Store, String> {
        self.advance(&[])?;
        let State::Loading(ingest) = std::mem::replace(&mut self.state, State::Finished) else {
            unreachable!("advance succeeds only while loading");
        };
        match ingest.finish() {
            Ok(graph) => Ok(Store { graph }),
            Err(error) => {
                self.state = State::Failed(error.clone());
                Err(error)
            }
        }
    }
}

/// The state of one document being loaded.
struct Ingest {
    parser: Parser,
    /// Not used for N-Triples, whose parser has the limit itself.
    nesting: TripleTermNesting,
    /// The first bytes of a UTF-8 character that the last chunk cut off.
    partial_char: Vec<u8>,
    /// Bytes of the document handed to the parser so far.
    parsed: usize,
    /// What Turtle and TriG may still repeat.
    budget: TextBudget,
    graphs: Graphs,
}

enum Parser {
    /// The unfinished last line; it starts at the document offset `Ingest::parsed` minus its
    /// own length.
    NTriples(Vec<u8>),
    NQuads(oxttl::nquads::LowLevelNQuadsParser),
    Turtle(oxttl::turtle::LowLevelTurtleParser),
    TriG(oxttl::trig::LowLevelTriGParser),
}

impl Ingest {
    fn new(format: &str, base: Option<&str>, dataset: bool) -> Result<Self, String> {
        macro_rules! with_base {
            ($parser:expr) => {
                match base {
                    Some(base) => $parser
                        .with_base_iri(base)
                        .map_err(|e| format!("invalid base IRI {base:?}: {e}"))?,
                    None => $parser,
                }
            };
        }
        let parser = match format {
            "ntriples" | "n-triples" | "nt" | "application/n-triples" => {
                Parser::NTriples(Vec::new())
            }
            "nquads" | "n-quads" | "nq" | "application/n-quads" => {
                Parser::NQuads(oxttl::NQuadsParser::new().low_level())
            }
            "turtle" | "ttl" | "text/turtle" | "application/turtle" => {
                Parser::Turtle(with_base!(oxttl::TurtleParser::new()).low_level())
            }
            "trig" | "application/trig" => {
                Parser::TriG(with_base!(oxttl::TriGParser::new()).low_level())
            }
            _ => return Err(format!(
                "StoreLoader cannot stream {format:?} (known: turtle | ntriples | nquads | trig)"
            )),
        };
        Ok(Ingest {
            parser,
            nesting: TripleTermNesting::default(),
            partial_char: Vec::new(),
            parsed: 0,
            budget: TextBudget::for_document(0),
            graphs: Graphs::new(dataset),
        })
    }

    fn push(&mut self, chunk: &[u8]) -> Result<(), String> {
        let joined;
        let bytes = if self.partial_char.is_empty() {
            chunk
        } else {
            let mut bytes = std::mem::take(&mut self.partial_char);
            bytes.extend_from_slice(chunk);
            joined = bytes;
            &joined
        };
        let complete = match std::str::from_utf8(bytes) {
            Ok(_) => bytes.len(),
            Err(e) if e.error_len().is_none() => e.valid_up_to(),
            Err(e) => return Err(invalid_utf8(self.parsed + e.valid_up_to())),
        };
        self.partial_char = bytes[complete..].to_vec();
        let mut text = &bytes[..complete];
        if self.parsed == 0 {
            // `Response.text()` drops a byte order mark, so its bytes load the same way.
            text = text.strip_prefix("\u{feff}".as_bytes()).unwrap_or(text);
        }
        self.parsed += complete;
        self.budget.extend(complete);
        if matches!(self.parser, Parser::NTriples(_)) {
            return self.parse(text);
        }
        match self.nesting.advance(text) {
            Ok(()) => self.parse(text),
            Err(at) => {
                // A syntax error before the limit is reported first, wherever the chunks end.
                self.parse(&text[..at])?;
                Err(format!(
                    "{NESTS_TOO_DEEPLY}, at byte {}",
                    self.parsed - text.len() + at
                ))
            }
        }
    }

    /// Feeds valid UTF-8 to the parser and takes the statements it completes.
    fn parse(&mut self, text: &[u8]) -> Result<(), String> {
        let (graphs, budget) = (&mut self.graphs, &mut self.budget);
        match &mut self.parser {
            Parser::NTriples(line) => {
                let Some(end) = text.iter().rposition(|&b| b == b'\n' || b == b'\r') else {
                    line.extend_from_slice(text);
                    return Ok(());
                };
                let (lines, rest) = text.split_at(end + 1);
                line.extend_from_slice(lines);
                let start = self.parsed - rest.len() - line.len();
                graphs.add_lines(line, start)?;
                // A fresh buffer: the old one is as large as the chunk.
                *line = rest.to_vec();
            }
            Parser::NQuads(parser) => {
                parser.extend_from_slice(text);
                while let Some(quad) = parser.parse_next() {
                    graphs.add(quad.map_err(|e| e.to_string())?);
                }
            }
            Parser::Turtle(parser) => {
                parser.extend_from_slice(text);
                while let Some(triple) = parser.parse_next() {
                    let quad = triple
                        .map_err(|e| e.to_string())?
                        .in_graph(GraphName::DefaultGraph);
                    count_repeated(budget, &quad)?;
                    graphs.add(quad);
                }
                namespaces_fit(parser.base_iri(), parser.prefixes(), self.parsed)?;
            }
            Parser::TriG(parser) => {
                parser.extend_from_slice(text);
                while let Some(quad) = parser.parse_next() {
                    let quad = quad.map_err(|e| e.to_string())?;
                    count_repeated(budget, &quad)?;
                    graphs.add(quad);
                }
                namespaces_fit(parser.base_iri(), parser.prefixes(), self.parsed)?;
            }
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Graph, String> {
        if !self.partial_char.is_empty() {
            return Err(invalid_utf8(self.parsed));
        }
        match &mut self.parser {
            Parser::NTriples(line) => {
                let start = self.parsed - line.len();
                self.graphs.add_lines(line, start)?;
            }
            Parser::NQuads(parser) => parser.end(),
            Parser::Turtle(parser) => parser.end(),
            Parser::TriG(parser) => parser.end(),
        }
        if !matches!(self.parser, Parser::NTriples(_)) {
            self.parse(&[])?;
        }
        self.graphs.build()
    }
}

/// Refuses namespaces that the parser holds without a statement that uses them, once they are too
/// long for `parsed` bytes.
fn namespaces_fit<'a>(
    base: Option<&str>,
    prefixes: impl Iterator<Item = (&'a str, &'a str)>,
    parsed: usize,
) -> Result<(), String> {
    let held = prefixes.map(|(_, iri)| iri.len()).sum::<usize>() + base.map_or(0, str::len);
    if held > sparq_jsonld::rdf_text::expansion_limit(parsed) {
        return Err(EXPANDS_TOO_FAR.to_owned());
    }
    Ok(())
}

fn invalid_utf8(at: usize) -> String {
    format!("input is not valid UTF-8 (RDF text formats must be UTF-8): invalid byte at {at}")
}

/// The terms and triples parsed so far, per graph.
struct Graphs {
    /// Whether named graphs are kept apart; the default graph is always the first part.
    dataset: bool,
    parts: Vec<(Dict, Vec<[Id; 3]>)>,
    /// The part of each named graph, and the names in document order.
    index: HashMap<Term, usize>,
    names: Vec<Term>,
}

impl Graphs {
    fn new(dataset: bool) -> Self {
        Graphs {
            dataset,
            parts: vec![(Dict::new(), Vec::new())],
            index: HashMap::new(),
            names: Vec::new(),
        }
    }

    fn add(&mut self, quad: Quad) {
        let part = match quad.graph_name {
            GraphName::NamedNode(name) if self.dataset => self.part(name.into()),
            GraphName::BlankNode(name) if self.dataset => self.part(name.into()),
            _ => 0,
        };
        let (dict, triples) = &mut self.parts[part];
        let subject = match quad.subject {
            NamedOrBlankNode::NamedNode(n) => n.into(),
            NamedOrBlankNode::BlankNode(b) => b.into(),
        };
        triples.push([
            dict.intern(&subject),
            dict.intern(&quad.predicate.into()),
            dict.intern(&quad.object),
        ]);
    }

    fn part(&mut self, name: Term) -> usize {
        if let Some(&part) = self.index.get(&name) {
            return part;
        }
        self.parts.push((Dict::new(), Vec::new()));
        self.names.push(name.clone());
        self.index.insert(name, self.parts.len() - 1);
        self.parts.len() - 1
    }

    /// Adds complete N-Triples lines that start at byte `start` of the document.
    fn add_lines(&mut self, lines: &[u8], start: usize) -> Result<(), String> {
        // Checked when the bytes arrived; the parser's public entry point takes a `&str`.
        let text = std::str::from_utf8(lines).map_err(|e| e.to_string())?;
        let (partial, lines) =
            Graph::parse_to_triples(text, "ntriples").map_err(|e| at_document_offset(&e, start))?;
        let (dict, triples) = &mut self.parts[0];
        let remap = dict.merge_remap(&partial);
        let global = |id: Id| {
            if sparq_core::dict::is_inline(id) {
                id
            } else {
                remap[id as usize - 1]
            }
        };
        triples.extend(lines.into_iter().map(|t| t.map(global)));
        Ok(())
    }

    fn build(self) -> Result<Graph, String> {
        let mut graphs = self
            .parts
            .into_iter()
            .map(|(dict, t)| Graph::from_parts(dict, t));
        let mut graph = graphs.next().unwrap_or_default();
        graph.extend_named(self.names.into_iter().zip(graphs))?;
        Ok(graph)
    }
}

/// Moves the `byte N` that ends an N-Triples parse error from the parsed lines, which start at
/// byte `start` of the document, to the whole document.
fn at_document_offset(error: &str, start: usize) -> String {
    let digits = error.rfind("byte ").map(|i| i + 5);
    match digits.and_then(|i| Some((i, error[i..].parse::<usize>().ok()?))) {
        Some((i, offset)) => format!("{}{}", &error[..i], start + offset),
        None => error.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TURTLE: &str = "@prefix ex: <http://ex/> .\r\n@prefix é: <http://ex/é#> .\n\
        # a comment with \"quotes\" and é\n\
        ex:a ex:name \"Ámélie 日本語 🦀\"@fr-be ; ex:long \"\"\"line one\n\"two\" \\u00e9 \\\"\"\"\" .\n\
        _:x ex:knows _:y , [ ex:n 1.5e3 ; ex:in ( 1 2.5 true ) ] .\r\n\
        _:y é:p <http://ex/%C3%A9> ; ex:n -7 ; ex:s 'it\\'s'.\n\
        PREFIX ex: <http://other/> ex:a ex:is <<( ex:s ex:p \"t\"^^ex:dt )>> .";
    const TRIG: &str = "@prefix ex: <http://ex/> . ex:a ex:p _:b .\n\
        ex:g2 { _:b ex:q \"é\" . ex:a ex:p 1 }\n GRAPH _:g { ex:a ex:p _:b , \"🦀\" }\n\
        ex:g1 { ex:c ex:p 2 } ex:g2 { ex:d ex:p 3 }";
    const NTRIPLES: &str = "VERSION \"1.2\"\n<http://ex/a> <http://ex/p> \"é \\n 🦀\"@en .\r\n\n\
        # comment é\r_:b <http://ex/p> <<( <http://ex/s> <http://ex/p> _:b )>> . # tail\n\
        <http://ex/a> <http://ex/p> \"7\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n\
        <http://ex/a> <http://ex/p> _:b .";
    const NQUADS: &str = "<http://ex/a> <http://ex/p> \"é\" <http://ex/g> .\n\
        <http://ex/a> <http://ex/p> _:b .\r\n_:b <http://ex/p> \"🦀\"@en _:g .\n\
        <http://ex/c> <http://ex/p> <http://ex/d> <http://ex/g> .";

    /// xorshift64: enough to vary the splits, and the same ones on every run.
    struct Rng(u64);
    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
    }

    /// `doc` cut at random byte positions, some chunks empty.
    fn split<'a>(doc: &'a [u8], rng: &mut Rng) -> Vec<&'a [u8]> {
        let mut cuts: Vec<usize> = (0..rng.below(12))
            .map(|_| rng.below(doc.len() + 1))
            .collect();
        cuts.extend([0, doc.len()]);
        cuts.sort_unstable();
        cuts.windows(2).map(|w| &doc[w[0]..w[1]]).collect()
    }

    fn load<'a>(
        chunks: impl IntoIterator<Item = &'a [u8]>,
        format: &str,
        base: Option<&str>,
        dataset: bool,
    ) -> Result<Store, String> {
        let mut loader = StoreLoader::start(format, base, dataset)?;
        chunks
            .into_iter()
            .try_for_each(|chunk| loader.advance(chunk))?;
        loader.end()
    }

    /// The dataset as canonical N-Quads lines, so blank nodes compare by structure.
    fn canonical(store: &Store) -> String {
        use oxrdf::{Dataset, GraphNameRef, NamedNode, NamedOrBlankNodeRef, QuadRef};
        let mut dataset = Dataset::new();
        let mut add = |graph: &Graph, name: Option<&Term>| {
            for [s, p, o] in graph.iter_ids() {
                let [s, p, o] = [s, p, o].map(|id| graph.dict().term(id));
                let node = |t: &Term| match t {
                    Term::NamedNode(n) => NamedOrBlankNode::from(n.clone()),
                    Term::BlankNode(b) => b.clone().into(),
                    _ => panic!("{t} is not a node"),
                };
                let s = node(&s);
                let p = NamedNode::new_unchecked(p.to_string().trim_matches(['<', '>']));
                let g = name.map(node);
                let g = match g.as_ref().map(NamedOrBlankNode::as_ref) {
                    None => GraphNameRef::DefaultGraph,
                    Some(NamedOrBlankNodeRef::NamedNode(n)) => n.into(),
                    Some(NamedOrBlankNodeRef::BlankNode(b)) => b.into(),
                };
                dataset.insert(QuadRef::new(&s, &p, &o, g));
            }
        };
        add(&store.graph, None);
        store
            .graph
            .named()
            .iter()
            .for_each(|(name, graph)| add(graph, Some(name)));
        dataset.canonicalize(oxrdf::dataset::CanonicalizationAlgorithm::Unstable);
        let mut lines: Vec<String> = dataset.iter().map(|q| q.to_string()).collect();
        lines.sort_unstable();
        lines.join("\n")
    }

    #[test]
    fn any_chunking_builds_the_whole_document_store() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        for (doc, format, triples) in [
            (TURTLE, "turtle", 16),
            (TRIG, "trig", 7),
            (NTRIPLES, "ntriples", 4),
            (NQUADS, "nquads", 4),
        ] {
            let folded = canonical(&Store {
                graph: Graph::load_str(doc, format).unwrap(),
            });
            let dataset = Store {
                graph: Graph::load_dataset(doc, format).unwrap(),
            };
            let names = |s: &Store| -> Vec<String> {
                s.graph.named().iter().map(|(n, _)| n.to_string()).collect()
            };
            assert_eq!(canonical(&dataset).lines().count(), triples, "{format}");
            let bytes = doc.as_bytes();
            let by_byte: Vec<&[u8]> = bytes.chunks(1).collect();
            let random = (0..200).map(|_| split(bytes, &mut rng));
            for chunks in std::iter::once(by_byte).chain(random).collect::<Vec<_>>() {
                let got = load(chunks.iter().copied(), format, None, false).unwrap();
                assert_eq!(canonical(&got), folded, "{format} {chunks:?}");
                let got = load(chunks.iter().copied(), format, None, true).unwrap();
                assert_eq!(canonical(&got), canonical(&dataset), "{format} {chunks:?}");
                assert_eq!(names(&got), names(&dataset));
            }
        }
    }

    #[test]
    fn base_resolves_relative_iris() {
        let base = "http://ex/dir/doc";
        let doc = "<a> <#p> <../o> .";
        let whole = Store::load_with_base(doc, "turtle", base).unwrap();
        for format in ["turtle", "trig"] {
            let got = load(doc.as_bytes().chunks(3), format, Some(base), false).unwrap();
            assert_eq!(canonical(&got), canonical(&whole));
        }
        assert!(canonical(&whole).contains("<http://ex/dir/a>"));
        let bad = load([], "trig", Some("not absolute"), false).err().unwrap();
        assert_eq!(
            bad,
            Graph::load_str_with_base("", "trig", "not absolute")
                .err()
                .unwrap()
        );
        assert!(load([], "turtle", Some("not absolute"), false).is_err());
    }

    #[test]
    fn a_leading_byte_order_mark_is_skipped() {
        for (doc, format) in [
            (TURTLE, "turtle"),
            (NTRIPLES, "ntriples"),
            (NQUADS, "nquads"),
        ] {
            let plain = canonical(&load([doc.as_bytes()], format, None, false).unwrap());
            let marked = format!("\u{feff}{doc}");
            for size in [1, 2, 3, 64] {
                let got = load(marked.as_bytes().chunks(size), format, None, false).unwrap();
                assert_eq!(canonical(&got), plain, "{format} {size}");
            }
        }
        // Only the first character is a mark, and offsets count it.
        let doc = "\u{feff}<http://ex/a> <http://ex/p> \u{feff} .";
        let error = load(doc.as_bytes().chunks(1), "nt", None, false)
            .err()
            .unwrap();
        assert!(error.ends_with("byte 31"), "{error}");
    }

    /// Malformed input fails with the whole-document parser's own message, positions
    /// included, wherever the chunks end. Under `native-ttl` another parser reads whole
    /// Turtle documents, so there the message is compared with the one-chunk load.
    #[test]
    fn malformed_input_reports_the_whole_document_error() {
        let mut rng = Rng(42);
        let ok = "<http://ex/a> <http://ex/p> \"é\" .\n";
        let bad = [
            ("turtle", "ex:a ex:b ex:c ."),
            ("turtle", "<http://ex/a> <http://ex/p> \"open"),
            ("turtle", "<http://ex/a> <http://ex/p>"),
            ("turtle", "<http://ex/a> <http://ex/p> \"a\nb\" ."),
            ("trig", "<http://ex/g> { <http://ex/a> <http://ex/p> 1"),
            (
                "nquads",
                "<http://ex/a> <http://ex/p> <http://ex/o> \"g\" .",
            ),
            ("nquads", "<http://ex/a> <http://ex/p>"),
            ("ntriples", "<http://ex/a> <http://ex/p> <rel> ."),
            ("ntriples", "<http://ex/a> <http://ex/p> \"byte 7"),
            ("ntriples", "<http://ex/a> <http://ex/p> \"a\nb\" .\n"),
            (
                "ntriples",
                "<http://ex/a> <http://ex/p> \"x\" . <http://ex/a>\n",
            ),
            ("ntriples", "<http://ex/a> <http://ex/p>\n<http://ex/o> .\n"),
        ];
        for (format, tail) in bad {
            let doc = format!("{}{tail}", ok.repeat(3));
            let mut whole = Graph::load_str(&doc, format).err().unwrap();
            if cfg!(feature = "native-ttl") && format == "turtle" {
                whole = load([doc.as_bytes()], format, None, false).err().unwrap();
            }
            for _ in 0..60 {
                let chunks = split(doc.as_bytes(), &mut rng);
                let got = load(chunks.iter().copied(), format, None, false).err();
                assert_eq!(got.as_deref(), Some(&*whole), "{format} {chunks:?}");
            }
        }
    }

    #[test]
    fn invalid_utf8_is_refused_at_its_document_offset() {
        let doc = b"<http://ex/a> <http://ex/p> \"\xf0\x9f\xa6\xff\" .\n";
        for size in 1..doc.len() {
            for format in ["turtle", "ntriples"] {
                let error = load(doc.chunks(size), format, None, false).err().unwrap();
                assert!(error.ends_with("invalid byte at 29"), "{size}: {error}");
            }
        }
        // A character cut off by the end of the document, in a comment no parser would read.
        let error = load([&b"# \xf0\x9f"[..]], "turtle", None, false)
            .err()
            .unwrap();
        assert!(error.ends_with("invalid byte at 2"), "{error}");
    }

    #[test]
    fn deep_triple_terms_are_refused_wherever_the_chunks_end() {
        let ok = "<http://ex/a> <http://ex/p> \"<<( \\\" <<(\" . # <<(\n";
        let open = "<<( <http://ex/a> <http://ex/p> ";
        let nested = |n: usize| {
            let (open, close) = (open.repeat(n), " )>>".repeat(n));
            format!("{ok}<http://ex/a> <http://ex/p> {open}_:b{close} .\n")
        };
        for format in ["turtle", "trig", "nquads", "ntriples"] {
            let (accepted, refused) = (nested(128).repeat(2), nested(129));
            let whole = Store {
                graph: Graph::load_str(&accepted, format).unwrap(),
            };
            for size in [1, 2, 3, 7, 64, 1 << 20] {
                let load = |doc: &str| load(doc.as_bytes().chunks(size), format, None, false);
                let got = load(&accepted).unwrap();
                assert_eq!(got.size(), whole.size(), "{format} {size}");
                let error = load(&refused).err().unwrap();
                if format == "ntriples" {
                    assert!(error.contains("more than 128 levels deep"), "{error}");
                } else {
                    let at = nested(129).rfind(open).unwrap() + 1;
                    assert_eq!(error, format!("{NESTS_TOO_DEEPLY}, at byte {at}"));
                }
                // Far past the limit, where a parser that went on would exhaust the stack.
                assert!(load(&nested(100_000)).is_err(), "{format} {size}");
                if format != "ntriples" {
                    let malformed = load(&format!("{ok}<http://ex/a> ] {}", nested(200)));
                    let malformed = malformed.err().unwrap();
                    assert!(!malformed.contains("deep"), "{format} {size}: {malformed}");
                }
            }
        }
    }

    #[test]
    fn a_failed_or_finished_loader_stays_unusable() {
        let mut loader = StoreLoader::start("turtle", None, false).unwrap();
        let error = loader.advance(b"<http://ex/a> . ").unwrap_err();
        let again = loader.advance(b"<http://ex/a> <http://ex/p> 1 .");
        assert_eq!(again.unwrap_err(), error);
        assert_eq!(loader.end().err().unwrap(), error);

        let mut loader = StoreLoader::start("nt", None, false).unwrap();
        assert_eq!(loader.end().unwrap().size(), 0);
        assert!(loader.advance(b"").is_err() && loader.end().is_err());

        for format in ["jsonld", "rdfxml", "Turtle", ""] {
            assert!(StoreLoader::start(format, None, false).is_err(), "{format}");
        }
    }

    /// Between pushes only the unfinished line is held, not the lines before it.
    #[test]
    fn ntriples_carry_is_the_unfinished_line() {
        let mut loader = StoreLoader::start("ntriples", None, false).unwrap();
        let line = "<http://ex/a> <http://ex/p> \"value\" .\n";
        let doc = format!("{}<http://ex/a>", line.repeat(1000));
        for chunk in doc.as_bytes().chunks(4096) {
            loader.advance(chunk).unwrap();
            let State::Loading(ingest) = &loader.state else {
                unreachable!()
            };
            let Parser::NTriples(carry) = &ingest.parser else {
                unreachable!()
            };
            assert!(carry.len() < line.len() && carry.capacity() < 2 * line.len());
        }
    }

    /// A long name used many times is refused as it arrives, and so are namespaces alone.
    #[test]
    fn long_names_used_many_times_are_refused() {
        let long = "x".repeat(20_000);
        let names = |unit: &str| {
            (0..20_000)
                .map(|i| unit.replace('N', &i.to_string()))
                .collect::<String>()
        };
        for document in [
            format!(
                "@prefix q: <http://q/{long}> . <a:s> <a:p> {} 1 .",
                names("q:N,")
            ),
            format!("@base <http://q/{long}/> . {}", names("@prefix pN: <N> . ")),
            format!("<a:s> <a:p> \"{long}\" {} .", names("~ _:rN ")),
        ] {
            for format in ["turtle", "trig"] {
                let error = load(document.as_bytes().chunks(4_096), format, None, true).err();
                assert_eq!(error.as_deref(), Some(EXPANDS_TOO_FAR), "{format}");
            }
        }
        let digits = format!("<http://ex/{long}> <a:p> ({}) .", "1 ".repeat(50_000));
        assert!(load(digits.as_bytes().chunks(4_096), "turtle", None, true).is_ok());
    }
}
