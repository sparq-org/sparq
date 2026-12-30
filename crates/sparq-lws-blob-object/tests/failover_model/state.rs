//! What the store and the processes hold.

use crate::Rules;
use std::collections::{BTreeMap, BTreeSet};

pub type Epoch = u8;
/// A log object: the epoch of its stream and the slot in it.
pub type Place = (Epoch, u8);
pub type Set = u32;

pub fn after((epoch, slot): Place) -> Place {
    (epoch, slot + 1)
}

/// The place after a group of entries. An object has the number of its first entry.
pub fn end_of((epoch, slot): Place, group: Group) -> Place {
    (epoch, slot + 1 + u8::from(group.1 != 0))
}

/// The entries that made an index, in order. A write is `1..8`. `8 + w` removes what `w` added.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct History(u64);

pub const REMOVE: u8 = 8;

/// One entry, or two that a writer commits together. Then the second is not zero.
pub type Group = (u8, u8);

pub fn set_of(group: Group) -> Set {
    (1 << group.0 | 1 << group.1) & !1
}

impl History {
    pub fn push(&mut self, entry: u8) {
        if entry != 0 {
            self.0 = self.0 << 4 | u64::from(entry);
        }
    }

    pub fn entries(self) -> impl Iterator<Item = u8> {
        (0..16)
            .rev()
            .map(move |i| (self.0 >> (4 * i)) as u8 & 15)
            .filter(|entry| *entry != 0)
    }

    pub fn set(self) -> Set {
        self.entries().fold(0, |set, entry| set | 1 << entry)
    }

    pub fn is_prefix_of(self, other: Self) -> bool {
        let (mut mine, mut theirs) = (self.entries(), other.entries());
        mine.by_ref().all(|entry| theirs.next() == Some(entry))
    }

    /// The bodies that an index with this history names.
    pub fn bodies(self) -> Set {
        let set = self.set();
        set & 0xff & !(set >> REMOVE)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Object {
    /// The first object of a stream.
    Start,
    Entries(Group),
    /// The end of a stream. The log goes on in the stream of this epoch, in the same slot.
    Seal(Epoch),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Pointer {
    pub version: u8,
    pub image: History,
    /// Where the log goes on after the image.
    pub from: Place,
}

/// A conditional write on its way. It may take effect at any time, and more than once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Message {
    Create(Place, Object),
    /// Raise the epoch of the lease from this one, for a process.
    Raise(Epoch, usize),
    /// Replace the pointer that has this version.
    Move(u8, Pointer),
    /// Store the key list of an operator's snapshot.
    List(Set),
}

/// An index on the disk of a process, and where the log goes on after it: in the stream of its
/// last entry, at the next number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Index {
    pub history: History,
    pub next: Place,
}

impl Index {
    pub fn push(&mut self, group: Group) {
        self.history.push(group.0);
        self.history.push(group.1);
        self.next = end_of(self.next, group);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Snapshot {
    /// The list is on its way.
    Sent(Set),
    /// The list is stored. The lease has to be read before the operator gets an answer.
    Stored(Set),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Writer {
    pub index: Index,
    /// Sent to the next slot. Nobody has an answer yet.
    pub pending: Option<Group>,
    pub pointer: u8,
    pub moving: Option<Pointer>,
    /// A call for the position, with what was confirmed when it arrived.
    pub call: Option<Set>,
    /// A lease check that began before the call.
    pub early_check: bool,
    /// Bodies that lists of snapshots name.
    pub pinned: Set,
    pub snapshot: Option<Snapshot>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Phase {
    Off,
    /// Trying to raise the lease from this epoch.
    Raising(Epoch),
    ReadLists(Epoch),
    ReadPointer(Epoch),
    /// Read the log at this place, which is where the own index ends. That may be inside a
    /// group, of which the index then has only the beginning.
    Resume(Epoch, Place),
    /// There is no object at that place. Look for the one that has the entry before it, here or
    /// at a lower number.
    LookBack(Epoch, Place, u8),
    /// Read the log at this place, where an object begins or will begin. An empty slot is sealed.
    Walk(Epoch, Place),
    /// There is a seal that names the last epoch. Has the pointer moved past it?
    AtSeal(Epoch, Place, Epoch),
    /// The first object of the own stream is on its way. The version of the pointer is known.
    Starting(Place, u8),
    Writing(Writer),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Process {
    pub phase: Phase,
    pub index: Option<Index>,
    pub pinned: Set,
}

impl Process {
    /// Go on from the own index, or from an image.
    pub fn begin(&self, epoch: Epoch) -> Phase {
        match self.index {
            Some(index) => Phase::Resume(epoch, index.next),
            None => Phase::ReadPointer(epoch),
        }
    }
}

/// A replica that reads the log and is never the writer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Follower {
    pub history: History,
    pub at: Place,
    /// Whether an object begins at `at`, or will begin there.
    pub whole: bool,
    /// What it has read at `at`. The pointer comes next.
    pub seen: Option<Option<Epoch>>,
    /// As in [`Phase::LookBack`].
    pub back: Option<u8>,
}

/// What a look at one place before the end of an index says.
pub enum Found {
    /// A group ends where the index ends.
    Whole,
    /// The index has the first entry of this group, and lacks the second.
    Rest(Group),
    /// No object begins there.
    Nothing,
    /// The object that should be there was deleted.
    Gone,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct State {
    pub lease: (Epoch, usize),
    pub pointer: Pointer,
    pub log: BTreeMap<Place, Object>,
    pub lists: BTreeSet<Set>,
    pub messages: BTreeSet<Message>,
    pub processes: Vec<Process>,
    pub follower: Option<Follower>,
    pub left: Limits,
    // The rest is what an observer knows and no process does.
    /// The first object of every place, also after its deletion.
    pub first: BTreeMap<Place, Object>,
    pub confirmed: Set,
    /// The lists of snapshots that the operator was told about.
    pub promised: Set,
    pub deleted: Set,
    pub broken: Option<&'static str>,
}

/// How often each kind of event may still happen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Limits {
    pub writes: u8,
    pub removals: u8,
    pub takeovers: u8,
    pub moves: u8,
    pub calls: u8,
    pub crashes: u8,
    pub snapshots: u8,
}

impl State {
    /// The first process is the writer of epoch 1. The others can take over.
    pub fn new(processes: usize, writes: u8, takeovers: u8, moves: u8) -> Self {
        let pointer = Pointer {
            version: 0,
            image: History::default(),
            from: (1, 1),
        };
        let start = BTreeMap::from([((1, 0), Object::Start)]);
        let off = Process {
            phase: Phase::Off,
            index: None,
            pinned: 0,
        };
        let mut processes = vec![off; processes];
        let index = Index {
            history: History::default(),
            next: pointer.from,
        };
        processes[0].phase = Phase::Writing(Writer::new(index, 0, 0));
        processes[0].index = Some(index);
        Self {
            lease: (1, 0),
            pointer,
            log: start.clone(),
            lists: BTreeSet::new(),
            messages: BTreeSet::new(),
            processes,
            follower: None,
            left: Limits {
                writes,
                takeovers,
                moves,
                ..Limits::default()
            },
            first: start,
            confirmed: 0,
            promised: 0,
            deleted: 0,
            broken: None,
        }
    }

    pub fn calls(mut self, calls: u8) -> Self {
        self.left.calls = calls;
        self
    }

    pub fn crashes(mut self, crashes: u8) -> Self {
        self.left.crashes = crashes;
        self
    }

    /// Snapshots of the operator, and one removal of a body.
    pub fn snapshots(mut self, snapshots: u8) -> Self {
        self.left.snapshots = snapshots;
        self.left.removals = 1;
        self
    }

    pub fn follower(mut self) -> Self {
        self.follower = Some(Follower {
            history: History::default(),
            at: self.pointer.from,
            whole: true,
            seen: None,
            back: None,
        });
        self
    }

    /// The history that the log stands for: the first object of each place, through the seals.
    pub fn history(&self) -> History {
        let (mut history, mut at) = (History::default(), (1, 0));
        while let Some(object) = self.first.get(&at) {
            at = match object {
                Object::Seal(next) => (*next, at.1),
                Object::Start => after(at),
                Object::Entries(group) => {
                    history.push(group.0);
                    history.push(group.1);
                    end_of(at, *group)
                }
            };
        }
        history
    }

    /// Look for the object with the last entry of an index that ends at `at`.
    pub fn look_back(&self, at: Place, slot: u8) -> Found {
        let place = (at.0, slot);
        let end = match self.log.get(&place) {
            None if slot > 0 => return Found::Nothing,
            None | Some(Object::Seal(_)) => return Found::Gone,
            Some(Object::Start) => after(place),
            Some(Object::Entries(group)) => {
                let end = end_of(place, *group);
                if end > at {
                    return Found::Rest(*group);
                }
                end
            }
        };
        if end == at {
            Found::Whole
        } else {
            Found::Gone
        }
    }

    pub fn listed(&self) -> Set {
        self.lists.iter().fold(0, |all, list| all | list)
    }

    pub fn snapshots_matter(&self) -> bool {
        self.left.snapshots > 0
            || !self.lists.is_empty()
            || self.messages.iter().any(|m| matches!(m, Message::List(_)))
    }

    /// Let a message take effect. `false` if it has none now.
    pub fn deliver(&mut self, message: Message, rules: &Rules) -> bool {
        match message {
            Message::Create(place, object) => {
                if self.log.contains_key(&place) {
                    return false;
                }
                self.log.insert(place, object);
                self.first.entry(place).or_insert(object);
            }
            Message::Raise(epoch, process) => {
                if self.lease.0 != epoch {
                    return false;
                }
                self.lease = (epoch + 1, process);
            }
            Message::Move(version, pointer) => {
                let known = self.pointer.version == version;
                if self.pointer == pointer || (rules.pointer_by_version && !known) {
                    return false;
                }
                self.pointer = pointer;
            }
            Message::List(list) => return self.lists.insert(list),
        }
        true
    }

    /// Forget messages that can never take effect again.
    pub fn tidy(&mut self, rules: &Rules) {
        let (log, lease, pointer, lists) = (&self.log, self.lease, self.pointer, &self.lists);
        self.messages.retain(|message| match message {
            Message::Create(place, _) => {
                !(rules.keep_seals && matches!(log.get(place), Some(Object::Seal(_))))
            }
            Message::Raise(epoch, _) => *epoch == lease.0,
            Message::Move(version, _) => !rules.pointer_by_version || *version == pointer.version,
            Message::List(list) => !lists.contains(list),
        });
    }
}
impl Writer {
    pub fn new(index: Index, pointer: u8, pinned: Set) -> Self {
        Self {
            index,
            pending: None,
            pointer,
            moving: None,
            call: None,
            early_check: false,
            pinned,
            snapshot: None,
        }
    }
}
