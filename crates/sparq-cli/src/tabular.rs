//! (sq-lsp7k.8, epic sq-lsp7k) MATERIALIZING tabular→RDF import — the `tabular`
//! subcommand: the **direct mapping** of CSV and SQLite files + the **R2RML materializing
//! subset** over the same files + **RML**, which adds JSON files. sparq's counter-story to SQL
//! virtualization platforms is *import fast, reload fast*:
//! CSV rows stream through a first-party RFC-4180 reader, are mapped row-by-row to N-Triples
//! chunks, and feed the existing parallel N-Triples ingest (`Graph::load_reader_parallel`) —
//! no whole-file buffering at any stage, and `.csv.gz`/`.csv.zst`/`.csv.bz2` reuse
//! `open_reader`'s transparent streaming decompression.
//!
//! **Direct mapping** (W3C Direct Mapping flavor, IRI rows instead of blank nodes):
//! - table name = the file stem (`people.csv.gz` → `people`), percent-encoded where needed;
//! - subject   = the `--template` IRI template (`{col}` + `{_row}` placeholders; default
//!   `<base><table>/row/{_row}`, `{_row}` = 1-based data-row number);
//! - predicate = `<base><table>#<column>`;
//! - object    = the cell as a literal, with datatype inference (`xsd:integer` / `xsd:decimal`
//!   / `xsd:double` / `xsd:boolean`, else a plain string; `--no-infer` keeps everything a
//!   plain string). An EMPTY cell is NULL: no triple.
//! - each row gets `rdf:type <base><table>` (override with `--class <iri>`, drop with
//!   `--class none`).
//!
//! An SQLite file has types and keys of its own, so its direct mapping differs: see `sqlite.rs`.
//! That module needs the feature `tabular-sqlite`.
//!
//! **R2RML subset** (`--mapping <r2rml.ttl>`): logical tables are CSV files bound by
//! `rr:tableName` = file stem (or an explicit `name=path` positional), and the tables, views and
//! queries (`rr:sqlQuery`) of an SQLite file. Supported:
//! `rr:logicalTable`/`rr:tableName`, `rr:subjectMap`/`rr:subject`, `rr:class`,
//! `rr:predicateObjectMap`, `rr:predicateMap`/`rr:predicate`, `rr:objectMap`/`rr:object`,
//! `rr:template` (IRI-safe percent-encoding of substituted values in IRI maps),
//! `rr:column`, `rr:constant`, `rr:termType` (IRI/Literal/BlankNode), `rr:datatype`,
//! `rr:language`, plus — (sq-u1z86) — **cross-CSV joins**
//! (`rr:parentTriplesMap` + `rr:joinCondition`/`rr:child`/`rr:parent`) and **named-graph
//! output** (`rr:graphMap`/`rr:graph`). Everything else in the `rr:` namespace — notably
//! `rr:inverseExpression` — is a LOUD error (fail-closed), never a silent skip. An empty CSV
//! cell is NULL per R2RML: the term map generates no term
//! and the triple (or the whole row, for a subject map) is skipped. Column-valued literals
//! stay plain strings (CSV's natural datatype) unless the mapping says
//! `rr:datatype`/`rr:language` — datatype inference is a direct-mapping convenience only,
//! never applied to R2RML output.
//!
//! **RML** (`--mapping` too): a triples map with an `rml:logicalSource` instead of an
//! `rr:logicalTable` reads a JSON, CSV or SQLite file, with the terms of the current vocabulary
//! (`http://w3id.org/rml/`) or of the first one (`http://semweb.mmlab.be/ns/rml#` next to `rr:`).
//! Both map onto the same compiled form as R2RML, so everything here holds for them. What RML
//! adds: a reference gives any number of values, and a term map then gives a term for each (a
//! template for each combination); JSON values have a natural datatype; and
//! `rml:languageMap`/`rml:datatypeMap`/`rml:childMap`/`rml:parentMap`/`rml:baseIRI`. See [`json`]
//! for how files are read. A mapping only names files: it never opens one that is not an argument.
//!
//! **Joins** (`rr:parentTriplesMap`): a referencing object map is executed as a KEYED HASH
//! JOIN, not a nested scan — the parent CSV is pre-scanned ONCE into a
//! `join-key tuple → parent subjects` index, then the child table streams past it as usual.
//! Honest cost: the index is the one part of the pipeline that is NOT constant-memory (it
//! holds one key tuple + subject IRI per parent row); the child side still streams. SQL join
//! semantics on NULL: an empty join cell on either side matches nothing. Without an
//! `rr:joinCondition`, the parent's subject map applies to the child's own row (R2RML §8.1);
//! that is a loud error unless both read the same source.
//!
//! **Named graphs** (`rr:graphMap`/`rr:graph`): a graph map on the subject map scopes that
//! triples map's class + predicate-object triples; a graph map on a predicate-object map
//! scopes just its own; the two sets UNION, and an empty set (or the `rr:defaultGraph`
//! constant) means the default graph. The moment a mapping uses ANY graph map the emitter
//! switches from N-Triples to **N-Quads** and the load path becomes a DATASET load
//! (`Graph::load_dataset`, which preserves named graphs so `GRAPH ?g { … }` works). Honest
//! cost: that dataset load is whole-document, so the quad path buffers the generated
//! N-Quads in memory — `--out` still streams. A mapping with NO graph map keeps the
//! unchanged streaming N-Triples fast path (`load_reader_parallel`).
//!
//! **Row provenance** (`--row-provenance`, both modes): every generated subject also gets
//! `prov:wasDerivedFrom <base><table>/row/{_row}>` — the SAME row IRI the direct mapping's
//! default subject template produces, so a custom-template or R2RML subject stays linked to
//! the exact source row. Emitted into the row's graph(s), so it follows `rr:graphMap`. For a
//! table of an SQLite file it is the IRI that the direct mapping gives the row.
//!
//! SQL-connection R2RML (queries on a live database, virtualization — a deliberate non-goal; sparq's counter-story is
//! materializing import) and a GUI import wizard are explicitly OUT of scope (follow-ons
//! live in the bead tree under epic sq-lsp7k / sq-ixc3).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::time::Instant;

mod json;
#[cfg(feature = "tabular-sqlite")]
mod sqlite;
#[cfg(not(feature = "tabular-sqlite"))]
#[path = "tabular/no_sqlite.rs"]
mod sqlite;

const RR: &str = "http://www.w3.org/ns/r2rml#";
/// The two vocabularies of RML: the current one, and the first one, which extends R2RML terms.
const RML: &str = "http://w3id.org/rml/";
const RML_V1: &str = "http://semweb.mmlab.be/ns/rml#";
/// Names of reference formulations in mappings for the first version of RML.
const QL: &str = "http://semweb.mmlab.be/ns/ql#";
/// `rdf:type`, pre-serialised as an N-Triples predicate — the class statement is emitted per
/// ROW, so its fixed terms are built once here, never per row.
const RDF_TYPE_NT: &str = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";
const XSD_STRING: &str = "http://www.w3.org/2001/XMLSchema#string";
const XSD_INTEGER: &str = "http://www.w3.org/2001/XMLSchema#integer";
const XSD_DOUBLE: &str = "http://www.w3.org/2001/XMLSchema#double";
const XSD_BOOLEAN: &str = "http://www.w3.org/2001/XMLSchema#boolean";
/// The R2RML constant naming the default graph — a MEMBER of the graph set like any other
/// (next to a second graph map it adds the default graph, it does not cancel it).
const RR_DEFAULT_GRAPH: &str = "http://www.w3.org/ns/r2rml#defaultGraph";
/// Row-provenance predicate (`--row-provenance`) — W3C PROV-O, no invented vocabulary.
const PROV_WAS_DERIVED_FROM: &str = "http://www.w3.org/ns/prov#wasDerivedFrom";
/// Most bytes of statements that one record may generate. A few lists in one JSON record can
/// multiply to far more than the file holds.
const MAX_RECORD_OUTPUT: usize = 1 << 30;

// ---------------------------------------------------------------------------------------------
// Records
// ---------------------------------------------------------------------------------------------

/// One value that a reference gives for a record.
#[derive(Clone, Debug, PartialEq)]
struct Value {
    /// The value as the source writes it, for templates, joins and explicit datatypes.
    text: String,
    /// The natural datatype of the value and its canonical form. `None` is a plain string.
    typed: Option<(&'static str, String)>,
}

impl Value {
    fn plain(text: String) -> Value {
        Value { text, typed: None }
    }

    fn typed(text: String, datatype: &'static str) -> Value {
        Value { typed: Some((datatype, text.clone())), text }
    }
}

/// One record of a source, with a column per reference that the mapping uses.
#[derive(Clone, Debug)]
enum Record {
    /// A CSV row. An empty cell is NULL.
    Text(Vec<String>),
    /// Any number of values per column. None at all is NULL.
    Values(Vec<Vec<Value>>),
}

impl Record {
    fn width(&self) -> usize {
        match self {
            Record::Text(cells) => cells.len(),
            Record::Values(columns) => columns.len(),
        }
    }

    /// How many values column `i` has.
    fn count(&self, i: usize) -> usize {
        match self {
            Record::Text(cells) => usize::from(!cells[i].is_empty()),
            Record::Values(columns) => columns[i].len(),
        }
    }

    /// The text of value `k` of column `i`.
    fn text(&self, i: usize, k: usize) -> &str {
        match self {
            Record::Text(cells) => &cells[i],
            Record::Values(columns) => &columns[i][k].text,
        }
    }

    /// The natural datatype of value `k` of column `i`, with its canonical form.
    fn typed(&self, i: usize, k: usize) -> Option<(&'static str, &str)> {
        match self {
            Record::Text(_) => None,
            Record::Values(columns) => columns[i][k].typed.as_ref().map(|(dt, text)| (*dt, text.as_str())),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Streaming RFC-4180 CSV reader
// ---------------------------------------------------------------------------------------------

/// Streaming RFC-4180 CSV record reader over any `Read` — quoted fields (embedded separators,
/// quotes-as-`""`, embedded newlines), CRLF or LF record ends, optional UTF-8 BOM, and a
/// configurable single-byte separator. STRICT + loud: a stray quote, a bare CR, an unterminated
/// quoted field, or non-UTF-8 bytes are errors, never silent coercions. Fully-empty lines are
/// skipped (they carry no record). Never buffers more than the internal 64 KiB block + the
/// current record.
struct CsvRows<R: Read> {
    src: R,
    buf: Vec<u8>,
    pos: usize,
    len: usize,
    sep: u8,
    bom_done: bool,
    pushback: Vec<u8>,
    eof: bool,
    failed: bool,
}

impl<R: Read> CsvRows<R> {
    fn new(src: R, sep: u8) -> Self {
        CsvRows {
            src,
            buf: vec![0u8; 64 * 1024],
            pos: 0,
            len: 0,
            sep,
            bom_done: false,
            pushback: Vec::new(),
            eof: false,
            failed: false,
        }
    }

    /// Next raw byte from the buffered source (`None` = EOF).
    fn raw_byte(&mut self) -> Result<Option<u8>, String> {
        loop {
            if self.pos < self.len {
                let b = self.buf[self.pos];
                self.pos += 1;
                return Ok(Some(b));
            }
            if self.eof {
                return Ok(None);
            }
            self.len = self.src.read(&mut self.buf).map_err(|e| format!("CSV read error: {e}"))?;
            self.pos = 0;
            if self.len == 0 {
                self.eof = true;
            }
        }
    }

    /// Next byte after one-shot UTF-8 BOM stripping at stream start.
    fn next_byte(&mut self) -> Result<Option<u8>, String> {
        if !self.bom_done {
            self.bom_done = true;
            let mut head: Vec<u8> = Vec::with_capacity(3);
            while head.len() < 3 {
                match self.raw_byte()? {
                    Some(b) => head.push(b),
                    None => break,
                }
            }
            if head.as_slice() != [0xEF, 0xBB, 0xBF] {
                self.pushback = head;
            }
        }
        if !self.pushback.is_empty() {
            return Ok(Some(self.pushback.remove(0)));
        }
        self.raw_byte()
    }

    /// `\r` must be followed by `\n` (RFC 4180 CRLF); a bare CR is a loud error.
    fn expect_lf(&mut self) -> Result<(), String> {
        match self.next_byte()? {
            Some(b'\n') => Ok(()),
            _ => Err("bare CR (a \\r not followed by \\n) in CSV input".into()),
        }
    }

    /// Parse one record. `Ok(None)` = clean EOF.
    fn record(&mut self) -> Result<Option<Vec<String>>, String> {
        #[derive(PartialEq)]
        enum S {
            Start,
            Unquoted,
            Quoted,
            QuoteQuote,
        }
        fn finish(fields: &mut Vec<String>, field: &mut Vec<u8>) -> Result<(), String> {
            let bytes = std::mem::take(field);
            fields
                .push(String::from_utf8(bytes).map_err(|_| "CSV field is not valid UTF-8".to_string())?);
            Ok(())
        }
        let mut fields: Vec<String> = Vec::new();
        let mut field: Vec<u8> = Vec::new();
        let mut any = false;
        let mut s = S::Start;
        loop {
            let Some(b) = self.next_byte()? else {
                return match s {
                    S::Quoted => Err("unterminated quoted CSV field at end of input".into()),
                    _ => {
                        if !any {
                            return Ok(None);
                        }
                        finish(&mut fields, &mut field)?;
                        Ok(Some(fields))
                    }
                };
            };
            any = true;
            match s {
                S::Start => {
                    if b == self.sep {
                        finish(&mut fields, &mut field)?;
                    } else {
                        match b {
                            b'"' => s = S::Quoted,
                            b'\n' => {
                                finish(&mut fields, &mut field)?;
                                return Ok(Some(fields));
                            }
                            b'\r' => {
                                self.expect_lf()?;
                                finish(&mut fields, &mut field)?;
                                return Ok(Some(fields));
                            }
                            _ => {
                                field.push(b);
                                s = S::Unquoted;
                            }
                        }
                    }
                }
                S::Unquoted => {
                    if b == self.sep {
                        finish(&mut fields, &mut field)?;
                        s = S::Start;
                    } else {
                        match b {
                            b'\n' => {
                                finish(&mut fields, &mut field)?;
                                return Ok(Some(fields));
                            }
                            b'\r' => {
                                self.expect_lf()?;
                                finish(&mut fields, &mut field)?;
                                return Ok(Some(fields));
                            }
                            b'"' => return Err("stray '\"' inside an unquoted CSV field".into()),
                            _ => field.push(b),
                        }
                    }
                }
                S::Quoted => match b {
                    b'"' => s = S::QuoteQuote,
                    _ => field.push(b),
                },
                S::QuoteQuote => {
                    if b == self.sep {
                        finish(&mut fields, &mut field)?;
                        s = S::Start;
                    } else {
                        match b {
                            b'"' => {
                                field.push(b'"');
                                s = S::Quoted;
                            }
                            b'\n' => {
                                finish(&mut fields, &mut field)?;
                                return Ok(Some(fields));
                            }
                            b'\r' => {
                                self.expect_lf()?;
                                finish(&mut fields, &mut field)?;
                                return Ok(Some(fields));
                            }
                            _ => {
                                return Err(format!(
                                    "unexpected byte 0x{b:02x} after the closing '\"' of a quoted CSV field"
                                ))
                            }
                        }
                    }
                }
            }
        }
    }
}

impl<R: Read> Iterator for CsvRows<R> {
    type Item = Result<Vec<String>, String>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.failed {
            return None;
        }
        loop {
            match self.record() {
                Ok(Some(rec)) => {
                    // A fully-empty line is not a record.
                    if rec.len() == 1 && rec[0].is_empty() {
                        continue;
                    }
                    return Some(Ok(rec));
                }
                Ok(None) => return None,
                Err(e) => {
                    self.failed = true;
                    return Some(Err(e));
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// RDF term generation
// ---------------------------------------------------------------------------------------------

/// A generated RDF term, ready for N-Triples serialisation.
#[derive(Clone, Debug, PartialEq)]
enum GenTerm {
    Iri(String),
    Blank(String),
    Lit { value: String, datatype: Option<String>, lang: Option<String> },
}

/// N-Triples serialisation of one term.
fn nt_term(t: &GenTerm) -> String {
    match t {
        GenTerm::Iri(i) => format!("<{i}>"),
        GenTerm::Blank(l) => format!("_:{l}"),
        GenTerm::Lit { value, datatype, lang } => {
            let mut s = format!("\"{}\"", escape_literal(value));
            if let Some(l) = lang {
                s.push('@');
                s.push_str(l);
            } else if let Some(dt) = datatype {
                s.push_str("^^<");
                s.push_str(dt);
                s.push('>');
            }
            s
        }
    }
}

/// N-Triples literal escaping: `\` `"` `\n` `\r` `\t` plus `\u00XX` for other C0 controls.
fn escape_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// R2RML "IRI-safe" percent-encoding of a template-substituted value: keep iunreserved
/// (ALPHA / DIGIT / `-` `.` `_` `~` and non-ASCII), percent-encode every other byte.
fn iri_safe(v: &str) -> String {
    percent_encode(v, true)
}

/// Percent-encodes all but the unreserved characters. `keep_unicode` decides whether
/// characters outside ASCII count as unreserved: they do in an IRI, and not in a URI.
fn percent_encode(v: &str, keep_unicode: bool) -> String {
    let mut out: Vec<u8> = Vec::with_capacity(v.len());
    for &b in v.as_bytes() {
        let kept = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~');
        if kept || (keep_unicode && b >= 0x80) {
            out.push(b);
        } else {
            out.extend_from_slice(format!("%{b:02X}").as_bytes());
        }
    }
    // Kept bytes are the original (valid) UTF-8 sequences; escapes are ASCII.
    String::from_utf8(out).expect("iri_safe preserves UTF-8 validity")
}

/// Minimal absolute-IRI sanity check: a scheme, and none of the characters N-Triples /
/// RFC 3987 forbid raw inside `<...>`. Loud error, never a silently-broken output file.
fn check_iri(iri: &str) -> Result<(), String> {
    let absolute = iri
        .split_once(':')
        .map(|(scheme, _)| {
            !scheme.is_empty()
                && scheme.as_bytes()[0].is_ascii_alphabetic()
                && scheme.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        })
        .unwrap_or(false);
    if !absolute {
        return Err(format!("generated IRI {iri:?} is not absolute (no scheme; pass --base to resolve relative IRIs)"));
    }
    if let Some(bad) = iri.chars().find(|&c| (c as u32) <= 0x20 || matches!(c, '<' | '>' | '"' | '{' | '}' | '|' | '^' | '`' | '\\')) {
        return Err(format!("generated IRI {iri:?} contains forbidden character {bad:?}"));
    }
    Ok(())
}

/// Deterministic, injective blank-node label from a value: ASCII alphanumerics kept,
/// every other byte (including `_`) becomes `_HH` (hex) — two distinct values can never
/// collide on a label.
fn blank_label(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for &b in v.as_bytes() {
        if b.is_ascii_alphanumeric() {
            out.push(b as char);
        } else {
            out.push_str(&format!("_{b:02X}"));
        }
    }
    if out.is_empty() {
        out.push_str("_empty");
    }
    out
}

/// Direct-mapping datatype inference over a cell's lexical form. Returns the XSD datatype
/// IRI, or `None` for a plain string. Deliberately conservative: `INF`/`NaN` and exotic
/// numeric forms stay strings.
fn infer_datatype(v: &str) -> Option<&'static str> {
    if v == "true" || v == "false" {
        return Some("http://www.w3.org/2001/XMLSchema#boolean");
    }
    let unsigned = v.strip_prefix(['+', '-']).unwrap_or(v);
    if !unsigned.is_empty() && unsigned.bytes().all(|b| b.is_ascii_digit()) {
        return Some("http://www.w3.org/2001/XMLSchema#integer");
    }
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((m, e)) => (m, Some(e)),
        None => (unsigned, None),
    };
    let mantissa_ok = match mantissa.split_once('.') {
        Some((i, f)) => {
            (!i.is_empty() || !f.is_empty())
                && i.bytes().all(|b| b.is_ascii_digit())
                && f.bytes().all(|b| b.is_ascii_digit())
        }
        None => !mantissa.is_empty() && mantissa.bytes().all(|b| b.is_ascii_digit()),
    };
    if !mantissa_ok {
        return None;
    }
    match exponent {
        None => {
            // No exponent: mantissa_ok + a '.' means xsd:decimal (pure digits handled above).
            if mantissa.contains('.') {
                Some("http://www.w3.org/2001/XMLSchema#decimal")
            } else {
                None
            }
        }
        Some(e) => {
            let e = e.strip_prefix(['+', '-']).unwrap_or(e);
            if !e.is_empty() && e.bytes().all(|b| b.is_ascii_digit()) {
                Some("http://www.w3.org/2001/XMLSchema#double")
            } else {
                None
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Compiled term maps
// ---------------------------------------------------------------------------------------------

/// One template piece: literal text, a column reference (by resolved index), or the
/// 1-based data-row number (`{_row}`, direct mapping only).
#[derive(Clone, Debug)]
enum TplPart {
    Text(String),
    Col(usize),
    Row,
}

/// Where a term's lexical value comes from.
#[derive(Clone, Debug)]
enum ValueSpec {
    Constant(GenTerm),
    Column(usize),
    Template(Vec<TplPart>),
}

/// How values are put into the IRI of a template, and which IRIs are allowed.
#[derive(Clone, Copy, Debug, PartialEq)]
enum IriKind {
    /// `rr:IRI`: percent-encoded, characters outside ASCII are kept.
    Iri,
    /// `rml:URI`: percent-encoded, ASCII only.
    Uri,
    /// `rml:UnsafeIRI`: as they are.
    UnsafeIri,
    /// `rml:UnsafeURI`: as they are, ASCII only.
    UnsafeUri,
}

/// What kind of term the value becomes.
#[derive(Clone, Debug)]
enum TermKind {
    Iri(IriKind),
    Blank,
    /// A literal with the natural datatype of its value. CSV cells and templates are strings.
    LitNatural,
    LitPlain,
    LitTyped(String),
    LitLang(String),
    /// `rml:datatypeMap`: the datatype comes from the record too.
    LitDatatypeMap(Box<TermSpec>),
    /// `rml:languageMap`: the language comes from the record too.
    LitLanguageMap(Box<TermSpec>),
    /// Direct-mapping convenience: per-cell datatype inference. Never produced from R2RML.
    LitInfer,
}

#[derive(Clone, Debug)]
struct TermSpec {
    value: ValueSpec,
    kind: TermKind,
}

/// (sq-u1z86) A referencing object map (`rr:parentTriplesMap` + `rr:joinCondition`)
/// compiled to a KEYED HASH JOIN: the parent table was pre-scanned once into
/// `join-key tuple → the parent subjects that key generates`, so the child table can stream.
#[derive(Clone, Debug)]
struct RefJoin {
    /// The child's side of the join conditions, in the order of the key tuple.
    child: Vec<ValueSpec>,
    /// Shared so cloning a [`CompiledMap`] never re-scans or re-allocates the index.
    index: std::sync::Arc<HashMap<Vec<String>, Vec<GenTerm>>>,
}

/// An object of a predicate-object map: an ordinary term map, or a join into a parent table.
#[derive(Clone, Debug)]
enum ObjectSpec {
    Term(TermSpec),
    Ref(RefJoin),
}

/// One `rr:predicateObjectMap`: every predicate × every object (the R2RML cartesian rule).
#[derive(Clone, Debug)]
struct CompiledPom {
    predicates: Vec<TermSpec>,
    objects: Vec<ObjectSpec>,
    /// `rr:graphMap`/`rr:graph` on THIS map — the union with the subject map's (R2RML §12.2).
    graphs: Vec<TermSpec>,
}

/// A fully header-resolved mapping for ONE logical table (one CSV file).
#[derive(Clone, Debug)]
struct CompiledMap {
    subject: TermSpec,
    /// The `rr:class` IRIs, pre-serialised as N-Triples object terms (`<iri>`).
    classes: Vec<String>,
    poms: Vec<CompiledPom>,
    /// `rr:graphMap`/`rr:graph` on the SUBJECT map: scopes the class + provenance triples and
    /// unions into every predicate-object map's graphs.
    graphs: Vec<TermSpec>,
    /// `--row-provenance`: the IRI of the source row, `<base><table>/row/{_row}` for a file.
    provenance: Option<TermSpec>,
    /// Resolve relative generated IRIs against this (simple prefix concatenation).
    base: Option<String>,
    /// Expected record width (= header width); a ragged row is a loud error. Set when the
    /// whole map is compiled: a JSON source gets a column per reference.
    width: usize,
}

impl CompiledMap {
    /// Does this map use ANY graph map? Drives N-Triples vs N-Quads emission: a graph-map-free
    /// mapping keeps the unchanged streaming N-Triples path. Deliberately CONSERVATIVE — a
    /// mapping whose graph maps all resolve to `rr:defaultGraph` still takes the quad path,
    /// because that is only knowable per row, and mis-taking the triple path would lose data.
    fn uses_graphs(&self) -> bool {
        !self.graphs.is_empty() || self.poms.iter().any(|p| !p.graphs.is_empty())
    }
}

/// Resolve a column reference against the header: a `"quoted"` (delimited) name matches
/// exactly after unquoting; a bare name matches exactly first, then case-insensitively
/// (SQL unquoted-identifier semantics) — ambiguity is an error.
fn resolve_col(name: &str, header: &[String]) -> Result<usize, String> {
    let delimited = name.len() >= 2 && name.starts_with('"') && name.ends_with('"');
    let bare = if delimited { &name[1..name.len() - 1] } else { name };
    if let Some(i) = header.iter().position(|h| h == bare) {
        return Ok(i);
    }
    if !delimited {
        let ci: Vec<usize> =
            (0..header.len()).filter(|&i| header[i].eq_ignore_ascii_case(bare)).collect();
        match ci.len() {
            1 => return Ok(ci[0]),
            n if n > 1 => return Err(format!("column reference {name:?} is ambiguous (case-insensitive) in header {header:?}")),
            _ => {}
        }
    }
    Err(format!("column {name:?} not found, the columns are {header:?}"))
}

/// Finds the column that a reference in a mapping means.
type Resolver<'a> = &'a mut dyn FnMut(&str) -> Result<usize, String>;

/// Parse an R2RML-style string template: `{column}` references, `\{` `\}` `\\` escapes, also
/// inside a reference. `{_row}` (the 1-based data-row number) is only legal where `allow_row` is set (the
/// direct-mapping subject template) — R2RML templates stay spec-clean.
fn parse_template(t: &str, resolve: Resolver, allow_row: bool) -> Result<Vec<TplPart>, String> {
    let mut parts: Vec<TplPart> = Vec::new();
    let mut text = String::new();
    let mut chars = t.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(e @ ('{' | '}' | '\\')) => text.push(e),
                Some(other) => return Err(format!("invalid escape '\\{other}' in template {t:?}")),
                None => return Err(format!("dangling '\\' at end of template {t:?}")),
            },
            '{' => {
                let mut name = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some('\\') => match chars.next() {
                            Some(e @ ('{' | '}' | '\\')) => name.push(e),
                            Some(other) => name.extend(['\\', other]),
                            None => return Err(format!("unclosed '{{' in template {t:?}")),
                        },
                        Some(ch) => name.push(ch),
                        None => return Err(format!("unclosed '{{' in template {t:?}")),
                    }
                }
                if !text.is_empty() {
                    parts.push(TplPart::Text(std::mem::take(&mut text)));
                }
                if name == "_row" {
                    if !allow_row {
                        return Err("{_row} is a direct-mapping placeholder; it is not available in R2RML templates".into());
                    }
                    parts.push(TplPart::Row);
                } else {
                    parts.push(TplPart::Col(resolve(&name)?));
                }
            }
            '}' => return Err(format!("unbalanced '}}' in template {t:?}")),
            c => text.push(c),
        }
    }
    if !text.is_empty() {
        parts.push(TplPart::Text(text));
    }
    if parts.is_empty() {
        return Err("empty template".into());
    }
    Ok(parts)
}

/// Calls `emit` with every string that `value` gives for one record. A NULL in it gives none,
/// and several values give one string per combination. Values are encoded for `iri`.
fn each_text(
    value: &ValueSpec,
    row: &Record,
    row_num: u64,
    iri: Option<IriKind>,
    emit: &mut dyn FnMut(String) -> Result<(), String>,
) -> Result<(), String> {
    let parts = match value {
        ValueSpec::Constant(GenTerm::Iri(v) | GenTerm::Blank(v) | GenTerm::Lit { value: v, .. }) => {
            return emit(v.clone())
        }
        ValueSpec::Column(i) => {
            return (0..row.count(*i)).try_for_each(|k| emit(row.text(*i, k).to_owned()))
        }
        ValueSpec::Template(parts) => parts,
    };
    let mut combinations: usize = 1;
    for p in parts {
        if let TplPart::Col(i) = p {
            combinations = combinations.saturating_mul(row.count(*i));
        }
    }
    if combinations > json::MAX_VALUES {
        return Err(format!("a template gives more than {} values for record {row_num}", json::MAX_VALUES));
    }
    for combination in 0..combinations {
        // The number of the combination, read as one digit per reference; the last one turns fastest.
        let mut left = combinations;
        let mut rest = combination;
        let mut out = String::new();
        for p in parts {
            match p {
                TplPart::Text(t) => out.push_str(t),
                TplPart::Row => out.push_str(&row_num.to_string()),
                TplPart::Col(i) => {
                    left /= row.count(*i);
                    let v = row.text(*i, rest / left);
                    rest %= left;
                    // IRI term maps percent-encode each SUBSTITUTED value (never the fixed text);
                    // literal/blank-node maps substitute raw values.
                    match iri {
                        Some(IriKind::Iri) => out.push_str(&iri_safe(v)),
                        Some(IriKind::Uri) => out.push_str(&percent_encode(v, false)),
                        _ => out.push_str(v),
                    }
                }
            }
        }
        emit(out)?;
    }
    Ok(())
}

/// Calls `emit` with every term that a spec generates for one record. None at all is a NULL:
/// the triple — or the whole record, for a subject — is skipped, per R2RML.
fn each_term(
    spec: &TermSpec,
    row: &Record,
    row_num: u64,
    base: Option<&str>,
    emit: &mut dyn FnMut(GenTerm) -> Result<(), String>,
) -> Result<(), String> {
    if let ValueSpec::Constant(t) = &spec.value {
        return emit(t.clone());
    }
    let literal = |value, datatype, lang| GenTerm::Lit { value, datatype, lang };
    match &spec.kind {
        TermKind::Iri(kind) => each_text(&spec.value, row, row_num, Some(*kind), &mut |raw| {
            let iri = if raw.contains(':') || base.is_none() {
                raw
            } else {
                format!("{}{raw}", base.unwrap_or_default())
            };
            check_iri(&iri)?;
            if matches!(kind, IriKind::Uri | IriKind::UnsafeUri) && !iri.is_ascii() {
                return Err(format!("generated URI {iri:?} has characters outside ASCII"));
            }
            emit(GenTerm::Iri(iri))
        }),
        TermKind::Blank => {
            each_text(&spec.value, row, row_num, None, &mut |raw| emit(GenTerm::Blank(blank_label(&raw))))
        }
        TermKind::LitNatural => match &spec.value {
            ValueSpec::Column(i) => (0..row.count(*i)).try_for_each(|k| {
                emit(match row.typed(*i, k) {
                    Some((dt, text)) => literal(text.to_owned(), Some(dt.to_owned()), None),
                    None => literal(row.text(*i, k).to_owned(), None, None),
                })
            }),
            value => each_text(value, row, row_num, None, &mut |raw| emit(literal(raw, None, None))),
        },
        TermKind::LitPlain => {
            each_text(&spec.value, row, row_num, None, &mut |raw| emit(literal(raw, None, None)))
        }
        TermKind::LitTyped(dt) => each_text(&spec.value, row, row_num, None, &mut |raw| {
            emit(literal(raw, Some(dt.clone()), None))
        }),
        TermKind::LitLang(l) => each_text(&spec.value, row, row_num, None, &mut |raw| {
            emit(literal(raw, None, Some(l.clone())))
        }),
        TermKind::LitDatatypeMap(map) => each_term(map, row, row_num, base, &mut |t| match t {
            GenTerm::Iri(dt) => each_text(&spec.value, row, row_num, None, &mut |raw| {
                emit(literal(raw, (dt != XSD_STRING).then(|| dt.clone()), None))
            }),
            other => Err(format!("datatype map generated a non-IRI term {other:?} on row {row_num}")),
        }),
        TermKind::LitLanguageMap(map) => {
            each_text(&map.value, row, row_num, None, &mut |lang| {
                check_language(&lang)?;
                each_text(&spec.value, row, row_num, None, &mut |raw| {
                    emit(literal(raw, None, Some(lang.clone())))
                })
            })
        }
        TermKind::LitInfer => each_text(&spec.value, row, row_num, None, &mut |raw| {
            let dt = infer_datatype(&raw).map(str::to_owned);
            emit(literal(raw, dt, None))
        }),
    }
}

/// A language tag as N-Triples writes it: letters, then parts of letters and digits.
fn check_language(tag: &str) -> Result<(), String> {
    let mut parts = tag.split('-');
    let ok = parts.next().is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphabetic()))
        && parts.all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric()));
    if ok {
        Ok(())
    } else {
        Err(format!("invalid language tag {tag:?}"))
    }
}

/// What one scope's graph maps generated for one row.
struct GraphSet {
    /// The generated graph labels, N-Quads-serialised and duplicate-free; the EMPTY string is
    /// the default graph (an `rr:defaultGraph` constant).
    labels: Vec<String>,
    /// A declared graph map generated NULL on this row (and so contributed no label). This
    /// distinguishes "no graph maps declared" — the default graph — from "declared, but every
    /// one was NULL", which must NOT silently fall back to the default graph.
    null_seen: bool,
}

/// The graph terms a set of graph maps generates for one row. A NULL graph map contributes
/// NOTHING to the set rather than erasing it: R2RML §12.2 scopes a statement by the UNION of
/// its subject map's and its predicate-object map's graph sets, so a NULL must not wipe out a
/// graph a sibling map — or the other side of that union — generated.
fn gen_graphs(
    specs: &[TermSpec],
    row: &Record,
    row_num: u64,
    base: Option<&str>,
) -> Result<GraphSet, String> {
    let mut labels: Vec<String> = Vec::with_capacity(specs.len());
    let mut null_seen = false;
    for spec in specs {
        let mut any = false;
        each_term(spec, row, row_num, base, &mut |t| {
            let label = match t {
                GenTerm::Iri(i) if i == RR_DEFAULT_GRAPH || i.strip_prefix(RML) == Some("defaultGraph") => {
                    String::new()
                }
                GenTerm::Iri(i) => format!("<{i}>"),
                other => {
                    return Err(format!("graph map generated a non-IRI term {other:?} on row {row_num}"))
                }
            };
            any = true;
            if !labels.contains(&label) {
                labels.push(label);
            }
            Ok(())
        })?;
        null_seen |= !any;
    }
    Ok(GraphSet { labels, null_seen })
}

/// The union of a subject map's graphs and a predicate-object map's graphs (R2RML §12.2),
/// duplicate-free and order-preserving. Both empty → an empty set → the default graph.
fn union_graphs(subject: &[String], pom: &[String]) -> Vec<String> {
    if pom.is_empty() {
        return subject.to_vec();
    }
    let mut out: Vec<String> = Vec::with_capacity(subject.len() + pom.len());
    for g in subject.iter().chain(pom) {
        if !out.contains(g) {
            out.push(g.clone());
        }
    }
    out
}

/// Write one statement once per graph in `graphs` — an EMPTY slice (or an empty label) is the
/// default graph, which serialises as a plain N-Triples line.
fn push_stmt(out: &mut String, s: &str, p: &str, o: &str, graphs: &[String]) {
    let mut one = |g: &str| {
        out.push_str(s);
        out.push(' ');
        out.push_str(p);
        out.push(' ');
        out.push_str(o);
        if !g.is_empty() {
            out.push(' ');
            out.push_str(g);
        }
        out.push_str(" .\n");
    };
    if graphs.is_empty() {
        one("");
    } else {
        for g in graphs {
            one(g);
        }
    }
}

/// The key tuples that `values` give for one record. A NULL in any of them gives no tuple (SQL
/// join semantics), and several values give one tuple per combination.
fn join_keys(values: &[ValueSpec], row: &Record, row_num: u64) -> Result<Vec<Vec<String>>, String> {
    let mut keys: Vec<Vec<String>> = vec![Vec::with_capacity(values.len())];
    for value in values {
        let mut next = Vec::new();
        each_text(value, row, row_num, None, &mut |text| {
            if next.len() + keys.len() > json::MAX_VALUES {
                return Err(format!("a join gives more than {} keys for record {row_num}", json::MAX_VALUES));
            }
            for key in &keys {
                let mut key = key.clone();
                key.push(text.clone());
                next.push(key);
            }
            Ok(())
        })?;
        keys = next;
    }
    Ok(keys)
}

/// Emit the N-Triples (or, with graph maps, N-Quads) lines one record generates under a
/// compiled map.
fn emit_row(map: &CompiledMap, row: &Record, row_num: u64, out: &mut String) -> Result<(), String> {
    if row.width() != map.width {
        return Err(format!(
            "ragged CSV row {row_num}: {} field(s), header has {}",
            row.width(),
            map.width
        ));
    }
    let base = map.base.as_deref();
    let mut subjects: Vec<String> = Vec::with_capacity(1);
    each_term(&map.subject, row, row_num, base, &mut |t| {
        if matches!(t, GenTerm::Lit { .. }) {
            return Err(format!("subject map generated a literal on row {row_num}"));
        }
        subjects.push(nt_term(&t));
        Ok(())
    })?;
    if subjects.is_empty() {
        return Ok(()); // NULL subject: the whole row generates nothing.
    }
    let too_much = |out: &String| {
        if out.len() > MAX_RECORD_OUTPUT {
            return Err(format!("record {row_num} generates more than {MAX_RECORD_OUTPUT} bytes of statements"));
        }
        Ok(())
    };
    let s_graphs = gen_graphs(&map.graphs, row, row_num, base)?;
    // Class and provenance triples are scoped by the subject map's graph set alone. An empty
    // set means the default graph — UNLESS graph maps were declared and every one generated
    // NULL, in which case the statement is unscoped and dropped (the same fail-quiet-per-NULL
    // rule R2RML gives a NULL object, never a silent default-graph fallback that would put data
    // somewhere the mapping did not ask for).
    if !(s_graphs.labels.is_empty() && s_graphs.null_seen) {
        let mut source_row = None;
        if let Some(spec) = &map.provenance {
            each_term(spec, row, row_num, base, &mut |t| {
                source_row = Some((format!("<{PROV_WAS_DERIVED_FROM}>"), nt_term(&t)));
                Ok(())
            })?;
        }
        for s_nt in &subjects {
            for cls in &map.classes {
                push_stmt(out, s_nt, RDF_TYPE_NT, cls, &s_graphs.labels);
            }
            if let Some((p_nt, o_nt)) = &source_row {
                push_stmt(out, s_nt, p_nt, o_nt, &s_graphs.labels);
            }
            too_much(out)?;
        }
    }
    for pom in &map.poms {
        let p_graphs = gen_graphs(&pom.graphs, row, row_num, base)?;
        let graphs = union_graphs(&s_graphs.labels, &p_graphs.labels);
        if graphs.is_empty() && (s_graphs.null_seen || p_graphs.null_seen) {
            continue; // every declared graph map was NULL: this map's statements are unscoped.
        }
        let mut preds: Vec<String> = Vec::with_capacity(pom.predicates.len());
        for p in &pom.predicates {
            each_term(p, row, row_num, base, &mut |t| match t {
                GenTerm::Iri(i) => {
                    preds.push(format!("<{i}>"));
                    Ok(())
                }
                other => Err(format!("predicate map generated a non-IRI term {other:?} on row {row_num}")),
            })?;
        }
        if preds.is_empty() {
            continue;
        }
        // A NULL object skips its own triples only.
        let mut push = |object: &GenTerm| {
            let o_nt = nt_term(object);
            for s_nt in &subjects {
                for p_nt in &preds {
                    push_stmt(out, s_nt, p_nt, &o_nt, &graphs);
                }
                too_much(out)?;
            }
            Ok(())
        };
        for o in &pom.objects {
            match o {
                ObjectSpec::Term(spec) => each_term(spec, row, row_num, base, &mut |t| push(&t))?,
                ObjectSpec::Ref(join) => {
                    let keys = join_keys(&join.child, row, row_num)?;
                    let mut parents: Vec<&GenTerm> = Vec::new();
                    let mut seen = std::collections::HashSet::new();
                    for key in &keys {
                        for parent in join.index.get(key).into_iter().flatten() {
                            // Several keys of one record can lead to the same parent.
                            if keys.len() == 1 || seen.insert(nt_term(parent)) {
                                parents.push(parent);
                            }
                        }
                    }
                    parents.into_iter().try_for_each(&mut push)?;
                }
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Streaming: CSV rows → N-Triples chunks → `Read`
// ---------------------------------------------------------------------------------------------

/// A stream of already-parsed records — the one row-source type the compiler and the
/// emitter share, so a source can be pre-scanned (join index) and streamed (emission) alike.
type RowIter = Box<dyn Iterator<Item = Result<Record, String>> + Send>;

/// An opened source whose references are still being resolved. Its records are read only after
/// that, because a JSON record has one column per reference.
struct Source {
    input: Input,
    /// Values that count as NULL (`rml:null`), next to the ones that the format has.
    nulls: Vec<String>,
}

enum Input {
    Csv { header: Vec<String>, rows: RowIter },
    Json(json::JsonSource),
    Sqlite(sqlite::SqliteSource),
}

impl Source {
    fn csv<R: Read + Send + 'static>(header: Vec<String>, rows: CsvRows<R>) -> Result<Source, String> {
        check_header(&header)?;
        let rows = Box::new(rows.map(|r| r.map(Record::Text)));
        Ok(Source { input: Input::Csv { header, rows }, nulls: Vec::new() })
    }

    /// The column that a reference of the mapping means.
    fn resolve(&mut self, reference: &str) -> Result<usize, String> {
        match &mut self.input {
            Input::Csv { header, .. } => resolve_col(reference, header),
            Input::Json(source) => source.resolve(reference),
            Input::Sqlite(source) => source.resolve(reference),
        }
    }

    fn width(&self) -> usize {
        match &self.input {
            Input::Csv { header, .. } => header.len(),
            Input::Json(source) => source.width(),
            Input::Sqlite(source) => source.width(),
        }
    }

    fn into_rows(self) -> Result<RowIter, String> {
        let rows = match self.input {
            Input::Csv { rows, .. } => rows,
            Input::Json(source) => source.rows()?,
            Input::Sqlite(source) => source.rows(),
        };
        Ok(without_nulls(rows, self.nulls))
    }
}

/// Iterator adapter: each record becomes one N-Triples/N-Quads chunk (possibly empty).
struct MappedRows {
    rows: RowIter,
    map: CompiledMap,
    row_num: u64,
    failed: bool,
}

impl Iterator for MappedRows {
    type Item = Result<String, String>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.failed {
            return None;
        }
        match self.rows.next()? {
            Err(e) => {
                self.failed = true;
                Some(Err(e))
            }
            Ok(row) => {
                self.row_num += 1;
                let mut chunk = String::new();
                match emit_row(&self.map, &row, self.row_num, &mut chunk) {
                    Ok(()) => Some(Ok(chunk)),
                    Err(e) => {
                        self.failed = true;
                        Some(Err(e))
                    }
                }
            }
        }
    }
}

/// A chunk iterator whose items feed a `Read` (what `Graph::load_reader_parallel` and the
/// `--out` copy loop consume). Multiple sources (one per triples map / CSV file) run in
/// sequence. A mapping error surfaces as an `io::Error`, so the ingest fails loudly.
struct NtReader {
    srcs: Vec<Box<dyn Iterator<Item = Result<String, String>> + Send>>,
    idx: usize,
    buf: Vec<u8>,
    pos: usize,
}

impl NtReader {
    fn new(srcs: Vec<Box<dyn Iterator<Item = Result<String, String>> + Send>>) -> Self {
        NtReader { srcs, idx: 0, buf: Vec::new(), pos: 0 }
    }
}

impl Read for NtReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if self.pos < self.buf.len() {
                let n = (self.buf.len() - self.pos).min(out.len());
                out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
                self.pos += n;
                return Ok(n);
            }
            let Some(src) = self.srcs.get_mut(self.idx) else { return Ok(0) };
            match src.next() {
                None => self.idx += 1,
                Some(Ok(chunk)) => {
                    self.buf = chunk.into_bytes();
                    self.pos = 0;
                }
                Some(Err(e)) => return Err(std::io::Error::other(e)),
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Direct mapping
// ---------------------------------------------------------------------------------------------

/// Direct-mapping knobs (all flag-fed; defaults documented on the module).
struct DirectOpts {
    base: String,
    template: Option<String>,
    /// `None` = default class `<base><table>`; `Some(None)` = `--class none`; `Some(Some(iri))`.
    class: Option<Option<String>>,
    infer: bool,
    /// `--row-provenance`: also emit `prov:wasDerivedFrom <base><table>/row/{_row}>`.
    provenance: bool,
}

/// Compile the direct mapping of one CSV header.
fn compile_direct(header: &[String], table: &str, opts: &DirectOpts) -> Result<CompiledMap, String> {
    let mut resolve = |name: &str| resolve_col(name, header);
    check_header(header)?;
    let t_enc = iri_safe(table);
    let tpl = match &opts.template {
        Some(t) => t.clone(),
        None => format!("{}{t_enc}/row/{{_row}}", opts.base),
    };
    let subject = TermSpec {
        value: ValueSpec::Template(parse_template(&tpl, &mut resolve, true)?),
        kind: TermKind::Iri(IriKind::Iri),
    };
    let classes: Vec<String> = match &opts.class {
        None => vec![format!("{}{t_enc}", opts.base)],
        Some(None) => Vec::new(),
        Some(Some(iri)) => vec![iri.clone()],
    };
    for c in &classes {
        check_iri(c)?;
    }
    let classes: Vec<String> = classes.iter().map(|c| format!("<{c}>")).collect();
    let poms = header
        .iter()
        .enumerate()
        .map(|(i, col)| {
            let pred = format!("{}{t_enc}#{}", opts.base, iri_safe(col));
            check_iri(&pred)?;
            Ok(CompiledPom {
                predicates: vec![constant_spec(GenTerm::Iri(pred))],
                objects: vec![ObjectSpec::Term(TermSpec {
                    value: ValueSpec::Column(i),
                    kind: if opts.infer { TermKind::LitInfer } else { TermKind::LitPlain },
                })],
                graphs: Vec::new(),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let provenance = opts.provenance.then(|| row_term(&opts.base, table)).transpose()?;
    Ok(CompiledMap {
        subject,
        classes,
        poms,
        graphs: Vec::new(),
        provenance,
        base: Some(opts.base.clone()),
        width: header.len(),
    })
}

/// The `--row-provenance` IRI of the rows of one file: `<base><table>/row/{_row}`, validated once
/// at compile time (against row 1) so a bad `--base` fails before any row is emitted.
fn row_term(base: &str, table: &str) -> Result<TermSpec, String> {
    let prefix = format!("{base}{}/row/", iri_safe(table));
    check_iri(&format!("{prefix}1"))?;
    Ok(TermSpec {
        value: ValueSpec::Template(vec![TplPart::Text(prefix), TplPart::Row]),
        kind: TermKind::Iri(IriKind::Iri),
    })
}

/// Header sanity: no empty and no duplicate column names (both would map ambiguously).
fn check_header(header: &[String]) -> Result<(), String> {
    for (i, h) in header.iter().enumerate() {
        if h.is_empty() {
            return Err(format!("CSV header column {} is empty", i + 1));
        }
    }
    for i in 0..header.len() {
        if header[i + 1..].contains(&header[i]) {
            return Err(format!("duplicate CSV header column {:?}", header[i]));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Mappings: R2RML over CSV tables, and RML over CSV and JSON files
// ---------------------------------------------------------------------------------------------

/// The mapping document as a subject→(predicate, object) adjacency over full IRIs — small
/// (a mapping file), so materialising it wholesale via one engine query is fine. A term of
/// either RML vocabulary is stored under the R2RML name with the same local part.
struct RrGraph {
    adj: HashMap<String, Vec<(String, oxrdf::Term)>>,
}

/// The terms that R2RML and both versions of RML share. Any OTHER term of these vocabularies in
/// a mapping is a loud error (fail-closed): `rr:inverseExpression`, `rml:logicalTarget`, … are
/// all rejected, never silently skipped.
const SHARED_TERMS: &[&str] = &[
    "subjectMap",
    "subject",
    "class",
    "termType",
    "template",
    "constant",
    "predicateObjectMap",
    "predicateMap",
    "predicate",
    "objectMap",
    "object",
    "datatype",
    "language",
    // (sq-u1z86) cross-CSV joins + named-graph output.
    "parentTriplesMap",
    "joinCondition",
    "child",
    "parent",
    "graphMap",
    "graph",
];
/// The supported terms that only R2RML has.
const RR_TERMS: &[&str] = &["logicalTable", "tableName", "sqlQuery", "sqlVersion", "column"];
/// The supported terms that only RML has.
const RML_TERMS: &[&str] = &[
    "logicalSource",
    "source",
    "path",
    "root",
    "null",
    "encoding",
    "compression",
    "referenceFormulation",
    "iterator",
    "reference",
    "baseIRI",
    "datatypeMap",
    "languageMap",
    "childMap",
    "parentMap",
];

/// The local name of a term of R2RML or RML, after checking that it is supported.
fn mapping_term(iri: &str) -> Result<Option<&str>, String> {
    let (local, own) = if let Some(local) = iri.strip_prefix(RR) {
        (local, RR_TERMS)
    } else if let Some(local) = iri.strip_prefix(RML).or_else(|| iri.strip_prefix(RML_V1)) {
        (local, RML_TERMS)
    } else {
        return Ok(None);
    };
    // Terms of modules, such as `http://w3id.org/rml/star/…`, never match a local name.
    if SHARED_TERMS.contains(&local) || own.contains(&local) {
        return Ok(Some(local));
    }
    Err(if iri.starts_with(RR) {
        format!(
            "unsupported R2RML construct rr:{local} — this materializing subset covers CSV and SQLite files only \
             (no rr:inverseExpression, no live databases)"
        )
    } else {
        format!("unsupported RML construct rml:{local}")
    })
}

impl RrGraph {
    /// Values of `pred` on `node` (node key = the term's N-Triples-ish display form).
    fn props<'a>(&'a self, node: &str, pred: &str) -> impl Iterator<Item = &'a oxrdf::Term> {
        let full = format!("{RR}{pred}");
        self.adj.get(node).into_iter().flatten().filter_map(move |(p, o)| (p == &full).then_some(o))
    }

    /// At most one value of `pred` on `node` (two is a mapping error).
    fn prop1(&self, node: &str, pred: &str) -> Result<Option<&oxrdf::Term>, String> {
        let mut it = self.props(node, pred);
        let first = it.next();
        if it.next().is_some() {
            return Err(format!("term map {node} has more than one rr:{pred}"));
        }
        Ok(first)
    }

    /// [`RrGraph::prop1`] for a property whose value is a literal.
    fn text1(&self, node: &str, pred: &str) -> Result<Option<String>, String> {
        self.prop1(node, pred)?.map(|t| lit_value(t, &format!("rr:{pred}"))).transpose()
    }
}

/// Where the records of a triples map come from.
#[derive(Clone, Debug, PartialEq)]
enum Logical {
    /// `rr:logicalTable` with `rr:tableName`, without the `"` around a delimited name.
    Table(String),
    /// `rr:logicalTable` with `rr:sqlQuery`.
    Query(String),
    /// `rml:logicalSource` with a file.
    File { file: String, format: Format, nulls: Vec<String> },
}

#[derive(Clone, Debug, PartialEq)]
enum Format {
    Csv,
    Json { iterator: Option<String> },
    /// `rml:SQL2008Table`: the name of a table.
    SqlTable(String),
    /// `rml:SQL2008Query`
    SqlQuery(String),
}

impl std::fmt::Display for Logical {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Logical::Table(name) => write!(f, "table {name:?}"),
            Logical::Query(sql) => write!(f, "query {sql:?}"),
            Logical::File { file, .. } => write!(f, "source {file:?}"),
        }
    }
}

/// A parsed mapping: the adjacency + each triples map's node key and logical source.
struct Mapping {
    rr: RrGraph,
    tms: Vec<(String, Logical)>,
}

fn term_key(t: &oxrdf::Term) -> String {
    t.to_string()
}

fn lit_value(t: &oxrdf::Term, what: &str) -> Result<String, String> {
    match t {
        oxrdf::Term::Literal(l) => Ok(l.value().to_owned()),
        other => Err(format!("{what} must be a literal, got {other}")),
    }
}

fn iri_value(t: &oxrdf::Term, what: &str) -> Result<String, String> {
    match t {
        oxrdf::Term::NamedNode(n) => Ok(n.as_str().to_owned()),
        other => Err(format!("{what} must be an IRI, got {other}")),
    }
}

/// The local name of a constant of the mapping vocabularies, such as `rr:IRI` or `ql:CSV`.
fn vocabulary_value(t: &oxrdf::Term, what: &str) -> Result<String, String> {
    let iri = iri_value(t, what)?;
    [RR, RML, RML_V1, QL]
        .iter()
        .find_map(|ns| iri.strip_prefix(ns))
        .map(str::to_owned)
        .ok_or_else(|| format!("unsupported {what} {iri}"))
}

/// Parse an R2RML or RML mapping document (Turtle) into a [`Mapping`], failing loudly on any
/// construct outside the supported subset.
fn parse_mapping(mapping_ttl: &str) -> Result<Mapping, String> {
    // Resolve relative IRIs (the conventional `<#TriplesMap1>` style) against the same base
    // the W3C R2RML test suite uses; map-node identity is internal, so the exact base is
    // immaterial to the generated triples.
    let g = sparq_core::Graph::load_str_with_base(mapping_ttl, "turtle", "http://example.com/base/")
        .map_err(|e| format!("parsing mapping: {e}"))?;
    let res = sparq_engine::query(&g, "SELECT ?s ?p ?o WHERE { ?s ?p ?o }")
        .map_err(|e| format!("reading mapping graph: {e}"))?;
    // The parser labels blank nodes at random. Number them instead, so that one mapping always
    // writes its statements in the same order.
    let mut numbers: HashMap<oxrdf::BlankNode, usize> = HashMap::new();
    let mut numbered = |term: &oxrdf::Term| match term {
        oxrdf::Term::BlankNode(b) => {
            let next = numbers.len();
            let number = *numbers.entry(b.clone()).or_insert(next);
            oxrdf::BlankNode::new_unchecked(format!("m{number:08}")).into()
        }
        other => other.clone(),
    };
    let mut adj: HashMap<String, Vec<(String, oxrdf::Term)>> = HashMap::new();
    for row in &res.rows {
        let (Some(Some(s)), Some(Some(p)), Some(Some(o))) = (row.first(), row.get(1), row.get(2)) else {
            return Err("unexpected unbound value in mapping graph".into());
        };
        let p_iri = iri_value(p, "predicate")?;
        let p_iri = mapping_term(&p_iri)?.map(|local| format!("{RR}{local}")).unwrap_or(p_iri);
        adj.entry(term_key(&numbered(s))).or_default().push((p_iri, numbered(o)));
    }
    let rr = RrGraph { adj };
    // A triples map is any resource with an rr:logicalTable (R2RML's structural definition), or
    // with an rml:logicalSource.
    let mut tms: Vec<(String, Logical)> = Vec::new();
    let mut keys: Vec<&String> = rr.adj.keys().collect();
    keys.sort(); // deterministic emission order
    for node in keys {
        let logical = match (rr.prop1(node, "logicalTable")?, rr.prop1(node, "logicalSource")?) {
            (Some(lt), None) => logical_table(&rr, node, &term_key(lt))?,
            (None, Some(ls)) => logical_source(&rr, node, &term_key(ls))?,
            (Some(_), Some(_)) => {
                return Err(format!("triples map {node} has both rr:logicalTable and rml:logicalSource"))
            }
            (None, None) => {
                if let Some(p) = ["subjectMap", "predicateObjectMap"].iter().find(|p| rr.props(node, p).next().is_some())
                {
                    return Err(format!("{node} has rr:{p}, but no rr:logicalTable or rml:logicalSource"));
                }
                continue;
            }
        };
        tms.push((node.clone(), logical));
    }
    // A mapping in a language that is not known here must not pass for one that generates nothing.
    // An empty document does generate nothing (W3C test case R2RMLTC0000).
    if tms.is_empty() && !res.rows.is_empty() {
        return Err("the mapping has no triples map (nothing in it has rr:logicalTable or rml:logicalSource)".into());
    }
    Ok(Mapping { rr, tms })
}

fn logical_table(rr: &RrGraph, node: &str, lt: &str) -> Result<Logical, String> {
    let version = rr.props(lt, "sqlVersion").next().is_some();
    match (rr.text1(lt, "tableName")?, rr.text1(lt, "sqlQuery")?) {
        // The version only says how the author wrote the query. It asks nothing of the reader.
        (None, Some(sql)) => Ok(Logical::Query(sql)),
        (Some(_), _) if version => Err(format!("rr:sqlVersion of {node} needs an rr:sqlQuery")),
        (Some(name), None) => Ok(Logical::Table(undelimited(&name))),
        (Some(_), Some(_)) => Err(format!("logical table of {node} has both rr:tableName and rr:sqlQuery")),
        (None, None) => Err(format!("logical table of {node} has no rr:tableName or rr:sqlQuery")),
    }
}

/// An SQL name without the `"` around it.
fn undelimited(name: &str) -> String {
    match name.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        Some(inner) => inner.replace("\"\"", "\""),
        None => name.to_owned(),
    }
}

/// An `rml:logicalSource`: `rml:source` is the name of a file, or a resource with an `rml:path`.
fn logical_source(rr: &RrGraph, node: &str, ls: &str) -> Result<Logical, String> {
    let source =
        rr.prop1(ls, "source")?.ok_or_else(|| format!("logical source of {node} has no rml:source"))?;
    if let Some(p) = ["tableName", "sqlQuery"].iter().find(|p| rr.props(ls, p).next().is_some()) {
        return Err(format!(
            "logical source of {node} has rr:{p}: give a table or query as rml:iterator, with \
             rml:referenceFormulation rml:SQL2008Table or rml:SQL2008Query"
        ));
    }
    let mut nulls = Vec::new();
    let file = match source {
        oxrdf::Term::Literal(l) => l.value().to_owned(),
        other => {
            let source = term_key(other);
            for null in rr.props(&source, "null") {
                nulls.push(lit_value(null, "rml:null")?);
            }
            nulls.sort();
            for (property, supported) in
                [("encoding", &["UTF-8"] as &[&str]), ("compression", &["none", "gzip"])]
            {
                if let Some(value) = rr.prop1(&source, property)? {
                    let value = vocabulary_value(value, &format!("rml:{property}"))?;
                    if !supported.contains(&value.as_str()) {
                        return Err(format!("unsupported rml:{property} rml:{value} of {node}"));
                    }
                }
            }
            // `rml:root` says where a relative path starts. Files are given on the command line,
            // so the path only has to tell them apart.
            rr.text1(&source, "path")?.ok_or_else(|| {
                format!("rml:source of {node} has to be a file name, or a resource with an rml:path")
            })?
        }
    };
    let iterator = rr.text1(ls, "iterator")?;
    let formulation = match rr.prop1(ls, "referenceFormulation")? {
        Some(t) => vocabulary_value(t, "rml:referenceFormulation")?,
        None if json::is_json(&file) => "JSONPath".to_owned(),
        None => "CSV".to_owned(),
    };
    let format = match formulation.as_str() {
        "JSONPath" => Format::Json { iterator },
        "CSV" if iterator.is_none() => Format::Csv,
        "CSV" => return Err(format!("the CSV source of {node} must not have an rml:iterator")),
        "SQL2008Table" | "SQL2008Query" => {
            let sql = iterator.ok_or_else(|| {
                format!("the rml:{formulation} source of {node} needs a table or query as its rml:iterator")
            })?;
            if formulation == "SQL2008Table" {
                Format::SqlTable(undelimited(&sql))
            } else {
                Format::SqlQuery(sql)
            }
        }
        other => {
            return Err(format!(
                "unsupported rml:referenceFormulation {other} of {node} (CSV, JSONPath, SQL2008Table and SQL2008Query work)"
            ))
        }
    };
    Ok(Logical::File { file, format, nulls })
}

/// Where a term map stands, which decides its default term type and which types it may have.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Position {
    Subject,
    Predicate,
    Object,
    Graph,
    Datatype,
    Language,
}

impl Position {
    fn name(self) -> &'static str {
        match self {
            Position::Subject => "subject",
            Position::Predicate => "predicate",
            Position::Object => "object",
            Position::Graph => "graph",
            Position::Datatype => "datatype",
            Position::Language => "language",
        }
    }
}

/// Where the value of an expression comes from: exactly one of `rr:template`, `rr:column`
/// (`rml:reference` in RML) and `rr:constant`.
fn value_spec(rr: &RrGraph, node: &str, pos: Position, src: &mut Source) -> Result<ValueSpec, String> {
    let template = rr.text1(node, "template")?;
    let column = rr.text1(node, "column")?;
    let reference = rr.text1(node, "reference")?;
    let constant = rr.prop1(node, "constant")?;
    let n_kinds = [template.is_some(), column.is_some(), reference.is_some(), constant.is_some()]
        .iter()
        .filter(|b| **b)
        .count();
    if n_kinds != 1 {
        return Err(format!(
            "term map {node} must have exactly one of rr:template / rr:column / rml:reference / rr:constant (found {n_kinds})"
        ));
    }
    if let Some(t) = template {
        return Ok(ValueSpec::Template(parse_template(&t, &mut |name| src.resolve(name), false)?));
    }
    match (column.or(reference), constant) {
        (Some(name), _) => Ok(ValueSpec::Column(src.resolve(&name)?)),
        (None, Some(t)) => Ok(ValueSpec::Constant(constant_term(t, pos)?)),
        (None, None) => Err(format!("term map {node} has no value")),
    }
}

/// Build the [`TermSpec`] of one term-map node.
fn term_spec(rr: &RrGraph, node: &str, pos: Position, src: &mut Source) -> Result<TermSpec, String> {
    let value = value_spec(rr, node, pos, src)?;
    let datatype = rr.prop1(node, "datatype")?.map(|t| iri_value(t, "rr:datatype")).transpose()?;
    let language = rr.text1(node, "language")?;
    let datatype_map = rr.prop1(node, "datatypeMap")?.map(term_key);
    let language_map = rr.prop1(node, "languageMap")?.map(term_key);
    if let Some(l) = &language {
        check_language(l)?;
    }
    if datatype.is_some() && language.is_some() {
        return Err(format!("term map {node} has both rr:datatype and rr:language"));
    }
    let typed = [datatype.is_some(), language.is_some(), datatype_map.is_some(), language_map.is_some()]
        .iter()
        .filter(|b| **b)
        .count();
    if typed > 1 {
        return Err(format!("term map {node} has more than one datatype or language"));
    }
    let explicit = rr.prop1(node, "termType")?.map(|t| vocabulary_value(t, "rr:termType")).transpose()?;
    let term_type = explicit.clone().unwrap_or_else(|| {
        // R2RML §7.4.1 defaults: object position is a Literal iff the map is
        // column-valued or carries rr:datatype/rr:language; everything else is an IRI.
        let literal = match pos {
            Position::Object => typed == 1 || matches!(value, ValueSpec::Column(_)),
            Position::Language => true,
            _ => false,
        };
        if literal { "Literal" } else { "IRI" }.to_owned()
    });
    if typed == 1 && term_type != "Literal" {
        return Err(format!("term map {node}: rr:datatype/rr:language require rr:termType rr:Literal"));
    }
    let kind = match term_type.as_str() {
        "IRI" => TermKind::Iri(IriKind::Iri),
        "URI" => TermKind::Iri(IriKind::Uri),
        "UnsafeIRI" => TermKind::Iri(IriKind::UnsafeIri),
        "UnsafeURI" => TermKind::Iri(IriKind::UnsafeUri),
        "BlankNode" => {
            if !matches!(pos, Position::Subject | Position::Object) {
                // R2RML: predicate maps and graph maps must generate IRIs.
                return Err(format!("{} map {node} cannot be a blank node", pos.name()));
            }
            TermKind::Blank
        }
        "Literal" => {
            if !matches!(pos, Position::Object | Position::Language) {
                return Err(format!("term map {node}: rr:Literal is only valid in object position"));
            }
            match (datatype, language, datatype_map, language_map) {
                (Some(dt), ..) if dt == XSD_STRING => TermKind::LitPlain,
                (Some(dt), ..) => TermKind::LitTyped(dt),
                (_, Some(l), ..) => TermKind::LitLang(l),
                (_, _, Some(map), _) => {
                    TermKind::LitDatatypeMap(Box::new(term_spec(rr, &map, Position::Datatype, src)?))
                }
                (_, _, _, Some(map)) => {
                    TermKind::LitLanguageMap(Box::new(term_spec(rr, &map, Position::Language, src)?))
                }
                _ => TermKind::LitNatural,
            }
        }
        other => return Err(format!("unsupported rr:termType rr:{other}")),
    };
    // A constant is the term itself, so an explicit type can only repeat what it is.
    if let (Some(explicit), ValueSpec::Constant(t)) = (&explicit, &value) {
        let agrees = match t {
            GenTerm::Iri(_) => matches!(kind, TermKind::Iri(_)),
            GenTerm::Blank(_) => matches!(kind, TermKind::Blank),
            GenTerm::Lit { .. } => explicit == "Literal",
        };
        if !agrees {
            return Err(format!("term map {node}: rr:constant is not of the rr:termType rr:{explicit}"));
        }
    }
    Ok(TermSpec { value, kind })
}

/// The spec of a constant term. Its kind has no effect; the value is the term.
fn constant_spec(term: GenTerm) -> TermSpec {
    TermSpec { value: ValueSpec::Constant(term), kind: TermKind::LitPlain }
}

/// Convert an `rr:constant` (or `rr:subject`/`rr:predicate`/`rr:object` shortcut) value.
fn constant_term(t: &oxrdf::Term, pos: Position) -> Result<GenTerm, String> {
    match t {
        oxrdf::Term::NamedNode(n) => Ok(GenTerm::Iri(n.as_str().to_owned())),
        oxrdf::Term::Literal(l) => {
            if !matches!(pos, Position::Object | Position::Language) {
                return Err(format!("constant literal {l} is only valid in object position"));
            }
            // With the base direction of RDF 1.2, as N-Triples writes it: `ar--rtl`.
            let lang = l.language().map(|tag| match l.direction() {
                Some(direction) => format!("{tag}--{direction}"),
                None => tag.to_owned(),
            });
            let dt = if lang.is_some() || l.datatype().as_str() == XSD_STRING {
                None
            } else {
                Some(l.datatype().as_str().to_owned())
            };
            Ok(GenTerm::Lit { value: l.value().to_owned(), datatype: dt, lang })
        }
        other => Err(format!("unsupported constant term {other} (blank-node constants are not shared-scope-safe)")),
    }
}

/// The subject map of a triples map — its `rr:subjectMap` node or the `rr:subject` constant
/// shortcut (exactly one). Shared by [`compile_tm`] and the join pre-scan, which needs the
/// PARENT's subject map.
fn subject_of(m: &Mapping, tm_key: &str, src: &mut Source) -> Result<TermSpec, String> {
    let rr = &m.rr;
    match (rr.prop1(tm_key, "subjectMap")?, rr.prop1(tm_key, "subject")?) {
        (Some(sm), None) => term_spec(rr, &term_key(sm), Position::Subject, src),
        (None, Some(c)) => Ok(constant_spec(constant_term(c, Position::Subject)?)),
        (None, None) => Err(format!("triples map {tm_key} has no rr:subjectMap / rr:subject")),
        (Some(_), Some(_)) => Err(format!("triples map {tm_key} has both rr:subjectMap and rr:subject")),
    }
}

/// The `rr:class`es of a triples map, serialised and sorted.
fn classes_of(rr: &RrGraph, subject_map: &str) -> Result<Vec<String>, String> {
    let mut classes = rr
        .props(subject_map, "class")
        .map(|c| Ok(format!("<{}>", iri_value(c, "rr:class")?)))
        .collect::<Result<Vec<_>, String>>()?;
    classes.sort();
    Ok(classes)
}

/// The `rr:graph` constants + `rr:graphMap` term maps attached to one subject / predicate-object
/// map node. (sq-u1z86)
fn graph_specs(rr: &RrGraph, node: &str, src: &mut Source) -> Result<Vec<TermSpec>, String> {
    let mut out: Vec<TermSpec> = Vec::new();
    for g in rr.props(node, "graph") {
        out.push(constant_spec(constant_term(g, Position::Graph)?));
    }
    let mut keys: Vec<String> = rr.props(node, "graphMap").map(term_key).collect();
    keys.sort(); // deterministic emission order
    for key in keys {
        out.push(term_spec(rr, &key, Position::Graph, src)?);
    }
    Ok(out)
}

/// The base for relative IRIs of one triples map: its `rml:baseIRI`, or `--base`.
fn base_of(rr: &RrGraph, tm_key: &str, base: Option<&str>) -> Result<Option<String>, String> {
    Ok(match rr.prop1(tm_key, "baseIRI")? {
        Some(t) => Some(iri_value(t, "rml:baseIRI")?),
        None => base.map(str::to_owned),
    })
}

/// Opens a logical source. Threading it through the compiler is what lets a referencing object
/// map pre-scan the source of its PARENT.
type SourceOpener<'a> = &'a mut dyn FnMut(&Logical) -> Result<Source, String>;

/// Compile one triples map against its source. `provenance` is the `--row-provenance`
/// row IRI for THIS source (`None` = off); `open` resolves parent sources for joins.
fn compile_tm(
    m: &Mapping,
    tm_key: &str,
    src: &mut Source,
    base: Option<&str>,
    provenance: Option<TermSpec>,
    open: SourceOpener,
) -> Result<CompiledMap, String> {
    let rr = &m.rr;
    let subject = subject_of(m, tm_key, src)?;
    let (classes, graphs) = match rr.prop1(tm_key, "subjectMap")?.map(term_key) {
        Some(sm) => (classes_of(rr, &sm)?, graph_specs(rr, &sm, src)?),
        None => (Vec::new(), Vec::new()),
    };
    let mut poms: Vec<CompiledPom> = Vec::new();
    let mut pom_keys: Vec<String> = rr.props(tm_key, "predicateObjectMap").map(term_key).collect();
    pom_keys.sort(); // deterministic emission order
    for pom_key in pom_keys {
        let mut predicates: Vec<TermSpec> = Vec::new();
        for p in rr.props(&pom_key, "predicate") {
            predicates.push(constant_spec(constant_term(p, Position::Predicate)?));
        }
        for pm in rr.props(&pom_key, "predicateMap") {
            predicates.push(term_spec(rr, &term_key(pm), Position::Predicate, src)?);
        }
        let mut objects: Vec<ObjectSpec> = Vec::new();
        for o in rr.props(&pom_key, "object") {
            objects.push(ObjectSpec::Term(constant_spec(constant_term(o, Position::Object)?)));
        }
        let mut om_keys: Vec<String> = rr.props(&pom_key, "objectMap").map(term_key).collect();
        om_keys.sort(); // deterministic emission order
        for om_key in om_keys {
            // A REFERENCING object map (rr:parentTriplesMap) joins into another table; every
            // other object map is an ordinary term map over this row.
            objects.push(match rr.prop1(&om_key, "parentTriplesMap")?.cloned() {
                Some(parent) => compile_ref(m, tm_key, &om_key, &parent, src, base, open)?,
                None => ObjectSpec::Term(term_spec(rr, &om_key, Position::Object, src)?),
            });
        }
        if predicates.is_empty() || objects.is_empty() {
            return Err(format!("predicate-object map {pom_key} needs at least one predicate and one object"));
        }
        poms.push(CompiledPom { predicates, objects, graphs: graph_specs(rr, &pom_key, src)? });
    }
    Ok(CompiledMap {
        subject,
        classes,
        poms,
        graphs,
        provenance,
        base: base_of(rr, tm_key, base)?,
        width: src.width(),
    })
}

/// One side of a join condition: `rr:child "x"`, or in RML an expression in `rml:childMap`.
fn join_side(rr: &RrGraph, condition: &str, side: &str, src: &mut Source) -> Result<ValueSpec, String> {
    let map = rr.prop1(condition, &format!("{side}Map"))?;
    match (rr.text1(condition, side)?, map) {
        (Some(reference), None) => Ok(ValueSpec::Column(src.resolve(&reference)?)),
        (None, Some(map)) => value_spec(rr, &term_key(map), Position::Object, src),
        (None, None) => Err(format!("join condition {condition} has no rr:{side}")),
        (Some(_), Some(_)) => Err(format!("join condition {condition} has both rr:{side} and rml:{side}Map")),
    }
}

/// (sq-u1z86) Compile a referencing object map into a [`RefJoin`]: resolve the
/// `rr:joinCondition`s, then PRE-SCAN the parent source once into the `key tuple → parent
/// subjects` hash index the child records probe as they stream.
fn compile_ref(
    m: &Mapping,
    tm_key: &str,
    om_key: &str,
    parent: &oxrdf::Term,
    child_src: &mut Source,
    base: Option<&str>,
    open: SourceOpener,
) -> Result<ObjectSpec, String> {
    let rr = &m.rr;
    for p in
        ["template", "column", "reference", "constant", "datatype", "language", "datatypeMap", "languageMap", "termType"]
    {
        if rr.prop1(om_key, p)?.is_some() {
            return Err(format!("referencing object map {om_key} must not also have rr:{p}"));
        }
    }
    let parent_key = term_key(parent);
    let logical = |key: &str| m.tms.iter().find(|(k, _)| k == key).map(|(_, l)| l);
    let parent_logical = logical(&parent_key).ok_or_else(|| {
        format!("rr:parentTriplesMap {parent_key} is not a triples map with an rr:logicalTable or rml:logicalSource")
    })?;
    let mut jc_keys: Vec<String> = rr.props(om_key, "joinCondition").map(term_key).collect();
    jc_keys.sort(); // key-tuple order must be stable across child and parent
    let parent_base = base_of(rr, &parent_key, base)?;
    if jc_keys.is_empty() {
        // Without a condition, R2RML runs the child's query alone (§8.1): the parent's subject
        // map applies to the child's own record. That only makes sense over the same source.
        if logical(tm_key) != Some(parent_logical) || parent_base != base_of(rr, tm_key, base)? {
            return Err(format!(
                "referencing object map {om_key} has no rr:joinCondition, and its parent reads another source"
            ));
        }
        return Ok(ObjectSpec::Term(subject_of(m, &parent_key, child_src)?));
    }
    let mut parent_src =
        open(parent_logical).map_err(|e| format!("parent logical {parent_logical} of {om_key}: {e}"))?;
    let subject = subject_of(m, &parent_key, &mut parent_src)?;
    let mut child: Vec<ValueSpec> = Vec::with_capacity(jc_keys.len());
    let mut parent_values: Vec<ValueSpec> = Vec::with_capacity(jc_keys.len());
    for jc in &jc_keys {
        child.push(join_side(rr, jc, "child", child_src)?);
        parent_values.push(join_side(rr, jc, "parent", &mut parent_src)?);
    }
    let width = parent_src.width();
    let mut index: HashMap<Vec<String>, Vec<GenTerm>> = HashMap::new();
    let mut row_num: u64 = 0;
    for row in parent_src.into_rows()? {
        let row = row.map_err(|e| format!("parent {parent_logical}: {e}"))?;
        row_num += 1;
        if row.width() != width {
            return Err(format!(
                "ragged CSV row {row_num} in parent {parent_logical}: {} field(s), header has {width}",
                row.width()
            ));
        }
        // SQL join semantics: a NULL (empty) key cell joins to nothing, so it never enters
        // the index — and neither does a row whose subject map is itself NULL.
        let keys = join_keys(&parent_values, &row, row_num)?;
        if keys.is_empty() {
            continue;
        }
        each_term(&subject, &row, row_num, parent_base.as_deref(), &mut |s| {
            if matches!(s, GenTerm::Lit { .. }) {
                return Err(format!("parent subject map generated a literal on row {row_num} of {parent_logical}"));
            }
            for key in &keys {
                let bucket = index.entry(key.clone()).or_default();
                // The same key can repeat; the RDF output is a SET, so identical subjects collapse.
                if !bucket.contains(&s) {
                    bucket.push(s.clone());
                }
            }
            Ok(())
        })?;
    }
    Ok(ObjectSpec::Ref(RefJoin { child, index: std::sync::Arc::new(index) }))
}

// ---------------------------------------------------------------------------------------------
// CLI driver
// ---------------------------------------------------------------------------------------------

/// The file stem used as the logical table name: file name minus directory, minus one
/// compression extension (`.gz`/`.zst`/`.zstd`/`.bz2`), minus one format extension.
fn table_stem(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    // Only in lower case: the stem is part of the generated IRIs, which must not change.
    let name = match sparq_codec::split_extension(name) {
        (stem, _) if name[stem.len()..].bytes().any(|b| b.is_ascii_uppercase()) => name,
        (stem, _) => stem,
    };
    match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_owned(),
        _ => name.to_owned(),
    }
}

fn die(msg: impl std::fmt::Display) -> ! {
    eprintln!("error: {msg}");
    std::process::exit(1);
}

fn usage() -> ! {
    eprintln!(
        "usage: sparq-cli tabular <file[.gz|.zst|.bz2]> [<name>=<file> ...] [flags]\n\
         \n  Reads CSV, JSON and (built with --features tabular-sqlite) SQLite files.\
         \n  direct mapping (default; a JSON file needs a mapping):\
         \n    --base <iri>        vocabulary/subject base (default http://example.com/)\
         \n    --template <tpl>    CSV: subject IRI template; {{col}} + {{_row}} placeholders\
         \n                        (default <base><table>/row/{{_row}})\
         \n    --class <iri|none>  per-row rdf:type (default <base><table>); SQLite: none only\
         \n    --no-infer          no datatypes (all cells plain strings)\
         \n    <table>=<file.db>   only this table of an SQLite file (default: all)\
         \n  R2RML and RML:\
         \n    --mapping <map.ttl> execute the mapping (rr:tableName = CSV file stem, explicit\
         \n                        <name>=<csv>, or a table or view of an SQLite file;\
         \n                        rr:sqlQuery runs on the SQLite file; rml:source = file\
         \n                        name, or explicit <source>=<file>)\
         \n                        joins (rr:parentTriplesMap + rr:joinCondition) and named\
         \n                        graphs (rr:graphMap/rr:graph -> N-Quads) are supported\
         \n  common:\
         \n    --row-provenance    also emit <subject> prov:wasDerivedFrom\
         \n                        <base><table>/row/{{_row}}\
         \n    --sep <char|tab>    field separator (default ',')\
         \n    --out <file.nt|.nq[.gz|.zst|.bz2]>  stream the triples/quads out instead of loading\
         \n    --query <sparql> [--format <table|tsv|csv|xml|json|ntriples>] [--count]\
         \n                        run one query over the loaded graph"
    );
    std::process::exit(2);
}

struct Flags {
    files: Vec<(Option<String>, String)>, // (explicit table name, path)
    mapping: Option<String>,
    base: Option<String>,
    template: Option<String>,
    class: Option<String>,
    sep: u8,
    infer: bool,
    row_provenance: bool,
    out: Option<String>,
    query: Option<String>,
}

fn parse_flags(args: &[String]) -> Flags {
    let mut f = Flags {
        files: Vec::new(),
        mapping: None,
        base: None,
        template: None,
        class: None,
        sep: b',',
        infer: true,
        row_provenance: false,
        out: None,
        query: None,
    };
    let mut i = 2;
    let value = |args: &[String], i: usize| -> String {
        args.get(i + 1).cloned().unwrap_or_else(|| {
            eprintln!("{} needs a value", args[i]);
            std::process::exit(2);
        })
    };
    while i < args.len() {
        match args[i].as_str() {
            "--mapping" => {
                f.mapping = Some(value(args, i));
                i += 2;
            }
            "--base" => {
                f.base = Some(value(args, i));
                i += 2;
            }
            "--template" => {
                f.template = Some(value(args, i));
                i += 2;
            }
            "--class" => {
                f.class = Some(value(args, i));
                i += 2;
            }
            "--sep" => {
                let v = value(args, i);
                f.sep = match v.as_str() {
                    "tab" | "\\t" => b'\t',
                    s if s.len() == 1 && s.is_ascii() => s.as_bytes()[0],
                    _ => {
                        eprintln!("--sep must be a single ASCII character (or 'tab')");
                        std::process::exit(2);
                    }
                };
                i += 2;
            }
            "--no-infer" => {
                f.infer = false;
                i += 1;
            }
            // (sq-u1z86) Mode-agnostic: row provenance applies to direct mapping
            // AND R2RML, so it is deliberately absent from the direct-mapping-only check.
            "--row-provenance" => {
                f.row_provenance = true;
                i += 1;
            }
            "--out" => {
                f.out = Some(value(args, i));
                i += 2;
            }
            "--query" => {
                f.query = Some(value(args, i));
                i += 2;
            }
            // `--format`/`--count` belong to the query-result emission (read again by
            // `out_format_flag`); just step over them here.
            "--format" => i += 2,
            "--count" => i += 1,
            flag if flag.starts_with("--") => {
                eprintln!("unknown flag {flag}");
                usage();
            }
            positional => {
                match positional.split_once('=') {
                    Some((name, path)) if !name.is_empty() && !path.is_empty() => {
                        f.files.push((Some(name.to_owned()), path.to_owned()));
                    }
                    _ => f.files.push((None, positional.to_owned())),
                }
                i += 1;
            }
        }
    }
    if f.files.is_empty() {
        usage();
    }
    if f.mapping.is_some() && (f.template.is_some() || f.class.is_some() || !f.infer) {
        eprintln!("--template/--class/--no-infer are direct-mapping flags; they do not apply with --mapping");
        std::process::exit(2);
    }
    f
}

/// A CSV row stream over the CLI's transparently-decompressing reader.
type FileRows = CsvRows<Box<dyn Read + Send>>;

/// Open one CSV, read its header, and return (header, the still-streaming row reader).
fn open_csv(path: &str, sep: u8) -> Result<(Vec<String>, FileRows), String> {
    let reader = crate::open_reader(path).map_err(|e| format!("opening {path}: {e}"))?;
    let mut rows = CsvRows::new(reader, sep);
    match rows.next() {
        Some(Ok(header)) => Ok((header, rows)),
        Some(Err(e)) => Err(format!("{path}: {e}")),
        None => Err(format!("{path}: empty CSV (no header row)")),
    }
}

type ChunkIter = Box<dyn Iterator<Item = Result<String, String>> + Send>;

/// A file from the command line.
struct InputFile {
    /// The `<name>` of `<name>=<path>`.
    name: Option<String>,
    path: String,
    /// Set for an SQLite file. All its tables and queries are read in one transaction.
    database: Option<sqlite::Database>,
}

impl InputFile {
    fn open((name, path): &(Option<String>, String)) -> Result<InputFile, String> {
        let database = if is_sqlite(path)? { Some(sqlite::Database::open(path)?) } else { None };
        Ok(InputFile { name: name.clone(), path: path.clone(), database })
    }

    /// The table that a CSV file stands for.
    fn table(&self) -> String {
        self.name.clone().unwrap_or_else(|| table_stem(&self.path))
    }
}

/// Is this an SQLite file? That is decided by its first bytes, whatever its name is. A pipe or
/// descriptor is left alone, because its start can be read only once.
fn is_sqlite(path: &str) -> Result<bool, String> {
    let regular = std::fs::metadata(path).is_ok_and(|m| m.is_file());
    if !regular || crate::is_descriptor_or_device_path(std::path::Path::new(path)) {
        return Ok(false);
    }
    // A file that can't be read is reported when it is opened for its content.
    let Ok(mut reader) = sparq_codec::open(path) else { return Ok(false) };
    let mut start = [0; 16];
    let found = reader.read_exact(&mut start).is_ok() && &start == b"SQLite format 3\0";
    if found && reader.codec().is_some() {
        return Err(format!("{path} is a compressed SQLite file, decompress it first"));
    }
    Ok(found)
}

/// Which file an `rml:source` names: the one given as `<source>=<path>` or by the same path,
/// else the only one with the same file name. A mapping never opens a file by itself.
fn bind_source(files: &[(Option<String>, String)], source: &str) -> Result<usize, String> {
    fn plain(path: &str) -> &str {
        path.trim_start_matches("./")
    }
    fn file_name(path: &str) -> &str {
        path.rsplit(['/', '\\']).next().unwrap_or(path)
    }
    let same_path = |i: &usize| match &files[*i] {
        (Some(name), _) => name == source,
        (None, path) => plain(path) == plain(source),
    };
    let same_name = |i: &usize| files[*i].0.is_none() && file_name(&files[*i].1) == file_name(source);
    let mut hits: Vec<usize> = (0..files.len()).filter(same_path).collect();
    if hits.is_empty() {
        hits = (0..files.len()).filter(same_name).collect();
    }
    match hits[..] {
        [i] => Ok(i),
        [] => Err(format!("the mapping reads {source:?}: give that file, or {source}=<path>")),
        _ => Err(format!("the mapping reads {source:?}, which matches several files; say which with {source}=<path>")),
    }
}

/// Opens the file behind a logical source.
fn open_source(logical: &Logical, file: &InputFile, sep: u8) -> Result<Source, String> {
    let path = &file.path;
    let (format, nulls) = match logical {
        Logical::Table(name) if file.database.is_some() => (Format::SqlTable(name.clone()), Vec::new()),
        Logical::Table(_) => (Format::Csv, Vec::new()),
        Logical::Query(sql) => (Format::SqlQuery(sql.clone()), Vec::new()),
        Logical::File { format, nulls, .. } => (format.clone(), nulls.clone()),
    };
    let input = match (format, &file.database) {
        (Format::SqlTable(name), Some(database)) => Input::Sqlite(database.table(&name)?),
        (Format::SqlQuery(sql), Some(database)) => Input::Sqlite(database.query(&sql)?),
        (Format::SqlTable(_) | Format::SqlQuery(_), None) => {
            return Err(format!("{path} is not an SQLite file, so it has no tables or queries"))
        }
        (Format::Csv | Format::Json { .. }, Some(_)) => {
            return Err(format!(
                "{path} is an SQLite file: its rml:referenceFormulation has to be rml:SQL2008Table or rml:SQL2008Query"
            ))
        }
        (Format::Csv, None) => {
            let (header, rows) = open_csv(path, sep)?;
            Source::csv(header, rows)?.input
        }
        (Format::Json { iterator }, None) => Input::Json(json::JsonSource::new(path, iterator.as_deref())?),
    };
    Ok(Source { input, nulls })
}

/// The `--row-provenance` IRI of the records of a logical source.
fn source_row(logical: &Logical, file: &InputFile, base: &str, src: &mut Source) -> Result<TermSpec, String> {
    let (Input::Sqlite(rows), Some(database)) = (&mut src.input, &file.database) else {
        let table = match logical {
            Logical::Table(name) => name.clone(),
            _ => file.table(),
        };
        return row_term(base, &table);
    };
    match logical {
        Logical::Table(table) | Logical::File { format: Format::SqlTable(table), .. } => {
            database.row_term(table, base, rows)
        }
        _ => Err("--row-provenance needs a table: the result of a query has no rows of its own".into()),
    }
}

/// Drops the values that `rml:null` declares as NULL.
fn without_nulls(rows: RowIter, nulls: Vec<String>) -> RowIter {
    if nulls.is_empty() {
        return rows;
    }
    Box::new(rows.map(move |row| {
        row.map(|mut row| {
            match &mut row {
                Record::Text(cells) => cells.iter_mut().filter(|c| nulls.contains(c)).for_each(String::clear),
                Record::Values(columns) => {
                    columns.iter_mut().for_each(|c| c.retain(|v| !nulls.contains(&v.text)))
                }
            }
            row
        })
    }))
}

/// Which file a logical table name binds to: a CSV file with that stem (or `<name>=<path>`), or
/// an SQLite file with such a table. An exact match counts first, then a case-insensitive one;
/// ambiguity and misses are loud.
fn bind_table(files: &[InputFile], table: &str) -> Result<usize, String> {
    let hits = |same: fn(&str, &str) -> bool| -> Vec<usize> {
        let hit = |file: &InputFile| match &file.database {
            // `people=shop.db` stands for that table alone.
            Some(database) => {
                file.name.as_deref().is_none_or(|name| same(name, table)) && database.has(table)
            }
            None => same(&file.table(), table),
        };
        (0..files.len()).filter(|&i| hit(&files[i])).collect()
    };
    let mut found = hits(|a, b| a == b);
    if found.is_empty() {
        found = hits(|a, b| a.eq_ignore_ascii_case(b));
    }
    match found[..] {
        [i] => Ok(i),
        [] => {
            let mut known: Vec<String> = Vec::new();
            for file in files {
                match &file.database {
                    Some(database) => known.extend(database.names().into_iter().map(str::to_owned)),
                    None => known.push(file.table()),
                }
            }
            Err(format!(
                "no file has logical table {table:?} (tables: {known:?}; bind a CSV file explicitly with {table}=<path>)"
            ))
        }
        _ => Err(format!("logical table {table:?} matches multiple files")),
    }
}

/// Which file an `rr:sqlQuery` runs on: the only SQLite file.
fn bind_query(files: &[InputFile]) -> Result<usize, String> {
    match (0..files.len()).filter(|&i| files[i].database.is_some()).collect::<Vec<_>>()[..] {
        [i] => Ok(i),
        [] => Err("rr:sqlQuery needs an SQLite file as an argument; CSV files are read with rr:tableName".into()),
        _ => Err("rr:sqlQuery needs exactly one SQLite file; with more, name the file in an rml:logicalSource".into()),
    }
}

/// Assemble the per-file chunk iterators for the whole invocation, plus whether any compiled
/// map emits into a NAMED graph (`true` → the output is N-Quads and the load is a dataset load).
fn build_sources(f: &Flags) -> Result<(Vec<ChunkIter>, bool), String> {
    let base = f.base.clone().unwrap_or_else(|| "http://example.com/".to_owned());
    let mut srcs: Vec<ChunkIter> = Vec::new();
    let mut quads = false;
    match &f.mapping {
        None => {
            let opts = DirectOpts {
                base: base.clone(),
                template: f.template.clone(),
                class: match f.class.as_deref() {
                    None => None,
                    Some("none") => Some(None),
                    Some(iri) => Some(Some(iri.to_owned())),
                },
                infer: f.infer,
                provenance: f.row_provenance,
            };
            for file in &f.files {
                let InputFile { name, path, database } = InputFile::open(file)?;
                if let Some(database) = database {
                    for (source, map) in database.direct(name.as_deref(), &opts)? {
                        srcs.push(Box::new(MappedRows { rows: source.rows(), map, row_num: 0, failed: false }));
                    }
                    continue;
                }
                if json::is_json(&path) {
                    return Err(format!("{path}: a JSON file needs an RML mapping (--mapping <rml.ttl>)"));
                }
                let table = name.unwrap_or_else(|| table_stem(&path));
                let (header, rows) = open_csv(&path, f.sep)?;
                let map = compile_direct(&header, &table, &opts).map_err(|e| format!("{path}: {e}"))?;
                let rows = Source::csv(header, rows)?.into_rows()?;
                srcs.push(Box::new(MappedRows { rows, map, row_num: 0, failed: false }));
            }
        }
        Some(mapping_path) => {
            let mut ttl = String::new();
            crate::open_reader(mapping_path)
                .and_then(|mut r| r.read_to_string(&mut ttl))
                .map_err(|e| format!("reading {mapping_path}: {e}"))?;
            let m = parse_mapping(&ttl)?;
            // Bind each triples map's table, query or source to a file.
            let files = f.files.iter().map(InputFile::open).collect::<Result<Vec<_>, _>>()?;
            let bind = |logical: &Logical| match logical {
                Logical::Table(name) => bind_table(&files, name),
                Logical::Query(_) => bind_query(&files),
                Logical::File { file, .. } => bind_source(&f.files, file),
            };
            let mut used = vec![false; files.len()];
            {
                // The opener the compiler also uses to PRE-SCAN a join's parent source — which
                // is why a parent-only file counts as "used" and never warns.
                let mut open = |logical: &Logical| -> Result<Source, String> {
                    let idx = bind(logical)?;
                    used[idx] = true;
                    open_source(logical, &files[idx], f.sep)
                };
                for (tm_key, logical) in &m.tms {
                    let file = &files[bind(logical)?];
                    let mut src = open(logical)?;
                    let provenance =
                        f.row_provenance.then(|| source_row(logical, file, &base, &mut src)).transpose()?;
                    let map = compile_tm(&m, tm_key, &mut src, f.base.as_deref(), provenance, &mut open)
                        .map_err(|e| format!("{} ({logical}): {e}", file.path))?;
                    quads |= map.uses_graphs();
                    srcs.push(Box::new(MappedRows { rows: src.into_rows()?, map, row_num: 0, failed: false }));
                }
            }
            for (file, used) in files.iter().zip(used) {
                if !used {
                    let path = &file.path;
                    match file.database {
                        Some(_) => eprintln!("warning: {path} matched no triples map — it contributes nothing"),
                        None => eprintln!(
                            "warning: {path} (table {:?}) matched no triples map — it contributes nothing",
                            file.table()
                        ),
                    }
                }
            }
        }
    }
    Ok((srcs, quads))
}

/// Streams `reader` to the output `out_path`, compressed as its extension says, returning how
/// many statements (lines) it wrote. The [`crate::OutFile`] is published over the path only once
/// finished: the sink is dropped on any error, so its unfinished file is removed.
fn stream_out(reader: &mut NtReader, out_path: &str) -> Result<u64, String> {
    let mut sink = crate::OutFile::create(out_path)
        .and_then(|f| {
            let codec = sparq_codec::Codec::from_path(out_path);
            sparq_codec::Writer::new(std::io::BufWriter::new(f), codec)
        })
        .map_err(|e| format!("creating {out_path}: {e}"))?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut stmts: u64 = 0;
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        stmts += buf[..n].iter().filter(|&&b| b == b'\n').count() as u64;
        sink.write_all(&buf[..n])
            .map_err(|e| format!("writing {out_path}: {e}"))?;
    }
    sink.finish()
        .and_then(crate::finish_out)
        .map_err(|e| format!("finishing {out_path}: {e}"))?;
    Ok(stmts)
}

/// `sparq-cli tabular …` — see [`usage`] and the module docs for the exact contract.
pub(crate) fn cmd_tabular(args: &[String]) {
    let flags = parse_flags(args);
    // An output path a store's files or reserved names would be replaced by is a usage error
    // (exit 2), refused before any input is read.
    if let Some(out_path) = &flags.out {
        crate::refuse_output_in_store(out_path);
    }
    let (srcs, quads) = build_sources(&flags).unwrap_or_else(|e| die(e));
    let mut reader = NtReader::new(srcs);
    // A mapping with graph maps emits N-Quads; anything else keeps the N-Triples fast path.
    let kind = if quads { "quads" } else { "triples" };
    let t = Instant::now();

    if let Some(out_path) = &flags.out {
        // Stream N-Triples straight out — no graph build, constant memory. Any error drops the
        // sink (removing its unfinished file) before the process exits.
        let stmts = stream_out(&mut reader, out_path).unwrap_or_else(|e| die(e));
        eprintln!("wrote {stmts} {kind} to {out_path} in {:.3}s", t.elapsed().as_secs_f64());
        return;
    }

    let g = if quads {
        // Named graphs must survive into the store, and the dataset loader is
        // whole-document — so THIS is the one non-streaming path (documented on the module).
        let mut nq = String::new();
        reader.read_to_string(&mut nq).unwrap_or_else(|e| die(e));
        sparq_core::Graph::load_dataset(&nq, "nquads")
    } else {
        sparq_core::Graph::load_reader_parallel(reader, "ntriples")
    }
    .unwrap_or_else(|e| die(e));
    let secs = t.elapsed().as_secs_f64();
    let n = g.len() + g.named().iter().map(|(_, ng)| ng.len()).sum::<usize>();
    eprintln!(
        "loaded {n} {kind} in {secs:.3}s ({:.2} M/s) from tabular import",
        n as f64 / secs / 1e6
    );
    if let Some(q) = &flags.query {
        let count_only = args.iter().any(|a| a == "--count");
        crate::emit_query_results(&g, q, count_only, crate::out_format_flag(args));
    }
}

// ---------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn rows(csv: &str) -> Vec<Vec<String>> {
        CsvRows::new(Cursor::new(csv.as_bytes().to_vec()), b',')
            .collect::<Result<Vec<_>, _>>()
            .expect("csv parses")
    }

    fn rows_err(csv: &str) -> String {
        CsvRows::new(Cursor::new(csv.as_bytes().to_vec()), b',')
            .collect::<Result<Vec<Vec<String>>, _>>()
            .expect_err("csv must fail")
    }

    // ---- CSV reader --------------------------------------------------------------------

    #[test]
    fn csv_basic_lf_and_crlf_and_no_trailing_newline() {
        assert_eq!(rows("a,b\r\n1,2\n3,4"), vec![vec!["a", "b"], vec!["1", "2"], vec!["3", "4"]]);
    }

    #[test]
    fn csv_quoted_separator_newline_and_escaped_quote() {
        let got = rows("name,quote\n\"Doe, Jane\",\"said \"\"hi\"\"\nbye\"\n");
        assert_eq!(got, vec![vec!["name", "quote"], vec!["Doe, Jane", "said \"hi\"\nbye"]]);
    }

    #[test]
    fn csv_bom_stripped_and_blank_lines_skipped() {
        assert_eq!(rows("\u{feff}a,b\n\n1,2\n"), vec![vec!["a", "b"], vec!["1", "2"]]);
    }

    #[test]
    fn csv_empty_fields_kept() {
        assert_eq!(rows("a,b,c\n,,\n"), vec![vec!["a", "b", "c"], vec!["", "", ""]]);
    }

    #[test]
    fn csv_custom_separator() {
        let got: Vec<Vec<String>> = CsvRows::new(Cursor::new(b"a\tb\n1\t2\n".to_vec()), b'\t')
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(got, vec![vec!["a", "b"], vec!["1", "2"]]);
    }

    #[test]
    fn csv_loud_errors() {
        assert!(rows_err("a\"b\n").contains("stray"));
        assert!(rows_err("\"abc\n").contains("unterminated"));
        assert!(rows_err("a\rb\n").contains("bare CR"));
        assert!(rows_err("\"a\"x\n").contains("after the closing"));
        assert!(CsvRows::new(Cursor::new(vec![b'a', 0xFF, b'\n']), b',')
            .collect::<Result<Vec<Vec<String>>, _>>()
            .expect_err("invalid utf8")
            .contains("UTF-8"));
    }

    // ---- term helpers ------------------------------------------------------------------

    #[test]
    fn datatype_inference_exact() {
        let xsd = "http://www.w3.org/2001/XMLSchema#";
        assert_eq!(infer_datatype("42"), Some(format!("{xsd}integer")).as_deref());
        assert_eq!(infer_datatype("-7"), Some(format!("{xsd}integer")).as_deref());
        assert_eq!(infer_datatype("3.25"), Some(format!("{xsd}decimal")).as_deref());
        assert_eq!(infer_datatype("-0.5"), Some(format!("{xsd}decimal")).as_deref());
        assert_eq!(infer_datatype("6.02e23"), Some(format!("{xsd}double")).as_deref());
        assert_eq!(infer_datatype("1E-9"), Some(format!("{xsd}double")).as_deref());
        assert_eq!(infer_datatype("true"), Some(format!("{xsd}boolean")).as_deref());
        for s in ["", "hello", "1.2.3", "1e", "e9", ".", "+", "TRUE", "NaN", "INF", "0x1F", "12 "] {
            assert_eq!(infer_datatype(s), None, "{s:?} must stay a plain string");
        }
    }

    #[test]
    fn iri_safe_percent_encodes() {
        assert_eq!(iri_safe("Hello World/42?"), "Hello%20World%2F42%3F");
        assert_eq!(iri_safe("a-b.c_d~e"), "a-b.c_d~e");
        assert_eq!(iri_safe("café"), "café"); // non-ASCII kept (IRI, not URI)
    }

    #[test]
    fn nt_literal_escaping_exact() {
        assert_eq!(escape_literal("a\"b\\c\nd\te\r"), "a\\\"b\\\\c\\nd\\te\\r");
        assert_eq!(escape_literal("bell\u{7}"), "bell\\u0007");
    }

    #[test]
    fn blank_label_injective() {
        assert_eq!(blank_label("a b"), "a_20b");
        assert_ne!(blank_label("a_20b"), blank_label("a b")); // '_' itself is escaped
        assert_eq!(blank_label(""), "_empty");
    }

    #[test]
    fn check_iri_rejects_relative_and_bad_chars() {
        assert!(check_iri("http://example.com/x").is_ok());
        assert!(check_iri("row/1").is_err());
        assert!(check_iri("http://e.com/a b").is_err());
    }

    // ---- direct mapping ----------------------------------------------------------------

    fn direct_nt(csv: &str, opts: &DirectOpts, table: &str) -> Vec<String> {
        let mut all = CsvRows::new(Cursor::new(csv.as_bytes().to_vec()), b',');
        let header = all.next().unwrap().unwrap();
        let map = compile_direct(&header, table, opts).unwrap();
        let rows = Source::csv(header, all).unwrap().into_rows().unwrap();
        let mr = MappedRows { rows, map, row_num: 0, failed: false };
        let mut lines: Vec<String> = Vec::new();
        for chunk in mr {
            lines.extend(chunk.unwrap().lines().map(str::to_owned));
        }
        lines.sort();
        lines
    }

    fn dopts() -> DirectOpts {
        DirectOpts {
            base: "http://example.com/".into(),
            template: None,
            class: None,
            infer: true,
            provenance: false,
        }
    }

    #[test]
    fn direct_mapping_default_template_class_and_inference() {
        let lines = direct_nt("name,age\nalice,34\n", &dopts(), "people");
        assert_eq!(
            lines,
            vec![
                "<http://example.com/people/row/1> <http://example.com/people#age> \"34\"^^<http://www.w3.org/2001/XMLSchema#integer> .",
                "<http://example.com/people/row/1> <http://example.com/people#name> \"alice\" .",
                "<http://example.com/people/row/1> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://example.com/people> .",
            ]
        );
    }

    #[test]
    fn direct_mapping_custom_template_class_none_no_infer_null_cell() {
        let opts = DirectOpts {
            base: "http://example.com/".into(),
            template: Some("http://example.com/emp/{ID}".into()),
            class: Some(None),
            infer: false,
            provenance: false,
        };
        let lines = direct_nt("ID,name,age\n7,ann,\n", &opts, "emp");
        assert_eq!(
            lines,
            vec![
                // age is NULL → no triple; no rdf:type; "7" stays a plain string under --no-infer
                "<http://example.com/emp/7> <http://example.com/emp#ID> \"7\" .",
                "<http://example.com/emp/7> <http://example.com/emp#name> \"ann\" .",
            ]
        );
    }

    #[test]
    fn direct_mapping_iri_safe_encoding_in_predicates_and_subjects() {
        let opts = DirectOpts {
            base: "http://example.com/".into(),
            template: Some("http://example.com/x/{full name}".into()),
            class: Some(None),
            infer: true,
            provenance: false,
        };
        let lines = direct_nt("full name\nJane Doe\n", &opts, "my table");
        assert_eq!(
            lines,
            vec!["<http://example.com/x/Jane%20Doe> <http://example.com/my%20table#full%20name> \"Jane Doe\" ."]
        );
    }

    #[test]
    fn direct_mapping_header_errors() {
        assert!(compile_direct(&["a".into(), "a".into()], "t", &dopts()).unwrap_err().contains("duplicate"));
        assert!(compile_direct(&["a".into(), String::new()], "t", &dopts()).unwrap_err().contains("empty"));
    }

    #[test]
    fn ragged_row_is_loud() {
        let mut all = CsvRows::new(Cursor::new(b"a,b\n1\n".to_vec()), b',');
        let header = all.next().unwrap().unwrap();
        let map = compile_direct(&header, "t", &dopts()).unwrap();
        let rows = Source::csv(header, all).unwrap().into_rows().unwrap();
        let err = MappedRows { rows, map, row_num: 0, failed: false }
            .collect::<Result<Vec<_>, _>>()
            .unwrap_err();
        assert!(err.contains("ragged"), "{err}");
    }

    #[test]
    fn template_parsing_escapes_and_errors() {
        let hdr = vec!["a".to_string()];
        assert!(parse_template("x\\{y\\}z{a}", &mut |n| resolve_col(n, &hdr), false).is_ok());
        assert!(parse_template("{missing}", &mut |n| resolve_col(n, &hdr), false).unwrap_err().contains("not found"));
        assert!(parse_template("{a", &mut |n| resolve_col(n, &hdr), false).unwrap_err().contains("unclosed"));
        assert!(parse_template("a}b", &mut |n| resolve_col(n, &hdr), false).unwrap_err().contains("unbalanced"));
        assert!(parse_template("{_row}", &mut |n| resolve_col(n, &hdr), false).unwrap_err().contains("_row"));
        assert!(parse_template("{_row}", &mut |n| resolve_col(n, &hdr), true).is_ok());
    }

    #[test]
    fn resolve_col_exact_ci_delimited_ambiguous() {
        let hdr: Vec<String> = ["Name", "NAME", "Age"].map(String::from).to_vec();
        assert_eq!(resolve_col("Name", &hdr).unwrap(), 0); // exact wins
        assert_eq!(resolve_col("age", &hdr).unwrap(), 2); // case-insensitive fallback
        assert!(resolve_col("name", &hdr).unwrap_err().contains("ambiguous"));
        assert_eq!(resolve_col("\"NAME\"", &hdr).unwrap(), 1); // delimited = exact only
        assert!(resolve_col("\"name\"", &hdr).unwrap_err().contains("not found"));
    }

    // ---- R2RML -------------------------------------------------------------------------

    /// Run an R2RML mapping over in-memory CSV tables; sorted unique N-Triples/N-Quads out.
    fn r2rml_nt(mapping: &str, tables: &[(&str, &str)]) -> Result<Vec<String>, String> {
        r2rml_nt_prov(mapping, tables, false)
    }

    /// [`r2rml_nt`] with the `--row-provenance` prefix wired in (`http://example.com/<table>/row/`).
    fn r2rml_nt_prov(
        mapping: &str,
        tables: &[(&str, &str)],
        provenance: bool,
    ) -> Result<Vec<String>, String> {
        let m = parse_mapping(mapping)?;
        let owned: Vec<(String, String)> =
            tables.iter().map(|(n, c)| ((*n).to_owned(), (*c).to_owned())).collect();
        let mut open = |logical: &Logical| -> Result<Source, String> {
            let Logical::Table(table) = logical else { return Err("test: not a table".into()) };
            let (_, csv) = owned
                .iter()
                .find(|(n, _)| *n == *table)
                .ok_or_else(|| format!("test: no CSV for table {table}"))?;
            let mut rows = CsvRows::new(Cursor::new(csv.as_bytes().to_vec()), b',');
            let header = rows.next().ok_or("empty csv")??;
            Source::csv(header, rows)
        };
        let mut lines: Vec<String> = Vec::new();
        for (tm_key, logical) in &m.tms {
            let mut src = open(logical)?;
            let Logical::Table(table) = logical else { unreachable!() };
            let prov =
                provenance.then(|| row_term("http://example.com/", table)).transpose()?;
            let map = compile_tm(&m, tm_key, &mut src, None, prov, &mut open)?;
            for chunk in (MappedRows { rows: src.into_rows()?, map, row_num: 0, failed: false }) {
                lines.extend(chunk?.lines().map(str::to_owned));
            }
        }
        lines.sort();
        lines.dedup();
        Ok(lines)
    }

    const PREAMBLE: &str = "@prefix rr: <http://www.w3.org/ns/r2rml#> .\n@prefix ex: <http://example.com/> .\n@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n";

    #[test]
    fn r2rml_template_subject_class_and_column_object() {
        let mapping = format!(
            "{PREAMBLE}\
             ex:TM a rr:TriplesMap ;\n\
               rr:logicalTable [ rr:tableName \"student\" ] ;\n\
               rr:subjectMap [ rr:template \"http://example.com/{{ID}}/{{Name}}\" ; rr:class ex:Student ] ;\n\
               rr:predicateObjectMap [ rr:predicate ex:name ; rr:objectMap [ rr:column \"Name\" ] ] .\n"
        );
        let got = r2rml_nt(&mapping, &[("student", "ID,Name\n10,Venus Williams\n")]).unwrap();
        assert_eq!(
            got,
            vec![
                "<http://example.com/10/Venus%20Williams> <http://example.com/name> \"Venus Williams\" .",
                "<http://example.com/10/Venus%20Williams> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://example.com/Student> .",
            ]
        );
    }

    #[test]
    fn r2rml_datatype_language_constant_and_null() {
        let mapping = format!(
            "{PREAMBLE}\
             ex:TM rr:logicalTable [ rr:tableName \"t\" ] ;\n\
               rr:subjectMap [ rr:template \"http://example.com/r/{{id}}\" ] ;\n\
               rr:predicateObjectMap [ rr:predicate ex:age ; rr:objectMap [ rr:column \"age\" ; rr:datatype xsd:integer ] ] ;\n\
               rr:predicateObjectMap [ rr:predicate ex:label ; rr:objectMap [ rr:column \"label\" ; rr:language \"en\" ] ] ;\n\
               rr:predicateObjectMap [ rr:predicate ex:src ; rr:object \"csv\" ] .\n"
        );
        let got = r2rml_nt(&mapping, &[("t", "id,age,label\n1,33,alpha\n2,,beta\n")]).unwrap();
        assert_eq!(
            got,
            vec![
                "<http://example.com/r/1> <http://example.com/age> \"33\"^^<http://www.w3.org/2001/XMLSchema#integer> .",
                "<http://example.com/r/1> <http://example.com/label> \"alpha\"@en .",
                "<http://example.com/r/1> <http://example.com/src> \"csv\" .",
                // row 2: age is NULL → that triple only is skipped
                "<http://example.com/r/2> <http://example.com/label> \"beta\"@en .",
                "<http://example.com/r/2> <http://example.com/src> \"csv\" .",
            ]
        );
    }

    #[test]
    fn r2rml_column_iri_blank_node_and_predicate_map() {
        let mapping = format!(
            "{PREAMBLE}\
             ex:TM rr:logicalTable [ rr:tableName \"t\" ] ;\n\
               rr:subjectMap [ rr:column \"who\" ; rr:termType rr:IRI ] ;\n\
               rr:predicateObjectMap [\n\
                 rr:predicateMap [ rr:template \"http://example.com/p/{{prop}}\" ] ;\n\
                 rr:objectMap [ rr:column \"tag\" ; rr:termType rr:BlankNode ]\n\
               ] .\n"
        );
        let got = r2rml_nt(&mapping, &[("t", "who,prop,tag\nhttp://example.com/alice,knows,x 1\n")]).unwrap();
        assert_eq!(got, vec!["<http://example.com/alice> <http://example.com/p/knows> _:x_201 ."]);
    }

    #[test]
    fn r2rml_null_subject_skips_row_and_default_literal_termtype() {
        let mapping = format!(
            "{PREAMBLE}\
             ex:TM rr:logicalTable [ rr:tableName \"t\" ] ;\n\
               rr:subjectMap [ rr:template \"http://example.com/r/{{id}}\" ] ;\n\
               rr:predicateObjectMap [ rr:predicate ex:v ; rr:objectMap [ rr:column \"v\" ] ] .\n"
        );
        let got = r2rml_nt(&mapping, &[("t", "id,v\n,gone\n1,kept\n")]).unwrap();
        assert_eq!(got, vec!["<http://example.com/r/1> <http://example.com/v> \"kept\" ."]);
    }

    #[test]
    fn r2rml_empty_mapping_generates_nothing() {
        let got = r2rml_nt(PREAMBLE, &[]).unwrap();
        assert!(got.is_empty());
    }

    /// What this subset leaves out is a loud, fail-closed error — never a silent skip.
    #[test]
    fn r2rml_unsupported_constructs_fail_closed() {
        for (frag, needle) in [
            ("ex:TM rr:logicalTable [ rr:sqlVersion rr:SQL2008 ] .", "no rr:tableName or rr:sqlQuery"),
            (
                "ex:TM rr:logicalTable [ rr:tableName \"t\" ; rr:sqlVersion rr:SQL2008 ] .",
                "needs an rr:sqlQuery",
            ),
            (
                "ex:TM rr:logicalTable [ rr:tableName \"t\" ] ; rr:subjectMap [ rr:template \"http://e/{{x}}\" ; rr:inverseExpression \"{x} = 1\" ] .",
                "rr:inverseExpression",
            ),
        ] {
            let err = r2rml_nt(&format!("{PREAMBLE}{frag}\n"), &[("t", "x\n1\n")]).unwrap_err();
            assert!(err.contains(needle), "{err}");
        }
    }

    #[test]
    fn r2rml_shape_errors() {
        // both template and column
        let err = r2rml_nt(
            &format!(
                "{PREAMBLE}ex:TM rr:logicalTable [ rr:tableName \"t\" ] ;\n\
                 rr:subjectMap [ rr:template \"http://e/{{x}}\" ; rr:column \"x\" ] .\n"
            ),
            &[("t", "x\n1\n")],
        )
        .unwrap_err();
        assert!(err.contains("exactly one"), "{err}");
        // datatype + language together
        let err = r2rml_nt(
            &format!(
                "{PREAMBLE}ex:TM rr:logicalTable [ rr:tableName \"t\" ] ;\n\
                 rr:subjectMap [ rr:template \"http://e/{{x}}\" ] ;\n\
                 rr:predicateObjectMap [ rr:predicate ex:p ; rr:objectMap [ rr:column \"x\" ; rr:datatype xsd:int ; rr:language \"en\" ] ] .\n"
            ),
            &[("t", "x\n1\n")],
        )
        .unwrap_err();
        assert!(err.contains("both rr:datatype and rr:language"), "{err}");
        // missing subject
        let err = r2rml_nt(
            &format!("{PREAMBLE}ex:TM rr:logicalTable [ rr:tableName \"t\" ] .\n"),
            &[("t", "x\n1\n")],
        )
        .unwrap_err();
        assert!(err.contains("no rr:subjectMap"), "{err}");
    }

    #[test]
    fn r2rml_pom_cartesian_two_predicates_two_objects() {
        let mapping = format!(
            "{PREAMBLE}\
             ex:TM rr:logicalTable [ rr:tableName \"t\" ] ;\n\
               rr:subjectMap [ rr:template \"http://example.com/r/{{id}}\" ] ;\n\
               rr:predicateObjectMap [\n\
                 rr:predicate ex:p1 ; rr:predicate ex:p2 ;\n\
                 rr:objectMap [ rr:column \"a\" ] ; rr:objectMap [ rr:column \"b\" ]\n\
               ] .\n"
        );
        let got = r2rml_nt(&mapping, &[("t", "id,a,b\n1,x,y\n")]).unwrap();
        assert_eq!(got.len(), 4, "{got:?}");
        for (p, o) in [("p1", "x"), ("p1", "y"), ("p2", "x"), ("p2", "y")] {
            assert!(got.contains(&format!("<http://example.com/r/1> <http://example.com/{p}> \"{o}\" .")), "{got:?}");
        }
    }

    // ---- R2RML joins (sq-u1z86) --------------------------------------------------------

    const SPORT_CSV: &str = "ID,Name\n110,Tennis\n111,Football\n";
    /// Row 10 joins, row 11's key matches no parent, row 12's key is NULL.
    const STUDENT_CSV: &str = "ID,Name,Sport\n10,Venus,110\n11,Fred,999\n12,Ann,\n";

    fn join_mapping(condition: &str) -> String {
        format!(
            "{PREAMBLE}\
             ex:Sport rr:logicalTable [ rr:tableName \"sport\" ] ;\n\
               rr:subjectMap [ rr:template \"http://example.com/sport/{{ID}}\" ] .\n\
             ex:Student rr:logicalTable [ rr:tableName \"student\" ] ;\n\
               rr:subjectMap [ rr:template \"http://example.com/student/{{ID}}\" ] ;\n\
               rr:predicateObjectMap [ rr:predicate ex:plays ;\n\
                 rr:objectMap [ rr:parentTriplesMap ex:Sport ; {condition} ] ] .\n"
        )
    }

    /// The headline join: the child's `Sport` column keys into the parent's `ID`, and the
    /// generated object is the PARENT's subject IRI — with SQL NULL/no-match semantics.
    #[test]
    fn r2rml_join_parent_triples_map() {
        let got = r2rml_nt(
            &join_mapping("rr:joinCondition [ rr:child \"Sport\" ; rr:parent \"ID\" ]"),
            &[("sport", SPORT_CSV), ("student", STUDENT_CSV)],
        )
        .unwrap();
        assert_eq!(
            got,
            vec![
                // ONLY student 10 joins: 11's key (999) matches nothing, 12's key is NULL.
                "<http://example.com/student/10> <http://example.com/plays> <http://example.com/sport/110> .",
            ]
        );
    }

    /// A two-condition join is a TUPLE join (both columns must match), and a parent row whose
    /// key cell is NULL never enters the index.
    #[test]
    fn r2rml_join_multi_condition_and_null_parent_key() {
        let mapping = join_mapping(
            "rr:joinCondition [ rr:child \"a\" ; rr:parent \"x\" ] ; rr:joinCondition [ rr:child \"b\" ; rr:parent \"y\" ]",
        )
        .replace("{ID}\" ] .\nex:Student", "{x}-{y}\" ] .\nex:Student")
        .replace("student/{ID}", "student/{id}");
        let got = r2rml_nt(
            &mapping,
            &[
                // (1,2) is joinable; (1,) has a NULL second key so it is never indexed.
                ("sport", "x,y\n1,2\n1,\n"),
                // s1 matches (1,2); s2's (1,9) matches nothing; s3 flips the tuple order.
                ("student", "id,a,b\ns1,1,2\ns2,1,9\ns3,2,1\n"),
            ],
        )
        .unwrap();
        assert_eq!(
            got,
            vec!["<http://example.com/student/s1> <http://example.com/plays> <http://example.com/sport/1-2> ."]
        );
    }

    /// Join shapes that cannot be executed honestly are loud, never silently empty.
    #[test]
    fn r2rml_join_shape_errors() {
        // no join condition over two different tables
        let err = r2rml_nt(&join_mapping(""), &[("sport", SPORT_CSV), ("student", STUDENT_CSV)])
            .unwrap_err();
        assert!(err.contains("rr:joinCondition"), "{err}");
        // a referencing object map may not also be a term map
        let err = r2rml_nt(
            &join_mapping("rr:column \"Sport\" ; rr:joinCondition [ rr:child \"Sport\" ; rr:parent \"ID\" ]"),
            &[("sport", SPORT_CSV), ("student", STUDENT_CSV)],
        )
        .unwrap_err();
        assert!(err.contains("must not also have rr:column"), "{err}");
        // rr:parent naming a column the parent header does not have
        let err = r2rml_nt(
            &join_mapping("rr:joinCondition [ rr:child \"Sport\" ; rr:parent \"nope\" ]"),
            &[("sport", SPORT_CSV), ("student", STUDENT_CSV)],
        )
        .unwrap_err();
        assert!(err.contains("\"nope\" not found"), "{err}");
        // rr:parentTriplesMap pointing at something that is not a triples map
        let err = r2rml_nt(
            &join_mapping("rr:joinCondition [ rr:child \"Sport\" ; rr:parent \"ID\" ]")
                .replace("rr:parentTriplesMap ex:Sport", "rr:parentTriplesMap ex:Nothing"),
            &[("sport", SPORT_CSV), ("student", STUDENT_CSV)],
        )
        .unwrap_err();
        assert!(err.contains("is not a triples map"), "{err}");
    }

    // ---- R2RML named graphs (sq-u1z86) -------------------------------------------------

    /// Compile (without emitting) every triples map — for asserting the N-Triples/N-Quads switch.
    fn r2rml_maps(mapping: &str, tables: &[(&str, &str)]) -> Result<Vec<CompiledMap>, String> {
        let m = parse_mapping(mapping)?;
        let owned: Vec<(String, String)> =
            tables.iter().map(|(n, c)| ((*n).to_owned(), (*c).to_owned())).collect();
        let mut open = |logical: &Logical| -> Result<Source, String> {
            let Logical::Table(table) = logical else { return Err("test: not a table".into()) };
            let (_, csv) = owned.iter().find(|(n, _)| *n == *table).ok_or("test: no CSV")?;
            let mut rows = CsvRows::new(Cursor::new(csv.as_bytes().to_vec()), b',');
            let header = rows.next().ok_or("empty csv")??;
            Source::csv(header, rows)
        };
        let mut out = Vec::new();
        for (tm_key, logical) in &m.tms {
            let mut src = open(logical)?;
            out.push(compile_tm(&m, tm_key, &mut src, None, None, &mut open)?);
        }
        Ok(out)
    }

    /// Subject-map graphs scope the class triples AND union into every predicate-object map's;
    /// a per-row `rr:graphMap` template gives one named graph per row.
    #[test]
    fn r2rml_graph_maps_emit_quads() {
        let mapping = format!(
            "{PREAMBLE}\
             ex:TM rr:logicalTable [ rr:tableName \"t\" ] ;\n\
               rr:subjectMap [ rr:template \"http://example.com/r/{{id}}\" ; rr:class ex:C ; rr:graph ex:g1 ] ;\n\
               rr:predicateObjectMap [ rr:predicate ex:p ; rr:objectMap [ rr:column \"v\" ] ;\n\
                 rr:graphMap [ rr:template \"http://example.com/g/{{cat}}\" ] ] ;\n\
               rr:predicateObjectMap [ rr:predicate ex:q ; rr:objectMap [ rr:column \"v\" ] ] .\n"
        );
        let tables = [("t", "id,v,cat\n1,x,red\n")];
        assert!(r2rml_maps(&mapping, &tables).unwrap()[0].uses_graphs());
        assert_eq!(
            r2rml_nt(&mapping, &tables).unwrap(),
            vec![
                // ex:p lands in BOTH the subject graph and the per-row graph (the union)…
                "<http://example.com/r/1> <http://example.com/p> \"x\" <http://example.com/g/red> .",
                "<http://example.com/r/1> <http://example.com/p> \"x\" <http://example.com/g1> .",
                // …ex:q and the class triple only in the subject-map graph.
                "<http://example.com/r/1> <http://example.com/q> \"x\" <http://example.com/g1> .",
                "<http://example.com/r/1> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://example.com/C> <http://example.com/g1> .",
            ]
        );
    }

    /// `rr:defaultGraph` names the default graph (a plain triple), and it takes part in the
    /// union like any other graph — so a per-row graph map next to it emits BOTH.
    #[test]
    fn r2rml_default_graph_constant_joins_the_union() {
        let mapping = format!(
            "{PREAMBLE}\
             ex:TM rr:logicalTable [ rr:tableName \"t\" ] ;\n\
               rr:subjectMap [ rr:template \"http://example.com/r/{{id}}\" ; rr:graph rr:defaultGraph ] ;\n\
               rr:predicateObjectMap [ rr:predicate ex:p ; rr:objectMap [ rr:column \"v\" ] ;\n\
                 rr:graphMap [ rr:template \"http://example.com/g/{{cat}}\" ] ] ;\n\
               rr:predicateObjectMap [ rr:predicate ex:q ; rr:objectMap [ rr:column \"v\" ] ] .\n"
        );
        // Row 1 has a graph; row 2's `cat` is NULL, so the predicate-object map generates no
        // graph — but the subject map's default graph survives the union, so both statements
        // still land there.
        let got = r2rml_nt(&mapping, &[("t", "id,v,cat\n1,x,red\n2,y,\n")]).unwrap();
        assert_eq!(
            got,
            vec![
                "<http://example.com/r/1> <http://example.com/p> \"x\" .",
                "<http://example.com/r/1> <http://example.com/p> \"x\" <http://example.com/g/red> .",
                "<http://example.com/r/1> <http://example.com/q> \"x\" .",
                "<http://example.com/r/2> <http://example.com/p> \"y\" .",
                "<http://example.com/r/2> <http://example.com/q> \"y\" .",
            ]
        );
    }

    /// A NULL graph map contributes NOTHING to the union — it never erases a graph generated
    /// by a sibling graph map or by the other side of the subject/predicate-object union.
    #[test]
    fn r2rml_null_graph_map_does_not_erase_the_union() {
        // (a) NULL predicate-object graph map alongside a valid NAMED subject graph.
        let subject_named = format!(
            "{PREAMBLE}\
             ex:TM rr:logicalTable [ rr:tableName \"t\" ] ;\n\
               rr:subjectMap [ rr:template \"http://example.com/r/{{id}}\" ; rr:class ex:C ; rr:graph ex:g1 ] ;\n\
               rr:predicateObjectMap [ rr:predicate ex:p ; rr:objectMap [ rr:column \"v\" ] ;\n\
                 rr:graphMap [ rr:template \"http://example.com/g/{{cat}}\" ] ] .\n"
        );
        assert_eq!(
            r2rml_nt(&subject_named, &[("t", "id,v,cat\n1,x,\n")]).unwrap(),
            vec![
                "<http://example.com/r/1> <http://example.com/p> \"x\" <http://example.com/g1> .",
                "<http://example.com/r/1> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://example.com/C> <http://example.com/g1> .",
            ]
        );
        // (b) NULL subject graph map alongside a valid predicate-object graph: the class triple
        // is scoped by the subject set alone, so it drops, but the ex:p statement keeps ex:g2.
        let pom_named = format!(
            "{PREAMBLE}\
             ex:TM rr:logicalTable [ rr:tableName \"t\" ] ;\n\
               rr:subjectMap [ rr:template \"http://example.com/r/{{id}}\" ; rr:class ex:C ;\n\
                 rr:graphMap [ rr:template \"http://example.com/g/{{cat}}\" ] ] ;\n\
               rr:predicateObjectMap [ rr:predicate ex:p ; rr:objectMap [ rr:column \"v\" ] ; rr:graph ex:g2 ] .\n"
        );
        assert_eq!(
            r2rml_nt(&pom_named, &[("t", "id,v,cat\n1,x,\n")]).unwrap(),
            vec!["<http://example.com/r/1> <http://example.com/p> \"x\" <http://example.com/g2> ."]
        );
        // (c) TWO subject graph maps, only one NULL: the survivor still scopes everything.
        let two_maps = format!(
            "{PREAMBLE}\
             ex:TM rr:logicalTable [ rr:tableName \"t\" ] ;\n\
               rr:subjectMap [ rr:template \"http://example.com/r/{{id}}\" ; rr:graph ex:g1 ;\n\
                 rr:graphMap [ rr:template \"http://example.com/g/{{cat}}\" ] ] ;\n\
               rr:predicateObjectMap [ rr:predicate ex:p ; rr:objectMap [ rr:column \"v\" ] ] .\n"
        );
        assert_eq!(
            r2rml_nt(&two_maps, &[("t", "id,v,cat\n1,x,\n")]).unwrap(),
            vec!["<http://example.com/r/1> <http://example.com/p> \"x\" <http://example.com/g1> ."]
        );
    }

    /// When EVERY declared graph map generates NULL the statement is unscoped and dropped — a
    /// declared-but-NULL graph set is not the same thing as no graph maps at all, so there is
    /// no silent fallback into the default graph.
    #[test]
    fn r2rml_all_null_graph_maps_drop_the_statement() {
        let mapping = format!(
            "{PREAMBLE}\
             ex:TM rr:logicalTable [ rr:tableName \"t\" ] ;\n\
               rr:subjectMap [ rr:template \"http://example.com/r/{{id}}\" ; rr:class ex:C ;\n\
                 rr:graphMap [ rr:template \"http://example.com/g/{{cat}}\" ] ] ;\n\
               rr:predicateObjectMap [ rr:predicate ex:p ; rr:objectMap [ rr:column \"v\" ] ] ;\n\
               rr:predicateObjectMap [ rr:predicate ex:q ; rr:objectMap [ rr:column \"v\" ] ;\n\
                 rr:graphMap [ rr:template \"http://example.com/h/{{cat}}\" ] ] .\n"
        );
        // Row 1 keeps everything; row 2's NULL `cat` empties BOTH scopes, so it emits nothing.
        assert_eq!(
            r2rml_nt(&mapping, &[("t", "id,v,cat\n1,x,red\n2,y,\n")]).unwrap(),
            vec![
                "<http://example.com/r/1> <http://example.com/p> \"x\" <http://example.com/g/red> .",
                "<http://example.com/r/1> <http://example.com/q> \"x\" <http://example.com/g/red> .",
                "<http://example.com/r/1> <http://example.com/q> \"x\" <http://example.com/h/red> .",
                "<http://example.com/r/1> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://example.com/C> <http://example.com/g/red> .",
            ]
        );
    }

    /// A graph-map-free mapping keeps the N-Triples fast path (no quad column at all).
    #[test]
    fn r2rml_without_graph_maps_stays_ntriples() {
        let mapping = format!(
            "{PREAMBLE}ex:TM rr:logicalTable [ rr:tableName \"t\" ] ;\n\
             rr:subjectMap [ rr:template \"http://example.com/r/{{id}}\" ] ;\n\
             rr:predicateObjectMap [ rr:predicate ex:p ; rr:objectMap [ rr:column \"v\" ] ] .\n"
        );
        let tables = [("t", "id,v\n1,x\n")];
        assert!(!r2rml_maps(&mapping, &tables).unwrap()[0].uses_graphs());
        assert_eq!(
            r2rml_nt(&mapping, &tables).unwrap(),
            vec!["<http://example.com/r/1> <http://example.com/p> \"x\" ."]
        );
    }

    /// Graph maps must generate IRIs — a literal or blank-node graph is a loud error.
    #[test]
    fn r2rml_graph_map_must_be_an_iri() {
        for (frag, needle) in [
            ("rr:graphMap [ rr:column \"v\" ; rr:termType rr:BlankNode ]", "cannot be a blank node"),
            ("rr:graph \"g\"", "only valid in object position"),
        ] {
            let err = r2rml_nt(
                &format!(
                    "{PREAMBLE}ex:TM rr:logicalTable [ rr:tableName \"t\" ] ;\n\
                     rr:subjectMap [ rr:template \"http://example.com/r/{{id}}\" ; {frag} ] ;\n\
                     rr:predicateObjectMap [ rr:predicate ex:p ; rr:objectMap [ rr:column \"v\" ] ] .\n"
                ),
                &[("t", "id,v\n1,x\n")],
            )
            .unwrap_err();
            assert!(err.contains(needle), "{err}");
        }
    }

    // ---- row provenance (sq-u1z86) -----------------------------------------------------

    /// `--row-provenance` links a custom-template subject back to the exact source row.
    #[test]
    fn row_provenance_direct_mapping() {
        let opts = DirectOpts {
            base: "http://example.com/".into(),
            template: Some("http://example.com/emp/{ID}".into()),
            class: Some(None),
            infer: true,
            provenance: true,
        };
        assert_eq!(
            direct_nt("ID\n7\n", &opts, "people"),
            vec![
                "<http://example.com/emp/7> <http://example.com/people#ID> \"7\"^^<http://www.w3.org/2001/XMLSchema#integer> .",
                "<http://example.com/emp/7> <http://www.w3.org/ns/prov#wasDerivedFrom> <http://example.com/people/row/1> .",
            ]
        );
    }

    /// The same option works under R2RML, and follows the row into its NAMED graph.
    #[test]
    fn row_provenance_r2rml_follows_the_graph_map() {
        let mapping = format!(
            "{PREAMBLE}ex:TM rr:logicalTable [ rr:tableName \"t\" ] ;\n\
             rr:subjectMap [ rr:template \"http://example.com/r/{{id}}\" ; rr:graph ex:g ] ;\n\
             rr:predicateObjectMap [ rr:predicate ex:p ; rr:objectMap [ rr:column \"v\" ] ] .\n"
        );
        let got = r2rml_nt_prov(&mapping, &[("t", "id,v\na,x\nb,y\n")], true).unwrap();
        assert_eq!(
            got,
            vec![
                "<http://example.com/r/a> <http://example.com/p> \"x\" <http://example.com/g> .",
                "<http://example.com/r/a> <http://www.w3.org/ns/prov#wasDerivedFrom> <http://example.com/t/row/1> <http://example.com/g> .",
                "<http://example.com/r/b> <http://example.com/p> \"y\" <http://example.com/g> .",
                "<http://example.com/r/b> <http://www.w3.org/ns/prov#wasDerivedFrom> <http://example.com/t/row/2> <http://example.com/g> .",
            ]
        );
    }

    // ---- plumbing ----------------------------------------------------------------------

    #[test]
    fn table_stem_strips_dir_compression_and_format() {
        assert_eq!(table_stem("people.csv"), "people");
        assert_eq!(table_stem("/a/b/people.csv.gz"), "people");
        assert_eq!(table_stem("x.csv.zst"), "x");
        assert_eq!(table_stem("x.csv.GZ"), "x.csv");
        assert_eq!(table_stem("noext"), "noext");
    }

    #[test]
    fn nt_reader_streams_and_surfaces_errors() {
        let ok: ChunkIter = Box::new(vec![Ok("a\n".to_string()), Ok(String::new()), Ok("b\n".to_string())].into_iter());
        let mut out = String::new();
        NtReader::new(vec![ok]).read_to_string(&mut out).unwrap();
        assert_eq!(out, "a\nb\n");
        let bad: ChunkIter = Box::new(vec![Ok("a\n".to_string()), Err("boom".to_string())].into_iter());
        let err = NtReader::new(vec![bad]).read_to_string(&mut String::new()).unwrap_err();
        assert!(err.to_string().contains("boom"));
    }

    /// End-to-end into the engine: direct-mapped CSV chunks load through
    /// `load_reader_parallel` and are queryable.
    #[test]
    fn direct_mapping_loads_into_graph_and_queries() {
        let csv = "name,age\nalice,34\nbob,28\n";
        let mut all = CsvRows::new(Cursor::new(csv.as_bytes().to_vec()), b',');
        let header = all.next().unwrap().unwrap();
        let map = compile_direct(&header, "people", &dopts()).unwrap();
        let rows = Source::csv(header, all).unwrap().into_rows().unwrap();
        let src: ChunkIter = Box::new(MappedRows { rows, map, row_num: 0, failed: false });
        let g = sparq_core::Graph::load_reader_parallel(NtReader::new(vec![src]), "ntriples").unwrap();
        assert_eq!(g.len(), 6); // 2 rows × (2 columns + rdf:type)
        let r = sparq_engine::query(
            &g,
            "SELECT ?n WHERE { ?s <http://example.com/people#age> ?a . ?s <http://example.com/people#name> ?n . FILTER(?a > 30) }",
        )
        .unwrap();
        assert_eq!(r.rows.len(), 1);
        assert_eq!(r.rows[0][0], Some(oxrdf::Term::Literal(oxrdf::Literal::new_simple_literal("alice"))));
    }
}
