use std::collections::HashMap;
use std::sync::Arc;

use yrs::encoding::read::Cursor;
use yrs::sync::awareness::AwarenessUpdateEntry;
use yrs::sync::{AwarenessUpdate, Message, SyncMessage};
use yrs::updates::{
    decoder::{Decode, Decoder, DecoderV1},
    encoder::Encode,
};
use yrs::{merge_updates_v1, ClientID, Doc, ReadTxn, Transact, Update};

/// Relay termination reason, mapped directly to the socket close code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Fault {
    #[error("invalid ticket")]
    Ticket,
    #[error("forbidden")]
    Forbidden,
    #[error("message or document limit")]
    TooLarge,
    #[error("capacity")]
    Capacity,
    #[error("invalid protocol frame")]
    Malformed,
    /// An authorized storage operation found no resource at the target.
    #[error("room resource not found")]
    NotFound,
    #[error("room storage unavailable")]
    Store,
}

impl Fault {
    pub fn code(self) -> u16 {
        match self {
            Self::Ticket => 4401,
            Self::Forbidden => 4403,
            Self::TooLarge => 4413,
            Self::Capacity => 4429,
            Self::Malformed => 1002,
            Self::NotFound | Self::Store => 1011,
        }
    }
}

pub(crate) struct Presence {
    owner: u64,
    entry: AwarenessUpdateEntry,
}

pub(crate) struct Document {
    pub state: Vec<u8>,
    doc: Doc,
    presence: HashMap<ClientID, Presence>,
    clocks: Vec<(ClientID, u32)>,
    clock_limit: usize,
}

impl Document {
    pub fn new(state: Vec<u8>) -> Result<Self, Fault> {
        let doc = Doc::new();
        doc.transact_mut()
            .apply_update(Update::decode_v1(&state).map_err(|_| Fault::Malformed)?)
            .map_err(|_| Fault::Malformed)?;
        Ok(Self {
            state,
            doc,
            presence: HashMap::new(),
            clocks: Vec::new(),
            clock_limit: 0,
        })
    }

    pub fn start(&self) -> Vec<Vec<u8>> {
        vec![
            Message::Sync(SyncMessage::SyncStep1(self.doc.transact().state_vector())).encode_v1(),
            self.awareness().encode_v1(),
        ]
    }

    fn awareness(&self) -> Message {
        Message::Awareness(AwarenessUpdate {
            clients: self
                .presence
                .iter()
                .filter(|(_, p)| p.entry.json.as_ref() != "null")
                .map(|(id, p)| (*id, p.entry.clone()))
                .collect(),
        })
    }

    pub fn candidate(
        &self,
        update: &[u8],
        writable: bool,
        limit: usize,
    ) -> Result<Option<(Vec<u8>, Doc)>, Fault> {
        let merged =
            merge_updates_v1([self.state.as_slice(), update]).map_err(|_| Fault::Malformed)?;
        if merged == self.state {
            return Ok(None);
        }
        // This check precedes every state change and persistence admission.
        if !writable {
            return Err(Fault::Forbidden);
        }
        if merged.len() > limit {
            return Err(Fault::TooLarge);
        }
        let doc = Doc::new();
        doc.transact_mut()
            .apply_update(Update::decode_v1(&merged).map_err(|_| Fault::Malformed)?)
            .map_err(|_| Fault::Malformed)?;
        Ok(Some((merged, doc)))
    }

    pub fn replace(&mut self, state: Vec<u8>, doc: Doc) {
        self.doc = doc;
        self.state = state;
    }

    pub fn merge(&mut self, update: &[u8], writable: bool, limit: usize) -> Result<bool, Fault> {
        if let Some((state, doc)) = self.candidate(update, writable, limit)? {
            self.replace(state, doc);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn reply(&self, message: Message) -> Result<Vec<u8>, Fault> {
        Ok(match message {
            Message::Sync(SyncMessage::SyncStep1(sv)) => Message::Sync(SyncMessage::SyncStep2(
                self.doc.transact().encode_state_as_update_v1(&sv),
            ))
            .encode_v1(),
            Message::AwarenessQuery => self.awareness().encode_v1(),
            Message::Auth(None) => return Ok(Vec::new()),
            _ => return Err(Fault::Malformed),
        })
    }

    pub fn presence(
        &mut self,
        peer: u64,
        update: AwarenessUpdate,
        max_ids: usize,
        max_bytes: usize,
    ) -> Result<Vec<u8>, Fault> {
        let mut size: usize = self.presence.values().map(|p| p.entry.json.len()).sum();
        let mut clients = HashMap::new();
        for (id, entry) in update.clients {
            if serde_json::from_str::<serde_json::Value>(&entry.json).is_err() {
                return Err(Fault::Malformed);
            }
            if entry.json.as_ref() != "null"
                && self
                    .clocks
                    .iter()
                    .any(|(held, clock)| *held == id && entry.clock <= *clock)
            {
                continue;
            }
            if let Some(p) = self.presence.get(&id) {
                if entry.clock < p.entry.clock
                    || (entry.clock == p.entry.clock && entry.json.as_ref() != "null")
                {
                    continue;
                }
                size = size.saturating_sub(p.entry.json.len());
            } else if entry.json.as_ref() == "null" {
                continue;
            }
            size = size.saturating_add(entry.json.len());
            clients.insert(id, entry);
        }
        let new_ids = clients
            .keys()
            .filter(|id| !self.presence.contains_key(id))
            .count();
        if self.presence.len() + new_ids > max_ids {
            return Err(Fault::Capacity);
        }
        if size > max_bytes {
            return Err(Fault::TooLarge);
        }
        self.clock_limit = max_ids;
        for (id, entry) in &clients {
            self.clocks.retain(|(held, _)| held != id);
            self.presence
                .entry(*id)
                .and_modify(|p| p.entry = entry.clone())
                .or_insert_with(|| Presence {
                    owner: peer,
                    entry: entry.clone(),
                });
        }
        Ok(Message::Awareness(AwarenessUpdate { clients }).encode_v1())
    }

    pub fn leave(&mut self, peer: u64) -> Vec<u8> {
        let mut clients = HashMap::new();
        let clocks = &mut self.clocks;
        let limit = self.clock_limit;
        self.presence.retain(|id, p| {
            if p.owner == peer {
                clocks.retain(|(held, _)| held != id);
                if limit > 0 {
                    if clocks.len() >= limit {
                        clocks.remove(0);
                    }
                    clocks.push((*id, p.entry.clock));
                }
                let mut entry = p.entry.clone();
                entry.json = Arc::from("null");
                clients.insert(*id, entry);
                false
            } else {
                true
            }
        });
        Message::Awareness(AwarenessUpdate { clients }).encode_v1()
    }
}

pub(crate) fn messages(bytes: &[u8], max: usize) -> Result<Vec<Message>, Fault> {
    let mut remaining = bytes;
    let mut result = Vec::new();
    while !remaining.is_empty() {
        if result.len() >= max {
            return Err(Fault::Capacity);
        }
        let mut decoder = DecoderV1::new(Cursor::new(remaining));
        result.push(Message::decode(&mut decoder).map_err(|_| Fault::Malformed)?);
        let left = decoder.read_to_end().map_err(|_| Fault::Malformed)?.len();
        remaining = &remaining[remaining.len() - left..];
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use yrs::{GetString, StateVector, Text};

    type Told = Vec<(u64, u32, String)>;

    fn update(clients: &[(u64, u32, &str)]) -> AwarenessUpdate {
        let clients = clients.iter().map(|&(id, clock, json)| {
            let json = json.into();
            (ClientID::new(id), AwarenessUpdateEntry { clock, json })
        });
        AwarenessUpdate {
            clients: clients.collect(),
        }
    }

    /// Who an awareness frame tells of, in order.
    fn told(frame: &[u8]) -> Told {
        let Message::Awareness(update) = Message::decode_v1(frame).unwrap() else {
            panic!("an awareness message was due")
        };
        let mut told: Told = update
            .clients
            .into_iter()
            .map(|(id, entry)| (id.get(), entry.clock, entry.json.to_string()))
            .collect();
        told.sort();
        told
    }

    fn due(clients: &[(u64, u32, &str)]) -> Told {
        let clients = clients.iter();
        clients.map(|c| (c.0, c.1, c.2.to_owned())).collect()
    }

    fn empty() -> Document {
        Document::new(vec![0, 0]).unwrap()
    }

    fn text(text: &str) -> Vec<u8> {
        let doc = Doc::with_client_id(7);
        doc.get_or_insert_text("text")
            .insert(&mut doc.transact_mut(), 0, text);
        let state = doc.transact();
        state.encode_state_as_update_v1(&StateVector::default())
    }

    #[test]
    fn a_fault_has_its_close_code() {
        for (fault, code) in [
            (Fault::Ticket, 4401),
            (Fault::Forbidden, 4403),
            (Fault::TooLarge, 4413),
            (Fault::Capacity, 4429),
            (Fault::Malformed, 1002),
            (Fault::NotFound, 1011),
            (Fault::Store, 1011),
        ] {
            assert_eq!(fault.code(), code);
        }
    }

    #[test]
    fn a_newcomer_is_asked_for_its_state_and_told_who_is_there() {
        let mut room = Document::new(text("a")).unwrap();
        let here = update(&[(1, 3, "{\"n\":1}"), (2, 1, "{}")]);
        room.presence(1, here, 8, 100).unwrap();
        room.presence(1, update(&[(2, 1, "null")]), 8, 100).unwrap();
        let start = room.start();
        assert_eq!(start.len(), 2);
        let Message::Sync(SyncMessage::SyncStep1(vector)) = Message::decode_v1(&start[0]).unwrap()
        else {
            panic!("the first frame asks for what the relay lacks")
        };
        assert_eq!(vector, room.doc.transact().state_vector());
        assert_eq!(told(&start[1]), due(&[(1, 3, "{\"n\":1}")]));
        let asked = room.reply(Message::AwarenessQuery).unwrap();
        assert_eq!(asked, start[1]);
    }

    /// The rules of `applyAwarenessUpdate` in y-protocols: a newer clock wins, and at the same
    /// clock only a removal does.
    #[test]
    fn presence_follows_the_clock_of_each_client() {
        let mut room = empty();
        let mut say = |id, clock, json: &str| {
            let frame = room.presence(1, update(&[(id, clock, json)]), 8, 100);
            let passed_on = !told(&frame.unwrap()).is_empty();
            let shown = told(&room.start()[1]);
            (passed_on, shown)
        };
        let nobody = due(&[]);
        assert_eq!(say(1, 4, "null"), (false, nobody.clone()));
        assert_eq!(say(1, 5, "\"a\""), (true, due(&[(1, 5, "\"a\"")])));
        for (clock, json) in [(5, "\"b\""), (4, "\"b\""), (4, "null")] {
            assert_eq!(say(1, clock, json), (false, due(&[(1, 5, "\"a\"")])));
        }
        assert_eq!(say(1, 6, "\"b\""), (true, due(&[(1, 6, "\"b\"")])));
        assert_eq!(say(1, 6, "null"), (true, nobody.clone()));
        assert_eq!(say(1, 6, "\"c\""), (false, nobody.clone()));
        assert_eq!(say(1, 7, "\"c\""), (true, due(&[(1, 7, "\"c\"")])));
        assert_eq!(say(1, 9, "null"), (true, nobody.clone()));
        assert_eq!(say(1, 8, "\"d\""), (false, nobody));
    }

    #[test]
    fn presence_that_is_no_json_changes_nothing() {
        let mut room = empty();
        room.presence(1, update(&[(1, 1, "1")]), 8, 100).unwrap();
        let mixed = update(&[(1, 2, "2"), (2, 1, "{")]);
        assert_eq!(room.presence(1, mixed, 8, 100), Err(Fault::Malformed));
        assert_eq!(told(&room.start()[1]), due(&[(1, 1, "1")]));
    }

    #[test]
    fn presence_has_a_number_of_clients_and_of_bytes() {
        let mut room = empty();
        let three = update(&[(1, 1, "1"), (2, 1, "2"), (3, 1, "3")]);
        assert_eq!(room.presence(1, three, 2, 100), Err(Fault::Capacity));
        let two = update(&[(1, 1, "1"), (2, 1, "2")]);
        room.presence(1, two, 2, 100).unwrap();
        // A client that is known takes no other place, also beside a new one.
        room.presence(1, update(&[(1, 2, "3")]), 2, 100).unwrap();
        let more = update(&[(1, 3, "4"), (3, 1, "5")]);
        assert_eq!(room.presence(2, more, 2, 100), Err(Fault::Capacity));
        assert_eq!(told(&room.start()[1]), due(&[(1, 2, "3"), (2, 1, "2")]));

        // Ten bytes, of which the newer state of client 1 replaces one.
        room.presence(1, update(&[(1, 3, "123456789")]), 2, 10)
            .unwrap();
        for json in ["1234567890", "12345678901"] {
            let result = room.presence(1, update(&[(1, 4, json)]), 2, 10);
            assert_eq!(result, Err(Fault::TooLarge), "{json}");
        }
        assert_eq!(
            told(&room.start()[1]),
            due(&[(1, 3, "123456789"), (2, 1, "2")])
        );
    }

    /// Presence ends with the connection that brought it, and an older message doesn't bring it
    /// back.
    #[test]
    fn whoever_leaves_is_gone_until_a_newer_state() {
        let mut room = empty();
        room.presence(1, update(&[(1, 5, "1"), (2, 6, "2")]), 3, 100)
            .unwrap();
        room.presence(2, update(&[(3, 7, "3")]), 3, 100).unwrap();
        // Another connection may pass a state on. It is still that of the first.
        room.presence(2, update(&[(1, 6, "4")]), 3, 100).unwrap();
        assert_eq!(told(&room.leave(9)), due(&[]));
        assert_eq!(told(&room.leave(1)), due(&[(1, 6, "null"), (2, 6, "null")]));
        assert_eq!(told(&room.start()[1]), due(&[(3, 7, "3")]));

        let late = update(&[(1, 6, "5"), (2, 5, "5")]);
        assert_eq!(told(&room.presence(3, late, 3, 100).unwrap()), due(&[]));
        let back = update(&[(1, 7, "6"), (2, 6, "6")]);
        let back = room.presence(3, back, 3, 100).unwrap();
        assert_eq!(told(&back), due(&[(1, 7, "6")]));
        assert_eq!(told(&room.start()[1]), due(&[(1, 7, "6"), (3, 7, "3")]));
        assert_eq!(room.clocks, [(ClientID::new(2), 6)]);
    }

    #[test]
    fn the_clocks_of_those_who_left_are_bounded() {
        let mut room = empty();
        let clocks = |room: &Document| -> Vec<_> {
            let clocks = room.clocks.iter();
            clocks.map(|(id, clock)| (id.get(), *clock)).collect()
        };
        for id in 1..=3 {
            room.presence(id, update(&[(id, 5, "1")]), 2, 100).unwrap();
            room.leave(id);
        }
        assert_eq!(clocks(&room), [(2, 5), (3, 5)]);
        // Leaving again keeps the newest clock, once, and moves it to the end.
        room.presence(4, update(&[(2, 8, "1")]), 2, 100).unwrap();
        room.leave(4);
        assert_eq!(clocks(&room), [(3, 5), (2, 8)]);
    }

    #[test]
    fn a_change_needs_write_access_and_space() {
        let mut room = empty();
        let first = text("first");
        assert_eq!(room.merge(&first, false, 1000), Err(Fault::Forbidden));
        for limit in [first.len() - 1, first.len() - 2] {
            assert_eq!(room.merge(&first, true, limit), Err(Fault::TooLarge));
        }
        assert_eq!(room.state, [0, 0]);
        assert_eq!(room.merge(&first, true, first.len()), Ok(true));
        // What the document has already changes nothing, and needs neither.
        assert_eq!(room.merge(&first, false, 1), Ok(false));
        assert_eq!(room.merge(&[0, 0], false, 1), Ok(false));
        assert_eq!(room.merge(b"x", true, 1000), Err(Fault::Malformed));
        assert_eq!(room.state, first);
        let doc = room.doc.get_or_insert_text("text");
        assert_eq!(doc.get_string(&room.doc.transact()), "first");
    }

    #[test]
    fn a_question_is_answered_and_nothing_else() {
        let room = Document::new(text("first")).unwrap();
        let ask = Message::Sync(SyncMessage::SyncStep1(StateVector::default()));
        let answer = room.reply(ask).unwrap();
        assert_eq!(
            Message::decode_v1(&answer).unwrap(),
            Message::Sync(SyncMessage::SyncStep2(text("first")))
        );
        assert_eq!(room.reply(Message::Auth(None)), Ok(vec![]));
        for other in [
            Message::Auth(Some("no".into())),
            Message::Custom(9, vec![1]),
        ] {
            assert_eq!(room.reply(other), Err(Fault::Malformed));
        }
    }

    #[test]
    fn a_frame_holds_several_messages() {
        let one = Message::AwarenessQuery;
        let two = Message::Sync(SyncMessage::Update(text("first")));
        let mut frame = one.encode_v1();
        frame.extend(two.encode_v1());
        frame.extend(one.encode_v1());
        let all = vec![one.clone(), two, one];
        assert_eq!(messages(&frame, 3).unwrap(), all);
        assert_eq!(messages(&frame, 2), Err(Fault::Capacity));
        assert_eq!(messages(&[], 0), Ok(vec![]));
        frame.extend([0, 9]);
        assert_eq!(messages(&frame, 4), Err(Fault::Malformed));
    }
}
