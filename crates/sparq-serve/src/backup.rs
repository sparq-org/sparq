//! (sq-o5bi) ONLINE consistent snapshot backup + restore for the serving
//! store — exporting an already-immutable pinned [`Generation`](crate::Generation) to a
//! single self-describing artifact WHILE SERVING, and re-hydrating a ring/writer from one.
//!
//! ## What this is (and what it is NOT)
//!
//! This is the **online** path: a backup reads from a generation the ring already pinned
//! (an `Arc<Generation<Graph>>`), so it does **not** stop the world — readers keep loading
//! [`GenerationRing::current`](crate::GenerationRing::current) lock-free and the writer
//! keeps publishing forward; the snapshot a backup serialises is frozen by its `Arc`, not by
//! a lock. It is **distinct** from the offline `sparq-cli save` (stop-the-world, full index
//! rebuild into a directory) and from the per-graph write-ahead log (the `--persist`
//! durability path): neither captures a *consistent point-in-time generation of the live
//! serving store* into one portable artifact.
//!
//! ## Artifact format — Option A (single self-describing file)
//!
//! v1 follows the Stardog backup-ID model: ONE artifact is the unit of backup/restore. The
//! file is a small textual header (the recorded *generation number = writer seq*, the
//! per-pod epoch vectors, the triple count, and an integrity digest of the body) followed by
//! the full dataset serialised as **N-Quads** (default graph + every named graph — the
//! self-describing, lossless, format-stable body that round-trips through
//! `Graph::load_dataset`). Choosing a self-describing body (over reusing the WAL-backed
//! directory layout) is deliberate: the artifact does not couple to the on-disk persisted
//! layout, so it stays a stable interchange + the base half of the future change-stream /
//! point-in-time-recovery companions.
//!
//! **Out of scope (a separate concern):** at-rest encryption of the artifact. The integrity
//! digest here is a NON-cryptographic checksum — it detects truncation/corruption/version
//! mismatch (fail-closed on restore), NOT tampering, and is not an authenticity or
//! confidentiality guarantee.
//!
//! ## Fail-closed restore
//!
//! `import` rejects — never partially loads — an artifact whose magic, version, header
//! shape or body digest does not check out. A corrupt or mismatched artifact yields a
//! [`BackupError`], so a restore-on-start that fails leaves the operator with a clean error
//! rather than a silently-wrong store.

use std::fmt::Write as _;
use std::io::{self, BufRead, Read, Write};

use oxrdf::Term;
use sparq_core::Graph;

use crate::epoch::{Epoch, PodEpochs, PodId};
use crate::ring::Generation;

/// Magic line that opens every sparq backup artifact. Distinguishes the artifact from a
/// bare N-Quads file (which would otherwise look like a valid body) and lets `import`
/// fail closed on a non-artifact input before it spends any work parsing RDF.
const MAGIC: &str = "SPARQ-BACKUP";

/// Artifact format version. v1 is the Stardog-style single self-describing file. A future
/// change-stream/PITR companion bumps this; `import` rejects an unknown version (fail-closed)
/// rather than mis-reading a newer layout.
const FORMAT_VERSION: u32 = 1;

/// The consistent point-in-time metadata captured ALONGSIDE the triples in a backup: the
/// recorded generation number (= the single writer's sequence — the read-your-writes token),
/// the per-pod epoch vectors at that generation, and the triple count. This is exactly the
/// "pinned generation (triples + dict + per-pod epoch vectors + writer seq)" the artifact
/// records so a restore re-establishes the same serving identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupMeta {
    /// The generation number the backup was taken at — the single sequenced writer's seq, and
    /// the read-your-writes token a client round-trips. A restored ring is re-seeded so its
    /// generation 0 *carries* these epochs (see `import`); the recorded number lets an
    /// operator/PITR layer correlate the artifact with the writer history it came from.
    pub generation: u64,
    /// The per-pod epoch vector as of the backed-up generation. Restored verbatim onto the
    /// re-seeded ring's first generation so cache-invalidation epochs are continuous across a
    /// restore (a pod's epoch never appears to go backwards).
    pub epochs: PodEpochs,
    /// The number of triples in the body (default graph + named graphs). Cross-checked on
    /// import against the actual decoded count — a mismatch fails the restore closed.
    pub triples: u64,
}

/// Why a backup export or restore failed.
#[derive(Debug)]
pub enum BackupError {
    /// An I/O error reading or writing the artifact stream.
    Io(io::Error),
    /// The artifact is not a sparq backup (bad/absent magic), is a version this build does
    /// not understand, or its header is malformed — the fail-closed cases on restore.
    Format(String),
    /// The body did not match the header (integrity digest or triple-count mismatch), or the
    /// RDF body failed to parse — a corrupt/truncated artifact. Restore is rejected.
    Corrupt(String),
}

impl std::fmt::Display for BackupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // positional format args (CodeQL rust/unused-variable false-positive).
            BackupError::Io(e) => write!(f, "backup I/O error: {}", e),
            BackupError::Format(m) => write!(f, "backup format error: {}", m),
            BackupError::Corrupt(m) => write!(f, "backup corrupt: {}", m),
        }
    }
}

impl std::error::Error for BackupError {}

impl From<io::Error> for BackupError {
    fn from(e: io::Error) -> Self {
        BackupError::Io(e)
    }
}

/// Total quad count of a [`Graph`] = the default-graph triples ([`Graph::len`], which counts
/// ONLY the default graph) plus every named graph's triples. This is the count the N-Quads
/// body has one line for, so it is what `triples` records and cross-checks on restore.
/// `pub(crate)` so the delta companion (`backup_delta`) cross-checks a replayed graph's quad
/// count the same way.
pub(crate) fn total_quads(graph: &Graph) -> u64 {
    let mut n = graph.len() as u64;
    for (_name, g) in graph.named() {
        n += g.len() as u64;
    }
    n
}

/// A small, self-contained, stable 64-bit FNV-1a digest of the body bytes. Stable across
/// builds/runs/platforms (unlike `std::hash::DefaultHasher`, which is intentionally
/// build-randomised), with NO external dependency — exactly what an integrity check across
/// two separate processes needs. NOT cryptographic: it detects accidental
/// corruption/truncation, not tampering (at-rest authenticity is out of scope — see the
/// module docs).
///
/// `pub(crate)` so the delta-stream companion (`backup_delta`) digests its insert / delete
/// bodies with the SAME function — one integrity scheme across the whole backup family.
pub(crate) fn body_digest(bytes: &[u8]) -> u64 {
    extend_digest(EMPTY_DIGEST, bytes)
}

/// [`body_digest`] of no bytes.
const EMPTY_DIGEST: u64 = 0xcbf2_9ce4_8422_2325;

/// The digest of a body that goes on with `bytes` after a part with the digest `h`.
fn extend_digest(mut h: u64, bytes: &[u8]) -> u64 {
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(PRIME);
    }
    h
}

/// How much text [`write_body`] collects before it writes.
const PIECE: usize = if cfg!(test) { 200 } else { 64 << 10 };

/// The largest body that [`export`] holds in memory.
const HELD_BODY: usize = if cfg!(test) { 1 << 10 } else { 16 << 20 };

/// What the header says about the body, and the body itself up to [`HELD_BODY`] bytes.
struct Body {
    len: u64,
    digest: u64,
    text: Option<Vec<u8>>,
}

impl Write for Body {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.len += bytes.len() as u64;
        self.digest = extend_digest(self.digest, bytes);
        match &mut self.text {
            Some(text) if text.len() + bytes.len() <= HELD_BODY => text.extend_from_slice(bytes),
            text => *text = None,
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Writes the dataset as N-Quads, a piece at a time: the default graph, then the named graphs.
/// The same graph gives the same bytes each time.
fn write_body<W: Write>(graph: &Graph, mut out: W) -> io::Result<()> {
    let mut text = String::new();
    write_quads(graph, "", &mut text, &mut out)?;
    for (name, graph) in graph.named() {
        write_quads(graph.try_graph()?, &format!("{name} "), &mut text, &mut out)?;
    }
    out.write_all(text.as_bytes())
}

/// Adds the quads of one graph to `text`, which goes to `out` whenever it is long enough.
fn write_quads<W: Write>(graph: &Graph, name: &str, text: &mut String, out: &mut W) -> io::Result<()> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "the store holds an invalid triple");
    let dict = graph.dict();
    // Neighbouring triples share their subject.
    let mut subject = None;
    for [s, p, o] in graph.iter_ids() {
        if subject.as_ref().is_none_or(|(id, _)| *id != s) {
            subject = Some((s, dict.term(s)));
        }
        // A line with other terms could be written, but not restored.
        let (Some((_, s @ (Term::NamedNode(_) | Term::BlankNode(_)))), p @ Term::NamedNode(_)) =
            (&subject, dict.term(p))
        else {
            return Err(invalid());
        };
        let _ = writeln!(text, "{s} {p} {} {name}.", dict.term(o));
        if text.len() >= PIECE {
            out.write_all(text.as_bytes())?;
            text.clear();
        }
    }
    Ok(())
}

/// Exports the pinned `generation` to `out` as a single self-describing backup artifact
/// (the Option-A format described in the module docs). The generation is already immutable
/// (held by its `Arc`), so this serialises a consistent point-in-time snapshot **without
/// stopping the world**: nothing here touches the ring or the writer, and the caller pins
/// the generation lock-free.
///
/// The body is the full dataset (default + named graphs) as N-Quads; the header records the
/// generation/writer-seq, the per-pod epoch vectors, the triple count and the body digest.
///
/// The header comes first and holds the length and digest of the body, so the dataset is
/// serialised twice when its text exceeds 16 MiB. On the second pass the writer
/// sends the buffered text after a complete line brings it to at least 64 KiB,
/// then sends any remainder at the end. A long line can exceed that threshold.
/// For bodies up to and including 16 MiB, the writer sends the retained body
/// in one [`Write::write_all`] call.
pub fn export<W: Write>(generation: &Generation<Graph>, out: &mut W) -> Result<(), BackupError> {
    let graph = generation.snapshot();
    graph.open_all_named()?;
    let mut body = Body { len: 0, digest: EMPTY_DIGEST, text: Some(Vec::new()) };
    write_body(graph, &mut body)?;

    // Header: one `key value` line per field, terminated by a blank line, then the body.
    // Line-oriented + textual so it is trivially inspectable and version-stable.
    writeln!(out, "{} {}", MAGIC, FORMAT_VERSION)?;
    writeln!(out, "generation {}", generation.number())?;
    writeln!(out, "triples {}", total_quads(graph))?;
    writeln!(out, "body-bytes {}", body.len)?;
    writeln!(out, "body-fnv1a64 {:016x}", body.digest)?;
    // Epoch vector: one `epoch <count>` count line, then `epoch-entry <epoch> <pod-iri>` per
    // touched pod. The pod IRI is last so it is read verbatim to end-of-line (graph IRIs are
    // whitespace-free, so the leading-space split is unambiguous).
    let epochs = generation.epochs();
    writeln!(out, "epoch {}", epochs.len())?;
    for (pod, epoch) in epochs.iter() {
        writeln!(out, "epoch-entry {} {}", epoch, pod.as_str())?;
    }
    writeln!(out)?; // blank line: end of header
    match body.text {
        Some(text) => out.write_all(&text)?,
        None => write_body(graph, &mut *out)?,
    }
    out.flush()?;
    Ok(())
}

/// Imports a backup artifact from `input`, returning the rehydrated [`Graph`] (the restored
/// store, ready to seed a ring) and its [`BackupMeta`]. **Fail-closed**: a bad magic, an
/// unknown version, a malformed header, a body whose digest or triple count does not match,
/// or an unparseable RDF body all yield a [`BackupError`] and load NOTHING — the caller is
/// never handed a silently-partial or silently-wrong store.
pub fn import<R: Read>(input: R) -> Result<(Graph, BackupMeta), BackupError> {
    let mut reader = io::BufReader::new(input);

    // --- Header (line-oriented, blank-line terminated) ---
    let first = read_line(&mut reader)?;
    let mut parts = first.splitn(2, ' ');
    let magic = parts.next().unwrap_or("");
    if magic != MAGIC {
        return Err(BackupError::Format(format!(
            "not a sparq backup artifact (expected magic {:?})",
            MAGIC
        )));
    }
    let version: u32 = parts
        .next()
        .and_then(|v| v.trim().parse().ok())
        .ok_or_else(|| BackupError::Format("missing/invalid format version".into()))?;
    if version != FORMAT_VERSION {
        return Err(BackupError::Format(format!(
            "unsupported backup format version {} (this build reads/writes {})",
            version, FORMAT_VERSION
        )));
    }

    let mut generation: Option<u64> = None;
    let mut triples: Option<u64> = None;
    let mut body_bytes_len: Option<usize> = None;
    let mut body_digest_hdr: Option<u64> = None;
    let mut epoch_count: Option<usize> = None;
    let mut epochs = PodEpochs::default();
    let mut epoch_entries: usize = 0;

    loop {
        let line = read_line(&mut reader)?;
        if line.is_empty() {
            break; // blank line: end of header
        }
        let mut kv = line.splitn(2, ' ');
        let key = kv.next().unwrap_or("");
        let val = kv.next().unwrap_or("").trim();
        match key {
            "generation" => generation = Some(parse_u64(val, "generation")?),
            "triples" => triples = Some(parse_u64(val, "triples")?),
            "body-bytes" => {
                body_bytes_len =
                    Some(usize::try_from(parse_u64(val, "body-bytes")?).map_err(|_| {
                        BackupError::Format("body-bytes exceeds platform usize".into())
                    })?)
            }
            "body-fnv1a64" => {
                body_digest_hdr = Some(u64::from_str_radix(val, 16).map_err(|_| {
                    BackupError::Format("invalid body-fnv1a64 digest (not 16-hex)".into())
                })?)
            }
            "epoch" => {
                epoch_count = Some(usize::try_from(parse_u64(val, "epoch")?).map_err(|_| {
                    BackupError::Format("epoch count exceeds platform usize".into())
                })?)
            }
            "epoch-entry" => {
                // `epoch-entry <epoch> <pod-iri>` — split off the leading epoch number.
                let mut ev = val.splitn(2, ' ');
                let e: Epoch = ev
                    .next()
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| BackupError::Format("invalid epoch-entry epoch".into()))?;
                let pod = ev
                    .next()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| BackupError::Format("missing epoch-entry pod IRI".into()))?;
                epochs.set(PodId::new(pod), e);
                epoch_entries += 1;
            }
            // Unknown header keys are rejected (fail-closed) rather than ignored: an unknown
            // key in a v1-tagged artifact means the writer and reader disagree on the format.
            other => {
                return Err(BackupError::Format(format!(
                    "unknown backup header key {:?}",
                    other
                )))
            }
        }
    }

    let generation =
        generation.ok_or_else(|| BackupError::Format("missing `generation` header".into()))?;
    let triples = triples.ok_or_else(|| BackupError::Format("missing `triples` header".into()))?;
    let body_bytes_len =
        body_bytes_len.ok_or_else(|| BackupError::Format("missing `body-bytes` header".into()))?;
    let body_digest_hdr = body_digest_hdr
        .ok_or_else(|| BackupError::Format("missing `body-fnv1a64` header".into()))?;
    if let Some(n) = epoch_count {
        if n != epoch_entries {
            return Err(BackupError::Format(format!(
                "epoch count {} != {} epoch-entry lines",
                n, epoch_entries
            )));
        }
    }

    // --- Body (exactly `body-bytes` bytes; digest + triple count cross-checked) ---
    let mut body = vec![0u8; body_bytes_len];
    reader
        .read_exact(&mut body)
        .map_err(|_| BackupError::Corrupt("body shorter than declared `body-bytes`".into()))?;
    let actual_digest = body_digest(&body);
    if actual_digest != body_digest_hdr {
        return Err(BackupError::Corrupt(format!(
            "body digest mismatch (header {:016x}, computed {:016x})",
            body_digest_hdr, actual_digest
        )));
    }
    let body_str = String::from_utf8(body)
        .map_err(|_| BackupError::Corrupt("body is not valid UTF-8".into()))?;
    let graph = Graph::load_dataset(&body_str, "nquads")
        .map_err(|e| BackupError::Corrupt(format!("body failed to parse as N-Quads: {}", e)))?;
    let actual_triples = total_quads(&graph);
    if actual_triples != triples {
        return Err(BackupError::Corrupt(format!(
            "triple count mismatch (header {}, decoded {})",
            triples, actual_triples
        )));
    }

    Ok((
        graph,
        BackupMeta {
            generation,
            epochs,
            triples,
        },
    ))
}

/// Reads one trimmed line (without the trailing newline). An EOF mid-header is a format
/// error (the header must be blank-line terminated). `pub(crate)` so the delta companion
/// (`backup_delta`) parses its header with the exact same line discipline.
pub(crate) fn read_line<R: BufRead>(reader: &mut R) -> Result<String, BackupError> {
    let mut s = String::new();
    let n = reader.read_line(&mut s)?;
    if n == 0 {
        return Err(BackupError::Format(
            "unexpected end of artifact in header".into(),
        ));
    }
    // Strip the trailing newline (and a CR before it, if any).
    while s.ends_with('\n') || s.ends_with('\r') {
        s.pop();
    }
    Ok(s)
}

/// Parses a `u64` header value, mapping a parse failure to a [`BackupError::Format`].
/// `pub(crate)` so the delta companion (`backup_delta`) parses its numeric header fields
/// with identical error reporting.
pub(crate) fn parse_u64(val: &str, field: &str) -> Result<u64, BackupError> {
    val.parse()
        .map_err(|_| BackupError::Format(format!("invalid `{}` header value {:?}", field, val)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ring::GenerationRing;
    use sparq_engine::serialize::graph_to_nquads;

    fn graph_with(nq: &str) -> Graph {
        Graph::load_dataset(nq, "nquads").expect("seed parses")
    }

    /// `Graph` does not implement `Debug`, so `Result::unwrap_err` cannot format the Ok arm.
    /// This extracts the `BackupError` (panicking with a clear message if import unexpectedly
    /// succeeded) without ever needing to `Debug`-format the restored graph.
    fn expect_err(res: Result<(Graph, BackupMeta), BackupError>) -> BackupError {
        match res {
            Ok((_g, _m)) => panic!("expected import to fail closed, but it succeeded"),
            Err(e) => e,
        }
    }

    /// A round-tripped artifact yields an identical queryable generation (same triples).
    #[test]
    fn roundtrip_default_and_named_graphs() {
        let nq = "<http://ex/s> <http://ex/p> <http://ex/o> .\n\
                  <http://ex/s2> <http://ex/p2> \"lit\" <http://ex/g> .\n";
        let g = graph_with(nq);
        let ring: GenerationRing<Graph> = GenerationRing::new(g);
        let gen = ring.current();

        let mut buf = Vec::new();
        export(&gen, &mut buf).expect("export");

        let (restored, meta) = import(&buf[..]).expect("import");
        assert_eq!(meta.generation, 0);
        assert_eq!(meta.triples, 2);
        // Total quads = 1 default-graph + 1 named-graph (Graph::len counts default only).
        assert_eq!(total_quads(&restored), 2);
        assert_eq!(restored.named().len(), 1, "named graph restored");
        // Equivalent queryable content: same triple set serialises identically.
        let mut a = graph_to_nquads(&restored)
            .lines()
            .map(String::from)
            .collect::<Vec<_>>();
        let mut b = graph_to_nquads(gen.snapshot())
            .lines()
            .map(String::from)
            .collect::<Vec<_>>();
        a.sort();
        b.sort();
        assert_eq!(a, b, "restored dataset must equal the source dataset");
    }

    /// The per-pod epoch vector and the generation/writer-seq survive a round trip.
    #[test]
    fn roundtrip_preserves_epochs_and_seq() {
        let g = graph_with("<http://ex/s> <http://ex/p> <http://ex/o> .\n");
        let ring: GenerationRing<Graph> = GenerationRing::new(g);
        // Publish a couple of generations that touch named-graph pods.
        let pod_a = PodId::new("http://ex/g1");
        let pod_b = PodId::new("http://ex/g2");
        ring.publish(
            graph_with("<http://ex/s> <http://ex/p> <http://ex/o> .\n"),
            [pod_a.clone()],
        );
        let gen = ring.publish(
            graph_with("<http://ex/s> <http://ex/p> <http://ex/o> .\n"),
            [pod_a.clone(), pod_b.clone()],
        );
        assert_eq!(gen.number(), 2);
        assert_eq!(gen.epochs().epoch(&pod_a), 2);
        assert_eq!(gen.epochs().epoch(&pod_b), 1);

        let mut buf = Vec::new();
        export(&gen, &mut buf).expect("export");
        let (_g, meta) = import(&buf[..]).expect("import");
        assert_eq!(meta.generation, 2, "writer seq preserved");
        assert_eq!(meta.epochs.epoch(&pod_a), 2, "epoch vector preserved");
        assert_eq!(meta.epochs.epoch(&pod_b), 1, "epoch vector preserved");
    }

    /// Restore is fail-closed on a non-artifact input (bad magic).
    #[test]
    fn import_rejects_non_artifact() {
        let err = expect_err(import(
            &b"<http://ex/s> <http://ex/p> <http://ex/o> .\n"[..],
        ));
        assert!(matches!(err, BackupError::Format(_)), "{:?}", err);
    }

    /// Restore is fail-closed on an unknown format version.
    #[test]
    fn import_rejects_unknown_version() {
        let art = "SPARQ-BACKUP 999\ngeneration 0\ntriples 0\nbody-bytes 0\n\
                   body-fnv1a64 cbf29ce484222325\nepoch 0\n\n";
        let err = expect_err(import(art.as_bytes()));
        assert!(matches!(err, BackupError::Format(_)), "{:?}", err);
    }

    /// Restore is fail-closed when the body is corrupted (digest mismatch).
    #[test]
    fn import_rejects_corrupt_body() {
        let g = graph_with("<http://ex/s> <http://ex/p> <http://ex/o> .\n");
        let ring: GenerationRing<Graph> = GenerationRing::new(g);
        let gen = ring.current();
        let mut buf = Vec::new();
        export(&gen, &mut buf).expect("export");
        // Flip a byte inside the body (after the blank-line header terminator).
        let header_end = buf
            .windows(2)
            .position(|w| w == b"\n\n")
            .expect("blank-line terminator")
            + 2;
        let flip = header_end + 1;
        buf[flip] ^= 0xff;
        let err = expect_err(import(&buf[..]));
        assert!(matches!(err, BackupError::Corrupt(_)), "{:?}", err);
    }

    /// Restore is fail-closed when the triple count header disagrees with the body.
    #[test]
    fn import_rejects_triple_count_mismatch() {
        let g = graph_with("<http://ex/s> <http://ex/p> <http://ex/o> .\n");
        let ring: GenerationRing<Graph> = GenerationRing::new(g);
        let gen = ring.current();
        let mut buf = Vec::new();
        export(&gen, &mut buf).expect("export");
        let s = String::from_utf8(buf)
            .unwrap()
            .replace("triples 1", "triples 5");
        let err = expect_err(import(s.as_bytes()));
        assert!(matches!(err, BackupError::Corrupt(_)), "{:?}", err);
    }

    /// A truncated body (shorter than `body-bytes`) is fail-closed.
    #[test]
    fn import_rejects_truncated_body() {
        let g = graph_with("<http://ex/s> <http://ex/p> <http://ex/o> .\n");
        let ring: GenerationRing<Graph> = GenerationRing::new(g);
        let gen = ring.current();
        let mut buf = Vec::new();
        export(&gen, &mut buf).expect("export");
        buf.truncate(buf.len() - 5); // chop the tail of the body
        let err = expect_err(import(&buf[..]));
        assert!(matches!(err, BackupError::Corrupt(_)), "{:?}", err);
    }

    /// A graph whose N-Quads take `bytes`, spread over the default graph and named graphs.
    fn graph_of(bytes: usize) -> Graph {
        let mut text = String::new();
        for i in 0.. {
            let graph = ["", "<http://ex/g1> ", "<http://ex/g2> "][i % 3];
            let line = |padding: &str| format!("<http://ex/{i}> <http://ex/p> \"{padding}\" {graph}.\n");
            let left = bytes - text.len();
            if left < 2 * line("").len() + 40 {
                text += &line(&"x".repeat(left - line("").len()));
                break;
            }
            text += &line("");
        }
        assert_eq!(text.len(), bytes);
        graph_with(&text)
    }

    #[test]
    fn a_long_body_is_written_like_a_short_one_but_not_held() {
        for (bytes, held) in [(200, true), (HELD_BODY, true), (HELD_BODY + 1, false), (200_000, false)] {
            let graph = graph_of(bytes);
            let text = graph_to_nquads(&graph);
            let mut body = Body { len: 0, digest: EMPTY_DIGEST, text: Some(Vec::new()) };
            write_body(&graph, &mut body).unwrap();
            assert_eq!((body.len, body.digest), (bytes as u64, body_digest(text.as_bytes())));
            assert_eq!(body.text.is_some(), held, "{bytes} bytes");

            let ring: GenerationRing<Graph> = GenerationRing::new(graph);
            let mut artifact = Vec::new();
            export(&ring.current(), &mut artifact).unwrap();
            assert!(artifact.ends_with(format!("\n\n{text}").as_bytes()));
            let (restored, meta) = import(&artifact[..]).unwrap();
            assert_eq!(meta.triples, total_quads(ring.current().snapshot()));
            assert_eq!(graph_to_nquads(&restored).len(), bytes);
        }
    }

    #[test]
    fn the_text_is_written_in_pieces_of_many_lines() {
        struct Pieces(Vec<usize>);
        impl Write for Pieces {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.push(bytes.len());
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut pieces = Pieces(Vec::new());
        write_body(&graph_of(5_000), &mut pieces).unwrap();
        let (_, full) = pieces.0.split_last().unwrap();
        assert!(full.len() > 10);
        assert!(full.iter().all(|len| (PIECE..2 * PIECE).contains(len)), "{full:?}");
    }

    #[test]
    fn a_triple_that_could_not_be_restored_fails_the_export() {
        let iri = || Term::NamedNode(oxrdf::NamedNode::new_unchecked("http://ex/a"));
        let literal = || Term::Literal(oxrdf::Literal::new_simple_literal("a"));
        for triple in [[literal(), iri(), iri()], [iri(), literal(), iri()]] {
            let mut graph = Graph::new();
            graph.apply_delta(&[triple], &[]).unwrap();
            let ring: GenerationRing<Graph> = GenerationRing::new(graph);
            let mut artifact = Vec::new();
            let err = export(&ring.current(), &mut artifact).unwrap_err().to_string();
            assert_eq!(err, "backup I/O error: the store holds an invalid triple");
            assert!(artifact.is_empty());
        }
    }

    /// Published test vectors of FNV-1a (64 bits): an artifact is read by other builds.
    #[test]
    fn body_digest_is_fnv1a() {
        assert_eq!(body_digest(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(body_digest(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(body_digest(b"foobar"), 0x8594_4171_f739_67e8);
    }

    /// The artifact, line by line. A change here is a new format version.
    const ARTIFACT: &str = "SPARQ-BACKUP 1\ngeneration 1\ntriples 3\nbody-bytes 152\n\
         body-fnv1a64 @\nepoch 1\nepoch-entry 1 http://ex/g\n\n\
         <http://ex/s> <http://ex/p> \"lit\" .\n\
         <http://ex/s> <http://ex/p> <http://ex/o> <http://ex/g> .\n\
         <http://ex/s> <http://ex/p> <http://ex/o> <http://ex/h> .\n";

    /// [`ARTIFACT`] with its digest filled in.
    fn artifact() -> String {
        let (_, body) = ARTIFACT.split_once("\n\n").expect("blank line");
        ARTIFACT.replace('@', &format!("{:016x}", body_digest(body.as_bytes())))
    }

    #[test]
    fn the_format_is_written_and_read_exactly() {
        let (_, body) = ARTIFACT.split_once("\n\n").expect("blank line");
        let ring: GenerationRing<Graph> = GenerationRing::new(graph_with(""));
        let generation = ring.publish(graph_with(body), [PodId::new("http://ex/g")]);
        let mut written = Vec::new();
        export(&generation, &mut written).expect("export");
        assert_eq!(String::from_utf8(written).expect("text"), artifact());

        let (graph, meta) = import(artifact().as_bytes()).expect("import");
        assert_eq!((meta.generation, meta.triples), (1, 3));
        assert_eq!(&meta.epochs, generation.epochs());
        assert_eq!(graph_to_nquads(&graph), body);
    }

    /// Every line of the header is needed and checked, and the message names what is wrong.
    #[test]
    fn import_names_the_header_line_that_is_wrong() {
        for (line, wrong, message) in [
            ("SPARQ-BACKUP 1", "SPARQ-BACKUP", "missing/invalid format version"),
            ("SPARQ-BACKUP 1", "SPARQ-BACKUP 2", "unsupported backup format version 2"),
            ("generation 1", "generation x", "invalid `generation` header value \"x\""),
            ("generation 1\n", "", "missing `generation` header"),
            ("triples 3\n", "", "missing `triples` header"),
            ("body-bytes 152\n", "", "missing `body-bytes` header"),
            ("body-fnv1a64 ", "body-fnv1a64 x", "invalid body-fnv1a64 digest"),
            ("body-fnv1a64 ", "color ", "unknown backup header key \"color\""),
            ("epoch 1", "epoch 2", "epoch count 2 != 1 epoch-entry lines"),
            ("epoch-entry 1 ", "epoch-entry x ", "invalid epoch-entry epoch"),
            ("epoch-entry 1 http://ex/g", "epoch-entry 1", "missing epoch-entry pod IRI"),
        ] {
            let text = artifact();
            assert!(text.contains(line), "{line}");
            let err = expect_err(import(text.replacen(line, wrong, 1).as_bytes())).to_string();
            assert!(err.starts_with("backup format error: "), "{err}");
            assert!(err.contains(message), "{err}");
        }
        let without_digest: Vec<_> =
            artifact().lines().filter(|l| !l.starts_with("body-fnv")).map(str::to_owned).collect();
        let err = expect_err(import(without_digest.join("\n").as_bytes())).to_string();
        assert!(err.contains("missing `body-fnv1a64` header"), "{err}");
        // The count of epochs is optional, as for an artifact without any.
        import(artifact().replacen("epoch 1\n", "", 1).as_bytes()).map(|_| ()).expect("import");
    }

    /// A body with the right digest can still be no text, or no N-Quads.
    #[test]
    fn import_rejects_a_body_that_is_not_nquads() {
        for (body, message) in [
            (&b"\xff\n"[..], "body is not valid UTF-8"),
            (&b"<http://ex/s> .\n"[..], "body failed to parse as N-Quads"),
        ] {
            let mut art = format!(
                "SPARQ-BACKUP 1\ngeneration 0\ntriples 1\nbody-bytes {}\nbody-fnv1a64 {:016x}\n\n",
                body.len(),
                body_digest(body)
            )
            .into_bytes();
            art.extend_from_slice(body);
            let err = expect_err(import(&art[..]));
            assert!(matches!(err, BackupError::Corrupt(_)), "{err:?}");
            assert!(err.to_string().starts_with(&format!("backup corrupt: {message}")), "{err}");
        }
    }

    /// The end of the input inside the header is an error of the format, and an error of the
    /// reader stays one.
    #[test]
    fn import_reports_a_header_that_stops() {
        let err = expect_err(import(&b"SPARQ-BACKUP 1\ngeneration 0\n"[..])).to_string();
        assert_eq!(err, "backup format error: unexpected end of artifact in header");
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("no disk"))
            }
        }
        assert_eq!(expect_err(import(Broken)).to_string(), "backup I/O error: no disk");
    }
}
