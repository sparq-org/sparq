//! Bounded RDF ingestion with streaming or bulk admission before exposing a graph.
use crate::dict::{Dict, Id, NO_ID};
use crate::meter::{Dim, Ledger, LoadError, TermRef};
#[cfg(any(feature = "jsonld", feature = "untrusted-rdf"))]
use sparq_jsonld::rdf_text::TextBudget;
use crate::Graph;
use oxrdf::{GraphName, Term};
use oxttl::{NQuadsParser, NTriplesParser, TriGParser, TurtleParser};
use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};

/// Never made: without the features there is no check to ask for one.
#[cfg(not(any(feature = "jsonld", feature = "untrusted-rdf")))]
enum TextBudget {}

#[cfg(not(any(feature = "jsonld", feature = "untrusted-rdf")))]
impl TextBudget {
    fn count(&mut self, _: &impl std::fmt::Display) -> Result<(), &'static str> {
        match *self {}
    }
}

impl Graph {
    /// Load a dataset under `ledger`, preserving named graphs.
    /// Charges source bytes before parsing, then term bytes and facts before retaining
    /// each row on the serial path. Larger source-bounded N-Quads use the ordinary
    /// parallel loader followed by bulk admission before the graph is exposed.
    /// Tighter limits retain streaming refusal behavior. No graph is returned on failure.
    /// Formats and aliases match [`Self::load_dataset`], but only `ledger` limits how many
    /// named graphs a JSON-LD document may have for its size.
    pub fn load_metered(text: &str, format: &str, ledger: &mut Ledger) -> Result<Self, LoadError> {
        load(text, format, None, true, true, ledger)
    }

    /// Load text whose external source was already charged by the caller.
    /// Intended for a source plus separately bounded generated facts. The caller
    /// must charge source bytes before allocating or appending generated text.
    /// Terms, facts and buffers retain the ordinary metered loader's checks.
    pub fn load_metered_precharged(
        text: &str,
        format: &str,
        ledger: &mut Ledger,
    ) -> Result<Self, LoadError> {
        load(text, format, None, true, false, ledger)
    }

    /// Project an already admitted dataset into one metered union graph.
    /// Charges retained terms and auxiliary rows, without charging source bytes or
    /// facts already admitted during ingestion. Named graph labels are omitted, as for a folded load.
    ///
    /// # Panics
    /// When a store's named graph cannot be opened ([`Self::open_all_named`] reports that).
    pub fn union_metered(&self, ledger: &mut Ledger) -> Result<Self, LoadError> {
        let mut dict = Dict::new();
        let mut rows = Vec::new();
        for graph in std::iter::once(self).chain(self.named().iter().map(|(_, graph)| &**graph)) {
            for row in graph.iter_ids() {
                for id in row {
                    ledger.stored_term(graph.dict(), id)?;
                }
                ledger.reserve(&mut rows, 1, Dim::Nodes)?;
                let mut projected = [0; 3];
                for (position, id) in row.into_iter().enumerate() {
                    let term = graph.dict().term(id);
                    projected[position] = dict.intern(&term);
                }
                rows.push(projected);
            }
        }
        dict.shrink_term_capacity();
        Ok(Self::from_parts(dict, rows))
    }

    /// Metered counterpart of [`Self::load_str_with_base`], folding named graphs.
    /// The source, terms and rows share the caller's ledger with subsequent work.
    /// Respects its document window; call [`Ledger::open_document`] between documents.
    pub fn load_metered_with_base(
        text: &str,
        format: &str,
        base: &str,
        ledger: &mut Ledger,
    ) -> Result<Self, LoadError> {
        load(text, format, Some(base), false, true, ledger)
    }
}

fn load(
    text: &str,
    format: &str,
    base: Option<&str>,
    dataset: bool,
    charge_source: bool,
    ledger: &mut Ledger,
) -> Result<Graph, LoadError> {
    if charge_source {
        ledger.charge(Dim::SourceBytes, text.len())?;
    }
    if dataset {
        ledger.close_document();
    }
    // Reading a document can overflow the stack, or make one term far larger than the document,
    // before the ledger is charged for any of it.
    #[cfg(feature = "untrusted-rdf")]
    let budget = crate::untrusted::check_shape(text.as_bytes(), format, base)
        .map_err(|e| LoadError::Parse(e.to_owned()))?;
    #[cfg(not(feature = "untrusted-rdf"))]
    let budget: Option<TextBudget> = None;
    #[cfg(not(feature = "untrusted-rdf"))]
    if crate::is_turtle_format(format)
        || crate::is_dataset_format(format)
        || matches!(format, "ntriples" | "n-triples" | "nt" | "application/n-triples")
    {
        crate::nesting::check(text.as_bytes()).map_err(LoadError::Parse)?;
    }
    #[cfg(feature = "rdfxml")]
    if crate::is_rdfxml_format(format) {
        crate::untrusted::rdfxml::check_rdfxml(text.as_bytes(), base.map_or(0, str::len))
            .map_err(|e| LoadError::Parse(e.to_owned()))?;
    }
    // The JSON-LD loader has limits of its own, and counts the text of what it reads.
    #[cfg(feature = "rdfxml")]
    let budget = budget
        .or_else(|| crate::is_rdfxml_format(format).then(|| TextBudget::for_document(text.len())));
    #[cfg(feature = "parallel")]
    if dataset && crate::is_nquads_format(format) && parallel_budget_covers(text, ledger) {
        let source_rows = text
            .split(['\n', '\r'])
            .map(str::trim_start)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .count();
        if source_rows >= crate::store::SERIAL_PERM_ROWS {
            let threads = rayon::current_num_threads().max(1);
            let target = (threads * 4).min(text.len() / 4096 + 1).max(1);
            let chunks = Graph::parse_nquads_chunks_report(text.as_bytes(), target);
            return finish_parallel(text, chunks, ledger);
        }
    }
    load_counted(text, format, base, dataset, ledger, budget)
}

#[cfg(feature = "parallel")]
fn load_serial(
    text: &str,
    format: &str,
    base: Option<&str>,
    dataset: bool,
    ledger: &mut Ledger,
) -> Result<Graph, LoadError> {
    load_counted(text, format, base, dataset, ledger, None)
}

/// `budget` counts the text of the terms, if they could expand too far.
fn load_counted(
    text: &str,
    format: &str,
    base: Option<&str>,
    dataset: bool,
    ledger: &mut Ledger,
    budget: Option<TextBudget>,
) -> Result<Graph, LoadError> {
    #[cfg(test)]
    LOAD_PATHS.with(|paths| {
        let (serial, parallel) = paths.get();
        paths.set((serial + 1, parallel));
    });
    let (groups, _) = load_serial_parts(text, 0, format, base, dataset, ledger, HashMap::new(), budget)?;
    finish_serial(groups, ledger)
}

/// A term that several quads can share. It remembers where it was stored last, so that a long
/// one is hashed once.
pub(crate) struct SharedTerm {
    term: Term,
    /// The group whose dictionary it is in, and its id there.
    id: Cell<Option<(usize, Id)>>,
    /// The group that it names.
    #[cfg_attr(not(feature = "jsonld"), allow(dead_code))]
    group: Cell<Option<usize>>,
}

impl SharedTerm {
    pub(crate) fn new(term: Term) -> Self {
        Self { term, id: Cell::new(None), group: Cell::new(None) }
    }

    /// Its id in the dictionary of group `slot`, which `find` looks up unless it is known.
    fn id_in(&self, slot: usize, find: impl FnOnce(&Term) -> Id) -> Id {
        match self.id.get() {
            Some((stored, id)) if stored == slot => id,
            _ => {
                let id = find(&self.term);
                if id != NO_ID {
                    self.id.set(Some((slot, id)));
                }
                id
            }
        }
    }
}

type Groups = Vec<(Option<Term>, Dict, Vec<[crate::dict::Id; 3]>)>;
type GroupIndex = HashMap<Option<Term>, usize>;
type Row = ([Term; 3], Option<Term>);
/// Parses complete lines with the ordinary loader's grammar: the row count and first row.
type NativeRows = fn(&[u8]) -> Option<(usize, Option<Row>)>;

fn native_triples(bytes: &[u8]) -> Option<(usize, Option<Row>)> {
    let mut dict = Dict::new();
    let rows = crate::nt::parse_chunk(bytes, &mut dict).ok()?;
    let first = rows.first().map(|row| (row.map(|id| dict.term(id)), None));
    Some((rows.len(), first))
}

fn native_quads(bytes: &[u8]) -> Option<(usize, Option<Row>)> {
    #[cfg(feature = "parallel")]
    {
        let buckets = crate::nt::parse_quads_chunk(bytes).ok()?;
        let first = buckets.first().and_then(|(name, dict, rows)| {
            let name = name.as_ref().map(crate::nt::GraphKey::to_term);
            rows.first().map(|row| (row.map(|id| dict.term(id)), name))
        });
        Some((buckets.iter().map(|(_, _, rows)| rows.len()).sum(), first))
    }
    // Without the native dataset loader, the ordinary load uses the streaming grammar.
    #[cfg(not(feature = "parallel"))]
    {
        let _ = bytes;
        None
    }
}

/// A line the ordinary loader's grammar accepts where the streaming parser stopped.
struct Retried {
    /// Where streaming resumes.
    end: usize,
    /// The line's row, if it holds one.
    row: Option<Row>,
    /// The last streamed row is a misreading of this line; `row` replaces it.
    misread: bool,
}

/// Retry the line that stopped the streaming parser at `at` with the ordinary loader's
/// grammar, so whether a document loads does not depend on its size or on metering.
/// `rows` counts the statements streamed since `start`. The ordinary grammar must also
/// account for each of them, so an unfinished earlier line is never skipped. It may find one
/// fewer before this line: the streaming parser then misread this line's statement before
/// failing on the rest of it (it ends the label `_:a..b` at `_:a`).
fn native_line(
    source: &[u8],
    start: usize,
    at: usize,
    rows: usize,
    native: NativeRows,
) -> Option<Retried> {
    let newline = |byte: &u8| matches!(byte, b'\n' | b'\r');
    let line = source[start..at]
        .iter()
        .rposition(newline)
        .map_or(start, |i| start + i + 1);
    let end = source[at..]
        .iter()
        .position(newline)
        .map_or(source.len(), |i| {
            // Keep a CRLF whole, so diagnostics after the line count it once.
            at + i + 1 + usize::from(source[at + i..].starts_with(b"\r\n"))
        });
    let (found, row) = native(&source[line..end])?;
    let (total, _) = native(&source[start..end])?;
    let earlier = total - found;
    let misread = rows == earlier + 1 && found == 1;
    (found <= 1 && (rows == earlier || misread)).then_some(Retried { end, row, misread })
}

#[allow(clippy::too_many_arguments)]
fn load_serial_parts(
    source: &str,
    offset: usize,
    format: &str,
    base: Option<&str>,
    dataset: bool,
    ledger: &mut Ledger,
    mut index: GroupIndex,
    mut budget: Option<TextBudget>,
) -> Result<(Groups, GroupIndex), LoadError> {
    let text = &source[offset..];
    #[cfg(test)]
    STREAMED_BYTES.with(|bytes| bytes.set(text.len()));
    let mut groups: Groups = Vec::new();
    let mut document_rows = HashSet::new();
    // A shared `name` comes with where to remember its group.
    let mut push_ref = |terms: [&SharedTerm; 3],
                        name: Option<Cow<'_, Term>>,
                        group: Option<&Cell<Option<usize>>>|
     -> Result<(), LoadError> {
        if !dataset {
            if let Some((_, dict, _)) = groups.first() {
                let ids = terms.map(|term| term.id_in(0, |term| dict.lookup(term)));
                if document_rows.contains(&ids) {
                    return Ok(());
                }
            }
        }
        for term in terms {
            ledger.term(TermRef::from(&term.term))?;
        }
        let name = name.filter(|_| dataset);
        if let Some(name) = &name {
            ledger.term(TermRef::from(&**name))?;
        }
        ledger.charge(Dim::Facts, 1)?;
        let group = group.filter(|_| dataset);
        let find = || -> Result<usize, LoadError> {
            let name = name.map(Cow::into_owned);
            let previous = index.get(&name).copied();
            if let Some(slot) = previous.filter(|&slot| slot != usize::MAX) {
                return Ok(slot);
            }
            if previous.is_none() {
                ledger.reserve(&mut groups, 1, Dim::Nodes)?;
            } else {
                groups.try_reserve(1).map_err(|_| {
                    LoadError::Ledger(crate::meter::Exceeded::new(Dim::Alloc, usize::MAX, 1))
                })?;
            }
            index.try_reserve(1).map_err(|_| {
                LoadError::Ledger(crate::meter::Exceeded::new(Dim::Alloc, usize::MAX, 1))
            })?;
            let slot = groups.len();
            index.insert(name.clone(), slot);
            groups.push((name, Dict::new(), Vec::new()));
            Ok(slot)
        };
        let slot = match group.and_then(Cell::get) {
            Some(slot) => slot,
            None => find()?,
        };
        if let Some(group) = group {
            group.set(Some(slot));
        }
        let (_, dict, rows) = &mut groups[slot];
        ledger.reserve(rows, 1, Dim::Nodes)?;
        let row = terms.map(|term| term.id_in(slot, |term| dict.intern(term)));
        if !dataset {
            document_rows.try_reserve(1).map_err(|_| {
                LoadError::Ledger(crate::meter::Exceeded::new(Dim::Alloc, usize::MAX, 1))
            })?;
            document_rows.insert(row);
        }
        rows.push(row);
        Ok(())
    };
    let mut push = |(terms, name): Row| {
        push_ref(terms.map(SharedTerm::new).each_ref(), name.map(Cow::Owned), None)
    };
    macro_rules! with_base {
        ($parser:expr) => {
            match base {
                Some(base) => $parser
                    .with_base_iri(base)
                    .map_err(|e| LoadError::Parse(e.to_string()))?,
                None => $parser,
            }
        };
    }
    macro_rules! quads {
        ($parser:expr) => {
            for quad in $parser.for_slice(text.as_bytes()) {
                let quad = quad.map_err(|e| LoadError::Parse(e.to_string()))?;
                let counted = count(&mut budget, &quad);
                push(quad_row(quad))?;
                counted?;
            }
        };
    }
    macro_rules! triples {
        ($parser:expr) => {
            for triple in $parser.for_slice(text.as_bytes()) {
                let triple = triple.map_err(|e| LoadError::Parse(e.to_string()))?;
                let counted = count(&mut budget, &triple);
                push(triple_row(triple))?;
                counted?;
            }
        };
    }
    macro_rules! lines {
        ($parser:expr, $row:expr, $native:expr) => {{
            let native: Option<NativeRows> = $native;
            let bytes = source.as_bytes();
            let mut start = offset;
            'run: loop {
                let mut rows = 0;
                // The last row waits until its line is known to have parsed whole.
                let mut held: Option<Row> = None;
                for statement in $parser.for_slice(&bytes[start..]) {
                    let error = match statement {
                        Ok(statement) => {
                            rows += 1;
                            if let Some(row) = held.replace($row(statement)) {
                                push(row)?;
                            }
                            continue;
                        }
                        Err(error) => error,
                    };
                    let at = start + error.location().start.offset as usize;
                    let retried =
                        native.and_then(|native| native_line(bytes, start, at, rows, native));
                    if retried.as_ref().is_some_and(|line| line.misread) {
                        held = None;
                    }
                    if let Some(row) = held {
                        push(row)?;
                    }
                    let Some(line) = retried else {
                        return Err(LoadError::Parse(error_at(error, source, start)));
                    };
                    if let Some(row) = line.row {
                        push(row)?;
                    }
                    start = line.end;
                    continue 'run;
                }
                if let Some(row) = held {
                    push(row)?;
                }
                break;
            }
        }};
    }
    match format {
        "nquads" | "n-quads" | "nq" | "application/n-quads" => {
            // A folded N-Quads load streams with or without a ledger.
            lines!(
                NQuadsParser::new(),
                quad_row,
                dataset.then_some(native_quads as NativeRows)
            )
        }
        "ntriples" | "n-triples" | "nt" | "application/n-triples" => {
            lines!(
                NTriplesParser::new(),
                triple_row,
                Some(native_triples as NativeRows)
            )
        }
        "trig" | "application/trig" => quads!(with_base!(TriGParser::new())),
        _ if crate::is_turtle_format(format) => triples!(with_base!(TurtleParser::new())),
        #[cfg(feature = "jsonld")]
        _ if crate::is_jsonld_format(format) => {
            crate::jsonld::for_each_quad(text, base, |terms, name| {
                push_ref(terms, name.map(|name| Cow::Borrowed(&name.term)), name.map(|name| &name.group))
            })?
                .map_err(LoadError::Parse)?
        }
        #[cfg(feature = "rdfxml")]
        _ if crate::is_rdfxml_format(format) => {
            triples!(with_base!(oxrdfxml::RdfXmlParser::new()))
        }
        _ => return Err(LoadError::Parse(crate::unknown_format_err(format))),
    }
    Ok((groups, index))
}

fn count(
    budget: &mut Option<TextBudget>,
    statement: &impl std::fmt::Display,
) -> Result<(), LoadError> {
    match budget {
        Some(budget) => budget
            .count(statement)
            .map_err(|e| LoadError::Parse(e.to_owned())),
        None => Ok(()),
    }
}

fn triple_row(triple: oxrdf::Triple) -> Row {
    let subject = crate::subject_term(&triple.subject);
    (
        [subject, Term::NamedNode(triple.predicate), triple.object],
        None,
    )
}

fn quad_row(quad: oxrdf::Quad) -> Row {
    let name = match quad.graph_name {
        GraphName::DefaultGraph => None,
        GraphName::NamedNode(n) => Some(Term::NamedNode(n)),
        GraphName::BlankNode(b) => Some(Term::BlankNode(b)),
    };
    let subject = crate::subject_term(&quad.subject);
    (
        [subject, Term::NamedNode(quad.predicate), quad.object],
        name,
    )
}

fn finish_serial(groups: Groups, ledger: &mut Ledger) -> Result<Graph, LoadError> {
    let mut graph = None;
    let mut named = Vec::new();
    for (name, mut dict, rows) in groups {
        dict.shrink_term_capacity();
        let part = Graph::from_parts(dict, rows);
        if let Some(name) = name {
            ledger.reserve(&mut named, 1, Dim::Nodes)?;
            named.push((name, part.into()));
        } else {
            graph = Some(part);
        }
    }
    let mut graph = graph.unwrap_or_default();
    // Every graph is freshly built; reuse the admitted vector as the ordinary loaders do.
    graph.named = named;
    graph.named_changed();
    Ok(graph)
}

#[cfg(feature = "parallel")]
fn parallel_budget_covers(text: &str, ledger: &Ledger) -> bool {
    // These source-derived bounds cover every streaming charge. Tight callers
    // retain the streaming path, including its first-refusal and partial counters.
    let bytes = text.len().saturating_mul(64);
    ledger.remaining(Dim::Facts) >= text.len()
        && ledger.remaining(Dim::Bytes) >= bytes
        && ledger.limits().term_bytes >= bytes
        && ledger.remaining(Dim::Nodes) >= text.len().saturating_mul(4)
}

// The resumed parser starts at a line boundary. Preserve the streaming parser's
// original diagnostic, including CRLF and Unicode column locations.
fn error_at(error: oxttl::TurtleSyntaxError, source: &str, offset: usize) -> String {
    if offset == 0 {
        return error.to_string();
    }
    let prefix = &source.as_bytes()[..offset];
    let lines = prefix
        .iter()
        .enumerate()
        .filter(|&(i, byte)| {
            *byte == b'\r' || (*byte == b'\n' && (i == 0 || prefix[i - 1] != b'\r'))
        })
        .count() as u64;
    let range = error.location();
    let (start, end) = (range.start, range.end);
    if start.offset + 1 >= end.offset {
        format!(
            "Parser error at line {} column {}: {}",
            start.line + lines + 1,
            start.column + 1,
            error.message()
        )
    } else if start.line == end.line {
        format!(
            "Parser error at line {} between columns {} and {}: {}",
            start.line + lines + 1,
            start.column + 1,
            end.column + 1,
            error.message()
        )
    } else {
        format!(
            "Parser error between line {} column {} and line {} column {}: {}",
            start.line + lines + 1,
            start.column + 1,
            end.line + lines + 1,
            end.column + 1,
            error.message()
        )
    }
}

#[cfg(feature = "parallel")]
#[derive(Default)]
struct ParsedTotals {
    bytes: usize,
    largest: usize,
    facts: usize,
    groups: usize,
    named: usize,
}

#[cfg(feature = "parallel")]
fn parsed_totals(
    chunks: &[(usize, crate::nt::QuadChunk)],
) -> Result<(ParsedTotals, GroupIndex), LoadError> {
    let mut totals = ParsedTotals::default();
    let mut index = HashMap::new();
    for (_, chunk) in chunks {
        for (name, dict, rows) in &chunk.buckets {
            if rows.is_empty() {
                continue;
            }
            let term = name.as_ref().map(crate::nt::GraphKey::to_term);
            let name_size = match &term {
                Some(Term::NamedNode(n)) => {
                    crate::meter::TERM_NODE_BYTES.saturating_add(n.as_str().len())
                }
                Some(Term::BlankNode(n)) => {
                    crate::meter::TERM_NODE_BYTES.saturating_add(n.as_str().len())
                }
                _ => 0,
            };
            index.insert(term, usize::MAX);
            totals.largest = totals.largest.max(name_size);
            // Raw rows retain source occurrences, including cross-chunk duplicates.
            for row in rows {
                totals.facts = totals.facts.saturating_add(1);
                totals.bytes = totals.bytes.saturating_add(name_size);
                for &id in row {
                    let size = crate::meter::stored_term_size(dict, id)?;
                    totals.largest = totals.largest.max(size);
                    totals.bytes = totals.bytes.saturating_add(size);
                }
            }
        }
    }
    totals.groups = index.len();
    totals.named = index.keys().filter(|key| key.is_some()).count();
    Ok((totals, index))
}

#[cfg(feature = "parallel")]
fn admit_parsed(
    totals: &ParsedTotals,
    complete: bool,
    ledger: &mut Ledger,
) -> Result<(), LoadError> {
    ledger.charge_term_batch(totals.bytes, totals.largest)?;
    ledger.charge(Dim::Facts, totals.facts)?;
    ledger.charge(
        Dim::Nodes,
        totals
            .facts
            .saturating_add(totals.groups)
            .saturating_add(if complete { totals.named } else { 0 }),
    )?;
    Ok(())
}

#[cfg(feature = "parallel")]
fn finish_parallel(
    text: &str,
    mut chunks: Vec<(usize, crate::nt::QuadChunk)>,
    ledger: &mut Ledger,
) -> Result<Graph, LoadError> {
    let error = chunks.iter().enumerate().find_map(|(i, (start, chunk))| {
        chunk.error.as_ref().map(|(offset, _)| (i, start + offset))
    });
    if let Some((i, _)) = error {
        chunks.truncate(i + 1);
    }
    let checkpoint = ledger.clone();
    let admitted = parsed_totals(&chunks).and_then(|(totals, index)| {
        admit_parsed(&totals, error.is_none(), ledger)?;
        Ok(index)
    });
    let mut index = match admitted {
        Ok(index) => index,
        Err(_) => {
            *ledger = checkpoint;
            drop(chunks);
            return load_serial(text, "nquads", None, true, ledger);
        }
    };
    if let Some((_, offset)) = error {
        // Only the incomplete statement and its suffix need the streaming parser.
        let offset = text.as_bytes()[..offset]
            .iter()
            .rposition(|b| matches!(b, b'\n' | b'\r'))
            .map_or(0, |i| i + 1);
        let (groups, complete_index) =
            load_serial_parts(text, offset, "nquads", None, true, ledger, index, None)?;
        index = complete_index;
        ledger.charge(Dim::Nodes, index.keys().filter(|key| key.is_some()).count())?;
        let buckets = groups
            .into_iter()
            .map(|(name, dict, rows)| {
                let key = match name {
                    Some(Term::NamedNode(n)) => Some(crate::nt::GraphKey::Iri(n.into_string())),
                    Some(Term::BlankNode(n)) => Some(crate::nt::GraphKey::Blank(n.into_string())),
                    _ => None,
                };
                (key, dict, rows)
            })
            .collect();
        chunks.push((
            offset,
            crate::nt::QuadChunk {
                buckets,
                error: None,
            },
        ));
    }
    drop(index);
    Ok(Graph::from_nquads_chunks(
        chunks.into_iter().map(|(_, chunk)| chunk.buckets),
    ))
}

#[cfg(all(test, feature = "parallel"))]
pub(crate) fn note_parallel_dataset_parse() {
    LOAD_PATHS.with(|paths| {
        let (serial, parallel) = paths.get();
        paths.set((serial, parallel + 1));
    });
}

#[cfg(test)]
std::thread_local! {
    static STREAMED_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static LOAD_PATHS: std::cell::Cell<(usize,usize)> = const { std::cell::Cell::new((0,0)) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meter::Limits;

    fn snapshot(graph: &Graph) -> Vec<String> {
        let mut rows: Vec<_> = graph
            .iter_ids()
            .map(|row| format!("{:?}", row.map(|id| graph.dict().term(id))))
            .collect();
        for (name, part) in graph.named() {
            rows.extend(
                part.iter_ids()
                    .map(|row| format!("{:?} {name}", row.map(|id| part.dict().term(id)))),
            );
        }
        rows.sort();
        rows
    }

    #[cfg(feature = "jsonld")]
    #[test]
    fn json_ld_reads_as_in_the_ordinary_loader() {
        let doc = r#"{"@context":{"@version":1.1,"l":{"@id":"urn:l","@container":"@list"},
            "t":{"@id":"urn:t","@container":"@type"}},"@id":"s","l":[1,2.5,"x"],"t":{"urn:T":{"@id":"o"}},
            "urn:p":[{"@value":"y","@language":"EN-gb"},true,{"@id":"_:b"},{"@id":"_:not a label"}],
            "@graph":[{"@id":"_:b","urn:q":{"@id":"_:not a label"}}]}"#;
        let shape = |graph: &Graph| {
            let blank = |row: String| {
                let mut parts = row.split("BlankNode(");
                let first = parts.next().unwrap().to_string();
                parts.fold(first, |row, part| row + "_" + part.split_once(')').map_or("", |p| p.1))
            };
            let mut rows: Vec<_> = snapshot(graph).into_iter().map(blank).collect();
            rows.sort();
            rows
        };
        let ordinary = Graph::load_str_with_base(doc, "jsonld", "http://e/d").unwrap();
        let mut ledger = Ledger::new(Limits::default());
        let metered = Graph::load_metered_with_base(doc, "jsonld", "http://e/d", &mut ledger).unwrap();
        assert_eq!(shape(&metered), shape(&ordinary));
        assert_eq!(ledger.spent(Dim::Facts), ordinary.len());

        let doc = doc.replace("\"s\"", "\"urn:s\"").replace("\"o\"", "\"urn:o\"");
        let metered = Graph::load_metered(&doc, "jsonld", &mut Ledger::new(Limits::default())).unwrap();
        assert_eq!(metered.named().len(), 1);
        assert_eq!(metered.len(), Graph::load_dataset(&doc, "jsonld").unwrap().len());

        let error = |doc: &str| Graph::load_metered(doc, "jsonld", &mut Ledger::new(Limits::default())).err();
        let ordinary = Graph::load_dataset("{", "jsonld").err().unwrap();
        assert!(matches!(error("{"), Some(LoadError::Parse(e)) if e == ordinary));
        for facts in [0, 3] {
            let mut ledger = Ledger::new(Limits { facts, ..Limits::default() });
            let refused = Graph::load_metered(&doc, "jsonld", &mut ledger);
            assert!(matches!(refused, Err(LoadError::Ledger(e)) if e.dim == Dim::Facts));
            assert_eq!(ledger.spent(Dim::Facts), facts);
        }
    }

    #[test]
    fn a_shared_term_is_looked_up_once_in_each_dictionary() {
        let term = SharedTerm::new(oxrdf::NamedNode::new_unchecked("urn:x").into());
        assert_eq!(term.id_in(0, |_| NO_ID), NO_ID);
        assert_eq!(term.id_in(0, |_| 7), 7);
        assert_eq!(term.id_in(0, |_| unreachable!()), 7);
        assert_eq!(term.id_in(1, |_| 3), 3);
        assert_eq!(term.id_in(0, |_| 7), 7);
    }

    /// A long subject counts in the ledger for each of its facts, but takes no memory for each.
    #[cfg(feature = "jsonld")]
    #[test]
    fn json_ld_facts_share_their_subject() {
        let (long, n) = ("x".repeat(15_000), 1_000);
        let values = (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
        let doc = format!(r#"{{"@id":"urn:{long}","urn:p":[{values}]}}"#);
        let mut quads = 0;
        let read = crate::jsonld::for_each_quad(&doc, None, |_, _| -> Result<(), ()> {
            quads += 1;
            Ok(())
        });
        assert_eq!((read, quads), (Ok(Ok(())), n));

        let mut ledger = Ledger::new(Limits { bytes: 10 * long.len(), ..Limits::default() });
        let refused = Graph::load_metered(&doc, "jsonld", &mut ledger);
        assert!(matches!(refused, Err(LoadError::Ledger(e)) if e.dim == Dim::Bytes));
        assert!(ledger.spent(Dim::Facts) < 10);
    }

    #[cfg(feature = "parallel")]
    #[test]
    #[cfg_attr(miri, ignore = "`bulk_term_sizes_and_depth_refusals_match_streaming` loads as many rows")]
    fn dataset_loader_uses_the_existing_row_cutoff() {
        for (n, paths) in [(3071, (1, 0)), (3072, (0, 1))] {
            let source = (0..n)
                .map(|i| format!("<urn:s{i}> <urn:p> <urn:o> <urn:g> .\n"))
                .collect::<String>();
            LOAD_PATHS.with(|value| value.set((0, 0)));
            let mut bulk = Ledger::new(Limits::default());
            let graph = Graph::load_metered(&source, "nquads", &mut bulk).unwrap();
            LOAD_PATHS.with(|value| assert_eq!(value.get(), paths));
            let mut serial = Ledger::new(Limits::default());
            serial.charge(Dim::SourceBytes, source.len()).unwrap();
            serial.close_document();
            let reference = load_serial(&source, "nquads", None, true, &mut serial).unwrap();
            assert_eq!(snapshot(&graph), snapshot(&reference));
            // Both admission paths expose named graphs through the name lookup.
            let name = Term::NamedNode(oxrdf::NamedNode::new_unchecked("urn:g"));
            assert_eq!(graph.named_graph(&name).map(Graph::len), Some(n));
            for dim in [Dim::SourceBytes, Dim::Facts, Dim::Bytes, Dim::Nodes] {
                assert_eq!(bulk.spent(dim), serial.spent(dim), "{dim:?}");
            }
        }
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn source_refusal_precedes_parallel_dataset_parsing() {
        let source = (0..3200)
            .map(|i| format!("<urn:s{i}> <urn:p> <urn:o> <urn:g> .\n"))
            .collect::<String>();
        let limits = Limits {
            source_bytes: 0,
            ..Limits::default()
        };
        LOAD_PATHS.with(|paths| paths.set((0, 0)));
        let result = Graph::load_metered(&source, "nquads", &mut Ledger::new(limits));
        assert!(matches!(result,Err(LoadError::Ledger(error)) if error.dim==Dim::SourceBytes));
        LOAD_PATHS.with(|paths| assert_eq!(paths.get(), (0, 0)));
    }

    #[cfg(feature = "parallel")]
    #[test]
    #[cfg_attr(miri, ignore = "`bulk_term_sizes_and_depth_refusals_match_streaming` loads as many rows")]
    fn parallel_admission_keeps_streaming_boundaries_and_duplicates() {
        for duplicates in [false, true] {
            let source = (0..3200)
                .map(|i| {
                    format!(
                        "<urn:s{}> <urn:p> <urn:o> <urn:g> .\n",
                        if duplicates { i % 3 } else { i }
                    )
                })
                .collect::<String>();
            let mut reference = Ledger::new(Limits::default());
            reference.close_document();
            load_serial(&source, "nquads", None, true, &mut reference).unwrap();
            let mut unrestricted = Ledger::new(Limits::default());
            Graph::load_metered(&source, "nquads", &mut unrestricted).unwrap();
            for dim in [Dim::Facts, Dim::Bytes, Dim::Nodes] {
                assert_eq!(unrestricted.spent(dim), reference.spent(dim));
            }
            for dim in [Dim::Facts, Dim::Bytes, Dim::Nodes] {
                for extra in [0, 1] {
                    let cap = reference.spent(dim) - extra;
                    let mut limits = Limits::default();
                    match dim {
                        Dim::Facts => limits.facts = cap,
                        Dim::Bytes => limits.bytes = cap,
                        _ => limits.nodes = cap,
                    }
                    let mut actual = Ledger::new(limits);
                    let mut serial = Ledger::new(limits);
                    serial.charge(Dim::SourceBytes, source.len()).unwrap();
                    serial.close_document();
                    let expected = load_serial(&source, "nquads", None, true, &mut serial);
                    let got = Graph::load_metered(&source, "nquads", &mut actual);
                    assert_eq!(
                        got.as_ref().map(snapshot).map_err(ToString::to_string),
                        expected.as_ref().map(snapshot).map_err(ToString::to_string)
                    );
                    for dim in [Dim::SourceBytes, Dim::Facts, Dim::Bytes, Dim::Nodes] {
                        assert_eq!(actual.spent(dim), serial.spent(dim));
                    }
                }
            }
        }
    }

    #[cfg(feature = "parallel")]
    #[test]
    #[cfg_attr(miri, ignore = "`bulk_term_sizes_and_depth_refusals_match_streaming` loads as many rows")]
    fn parallel_occurrences_and_error_suffix_match_streaming_without_reparse() {
        for newline in ["\n", "\r\n", "\r"] {
            let prefix = (0..3200)
                .map(|i| {
                    format!(
                        "<urn:s{}> <urn:p> \"bonjour\"@fr <urn:g{}> .{newline}",
                        i % 11,
                        i % 3
                    )
                })
                .collect::<String>();
            for tail in [
                "",
                "invalid N-Quads",
                "<urn:s> <urn:p> \"unterminated",
                "<urn:s> <urn:p> <urn:o> . trailing",
                "  <urn:s> <urn:p> \"🦀\" <urn:g> !",
                "<urn:a> <urn:p> <urn:o> . <urn:b> <urn:p> <urn:o> .",
            ] {
                let source = format!("{prefix}{tail}");
                let mut actual = Ledger::new(Limits::default());
                actual.charge(Dim::Bytes, 7).unwrap();
                actual.charge(Dim::Facts, 2).unwrap();
                actual.charge(Dim::Nodes, 3).unwrap();
                let mut serial = actual.clone();
                serial.charge(Dim::SourceBytes, source.len()).unwrap();
                serial.close_document();
                let expected = load_serial(&source, "nquads", None, true, &mut serial);
                LOAD_PATHS.with(|paths| paths.set((0, 0)));
                STREAMED_BYTES.with(|bytes| bytes.set(0));
                let got = Graph::load_metered(&source, "nquads", &mut actual);
                assert_eq!(
                    got.as_ref().map(snapshot).map_err(ToString::to_string),
                    expected.as_ref().map(snapshot).map_err(ToString::to_string),
                    "{newline:?}: {tail}"
                );
                LOAD_PATHS.with(|paths| assert_eq!(paths.get(), (0, 1)));
                STREAMED_BYTES
                    .with(|bytes| assert!(bytes.get() <= tail.len(), "prefix was parsed again"));
                for dim in [
                    Dim::SourceBytes,
                    Dim::Bytes,
                    Dim::Facts,
                    Dim::Nodes,
                    Dim::DocumentBytes,
                ] {
                    assert_eq!(actual.spent(dim), serial.spent(dim), "{dim:?}: {tail}");
                }
            }
        }
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn acceptance_matches_the_ordinary_loaders_on_both_sides_of_the_cutoff() {
        let row = |i: usize| format!("<urn:s{i}> <urn:p> <urn:o{}> <urn:g{}> .", i % 7, i % 3);
        // With `iri-fast` the ordinary loader refuses these IRIs too.
        #[cfg(not(feature = "iri-fast"))]
        let native_only = [
            "<http://ex/%zz> <urn:p> <urn:o> <urn:g1> .",
            "<urn:s> <urn:p> <http://[::1]x/> <http://ex/%zz> .",
            "<urn:s> <http://ex/%zz> _:b _:g .",
            "VERSION \"1.2\"",
        ];
        #[cfg(feature = "iri-fast")]
        let native_only = ["<urn:s> <urn:p> _:a..b <urn:g1> .", "VERSION \"1.2\""];
        // Under Miri, `bulk_term_sizes_and_depth_refusals_match_streaming` covers the parallel side.
        let sizes: &[usize] = if cfg!(miri) { &[4] } else { &[4, 3200] };
        for &n in sizes {
            for newline in ["\n", "\r\n", "\r"] {
                let mut lines: Vec<_> = (0..n).map(row).collect();
                for (i, line) in native_only.iter().enumerate() {
                    lines.insert(i * n / 4 + i, (*line).to_owned());
                }
                let source = lines.join(newline);
                let expected = Graph::load_dataset(&source, "nquads").unwrap();
                LOAD_PATHS.with(|paths| paths.set((0, 0)));
                let mut actual = Ledger::new(Limits::default());
                let got = Graph::load_metered(&source, "nquads", &mut actual).unwrap();
                assert_eq!(snapshot(&got), snapshot(&expected), "{n} rows, {newline:?}");
                let paths = if n == 4 { (1, 0) } else { (0, 1) };
                LOAD_PATHS.with(|value| assert_eq!(value.get(), paths));
                let mut serial = Ledger::new(Limits::default());
                serial.charge(Dim::SourceBytes, source.len()).unwrap();
                serial.close_document();
                load_serial(&source, "nquads", None, true, &mut serial).unwrap();
                for dim in [Dim::SourceBytes, Dim::Facts, Dim::Bytes, Dim::Nodes] {
                    assert_eq!(actual.spent(dim), serial.spent(dim), "{dim:?}");
                }
            }
            // An unfinished statement is never dropped in favour of the line that follows,
            // and a syntax error after a retried line keeps its document position.
            let prefix = (0..n).map(|i| row(i) + "\n").collect::<String>();
            for tail in [
                "<urn:s> <urn:p>\n<http://ex/%zz> <urn:p> <urn:o> .\n",
                // `iri-fast` refuses the IRI itself.
                #[cfg(not(feature = "iri-fast"))]
                "<http://ex/%zz> <urn:p> <urn:o> .\ninvalid\n<urn:s> <urn:p> <urn:o> .\n",
                "<urn:s> <urn:p> _:a..b .\ninvalid\n<urn:s> <urn:p> <urn:o> .\n",
                "<http://ex/%zz> <urn:p> <urn:o> . trailing\n",
            ] {
                let source = format!("{prefix}{tail}");
                assert!(Graph::load_dataset(&source, "nquads").is_err(), "{tail}");
                let load = |load: fn(&str, &mut Ledger) -> Result<Graph, LoadError>| {
                    let error = load(&source, &mut Ledger::new(Limits::default()));
                    let error = error.err().expect(tail);
                    assert!(matches!(error, LoadError::Parse(_)), "{tail}");
                    error.to_string()
                };
                let error = load(|text, ledger| Graph::load_metered(text, "nquads", ledger));
                let serial = load(|text, ledger| {
                    ledger.close_document();
                    load_serial(text, "nquads", None, true, ledger)
                });
                assert_eq!(error, serial, "{tail}");
                if tail.contains("invalid") {
                    assert!(error.contains(&format!("line {} ", n + 2)), "{error}");
                }
            }
        }
        let base = "https://pod.ex/x";
        for source in [
            "<urn:s> <urn:p> <urn:o> .\n<http://ex/%zz> <urn:p> <http://[::1]x/> .\n<urn:t> <urn:p> 'v' .",
            "<http://ex/%zz> <urn:p> \"v\" .\n<http://ex/%zz> <urn:p> \"v\" .\n",
            "<http://ex/%zz> <urn:p> <urn:o> <urn:g> .\n",
        ] {
            let mut ledger = Ledger::new(Limits::default());
            let got = Graph::load_metered_with_base(source, "ntriples", base, &mut ledger);
            let expected = Graph::load_str_with_base(source, "ntriples", base);
            assert_eq!(got.ok().map(|g| snapshot(&g)), expected.ok().map(|g| snapshot(&g)));
        }
    }

    /// Every ordered pair of these lines, under each line ending, loads or fails as the
    /// ordinary loader does and yields the same graph, whichever admission path runs and
    /// wherever the parser chunks fall.
    #[cfg(feature = "parallel")]
    #[test]
    fn line_formats_accept_exactly_what_the_ordinary_loader_accepts() {
        let lines = [
            "",
            " \t",
            "# comment",
            "<urn:s> <urn:p> <urn:o> .",
            "<urn:s> <urn:p> <urn:o> <urn:g> . # comment",
            "_:b<urn:p>_:b.",
            // Accepted by the ordinary grammar only.
            "<http://ex/%zz> <urn:p> <urn:o> .",
            "<urn:s> <urn:p> <<( <urn:a> <urn:b> <http://ex/%zz> )>> .",
            "VERSION \"1.2\"",
            "\tVERSION \"1.2\" # comment",
            // The streaming parser ends these labels early and reports the shorter term.
            "<urn:s> <urn:p> _:a..b .",
            "<urn:s> <urn:p> <urn:o> _:a..b.",
            // Refused by both.
            "\u{feff}<urn:s> <urn:p> <urn:o> .",
            "\u{feff}",
            "\u{feff}<http://ex/%zz> <urn:p> <urn:o> .",
            "VERSION 1.2",
            "VERSION \"1.2\" <urn:s> <urn:p> <urn:o> .",
            "<urn:s> <urn:p>",
            "<http://ex/%zz> <urn:p>",
            "<urn:o> .",
            "<urn:s> <urn:p> \"open",
            "close\" .",
            "<urn:s> <urn:p> <urn:o>",
            "<urn:s> <urn:p> <urn:o> . <http://ex/%zz> <urn:p> <urn:o> .",
            "<http://ex/%zz> <urn:p> <urn:o> . <urn:s> <urn:p> <urn:o> .",
            "<rel> <urn:p> <urn:o> .",
            "\"v\" <urn:p> <urn:o> .",
        ];
        let rows = |graph: Result<Graph, String>| graph.ok().map(|graph| snapshot(&graph));
        let mut accepted = 0;
        for (first, second) in lines
            .iter()
            .flat_map(|first| lines.iter().map(move |second| (first, second)))
            // Under Miri, each step moves the first line by two and the second by one, so the
            // second lines come from the start of the list, where the accepted ones are.
            .step_by(if cfg!(miri) { 2 * lines.len() + 1 } else { 1 })
        {
            for newline in ["\n", "\r\n", "\r"] {
                let source = format!("{first}{newline}{second}{newline}<urn:z> <urn:p> <urn:o> .");
                for format in ["ntriples", "nquads"] {
                    let expected = rows(Graph::load_dataset(&source, format));
                    accepted += usize::from(expected.is_some());
                    let mut serial = Ledger::new(Limits::default());
                    let got = Graph::load_metered(&source, format, &mut serial);
                    assert_eq!(
                        rows(got.map_err(|e| e.to_string())),
                        expected,
                        "{format}: {source:?}"
                    );
                    if format == "ntriples" {
                        let mut ledger = Ledger::new(Limits::default());
                        let got = Graph::load_metered_with_base(
                            &source,
                            format,
                            "https://pod.ex/x",
                            &mut ledger,
                        );
                        assert_eq!(rows(got.map_err(|e| e.to_string())), expected, "{source:?}");
                        continue;
                    }
                    for target in 1..=4 {
                        let mut ledger = Ledger::new(Limits::default());
                        ledger.charge(Dim::SourceBytes, source.len()).unwrap();
                        ledger.close_document();
                        let chunks = Graph::parse_nquads_chunks_report(source.as_bytes(), target);
                        let got = finish_parallel(&source, chunks, &mut ledger);
                        assert_eq!(
                            rows(got.map_err(|e| e.to_string())),
                            expected,
                            "{target} chunks: {source:?}"
                        );
                        if expected.is_some() {
                            for dim in [Dim::SourceBytes, Dim::Facts, Dim::Bytes, Dim::Nodes] {
                                assert_eq!(ledger.spent(dim), serial.spent(dim), "{source:?}");
                            }
                        }
                    }
                }
            }
        }
        assert!(accepted > 0);
    }

    /// A syntax error after a retried line is reported where it would be had the streaming
    /// parser read that line itself.
    #[test]
    fn errors_after_a_retried_line_keep_their_position() {
        for newline in ["\n", "\r\n", "\r"] {
            let [retried, streamed] = ["VERSION \"1.2\"", "#ERSION \"1.2\""].map(|line| {
                let source = format!("{line}{newline}{line}{newline}<urn:s> <urn:p> !");
                Graph::load_metered(&source, "ntriples", &mut Ledger::new(Limits::default()))
                    .err()
                    .unwrap()
                    .to_string()
            });
            assert_eq!(retried, streamed, "{newline:?}");
        }
    }

    #[test]
    fn retried_lines_are_charged_before_they_are_retained() {
        for retried in [
            // Only the ordinary loader accepts this IRI, and with `iri-fast` it does not either.
            #[cfg(not(feature = "iri-fast"))]
            "<http://ex/%zz> <urn:p> <urn:o> .",
            "<urn:s> <urn:p> _:a..b .",
        ] {
            let source = format!("<urn:s> <urn:p> <urn:o> .\n{retried}\n");
            for facts in [1, 2] {
                let mut ledger = Ledger::new(Limits {
                    facts,
                    ..Limits::default()
                });
                let got = Graph::load_metered(&source, "ntriples", &mut ledger);
                assert_eq!(got.is_ok(), facts == 2, "{retried}");
                assert_eq!(ledger.spent(Dim::Facts), facts, "{retried}");
            }
        }
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn bulk_refusal_after_precheck_restores_streaming_error_and_spent_work() {
        let source = (0..3200)
            .map(|i| format!("<urn:s{i}> <urn:p> <urn:o> <urn:g> .\n"))
            .collect::<String>();
        let mut actual = Ledger::new(Limits::default());
        actual.charge(Dim::GeneratedBytes, 17).unwrap();
        actual.charge(Dim::SourceBytes, source.len()).unwrap();
        actual.close_document();
        assert!(parallel_budget_covers(&source, &actual));
        let chunks = Graph::parse_nquads_chunks_report(source.as_bytes(), 4);
        // A later phase tightens a limit after the source pre-check.
        actual.cap_remaining(Limits {
            nodes: 2,
            ..Limits::default()
        });
        let (totals, _) = parsed_totals(&chunks).unwrap();
        let refused = admit_parsed(&totals, true, &mut actual.clone());
        assert!(matches!(refused, Err(LoadError::Ledger(error)) if error.dim == Dim::Nodes));
        let mut serial = actual.clone();
        let expected = load_serial(&source, "nquads", None, true, &mut serial)
            .err()
            .unwrap();
        let got = finish_parallel(&source, chunks, &mut actual).err().unwrap();
        assert_eq!(got.to_string(), expected.to_string());
        for dim in [
            Dim::SourceBytes,
            Dim::Bytes,
            Dim::DocumentBytes,
            Dim::TermBytes,
            Dim::Facts,
            Dim::Nodes,
            Dim::Depth,
            Dim::QueryRows,
            Dim::JoinRows,
            Dim::ClosureFacts,
            Dim::TermDepth,
            Dim::Alloc,
            Dim::Deadline,
            Dim::GeneratedBytes,
        ] {
            assert_eq!(actual.spent(dim), serial.spent(dim), "{dim:?}");
        }
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn bulk_term_sizes_and_depth_refusals_match_streaming() {
        // Under Miri, as many rows but few distinct ones.
        let subjects = if cfg!(miri) { 7 } else { 3200 };
        let prefix = (0..3200)
            .map(|i| format!("<urn:s{}> <urn:p> <urn:o> <urn:g> .\n", i % subjects))
            .collect::<String>();
        for depth in [3, 65].into_iter().take(if cfg!(miri) { 1 } else { 2 }) {
            let mut object = "\"bonjour\"@fr".to_owned();
            for _ in 0..depth {
                object = format!("<<( <urn:a> <urn:b> {object} )>>");
            }
            let source=format!("{prefix}<urn:quoted> <urn:p> {object} <urn:g> .\n<urn:number> <urn:p> \"0\"^^<http://www.w3.org/2001/XMLSchema#integer> <urn:g> .\n");
            let mut actual = Ledger::new(Limits::default());
            let mut serial = Ledger::new(Limits::default());
            serial.charge(Dim::SourceBytes, source.len()).unwrap();
            serial.close_document();
            let expected = load_serial(&source, "nquads", None, true, &mut serial);
            let got = Graph::load_metered(&source, "nquads", &mut actual);
            assert_eq!(
                got.as_ref().map(snapshot).map_err(ToString::to_string),
                expected.as_ref().map(snapshot).map_err(ToString::to_string)
            );
            if depth == 65 {
                assert!(matches!(got,Err(LoadError::Ledger(error)) if error.dim==Dim::TermDepth));
            } else {
                assert!(got.is_ok());
            }
            for dim in [Dim::SourceBytes, Dim::Facts, Dim::Bytes, Dim::Nodes] {
                assert_eq!(actual.spent(dim), serial.spent(dim));
            }
        }
    }

    #[test]
    fn metered_load_preserves_dataset_and_folded_base_semantics() {
        for (source, format) in [
            (
                "<urn:s> <urn:p> <urn:o> <urn:g> .\n<urn:d> <urn:p> \"v\" .",
                "nquads",
            ),
            (
                "<urn:g> { <urn:s> <urn:p> <urn:o> } <urn:d> <urn:p> \"v\" .",
                "trig",
            ),
            ("<urn:s> <urn:p> \"v\" .", "ntriples"),
            ("@prefix e: <urn:> . e:s e:p \"v\" .", "turtle"),
        ] {
            let graph =
                Graph::load_metered(source, format, &mut Ledger::new(Limits::default())).unwrap();
            assert_eq!(
                snapshot(&graph),
                snapshot(&Graph::load_dataset(source, format).unwrap())
            );
            let mut projection_work = Ledger::new(Limits::default());
            let projection = graph.union_metered(&mut projection_work).unwrap();
            assert_eq!(projection_work.spent(crate::meter::Dim::SourceBytes), 0);
            assert_eq!(projection_work.spent(crate::meter::Dim::Facts), 0);
            let mut refused = Ledger::new(Limits {
                facts: 0,
                ..Limits::default()
            });
            assert!(graph.union_metered(&mut refused).is_ok());
            assert_eq!(
                snapshot(&projection),
                snapshot(&Graph::load_str(source, format).unwrap())
            );
            let graph = Graph::load_metered_with_base(
                source,
                format,
                "https://pod.ex/x",
                &mut Ledger::new(Limits::default()),
            )
            .unwrap();
            assert_eq!(
                snapshot(&graph),
                snapshot(&Graph::load_str_with_base(source, format, "https://pod.ex/x").unwrap())
            );
        }
        let graph = Graph::load_metered_with_base(
            "<#s> <urn:p> <relative> .",
            "ttl",
            "https://pod.ex/x",
            &mut Ledger::new(Limits::default()),
        )
        .unwrap();
        assert_eq!(
            snapshot(&graph),
            snapshot(
                &Graph::load_str_with_base("<#s> <urn:p> <relative> .", "ttl", "https://pod.ex/x")
                    .unwrap()
            )
        );
    }

    /// The parsers would overflow the stack, or expand the entity, before the ledger sees a term.
    #[cfg(feature = "untrusted-rdf")]
    #[test]
    fn documents_past_a_limit_are_refused_before_parsing() {
        let refuse = |text: &str, format: &str| {
            let mut ledger = Ledger::new(Limits::default());
            match Graph::load_metered(text, format, &mut ledger) {
                Err(LoadError::Parse(error)) => assert!(crate::untrusted::is_limit(&error), "{format}: {error}"),
                other => panic!("{format}: {:?}", other.map(|graph| graph.len())),
            }
            let mut ledger = Ledger::new(Limits::default());
            ledger.open_document();
            assert!(Graph::load_metered_with_base(text, format, "http://ex/", &mut ledger).is_err());
        };
        let nested = format!("{}<http://ex/o>{} .", "<http://ex/s> <http://ex/p> <<( ".repeat(20_000) + "<http://ex/s> <http://ex/p> ", " )>>".repeat(20_000));
        for format in ["ntriples", "nquads", "turtle", "trig"] {
            refuse(&nested, format);
        }
        #[cfg(feature = "jsonld")]
        refuse(&format!("{}1{}", "{\"http://ex/p\":".repeat(20_000), "}".repeat(20_000)), "jsonld");
        #[cfg(feature = "rdfxml")]
        refuse(
            &format!(
                "<!DOCTYPE r [<!ENTITY a \"{}\"><!ENTITY b \"{}\">]><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\" xmlns:e=\"http://ex/\"><rdf:Description e:p=\"{}\"/></rdf:RDF>",
                "x".repeat(1_000), "&a;".repeat(1_000), "&b;".repeat(1_000)
            ),
            "rdfxml",
        );
    }

    /// A document whose terms have to be counted is still charged as it is read.
    #[cfg(feature = "untrusted-rdf")]
    #[test]
    fn counting_terms_does_not_put_a_later_error_before_a_ledger_refusal() {
        let limits = Limits {
            facts: 1,
            ..Limits::default()
        };
        let annotated = "<urn:s> <urn:p> 1 {| <urn:q> 2 |} . <urn:s> <urn:p> 3 .\ninvalid";
        let long = format!(
            "@prefix q: <urn:{}> . q:s <urn:p> {} 3 .",
            "x".repeat(20_000),
            "1, 2, ".repeat(10_000)
        );
        for format in ["turtle", "trig"] {
            for text in [annotated, &long] {
                let load = |limits| Graph::load_metered(text, format, &mut Ledger::new(limits));
                let refused = load(limits).err().unwrap();
                assert!(matches!(refused, LoadError::Ledger(e) if e.dim == Dim::Facts));
                assert!(matches!(load(Limits::default()), Err(LoadError::Parse(_))));
            }
            let mut ledger = Ledger::new(Limits::default());
            match Graph::load_metered(&long, format, &mut ledger) {
                Err(LoadError::Parse(e)) => assert!(crate::untrusted::is_limit(&e), "{e}"),
                _ => panic!("{format}"),
            }
        }
    }

    /// The parser yields these one at a time, each with the whole namespace.
    #[cfg(feature = "rdfxml")]
    #[test]
    fn rdfxml_that_expands_as_it_is_read_is_refused() {
        let load = |namespace: &str| {
            let text = format!(
                "<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\" xmlns:x=\"u:{namespace}\">{}</rdf:RDF>",
                "<rdf:Description><x:p>1</x:p></rdf:Description>".repeat(5_000)
            );
            Graph::load_metered(&text, "rdfxml", &mut Ledger::new(Limits::default()))
        };
        assert_eq!(load("x").unwrap().len(), 5_000);
        match load(&"x".repeat(20_000)) {
            Err(LoadError::Parse(e)) => assert_eq!(e, sparq_jsonld::rdf_text::EXPANDS_TOO_FAR),
            _ => panic!("the namespace is repeated 5,000 times"),
        }
    }

    #[test]
    fn metered_load_refuses_source_and_facts_before_later_syntax() {
        for (source, bytes, facts, dimension) in [
            ("invalid", 0, usize::MAX, Dim::SourceBytes),
            (
                "<urn:s> <urn:p> <urn:o> .\ninvalid",
                usize::MAX,
                0,
                Dim::Facts,
            ),
        ] {
            let limits = Limits {
                source_bytes: bytes,
                facts,
                ..Limits::default()
            };
            let error = Graph::load_metered(source, "nquads", &mut Ledger::new(limits))
                .err()
                .unwrap();
            assert!(matches!(error, LoadError::Ledger(e) if e.dim == dimension));
        }
        let error = Graph::load_metered("invalid", "nquads", &mut Ledger::new(Limits::default()))
            .err()
            .unwrap();
        assert!(matches!(error, LoadError::Parse(_)));
    }
}
