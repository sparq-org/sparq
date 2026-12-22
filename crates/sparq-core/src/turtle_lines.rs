//! Borrow terms in Turtle chunks made entirely of simple triple lines.
//! Both the line planner and the statement scanner separate the directive snapshot.
//! Declining drops the entire partial dictionary, including any earlier rows.

use super::dict::{NumberedIris, NO_ID};
use super::{
    is_sparql_directive_start, parse_turtle_body, scan_turtle_block, skip_ws_comments,
    turtle_chunk_capacity, turtle_group_size, turtle_unit_end, ChunkPartials, Dict, Id,
    TurtleParser, TurtleUnit,
};
use oxrdf::vocab::{rdf, xsd};
use oxrdf::NamedNodeRef;
use rayon::prelude::*;
use rustc_hash::FxHashMap;

/// Group by physical lines after the initial directive snapshot. As in
/// turtle_blocks, each cut includes its LF. Each group must prove it
/// ends at a statement boundary with unchanged scope and the predicted
/// statement count. Otherwise discard all groups and scan the document.
pub(super) fn parse_document(bytes: &[u8], target: usize) -> Option<ChunkPartials> {
    if target < 2 {
        return None;
    }
    let mut directives = Vec::new();
    let mut start = skip_ws_comments(bytes, 0);
    while start < bytes.len() {
        let (end, directive) = turtle_unit_end(bytes, start)?;
        if !directive {
            if memchr::memchr(b'\n', &bytes[start..end]).is_some() {
                return None;
            }
            break;
        }
        directives.extend_from_slice(&bytes[start..end]);
        directives.push(b'\n');
        start = skip_ws_comments(bytes, end);
    }
    let body = &bytes[start..];
    // Count in fixed byte blocks. Only revisit blocks containing a cut,
    // retaining one count per block instead of a range per statement.
    const BLOCK: usize = 64 * 1024;
    let counts = body
        .par_chunks(BLOCK)
        .enumerate()
        .map(|(i, block)| {
            let start = i * BLOCK;
            // A comment ending in a dot can hide a continuation inside a
            // triple term. Include one byte of overlap for a split opener.
            let window = &body[start.saturating_sub(1)..start + block.len()];
            if memchr::memmem::find(window, b"<<").is_some() {
                return None;
            }
            let significant = |&b: &u8| !matches!(b, b' ' | b'\t' | b'\r');
            // A line cut inside a long string has no lexical context. Look
            // past the block edge for delimiters and extra units after a dot.
            for at in memchr::memchr3_iter(b'"', b'\'', b'.', block) {
                let next = &body[start + at + 1..];
                let marker = block[at];
                if marker == b'.' {
                    if matches!(next.first(), Some(b' ' | b'\t' | b'\r'))
                        && !matches!(
                            next.iter().copied().find(significant),
                            None | Some(b'\n' | b'#')
                        )
                    {
                        return None;
                    }
                } else if next.starts_with(&[marker, marker]) {
                    return None;
                }
            }
            let mut count = 0;
            for lf in memchr::memchr_iter(b'\n', block) {
                count += 1;
                // Reject continuations before any group builds a dictionary.
                let lf = start + lf;
                let dot = body[..lf].iter().rposition(significant)?;
                if body[dot] != b'.' || body[..dot].ends_with(b"\\") {
                    return None;
                }
                let next = &body[lf + 1..];
                if next.is_empty() {
                    break; // A final LF just terminates the preceding line.
                }
                let first = next.iter().position(significant)?;
                if matches!(next[first], b'\n' | b'#' | b'@')
                    || is_sparql_directive_start(next, first)
                {
                    return None;
                }
            }
            Some(count)
        })
        .collect::<Option<Vec<_>>>()?;
    let lines = counts.iter().sum::<usize>() + usize::from(!body.ends_with(b"\n"));
    let per = turtle_group_size(lines, target)?;
    let mut cuts = vec![0];
    let mut before = 0;
    for (i, count) in counts.into_iter().enumerate() {
        // The first cut in this block completes the preceding partial group.
        let skip = per - 1 - before % per;
        if skip < count {
            let start = i * BLOCK;
            let block = &body[start..body.len().min(start + BLOCK)];
            cuts.extend(
                memchr::memchr_iter(b'\n', block)
                    .skip(skip)
                    .step_by(per)
                    .map(|j| start + j + 1),
            );
        }
        before += count;
    }
    if cuts.last() != Some(&body.len()) {
        cuts.push(body.len());
    }
    let group = |i: usize| &body[cuts[i]..cuts[i + 1]];
    let single = |i| {
        let group = group(i);
        let expected = per.min(lines - i * per);
        // Successful simple parsing consumes one complete triple per line.
        if let Some(partial) = parse(&directives, group, Some(expected)) {
            return Some(partial);
        }
        // A language tag or escape can require the full parser in just
        // this group. Check the proposed cut before giving it that input.
        let block = scan_turtle_block(group, 0)?;
        let (TurtleUnit::Statement(first), TurtleUnit::Statement(last)) =
            (block.units.first()?, block.units.last()?)
        else {
            return None;
        };
        // Any intervening directive would add a unit without a statement.
        if block.statements != expected || block.units.len() != expected {
            return None;
        }
        parse_turtle_body(&directives, &group[first.start..last.end]).ok()
    };

    // One dictionary can cover two neighboring runs without re-interning
    // their common objects. Keep enough independent jobs for the pool.
    let count = cuts.len() - 1;
    if per < 65_536 || count < 2 * rayon::current_num_threads() {
        return (0..count).into_par_iter().map(single).collect();
    }
    let mut jobs = Vec::with_capacity(count);
    let mut i = 0;
    while i < count {
        let pair = i + 1 < count
            && run_stem(group(i)).is_some_and(|stem| run_stem(group(i + 1)) == Some(stem));
        let end = i + 1 + usize::from(pair);
        jobs.push(i..end);
        i = end;
    }
    jobs.into_par_iter()
        .flat_map_iter(|range| {
            if range.len() == 2 {
                let bytes = &body[cuts[range.start]..cuts[range.end]];
                let expected = (2 * per).min(lines - range.start * per);
                if let Some(partial) = parse(&directives, bytes, Some(expected)) {
                    return vec![Some(partial)];
                }
            }
            // A late miss must still verify each original cut and scope.
            range.map(single).collect()
        })
        .collect()
}

// A bounded scheduling hint only. The parser still checks every line.
pub(super) fn run_stem(group: &[u8]) -> Option<&str> {
    let mut sample = triple_lines(&group[..group.len().min(4096)]).take(8);
    let line = std::str::from_utf8(sample.next()?).ok()?;
    let (head, iri) = line
        .trim_end()
        .strip_suffix('.')?
        .trim_end()
        .strip_suffix('>')?
        .rsplit_once('<')?;
    let (stem, _) = NumberedIris::split(iri, NumberedIris::LIMIT)?;
    (!head.is_empty()
        && sample
            .filter(|line| line.starts_with(head.as_bytes()))
            .count()
            >= 5)
        .then_some(stem)
}

pub(super) fn parse(
    directives: &[u8],
    body: &[u8],
    line_hint: Option<usize>,
) -> Option<(Dict, Vec<[Id; 3]>)> {
    // Bound the cost of replaying directives if a chunk falls back. Screen
    // for possible language tags and escapes before interning any rows.
    if directives.len() > body.len() / 4 || memchr::memchr2(b'@', b'\\', body).is_some() {
        return None;
    }

    // Let the regular parser handle declaration syntax and prefix redefinitions.
    // A base can also affect absolute references via dot-segment resolution.
    #[cfg(test)]
    tests::STARTED.set(true);
    let mut header = TurtleParser::new().for_slice(directives);
    if header.next().is_some() || header.base_iri().is_some() {
        return None;
    }
    let mut names = Names {
        prefixes: header.prefixes().collect(),
        expanded: String::new(),
        last_namespace: None,
    };
    let mut dict = Dict::with_capacity(turtle_chunk_capacity(body));
    // One row per line. Cap the reservation for non-matching input full of blank lines.
    let lines = line_hint.unwrap_or_else(|| {
        memchr::memchr_iter(b'\n', body).count() + usize::from(!body.ends_with(b"\n"))
    });
    let mut rows = Vec::with_capacity(lines.min(body.len() / 8));
    // The directive snapshot and dictionary are fixed for this chunk. Keep
    // common predicates and datatypes, bounding storage for open vocabularies.
    let mut predicates = FxHashMap::default();
    let mut datatypes = FxHashMap::<&str, String>::default();
    let mut previous = None;
    let mut run: Option<IriRun<'_>> = None;
    let mut declined = None;
    let mut numbers = None;
    // A hit has already matched the checked head and tail byte for byte.
    // Validate just the changing local name there and the full line on a miss.
    for bytes in triple_lines(body) {
        if let Some(r) = &run {
            if let Some(local) = bytes
                .strip_prefix(r.head)
                .and_then(|b| b.strip_suffix(r.tail))
            {
                let local = std::str::from_utf8(local).ok()?;
                if let Some(id) = r.object(local, &mut dict, &mut numbers, lines) {
                    rows.push([r.s, r.p, id]);
                    continue;
                }
                // Rechecking every filename here and again in resource is costly.
                // Let resource handle this pair until a different run starts.
                declined = Some((r.s, r.p));
                run = None;
            }
        }
        let raw = std::str::from_utf8(bytes).ok()?;
        let line = raw
            .trim_end_matches([' ', '\t'])
            .strip_suffix('.')?
            .trim_end_matches([' ', '\t']);
        let (subject, rest) = field(line.trim_start_matches([' ', '\t']))?;
        let (predicate, object) = field(rest.trim_start_matches([' ', '\t']))?;
        let s = match previous {
            Some((token, id)) if token == subject => id,
            _ => {
                let id = names.resource(subject, &mut dict)?;
                previous = Some((subject, id));
                id
            }
        };
        let p = if let Some(&id) = predicates.get(predicate) {
            id
        } else {
            let iri = if predicate == "a" {
                rdf::TYPE.as_str()
            } else {
                names.iri(predicate)?
            };
            let id = dict.intern_iri(iri);
            if predicates.len() < 128 {
                predicates.insert(predicate, id);
            }
            id
        };
        let object = object.trim_start_matches([' ', '\t']);
        let o = if let Some(quoted) = object.strip_prefix('"') {
            let (value, suffix) = quoted.split_once('"')?;
            if value.contains('\r') {
                return None;
            }
            let datatype = if suffix.is_empty() {
                xsd::STRING.as_str()
            } else if let Some(iri) = datatypes.get(suffix) {
                iri.as_str()
            } else {
                let iri = names.iri(suffix.strip_prefix("^^")?)?;
                if iri == rdf::LANG_STRING.as_str() || iri == rdf::DIR_LANG_STRING.as_str() {
                    return None;
                }
                if datatypes.len() < 16 && iri.len() <= 256 {
                    datatypes.insert(suffix, iri.to_owned());
                }
                iri
            };
            dict.intern_lit(value, datatype, None)
        } else {
            let id = names.resource(object, &mut dict)?;
            if let Some(namespace) = names
                .last_namespace
                .filter(|_| object.starts_with('<') && declined != Some((s, p)))
            {
                declined = None;
                // resource checked this IRI and recorded its appendable namespace.
                // Keep the opening '<' in the head and the closing '>' in the tail.
                run = Some(IriRun {
                    head: &bytes[..line.len() - object.len() + 1 + namespace.len()],
                    tail: &bytes[line.len() - 1..],
                    namespace,
                    s,
                    p,
                });
            }
            id
        };
        rows.push([s, p, o]);
    }
    Some((dict, rows))
}

// Scan for LF with the same vectorized search as the chunk planner.
// Match str::lines, including a bare CR on an unterminated final line.
fn triple_lines(input: &[u8]) -> impl Iterator<Item = &[u8]> {
    let last = (!input.is_empty() && !input.ends_with(b"\n")).then_some(input.len());
    let mut start = 0;
    memchr::memchr_iter(b'\n', input)
        .chain(last)
        .map(move |end| {
            let line = &input[start..end];
            start = end + 1;
            if end == input.len() {
                line
            } else {
                line.strip_suffix(b"\r").unwrap_or(line)
            }
        })
}

// Within a chunk the same bytes always resolve to the same subject and
// predicate. Only the local part of the object IRI may vary between hits.
struct IriRun<'a> {
    head: &'a [u8],
    tail: &'a [u8],
    namespace: &'a str,
    s: Id,
    p: Id,
}

impl<'a> IriRun<'a> {
    fn object(
        &self,
        local: &'a str,
        dict: &mut Dict,
        numbers: &mut Option<NumberedIris<'a>>,
        lines: usize,
    ) -> Option<Id> {
        // The seed passed simple_name. Replacing only its trailing digits
        // with another canonical decimal preserves that check across runs.
        if let Some(id) = numbers
            .as_mut()
            .and_then(|n| n.object(self.namespace, local))
        {
            if *id == NO_ID {
                *id = dict.intern_iri_parts(self.namespace, local);
            } else {
                #[cfg(test)]
                OBJECT_HITS.set(OBJECT_HITS.get() + 1);
            }
            return Some(*id);
        }
        if !simple_name(local) {
            return None;
        }
        let before = dict.len();
        let id = dict.intern_iri_parts(self.namespace, local);
        // Bound the slots by the line estimate, only after observing reuse.
        if lines >= 8192 && numbers.is_none() && id as usize <= before {
            *numbers = NumberedIris::repeated(self.namespace, local, lines, id);
        }
        Some(id)
    }
}

#[cfg(test)]
thread_local! {
    static FIELD_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static OBJECT_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Both separators are single-byte ASCII, so both cuts are UTF-8 boundaries.
fn field(line: &str) -> Option<(&str, &str)> {
    #[cfg(test)]
    FIELD_SCANS.set(FIELD_SCANS.get() + 1);
    let i = memchr::memchr2(b' ', b'\t', line.as_bytes())?;
    Some((&line[..i], &line[i + 1..]))
}

struct Names<'a> {
    prefixes: FxHashMap<&'a str, &'a str>,
    expanded: String,
    last_namespace: Option<&'a str>,
}

impl<'a> Names<'a> {
    fn resource(&mut self, token: &'a str, dict: &mut Dict) -> Option<Id> {
        if let Some(label) = token.strip_prefix("_:") {
            return simple_name(label).then(|| dict.intern_blank(label));
        }
        let (prefix, local) = if let Some(raw) = token.strip_prefix('<') {
            let iri = raw.strip_suffix('>')?;
            if let Some(prefix) = self.last_namespace {
                if let Some(local) = iri.strip_prefix(prefix).filter(|name| simple_name(name)) {
                    return Some(dict.intern_iri_parts(prefix, local));
                }
            }
            let parts = crate::dict::split_iri(checked_iri(iri)?);
            self.last_namespace = can_append_local(parts.0).then_some(parts.0);
            parts
        } else {
            let (prefix, local) = self.prefixed(token)?;
            if !can_append_local(prefix) {
                return Some(dict.intern_iri(self.expand(prefix, local)?));
            }
            (prefix, local)
        };
        Some(dict.intern_iri_parts(prefix, local))
    }

    fn prefixed<'b>(&self, token: &'b str) -> Option<(&'a str, &'b str)> {
        let (prefix, local) = token.split_once(':')?;
        if !simple_name(local) {
            return None;
        }
        Some((*self.prefixes.get(prefix)?, local))
    }

    fn iri<'b>(&'b mut self, token: &'b str) -> Option<&'b str> {
        if let Some(raw) = token.strip_prefix('<') {
            return checked_iri(raw.strip_suffix('>')?);
        }
        let (prefix, local) = self.prefixed(token)?;
        self.expand(prefix, local)
    }

    fn expand(&mut self, prefix: &str, local: &str) -> Option<&str> {
        self.expanded.clear();
        self.expanded.push_str(prefix);
        self.expanded.push_str(local);
        checked_iri(&self.expanded)
    }
}

// A simple name contains only unreserved bytes. After a checked slash or
// fragment delimiter it cannot change IRI syntax or the dictionary split.
// Exclude a possible authority introducer and revalidate other expansions.
fn can_append_local(prefix: &str) -> bool {
    prefix.ends_with(['/', '#']) && !prefix.ends_with("//")
}

fn checked_iri(iri: &str) -> Option<&str> {
    NamedNodeRef::new(iri).ok().map(|node| node.as_str())
}

// Common subset of PN_LOCAL and BLANK_NODE_LABEL, without escapes or dots.
fn simple_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        dict::IRI_SPLITS, parse_turtle_chunk, parse_turtle_chunked, turtle_chunks, turtle_partials,
        TurtleChunks, TURTLE_SCANS,
    };

    thread_local! {
        pub(super) static STARTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    #[test]
    fn line_groups_match_scanned_chunks_in_id_order() {
        let rows = [
            "_:same a <urn:o> .",
            "<urn:s> <urn:p> \"a . # ' é\" .",
            "<urn:s> <urn:p> _:same .",
            "<urn:s> <urn:p> \"1\"^^<urn:dt> .",
        ];
        for header in [
            "",
            "# prelude\nPREFIX x: <urn:old:>\n@prefix x: <urn:new:> .\r\n",
        ] {
            for (n, ending) in [(2, ""), (9, "\n"), (17, "\r\n"), (32, " \t")] {
                let mut doc = header.to_owned();
                for i in 0..n {
                    let row = if i == 1 {
                        // Cross several count blocks, including one with no newline.
                        format!("<urn:s> a \"{}\" .", "x".repeat(140_000))
                    } else if i == 8 {
                        // This group needs the general parser even with a short header.
                        r#"<urn:s> <urn:p> "text"@en ."#.to_owned()
                    } else if !header.is_empty() && i % 3 == 0 {
                        "x:s x:pred _:same .".to_owned()
                    } else {
                        rows[i % rows.len()].to_owned()
                    };
                    doc.push_str("\t ");
                    doc.push_str(&row);
                    doc.push_str(if i + 1 == n {
                        ending
                    } else if i % 2 == 0 {
                        " \r\n"
                    } else {
                        "\n"
                    });
                }
                let bytes = doc.as_bytes();
                for target in [2, 3, 8, 19] {
                    let scanned = turtle_chunks(bytes, target).unwrap();
                    TURTLE_SCANS.set(0);
                    let partials = turtle_partials(bytes, target).unwrap();
                    assert_eq!(TURTLE_SCANS.get(), 0);
                    assert_eq!(partials.len(), scanned.len());
                    for (i, (dict, triples)) in partials.into_iter().enumerate() {
                        let mut reference = Dict::new();
                        let expected =
                            parse_turtle_chunk(&scanned.input(i), &mut reference).unwrap();
                        assert_eq!(triples, expected);
                        assert_same_terms(&dict, &reference);
                    }
                }
            }
        }
    }

    #[test]
    fn late_changes_to_line_structure_do_not_reparse_earlier_groups() {
        // Keep the thread-local split counter on one worker while forcing
        // multiple groups. The language tag sends each group to the full parser.
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap();
        pool.install(|| {
            // The LF before the tail is the last byte of a count block.
            let rows = "<urn:s> <urn:p> \"language\"@en .\n".repeat(2048);
            // Split long-string delimiters and a triple term opener across blocks.
            let prefix = "<urn:t> <urn:p> ";
            let padding = " ".repeat(65_535 - prefix.len());
            let value = "a".repeat(65_532);
            for tail in [
                "\n",
                " \t\r\n",
                " \t",
                "# note\n<urn:t> a <urn:o> .",
                "\t # note",
                "<urn:s> <urn:p> \"text\"@en . # tail\n<urn:t> a <urn:o> .",
                "<urn:t> <urn:p>\r\n  <urn:o> .",
                "<urn:t> a <urn:o> ; \t\n <urn:p> <urn:v> .\n",
                ":s2 :p <<( :s :p # note.\n  :a\\~\\~\\~ )>> .",
                &format!("{prefix}{padding}<<( :s :p # note.\r\n  :a\\~ )>> ."),
                "  @prefix x: <urn:> .\nx:t x:p x:o .",
                "\t@base <https://example.org/> .\n<t> a <o> .",
                "PrEfIx x: <urn:>\nx:t x:p x:o .",
                "BASE <https://example.org/>\n<t> a <o> .",
                "<urn:t> a <urn:o> . @prefix x: <urn:> .\nx:t x:p x:o .",
                "<urn:t> a <urn:o> . PREFIX x: <urn:> x:t x:p x:o .",
                "pReFiX x: <urn:> x:t x:p x:o .",
                "<urn:t> <urn:p> \"\"\"first .\n\\n\\nlast\"\"\" .",
                "<urn:t> <urn:p> '''first .\n\\n\\nlast''' .",
                &format!("{prefix}{padding}\"\"\"{value}\"\"\"@en ."),
                &format!("{prefix}{padding}'''{value}'''@en ."),
            ] {
                let doc = format!("@prefix : <https://example.org/> .\n{rows}{tail}");
                let mut serial = Dict::new();
                IRI_SPLITS.set(0);
                let expected = parse_turtle_chunk(doc.as_bytes(), &mut serial).unwrap();
                let once = IRI_SPLITS.replace(0);
                assert!(once > 0);
                TURTLE_SCANS.set(0);
                let (dict, actual) = parse_turtle_chunked(doc.as_bytes(), 8).unwrap();
                assert_eq!(TURTLE_SCANS.get(), 1, "{tail:?}");
                assert_eq!(IRI_SPLITS.get(), once, "{tail:?}");
                assert_eq!(actual, expected, "{tail:?}");
                assert_same_terms(&dict, &serial);
            }
        });
    }

    #[test]
    fn paired_numbered_runs_match_separate_groups_and_retry_original_cuts() {
        const N: usize = 65_536;
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap();
        pool.install(|| {
            for (last, sizes) in [
                ("<urn:b> a <urn:x#item1> .", vec![2 * N, N, N]),
                ("<urn:b> a \"late\"@en .", vec![N; 4]),
            ] {
                let mut doc = "<urn:a> a <urn:x#item1> .\n".repeat(N);
                doc.push_str(&"<urn:b> a <urn:x#item2> .\r\n".repeat(N - 1));
                doc.push_str(last);
                doc.push('\n');
                // Same head but distinct object namespaces must not invite pairing.
                doc.push_str(&"<urn:c> a <urn:y#item1> .\n".repeat(N));
                doc.push_str(&"<urn:c> a <urn:z#item1> .\n".repeat(N));
                let bytes = doc.as_bytes();
                let parts = parse_document(bytes, 4).unwrap();
                assert!(parts.iter().map(|p| p.1.len()).eq(sizes));
                let (dict, rows) = crate::merge_partials(parts);
                let scanned = turtle_chunks(bytes, 4).unwrap();
                let separate = (0..scanned.len())
                    .map(|i| scanned.parse(i).unwrap())
                    .collect();
                let (reference, expected) = crate::merge_partials(separate);
                assert_eq!(rows, expected);
                assert_same_terms(&dict, &reference);
            }
        });
    }

    #[test]
    fn uncertain_lines_restart_with_document_scope() {
        let header = "@prefix : <urn:before:> .\n";
        let rows = ":s :p _:same .\n".repeat(7);
        assert!(parse_document(b"", 2).is_none());
        assert!(parse_document(b"<urn:a> a\n<urn:b> .\n<urn:a> a <urn:c> .", 2).is_none());
        assert!(parse_document(rows.as_bytes(), 1).is_none());
        assert!(parse_document(b"<urn:a> a <urn:b> .", 2).is_none());
        for tail in [
            "PREFIX : <urn:after:>\n:s :p _:same .",
            "@prefix : <urn:after:> .\n:s :p _:same .",
            ":s :p \"\"\"first .\n:s :p :hidden .\nlast\"\"\" .",
            ":s :p :o ;\n :p :p .",
            ":s :p :o . :t :p :u .",
            ":s :p :o . @prefix : <urn:other:> .\n:s :p :o .",
            "@prefix : <urn:after:> .\n:s :p :o .\n:s :p :o .",
            "@prefix : <urn:after:> . :s :p :o .\n:s :p :o .\n:s :p :o .",
            ":s :p :o . # comment\n# comment only\n",
            ":s :p :o .\n:s :p :o .\n:s :p :o .\n\n",
            "\n",
            ":s :p :o",
            ":s :p \"unfinished",
            ":s :p <relative> .",
        ] {
            let doc = format!("{header}{rows}{tail}");
            let bytes = doc.as_bytes();
            let mut serial = Dict::new();
            let expected = parse_turtle_chunk(bytes, &mut serial);
            for target in [2, 4, 12] {
                TURTLE_SCANS.set(0);
                let actual = parse_turtle_chunked(bytes, target);
                assert_eq!(TURTLE_SCANS.get(), 1, "{tail:?}");
                match (&expected, actual) {
                    (Ok(rows), Ok((dict, triples))) => {
                        let decode = |d: &Dict, rows: &[[Id; 3]]| {
                            rows.iter()
                                .map(|row| row.map(|id| d.term(id)))
                                .collect::<Vec<_>>()
                        };
                        assert_eq!(decode(&dict, &triples), decode(&serial, rows));
                    }
                    (Err(expected), Err(actual)) => assert_eq!(&actual, expected),
                    _ => panic!("changed acceptance of {tail:?}"),
                }
            }
        }
    }

    fn assert_same_terms(dict: &Dict, reference: &Dict) {
        assert_eq!(dict.len(), reference.len());
        for id in 1..=dict.len() as Id {
            assert_eq!(dict.term(id), reference.term(id));
        }
    }

    fn compare(chunks: &TurtleChunks<'_>, fast: bool) -> usize {
        let (end, body) = chunks.bodies[0];
        FIELD_SCANS.set(0);
        let direct = parse(&chunks.directives[..end], body, None);
        let scans = FIELD_SCANS.get();
        assert_eq!(direct.is_some(), fast, "{}", String::from_utf8_lossy(body));
        let mut reference = Dict::new();
        let expected = parse_turtle_chunk(&chunks.input(0), &mut reference);
        let actual = chunks.parse(0);
        match (expected, actual) {
            (Ok(rows), Ok(chunk)) => {
                for (dict, triples) in [Some(chunk), direct].into_iter().flatten() {
                    assert_eq!(triples, rows);
                    assert_same_terms(&dict, &reference);
                }
            }
            (Err(expected), Err(actual)) => assert_eq!(actual, expected),
            _ => panic!("acceptance changed for {}", String::from_utf8_lossy(body)),
        }
        scans
    }

    #[test]
    fn triple_lines_preserve_empty_lines_and_bare_carriage_returns() {
        for text in ["", "\n", "\r", "\r\n", "é\r\r\n\nδ\n", "a\nb\r", "x\ry\nz"] {
            assert!(
                triple_lines(text.as_bytes()).eq(text.lines().map(str::as_bytes)),
                "{text:?}"
            );
        }
    }

    #[test]
    fn repeated_fields_are_scanned_once_and_preserve_term_ids() {
        let header = b"PREFIX : <urn:test:>\n";
        for start in ["_:s a <urn:test#", " \t:s\t:p  <https://example.org/"] {
            for end in [">.", "> \t.  "] {
                let body = format!(
                    "{start}firstObject{end}\r\n{start}second_1{end}\n{start}firstObject{end}"
                );
                let chunks = TurtleChunks {
                    directives: header.to_vec(),
                    bodies: vec![(header.len(), body.as_bytes())],
                };
                assert_eq!(compare(&chunks, true), 2, "{body}");
            }
        }
    }

    #[test]
    fn filename_objects_stop_reuse_until_the_next_run() {
        let start = "<urn:album> <urn:photo> <https://example.org/images/";
        for (first, next) in [
            ("cover", "<urn:album> <urn:tag>"),
            ("cover.jpg", "<urn:other> <urn:photo>"),
        ] {
            for count in [1, 2, 128] {
                let mut body = format!("{start}{first}> .\n");
                for i in 0..count {
                    body.push_str(&format!("{start}12345678-1234-4321-8123-{i:012}.jpg> .\n"));
                }
                body.push_str(&format!(
                    "{start}front> .\n{start}back> .\n\
                     {next} <urn:x#one> .\n{next} <urn:x#two> .\n\
                     {start}front> .\n{start}back> ."
                ));
                let chunks = TurtleChunks {
                    directives: vec![],
                    bodies: vec![(0, body.as_bytes())],
                };
                // Only `two` and the final `back` can reuse fields after the change of pair.
                assert_eq!(compare(&chunks, true), 2 * (body.lines().count() - 2));
            }
        }
    }

    #[test]
    fn filename_stops_numbered_reuse_until_the_pair_changes() {
        let mut body = "<urn:s> a <urn:x#item1> .\n".repeat(8192);
        body.push_str(
            "<urn:s> a <urn:x#item1.jpg> .\n\
             <urn:s> a <urn:x#item1> .\n<urn:s> a <urn:x#item1> .\n\
             <urn:t> a <urn:x#item1> .\n<urn:t> a <urn:x#item1> .",
        );
        OBJECT_HITS.set(0);
        let (dict, rows) = parse(b"", body.as_bytes(), None).unwrap();
        // Two rows seed the cache. After the filename only the final row can hit.
        assert_eq!(OBJECT_HITS.get(), 8192 - 2 + 1);
        let mut reference = Dict::new();
        let expected = parse_turtle_chunk(body.as_bytes(), &mut reference).unwrap();
        assert_eq!(rows, expected);
        assert_same_terms(&dict, &reference);
    }

    #[test]
    fn numbered_objects_reuse_exact_spellings_only_within_a_chunk() {
        use std::fmt::Write;

        for (lines, stem, distinct, reuse) in [
            (128, "item", 2, false),
            (8192, "item", 8192, false),
            // The second pass discovers reuse but never revisits a filled slot.
            (8192, "item", 4096, false),
            (8192, "item", 257, true),
            (8192, "", 3, true),
        ] {
            let mut body = String::new();
            for i in 0..lines {
                let n = i % distinct + 1;
                writeln!(body, "<urn:s> a <urn:one#{stem}{n}> .").unwrap();
            }
            if reuse {
                // Revisit the same numbers under other names and across runs.
                for suffix in ["01", "+1", "-1", "0", "1x", "4294967297", "9999999"] {
                    writeln!(body, "<urn:s> a <urn:one#{stem}{suffix}> .").unwrap();
                }
                for base in ["two", "one"] {
                    for local in ["other1", "item1", "1"] {
                        writeln!(body, "<urn:t> <urn:p> <urn:{base}#{local}> .").unwrap();
                    }
                }
            }
            let bytes = body.as_bytes();
            let mut reference = Dict::new();
            let expected = parse_turtle_chunk(bytes, &mut reference).unwrap();
            OBJECT_HITS.set(0);
            let (dict, rows) = parse(b"", bytes, None).unwrap();
            assert_eq!(OBJECT_HITS.get() > 0, reuse);
            assert_eq!(rows, expected);
            assert_same_terms(&dict, &reference);
            if reuse {
                body.push_str("<urn:t> <urn:p> <urn:one#item1%> .");
                let chunks = TurtleChunks {
                    directives: vec![],
                    bodies: vec![(0, body.as_bytes())],
                };
                compare(&chunks, false);
            }
        }
    }

    #[test]
    fn invalid_utf8_in_any_part_of_a_repeated_line_declines() {
        let row = "<urn:s> a <urn:test#name> .\n";
        let mut body = row.repeat(2).into_bytes();
        for pos in 0..row.len() - 1 {
            let i = row.len() + pos;
            body[i] = 0xff;
            FIELD_SCANS.set(0);
            assert!(parse(b"", &body, None).is_none());
            assert_eq!(FIELD_SCANS.get(), 2);
            body[i] = row.as_bytes()[pos];
        }
    }

    #[test]
    fn changed_fields_and_unusual_objects_take_the_regular_paths() {
        let header = b"PREFIX : <urn:test:>\n";
        for (tail, simple) in [
            (":s :p2 <urn:test#x> .", true),
            (":s2 :p <urn:test#x> .", true),
            (":s :p <urn:test#x/y> .", true),
            (":s :p <urn:test#δ> .", true),
            (":s :p <urn:test#x>.", true),
            (":s :p <urn:test#> .", true),
            (":s :p <urn:test#x%20> .", true),
            (":s :p <urn:test#x> !", false),
            (":s :p <urn:test#x> . :s :p <urn:test#y> .", false),
            (":s :p <urn:test#x#y> .", false),
            (":s :p <urn:test#bad%> .", false),
            (":s :p <urn:test#x> ", false),
            (":s :p <urn:test#x .", false),
            (":s :p \"string\" .", true),
        ] {
            let body = format!(":s :p <urn:test#firstObjectInTheRun> .\n:s :p <urn:test#secondObjectInTheRun> .\n{tail}");
            let chunks = TurtleChunks {
                directives: header.to_vec(),
                bodies: vec![(header.len(), body.as_bytes())],
            };
            // Only the middle line can skip scanning both fields. A missing
            // dot declines before either field of the final line is read.
            let expected = if tail.ends_with('.') { 4 } else { 2 };
            assert_eq!(compare(&chunks, simple), expected, "{tail}");
        }
    }

    #[test]
    fn resource_namespaces_reuse_only_checked_boundaries() {
        let directives =
            b"PREFIX ex: <http://example.org/path/>\nPREFIX f: <urn:test#>\nPREFIX u: <urn:>\n";
        // Keep even the first line above the directive replay threshold
        // without interning extra terms in the split-count check.
        let padding = " ".repeat(4 * directives.len());
        for (first, second, splits) in [
            ("ex:Name", "<http://example.org/path/Name>", 1),
            ("f:Name", "f:Name_1", 0),
            ("ex:Name", "ex:Name-1", 0),
            ("<urn:test#A>", "<urn:test#B>", 1),
            ("<http://example.org/a>", "<http://example.org/b>", 1),
            ("<http://example.org/a>", "<http://example.org/x/y>", 2),
            ("<http://example.org/a>", "<http://example.org/b%20c>", 2),
            ("<http://example.org/a>", "<http://example.org/δ>", 2),
            ("<urn:test>", "<urn:next>", 2),
            ("u:name", "u:next", 2),
            ("<http://one>", "<http://two>", 2),
            ("<http://a/x>", "<http://ab/y>", 2),
            ("<urn:test#A>", "<urn:test#B.C>", 2),
            ("<urn:test#A>", "<urn:test#B/C>", 2),
        ] {
            let body = format!("{first} a {second} .{padding}\n{second} a {first} .");
            let chunks = TurtleChunks {
                directives: directives.to_vec(),
                bodies: vec![(directives.len(), body.as_bytes())],
            };
            compare(&chunks, true);
            IRI_SPLITS.set(0);
            let line = body.lines().next().unwrap();
            parse(directives, line.as_bytes(), None).unwrap();
            // The predicate shorthand also interns the type IRI once.
            assert_eq!(IRI_SPLITS.get(), splits + 1, "{line}");
        }
        let header = b"PREFIX port: <http://example.org:>\n";
        for (seed, tail) in [
            ("<http://x/a>", "<http://x/bad%>"),
            ("<http://x/a>", "<http://x/has space>"),
            ("<urn:test#A>", "<urn:test#A#B>"),
            ("<urn:test>", "<relative>"),
            ("port:80", "port:word"),
        ] {
            let body = format!("{seed} a {seed} .{padding}\n{seed} a {tail} .");
            parse(header, body.lines().next().unwrap().as_bytes(), None).unwrap();
            let chunks = TurtleChunks {
                directives: header.to_vec(),
                bodies: vec![(header.len(), body.as_bytes())],
            };
            compare(&chunks, false);
        }
    }

    #[test]
    fn borrowed_lines_match_general_parser_in_id_order() {
        let header = b"PREFIX ex: <urn:old:>\n@prefix ex: <urn:new:> .\nPREFIX : <urn:>\n";
        let mut body = String::new();
        for s in ["_:ab", "_:0", "ex:_sub-1", ":0", "<urn:α>"] {
            for p in ["a", "ex:type", "<urn:p>"] {
                for o in [
                    "ex:a",
                    ":obj",
                    "_:ab",
                    "<https://example.org/a#b>",
                    "\"\"",
                    "\"α . # 🙂\"",
                    "\"01\"^^ex:custom",
                    "\"7\"^^<http://www.w3.org/2001/XMLSchema#integer>",
                ] {
                    body.push_str(&format!("{s}\t{p}  {o}.\r\n"));
                }
            }
        }
        // Cross both memo limits, then revisit cached and uncached tokens.
        for i in (0..150).chain([0, 149]) {
            body.push_str(&format!(":s :p{i} \"value\"^^:d{i}.\n"));
        }
        body.push_str(&format!(":s :p0 \"value\"^^:{}. ", "z".repeat(300)));
        let chunks = TurtleChunks {
            directives: header.to_vec(),
            bodies: vec![(header.len(), body.as_bytes())],
        };
        compare(&chunks, true);
    }

    fn check_row_reservation(directives: Vec<u8>, term_len: usize) {
        let body = format!(":s :p :{} .\n:s :p :o .", "z".repeat(term_len));
        let chunks = TurtleChunks {
            bodies: vec![(directives.len(), body.as_bytes())],
            directives,
        };
        STARTED.set(false);
        let (_, rows) = chunks.parse(0).unwrap();
        assert!(STARTED.get());
        assert_eq!(rows, [[1, 2, 3], [1, 2, 4]]);
        assert_eq!(rows.capacity(), rows.len());
    }

    #[test]
    fn row_reservation_counts_lines_even_with_long_terms() {
        check_row_reservation(b"@prefix : <urn:test:> .\n".to_vec(), 256);
    }

    #[test]
    fn row_reservation_counts_lines_even_with_long_terms_and_directives() {
        let directives = b"@prefix : <urn:test:> .\n".repeat(256);
        let term_len = 4 * directives.len();
        check_row_reservation(directives, term_len);
    }

    fn check_early_decline(directives: Vec<u8>, body: &str) {
        let chunks = TurtleChunks {
            bodies: vec![(directives.len(), body.as_bytes())],
            directives,
        };
        STARTED.set(false);
        compare(&chunks, false);
        // The line planner supplies the count, unlike the statement scanner.
        let lines = body.lines().count();
        assert!(parse(&chunks.directives, body.as_bytes(), Some(lines)).is_none());
        assert!(!STARTED.get(), "unnecessary directive replay");
    }

    #[test]
    fn large_snapshots_go_straight_to_the_general_parser() {
        let prefixes = b"@prefix : <urn:test:> .\n".repeat(256);
        check_early_decline(prefixes, &":s :p :o .\n".repeat(8));
        let bases = b"@base <https://example.org/> .\n".repeat(256);
        check_early_decline(bases, &"<s> <p> <o> .\n".repeat(8));
    }

    #[test]
    fn late_language_tags_and_escapes_skip_the_entire_attempt() {
        let body = ":s :p :o .\n".repeat(1024);
        for tail in [
            r#":s :p "bonjour"@fr ."#,
            r#":s :p "escaped\nline" ."#,
            r":s :p :a\#b .",
        ] {
            check_early_decline(b"PREFIX : <urn:test:>\n".to_vec(), &format!("{body}{tail}"));
        }
    }

    #[test]
    fn decline_restarts_the_whole_chunk_even_after_valid_rows() {
        for tail in [
            ":s :p 42 ; :q true .",
            ":s :p 'x' .",
            ":s :p :has.dot .",
            ":s :p \"\"\"two\nlines\"\"\" .",
            ":s :p :o, :o .",
            ":s :p :o . :t :p :o .",
            ":s :p <<( :a :b :c )>> .",
            ":s :p \"bad\rline\" .",
            ":s :p \"x\"^^rdf:langString .",
            ":s :p \"x\"^^rdf:dirLangString .",
            ":s _:p :o .",
            "_:-bad :p :o .",
            ":s :p :-bad .",
            ":s :p unknown:x .",
            ":s :p <relative> .",
            ":s :p <http://example.org/%> .",
            ":s :p :o",
        ] {
            let directives = b"PREFIX : <urn:test:>\nPREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>\n".to_vec();
            let body = format!("{}{tail}", ":s :p :o .\n".repeat(32));
            let chunks = TurtleChunks {
                bodies: vec![(directives.len(), body.as_bytes())],
                directives,
            };
            compare(&chunks, false);
        }
        let body = b"<urn:s> <urn:p> <urn:o> .\n".repeat(8);
        for header in [
            "@base <https://example.org/> .\n",
            "@prefix invalid: <relative> .\n",
            "@prefix x: <urn:x:>\n",
        ] {
            let chunks = TurtleChunks {
                directives: header.as_bytes().to_vec(),
                bodies: vec![(header.len(), &body)],
            };
            compare(&chunks, false);
        }
    }
}
