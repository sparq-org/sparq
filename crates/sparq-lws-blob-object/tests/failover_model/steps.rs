//! What each process may do next.

use crate::state::*;
use crate::Rules;

/// What happens in one step, and to which process.
pub type Event = (&'static str, Option<usize>);

impl State {
    /// Up to where log objects may be deleted.
    pub fn retained_from(&self, rules: &Rules) -> Place {
        let moving = self
            .processes
            .iter()
            .filter_map(|process| match process.phase {
                Phase::Writing(writer) if !rules.delete_after_move => writer.moving.map(|p| p.from),
                _ => None,
            });
        moving.fold(self.pointer.from, Place::max)
    }

    /// Every state that one event leads to.
    pub fn successors(&self, rules: &Rules) -> Vec<(Event, State)> {
        let mut all = Vec::new();
        for message in &self.messages {
            let mut next = self.clone();
            if next.deliver(*message, rules) {
                let what = match message {
                    Message::Create(_, Object::Seal(_)) => "a seal arrives",
                    Message::Create(..) => "an entry arrives",
                    Message::Raise(..) => "a claim of the lease arrives",
                    Message::Move(..) => "a new pointer arrives",
                    Message::List(_) => "a key list arrives",
                };
                all.push(((what, None), next));
            }
        }
        let retained = self.retained_from(rules);
        for (place, object) in self.log.range(..retained) {
            if rules.keep_seals && matches!(object, Object::Seal(_)) {
                continue;
            }
            let mut next = self.clone();
            next.log.remove(place);
            all.push((("a log object is deleted", None), next));
        }
        for process in 0..self.processes.len() {
            self.step(process, rules, &mut |what, next| {
                all.push(((what, Some(process)), next));
            });
        }
        if let Some(follower) = self.follower {
            if let Some(moved) = follower.step(self, rules) {
                let mut next = self.clone();
                next.follower = Some(moved);
                all.push((("the follower goes on", None), next));
            }
        }
        for (_, next) in &mut all {
            next.tidy(rules);
        }
        all
    }

    /// Everything that the process `p` may do next.
    pub fn step(&self, p: usize, rules: &Rules, emit: &mut impl FnMut(&'static str, State)) {
        let process = self.processes[p];
        let to = |phase: Phase| {
            let mut next = self.clone();
            next.processes[p].phase = phase;
            next
        };
        if process.phase != Phase::Off && self.left.crashes > 0 {
            let mut next = to(Phase::Off);
            next.left.crashes -= 1;
            emit("crash", next);
        }
        match process.phase {
            Phase::Off => {
                if self.left.takeovers > 0 {
                    let mut next = to(Phase::Raising(self.lease.0));
                    next.left.takeovers -= 1;
                    next.messages.insert(Message::Raise(self.lease.0, p));
                    if !rules.lists_after_lease {
                        next.processes[p].pinned = self.listed();
                    }
                    emit("claim the lease", next);
                }
            }
            Phase::Raising(from) => {
                if self.lease == (from + 1, p) {
                    if self.snapshots_matter() {
                        emit("has the lease", to(Phase::ReadLists(from + 1)));
                    } else {
                        emit("has the lease", to(Phase::ReadPointer(from + 1)));
                    }
                } else if self.lease.0 > from {
                    emit("somebody else has the lease", to(Phase::Off));
                }
            }
            Phase::ReadLists(epoch) => {
                let mut next = to(Phase::ReadPointer(epoch));
                if rules.lists_after_lease {
                    next.processes[p].pinned = self.listed();
                }
                emit("read the key lists", next);
            }
            Phase::ReadPointer(epoch) => {
                let pointer = self.pointer;
                let phase = match process.index {
                    _ if pointer.from.0 > epoch => Phase::Off,
                    Some(index)
                        if index.last.0 >= pointer.from || !rules.own_index_reaches_pointer =>
                    {
                        Phase::ReadOwn(epoch, pointer)
                    }
                    _ => Phase::Walk(epoch, pointer.from, pointer.image),
                };
                emit("read the pointer", to(phase));
            }
            Phase::ReadOwn(epoch, pointer) => {
                let index = process.index.expect("an index");
                let (place, object) = index.last;
                let on_the_log = self.log.get(&place) == Some(&object);
                let next = if on_the_log || !rules.check_own_index {
                    to(Phase::Walk(epoch, after(place), index.history))
                } else {
                    let mut next = to(Phase::Walk(epoch, pointer.from, pointer.image));
                    next.processes[p].index = None;
                    next
                };
                emit("look for the own index on the log", next);
            }
            Phase::Walk(epoch, at, mut history) => match self.log.get(&at) {
                None => {
                    let mut next = self.clone();
                    if next
                        .messages
                        .insert(Message::Create(at, Object::Seal(epoch)))
                    {
                        emit("seal the end", next);
                    }
                }
                Some(Object::Seal(named)) if *named > epoch && rules.stop_at_higher_epoch => {
                    emit("a higher epoch goes on", to(Phase::Off));
                }
                Some(Object::Seal(named)) => {
                    emit("read a seal", to(Phase::AtSeal(epoch, at, history, *named)));
                }
                Some(object) => {
                    if let Object::Entry(entry) = object {
                        history.push(*entry);
                    }
                    let mut next = to(Phase::Walk(epoch, after(at), history));
                    next.processes[p].index = Some(Index {
                        history,
                        last: (at, *object),
                    });
                    emit("read the log", next);
                }
            },
            Phase::AtSeal(epoch, at, history, named) => {
                let (look, last) = match named == epoch {
                    true => (rules.read_pointer_at_the_end, true),
                    false => (rules.read_pointer_at_seals, false),
                };
                if look && self.pointer.from > at {
                    emit(
                        "the pointer has moved past the seal",
                        to(Phase::ReadPointer(epoch)),
                    );
                } else if last {
                    let mut next = to(Phase::Starting {
                        epoch,
                        pointer: self.pointer.version,
                        history,
                    });
                    next.messages
                        .insert(Message::Create((epoch, 0), Object::Start));
                    emit("start a stream", next);
                } else {
                    emit(
                        "follow the seal",
                        to(Phase::Walk(epoch, (named, 0), history)),
                    );
                }
            }
            Phase::Starting {
                epoch,
                pointer,
                history,
            } => match self.log.get(&(epoch, 0)) {
                None => {}
                Some(Object::Start) => {
                    let writer = Writer::new(epoch, history, pointer, process.pinned);
                    let mut next = to(Phase::Writing(writer));
                    next.processes[p].index = Some(Index {
                        history,
                        last: ((epoch, 0), Object::Start),
                    });
                    emit("is the writer", next);
                }
                Some(_) => emit("the own stream has ended", to(Phase::Off)),
            },
            Phase::Writing(writer) => self.write(p, writer, rules, emit),
        }
    }

    pub fn write(
        &self,
        p: usize,
        writer: Writer,
        rules: &Rules,
        emit: &mut impl FnMut(&'static str, State),
    ) {
        let with = |change: &dyn Fn(&mut Writer)| {
            let mut writer = writer;
            change(&mut writer);
            let mut next = self.clone();
            next.processes[p].phase = Phase::Writing(writer);
            next
        };
        let stop = || {
            let mut next = self.clone();
            next.processes[p].phase = Phase::Off;
            next
        };
        let owns = self.lease.0 == writer.epoch;
        let slot = (writer.epoch, writer.next);

        // One entry at a time.
        if let Some(entry) = writer.pending {
            match self.log.get(&slot) {
                None if rules.confirm_stored => {}
                None | Some(Object::Entry(_)) => {
                    let mut next = with(&|w| {
                        w.history.push(entry);
                        w.next += 1;
                        w.pending = None;
                    });
                    next.confirmed |= 1 << entry;
                    emit("confirm a write", next);
                }
                Some(_) => emit("the slot is sealed", stop()),
            }
        } else {
            let mut send = |what, entry: u8, mut next: State| {
                next.messages
                    .insert(Message::Create(slot, Object::Entry(entry)));
                // The own journal does not wait for the log.
                let mut history = writer.history;
                history.push(entry);
                next.processes[p].index = Some(Index {
                    history,
                    last: (slot, Object::Entry(entry)),
                });
                emit(what, next);
            };
            if self.left.writes > 0 {
                // The number left makes the entry unique.
                let entry = self.left.writes;
                let mut next = with(&|w| w.pending = Some(entry));
                next.left.writes -= 1;
                send("write", entry, next);
            }
            let bodies = writer.history.bodies();
            if self.left.removals > 0 && bodies != 0 {
                let entry = REMOVE + bodies.trailing_zeros() as u8;
                let mut next = with(&|w| w.pending = Some(entry));
                next.left.removals -= 1;
                send("remove", entry, next);
            }
        }

        match writer.moving {
            Some(moving) if self.pointer.version == moving.version => {
                emit(
                    "the pointer has moved",
                    with(&|w| {
                        w.pointer = moving.version;
                        w.moving = None;
                    }),
                );
            }
            Some(_) if self.pointer.version != writer.pointer => {
                emit("somebody else moved the pointer", stop());
            }
            Some(_) => {}
            None if self.left.moves > 0 && slot > self.pointer.from => {
                let pointer = Pointer {
                    version: self.left.moves,
                    image: writer.history,
                    from: slot,
                };
                let mut next = with(&|w| w.moving = Some(pointer));
                next.left.moves -= 1;
                next.messages.insert(Message::Move(writer.pointer, pointer));
                emit("publish an image", next);
            }
            None => {}
        }

        match writer.call {
            None => {
                if self.left.calls > 0 {
                    let mut next = with(&|w| w.call = Some(self.confirmed));
                    next.left.calls -= 1;
                    emit("a call for the position", next);
                    if !rules.check_after_call && !writer.early_check && owns {
                        emit("look at the lease early", with(&|w| w.early_check = true));
                    }
                }
            }
            Some(confirmed) => {
                if owns || !rules.check_lease || writer.early_check {
                    let mut next = with(&|w| {
                        w.call = None;
                        w.early_check = false;
                    });
                    if confirmed & !writer.history.set() != 0 {
                        next.broken = Some("an answered position lacks a confirmed write");
                    }
                    emit("answer the call", next);
                } else {
                    emit("the lease is lost", stop());
                }
            }
        }

        let bodies = writer.history.bodies();
        match writer.snapshot {
            None if self.left.snapshots > 0 && bodies != 0 => {
                let mut next = with(&|w| {
                    w.pinned |= bodies;
                    w.snapshot = Some(Snapshot::Sent(bodies));
                });
                next.left.snapshots -= 1;
                next.messages.insert(Message::List(bodies));
                emit("take a snapshot", next);
            }
            Some(Snapshot::Sent(list)) if self.lists.contains(&list) => {
                emit(
                    "the key list is stored",
                    with(&|w| {
                        w.snapshot = Some(Snapshot::Stored(list));
                    }),
                );
            }
            Some(Snapshot::Stored(list)) => {
                if owns || !rules.snapshot_checks_lease {
                    let mut next = with(&|w| w.snapshot = None);
                    next.promised |= list;
                    emit("confirm the snapshot", next);
                } else {
                    emit("the lease is lost", stop());
                }
            }
            _ => {}
        }

        let mut removed = writer.history.set() >> REMOVE;
        if let (Some(entry), false) = (writer.pending, rules.delete_after_removal) {
            removed |= 1 << entry >> REMOVE;
        }
        removed &= !writer.pinned & !self.deleted;
        if removed != 0 {
            let mut next = self.clone();
            next.deleted |= removed & removed.wrapping_neg();
            emit("delete a body", next);
        }
    }
}

impl Follower {
    pub fn step(mut self, state: &State, rules: &Rules) -> Option<Self> {
        let behind = state.pointer.from > self.at;
        if let Some(seen) = self.seen.take() {
            match seen {
                _ if behind => {
                    self.history = state.pointer.image;
                    self.at = state.pointer.from;
                }
                Some(epoch) => self.at = (epoch, 0),
                None => {}
            }
            return Some(self);
        }
        match state.log.get(&self.at) {
            // An empty slot is the end of the log, or it was deleted.
            None if behind => self.seen = Some(None),
            None => return None,
            Some(Object::Seal(epoch)) if rules.follower_reads_pointer => {
                self.seen = Some(Some(*epoch));
            }
            Some(Object::Seal(epoch)) => self.at = (*epoch, 0),
            Some(Object::Start) => self.at = after(self.at),
            Some(Object::Entry(entry)) => {
                self.history.push(*entry);
                self.at = after(self.at);
            }
        }
        Some(self)
    }
}
