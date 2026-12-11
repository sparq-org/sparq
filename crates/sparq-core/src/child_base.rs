//! Single-file base for small named graphs in compaction images.

use super::*;
use std::io::{Cursor, Read, Write};
use std::path::Path;

const FILE: &str = "child-base.bin";
const MAGIC: &[u8; 4] = b"SCB1";
const MAX_PAYLOAD: usize = 8192;

pub(super) fn can_pack(graph: &Graph) -> std::io::Result<bool> {
    Ok(encode(graph, &mut [0; MAX_PAYLOAD])?.is_some())
}

fn encode(graph: &Graph, bytes: &mut [u8]) -> std::io::Result<Option<usize>> {
    if graph.len() > MAX_PAYLOAD / 12 || graph.dict.len() > MAX_PAYLOAD / 5 {
        return Ok(None);
    }
    // Bound encoding work even if a term has a very large lexical value.
    let mut payload = Cursor::new(bytes);
    let encoded = (|| {
        payload.write_all(MAGIC)?;
        payload.write_all(&dict::INLINE_BASE.to_le_bytes())?;
        graph.dict.write_compact(&mut payload)?;
        for triple in graph.iter_ids() {
            for id in triple {
                payload.write_all(&id.to_le_bytes())?;
            }
        }
        Ok::<_, std::io::Error>(())
    })();
    if let Err(e) = encoded {
        if e.kind() == std::io::ErrorKind::WriteZero {
            return Ok(None);
        }
        return Err(e);
    }
    Ok(Some(payload.position() as usize))
}

pub(super) fn try_save(graph: &Graph, dir: &Path) -> std::io::Result<bool> {
    let mut bytes = [0; MAX_PAYLOAD + 8];
    let Some(end) = encode(graph, &mut bytes[..MAX_PAYLOAD])? else {
        return Ok(false);
    };
    let checksum = Wal::checksum(&bytes[..end]);
    bytes[end..end + 8].copy_from_slice(&checksum.to_le_bytes());
    write_fresh(&dir.join(FILE), &bytes[..end + 8])?;
    let id = read_marker(dir)?
        .and_then(|m| m.id)
        .unwrap_or_else(random_id);
    write_fresh(
        &dir.join(STORE_MARKER),
        format!("child-packed {id}\n").as_bytes(),
    )?;
    Ok(true)
}

pub(super) fn open(dir: &Path) -> std::io::Result<(Dict, TripleStore)> {
    let path = dir.join(FILE);
    let invalid = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{}: invalid packed child base", path.display()),
        )
    };
    let mut bytes = Vec::new();
    std::fs::File::open(&path)?
        .take((MAX_PAYLOAD + 9) as u64)
        .read_to_end(&mut bytes)?;
    if !(16..=MAX_PAYLOAD + 8).contains(&bytes.len()) {
        return Err(invalid());
    }
    let (payload, checksum) = bytes.split_at(bytes.len() - 8);
    if &payload[..4] != MAGIC
        || payload[4..8] != dict::INLINE_BASE.to_le_bytes()
        || Wal::checksum(payload).to_le_bytes() != checksum
    {
        return Err(invalid());
    }
    let mut rest = &payload[8..];
    let dict = Dict::read_compact(&mut rest, payload.len())?;
    let rows = rest.as_chunks::<12>();
    if !rows.1.is_empty() {
        return Err(invalid());
    }
    let mut triples = Vec::with_capacity(rows.0.len());
    for row in rows.0 {
        let ids = std::array::from_fn(|i| {
            u32::from_le_bytes(row[i * 4..i * 4 + 4].try_into().expect("4 bytes"))
        });
        if !ids
            .iter()
            .all(|&id| dict::is_inline(id) || (id > 0 && id as usize <= dict.len()))
        {
            return Err(invalid());
        }
        triples.push(ids);
    }
    Ok((dict, TripleStore::from_triples(triples)))
}
