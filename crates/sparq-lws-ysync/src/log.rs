use crate::Fault;
use yrs::{merge_updates_v1, updates::decoder::Decode, Update};

/// Resource kind in a room's append-only log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogKind {
    Update,
    Snapshot,
}

/// A room-log envelope. Integer fields use network byte order.
#[derive(Clone, Debug)]
pub struct LogFile {
    pub kind: LogKind,
    pub millis: u64,
    pub nonce: u32,
    pub update: Vec<u8>,
}

impl LogFile {
    /// Parse a log resource independently of its filename.
    pub fn decode(bytes: &[u8]) -> Result<Self, Fault> {
        if bytes.len() < 16 {
            return Err(Fault::Malformed);
        }
        let kind = match &bytes[..4] {
            b"JYU1" => LogKind::Update,
            b"JYS1" => LogKind::Snapshot,
            _ => return Err(Fault::Malformed),
        };
        let update = bytes[16..].to_vec();
        Update::decode_v1(&update).map_err(|_| Fault::Malformed)?;
        Ok(Self {
            kind,
            millis: u64::from_be_bytes(bytes[4..12].try_into().unwrap()),
            nonce: u32::from_be_bytes(bytes[12..16].try_into().unwrap()),
            update,
        })
    }

    /// Encode the fixed envelope followed by a Yjs v1 update.
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(16 + self.update.len());
        bytes.extend_from_slice(match self.kind {
            LogKind::Update => b"JYU1",
            LogKind::Snapshot => b"JYS1",
        });
        bytes.extend_from_slice(&self.millis.to_be_bytes());
        bytes.extend_from_slice(&self.nonce.to_be_bytes());
        bytes.extend_from_slice(&self.update);
        bytes
    }
}

/// Select the newest snapshot, then merge later updates in envelope order.
/// The returned state retains unresolved Yjs dependencies as well as integrated structs.
pub fn load(mut files: Vec<LogFile>, limit: usize) -> Result<Vec<u8>, Fault> {
    files.sort_by_key(|f| (f.millis, f.nonce));
    let snapshot = files.iter().rposition(|f| f.kind == LogKind::Snapshot);
    let since = snapshot.map(|i| files[i].millis).unwrap_or(0);
    let mut state = vec![0, 0];
    if let Some(i) = snapshot {
        state = files[i].update.clone();
    }
    for file in files
        .iter()
        .filter(|f| f.kind == LogKind::Update && f.millis >= since)
    {
        state = merge_updates_v1([state.as_slice(), &file.update]).map_err(|_| Fault::Malformed)?;
        if state.len() > limit {
            return Err(Fault::TooLarge);
        }
    }
    if state.len() > limit {
        return Err(Fault::TooLarge);
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use yrs::{updates::encoder::Encode, Doc, ReadTxn, StateVector, Text, Transact};

    fn file(kind: LogKind, millis: u64, nonce: u32, update: Vec<u8>) -> LogFile {
        LogFile {
            kind,
            millis,
            nonce,
            update,
        }
    }

    #[test]
    fn an_envelope_has_sixteen_bytes_and_an_update() {
        for (kind, name) in [(LogKind::Update, b"JYU1"), (LogKind::Snapshot, b"JYS1")] {
            let bytes = file(kind, 0x0102, 0x03, Update::default().encode_v1()).encode();
            assert_eq!(
                bytes,
                [&name[..], &[0, 0, 0, 0, 0, 0, 1, 2, 0, 0, 0, 3, 0, 0]].concat()
            );
            let read = LogFile::decode(&bytes).unwrap();
            assert_eq!((read.kind, read.millis, read.nonce), (kind, 0x0102, 3));
            assert_eq!(read.update, [0, 0]);
            // Neither a short envelope nor one without an update is a log resource.
            for end in 0..bytes.len() {
                assert_eq!(LogFile::decode(&bytes[..end]).err(), Some(Fault::Malformed));
            }
        }
        let other = b"JYX1\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
        assert_eq!(LogFile::decode(other).err(), Some(Fault::Malformed));
    }

    /// The bound is on the document, with or without updates after its snapshot.
    #[test]
    fn a_document_as_large_as_the_limit_is_read() {
        let doc = Doc::with_client_id(7);
        let text = doc.get_or_insert_text("text");
        text.insert(&mut doc.transact_mut(), 0, "first");
        let before = doc.transact().state_vector();
        let first = doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        text.insert(&mut doc.transact_mut(), 5, " and second");
        let rest = doc.transact().encode_state_as_update_v1(&before);
        let whole = load(
            vec![
                file(LogKind::Update, 2, 0, rest.clone()),
                file(LogKind::Snapshot, 1, 0, first.clone()),
            ],
            usize::MAX,
        )
        .unwrap();
        assert!(whole.len() > first.len());
        for files in [
            vec![file(LogKind::Snapshot, 1, 0, whole.clone())],
            vec![file(LogKind::Update, 1, 0, whole.clone())],
            vec![
                file(LogKind::Snapshot, 1, 0, first.clone()),
                file(LogKind::Update, 1, 0, rest.clone()),
            ],
        ] {
            assert_eq!(load(files.clone(), whole.len()).unwrap(), whole);
            for limit in [whole.len() - 1, whole.len() - 2] {
                assert_eq!(load(files.clone(), limit), Err(Fault::TooLarge));
            }
        }
        // An update before the snapshot is in it already.
        let old = file(LogKind::Update, 0, 0, rest);
        let snapshot = file(LogKind::Snapshot, 1, 0, first.clone());
        assert_eq!(load(vec![old, snapshot], first.len()).unwrap(), first);
        assert_eq!(load(vec![], 2).unwrap(), [0, 0]);
    }
}
