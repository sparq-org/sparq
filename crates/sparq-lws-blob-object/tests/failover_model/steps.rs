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
            if let (Some(stopped), 1..) = (follower.stop_inside(self), self.left.crashes) {
                let mut next = self.clone();
                next.follower = Some(stopped);
                next.left.crashes -= 1;
                all.push((("the follower stops inside a group", None), next));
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
                        emit("has the lease", to(process.begin(from + 1)));
                    }
                } else if self.lease.0 > from {
                    emit("somebody else has the lease", to(Phase::Off));
                }
            }
            Phase::ReadLists(epoch) => {
                let mut next = to(process.begin(epoch));
                if rules.lists_after_lease {
                    next.processes[p].pinned = self.listed();
                }
                emit("read the key lists", next);
            }
            Phase::ReadPointer(epoch) => emit("load the image", self.load_image(p, epoch)),
            Phase::Resume(epoch, at) => {
                if rules.finish_groups && !self.log.contains_key(&at) {
                    emit("nothing begins there", to(Phase::LookBack(epoch, at, at.1)));
                } else {
                    emit("go on from the own index", to(Phase::Walk(epoch, at)));
                }
            }
            Phase::LookBack(epoch, at, slot) if slot == at.1 => {
                if self.pointer.from > at {
                    emit("the image is newer", self.load_image(p, epoch));
                } else if self.pointer.from == at {
                    emit("the index is the image", to(Phase::Walk(epoch, at)));
                } else {
                    emit("look back", to(Phase::LookBack(epoch, at, slot - 1)));
                }
            }
            Phase::LookBack(epoch, at, slot) => match self.look_back(at, slot) {
                Found::Whole => emit("the last group is whole", to(Phase::Walk(epoch, at))),
                Found::Nothing => emit("look back", to(Phase::LookBack(epoch, at, slot - 1))),
                Found::Gone => emit(
                    "the last group is deleted",
                    to(Phase::LookBack(epoch, at, at.1)),
                ),
                Found::Rest(group) => {
                    let mut next = to(Phase::Walk(epoch, after(at)));
                    let index = next.processes[p].index.as_mut().expect("an index");
                    index.push((group.1, 0));
                    emit("read the rest of a group", next);
                }
            },
            Phase::Walk(epoch, at) => match self.log.get(&at) {
                None => {
                    let mut next = self.clone();
                    let seal = Message::Create(at, Object::Seal(epoch));
                    if next.messages.insert(seal) {
                        emit("seal the end", next);
                    }
                }
                Some(Object::Seal(named)) if *named > epoch && rules.stop_at_higher_epoch => {
                    emit("a higher epoch goes on", to(Phase::Off));
                }
                Some(Object::Seal(named)) => {
                    emit("read a seal", to(Phase::AtSeal(epoch, at, *named)));
                }
                Some(object) => {
                    let mut index = process.index.expect("an index");
                    // A process keeps what it has read, not which seals it followed.
                    index.next = at;
                    if let Object::Entries(group) = object {
                        self.crash_inside(p, index, *group, emit);
                        index.push(*group);
                    } else {
                        index.next = after(at);
                    }
                    let mut next = to(Phase::Walk(epoch, index.next));
                    next.processes[p].index = Some(index);
                    emit("read the log", next);
                }
            },
            Phase::AtSeal(epoch, at, named) => {
                let look = match named == epoch {
                    true => rules.read_pointer_at_the_end,
                    false => rules.read_pointer_at_seals,
                };
                if look && self.pointer.from > at {
                    emit(
                        "the pointer has moved past the seal",
                        self.load_image(p, epoch),
                    );
                } else if named == epoch {
                    let start = (epoch, at.1);
                    let mut next = to(Phase::Starting(start, self.pointer.version));
                    next.messages.insert(Message::Create(start, Object::Start));
                    emit("start a stream", next);
                } else {
                    emit("follow the seal", to(Phase::Walk(epoch, (named, at.1))));
                }
            }
            Phase::Starting(start, pointer) => match self.log.get(&start) {
                None => {}
                Some(Object::Start) => {
                    let mut index = process.index.expect("an index");
                    index.next = after(start);
                    let writer = Writer::new(index, pointer, process.pinned);
                    let mut next = to(Phase::Writing(writer));
                    next.processes[p].index = Some(index);
                    emit("is the writer", next);
                }
                Some(_) => emit("the own stream has ended", to(Phase::Off)),
            },
            Phase::Writing(writer) => self.write(p, writer, rules, emit),
        }
    }

    /// The process stops while its journal gets a group of two entries.
    fn crash_inside(
        &self,
        p: usize,
        mut index: Index,
        group: Group,
        emit: &mut impl FnMut(&'static str, State),
    ) {
        if self.left.crashes > 0 && group.1 != 0 {
            index.push((group.0, 0));
            let mut next = self.clone();
            next.left.crashes -= 1;
            next.processes[p].phase = Phase::Off;
            next.processes[p].index = Some(index);
            emit("crash inside a group", next);
        }
    }

    /// Replace the index of the process `p` by the newest image.
    fn load_image(&self, p: usize, epoch: Epoch) -> Self {
        let mut next = self.clone();
        let pointer = self.pointer;
        if pointer.from.0 > epoch {
            next.processes[p].phase = Phase::Off;
        } else {
            next.processes[p].phase = Phase::Walk(epoch, pointer.from);
            next.processes[p].index = Some(Index {
                history: pointer.image,
                next: pointer.from,
            });
        }
        next
    }

    fn write(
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
        let slot = writer.index.next;
        let owns = self.lease.0 == slot.0;

        // One group at a time.
        if let Some(group) = writer.pending {
            match self.log.get(&slot) {
                None if rules.confirm_stored => {}
                None | Some(Object::Entries(_)) => {
                    let mut index = writer.index;
                    self.crash_inside(p, index, group, emit);
                    index.push(group);
                    let mut next = with(&|w| {
                        w.index = index;
                        w.pending = None;
                    });
                    next.processes[p].index = Some(index);
                    next.confirmed |= set_of(group);
                    emit("confirm a write", next);
                }
                Some(_) => emit("the slot is sealed", stop()),
            }
        } else {
            let mut send = |what, group: Group, left: Limits| {
                let mut next = with(&|w| w.pending = Some(group));
                next.left = left;
                next.messages
                    .insert(Message::Create(slot, Object::Entries(group)));
                if !rules.log_before_journal {
                    let mut index = writer.index;
                    index.push(group);
                    next.processes[p].index = Some(index);
                }
                emit(what, next);
            };
            // The number left makes the entry unique.
            let (writes, mut left) = (self.left.writes, self.left);
            if writes > 0 {
                left.writes = writes - 1;
                send("write", (writes, 0), left);
            }
            if writes > 1 {
                left.writes = writes - 2;
                send("write a group", (writes, writes - 1), left);
            }
            let bodies = writer.index.history.bodies();
            if self.left.removals > 0 && bodies != 0 {
                let mut left = self.left;
                left.removals -= 1;
                let entry = REMOVE + bodies.trailing_zeros() as u8;
                send("remove", (entry, 0), left);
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
                    image: writer.index.history,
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
                    if confirmed & !writer.index.history.set() != 0 {
                        next.broken = Some("an answered position lacks a confirmed write");
                    }
                    emit("answer the call", next);
                } else {
                    emit("the lease is lost", stop());
                }
            }
        }

        let bodies = writer.index.history.bodies();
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

        let mut removed = writer.index.history.set() >> REMOVE;
        if let (Some(group), false) = (writer.pending, rules.delete_after_removal) {
            removed |= set_of(group) >> REMOVE;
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
    fn load(&mut self, pointer: Pointer) {
        self.history = pointer.image;
        self.at = pointer.from;
        self.whole = true;
    }

    /// The process stops when its journal has only the first of two entries, and starts again.
    fn stop_inside(mut self, state: &State) -> Option<Self> {
        match state.log.get(&self.at) {
            Some(Object::Entries(group)) if group.1 != 0 => {
                self.history.push(group.0);
                self.at = after(self.at);
                (self.whole, self.seen, self.back) = (false, None, None);
                Some(self)
            }
            _ => None,
        }
    }

    pub fn step(mut self, state: &State, rules: &Rules) -> Option<Self> {
        let behind = state.pointer.from > self.at;
        if let Some(seen) = self.seen.take() {
            match seen {
                _ if behind => self.load(state.pointer),
                Some(epoch) => self.at.0 = epoch,
                None => {}
            }
            return Some(self);
        }
        if let Some(slot) = self.back.take() {
            if slot == self.at.1 {
                match behind {
                    true => self.load(state.pointer),
                    false if state.pointer.from == self.at => self.whole = true,
                    false => self.back = Some(slot - 1),
                }
                return Some(self);
            }
            match state.look_back(self.at, slot) {
                Found::Whole => self.whole = true,
                Found::Nothing => self.back = Some(slot - 1),
                Found::Gone => self.back = Some(self.at.1),
                Found::Rest(group) => {
                    self.history.push(group.1);
                    self.at = after(self.at);
                    self.whole = true;
                }
            }
            return Some(self);
        }
        match state.log.get(&self.at) {
            None if !self.whole && rules.follower_finishes_groups => self.back = Some(self.at.1),
            // An empty slot is the end of the log, or it was deleted.
            None if behind => self.seen = Some(None),
            None => return None,
            Some(Object::Seal(epoch)) if rules.follower_reads_pointer => {
                self.seen = Some(Some(*epoch));
            }
            Some(Object::Seal(epoch)) => self.at.0 = *epoch,
            Some(Object::Start) => self.at = after(self.at),
            Some(Object::Entries(group)) => {
                self.history.push(group.0);
                self.history.push(group.1);
                self.at = end_of(self.at, *group);
                self.whole = true;
            }
        }
        Some(self)
    }
}
