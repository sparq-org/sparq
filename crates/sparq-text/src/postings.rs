//! Posting lists: which documents have a token, how often, and where.

use rustc_hash::FxHashMap;
use sparq_core::dict::Id;

/// A document and how often it has the token.
pub(crate) type Row = (Id, u32);

/// The documents that have one token.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Postings {
    /// Ascending by document.
    rows: Vec<Row>,
    /// Where in the documents the token stands, if the index records it.
    places: Option<Box<Places>>,
}

/// The offsets of all rows, one row after the other.
#[derive(Debug, Default, Clone, PartialEq)]
struct Places {
    /// For each row, where its part of `offsets` ends.
    ends: Ends,
    offsets: Vec<u32>,
}

/// Ascending numbers. While the last one fits into four bytes, each takes four.
#[derive(Debug, Clone, PartialEq)]
enum Ends {
    Short(Vec<u32>),
    // In a box, this one makes the lists of the other kind no larger.
    #[allow(clippy::box_collection)]
    Long(Box<Vec<usize>>),
}

impl Default for Ends {
    fn default() -> Self {
        Self::Short(Vec::new())
    }
}

impl Ends {
    /// An empty list with room for so many numbers up to `last`.
    fn with_capacity(numbers: usize, last: usize) -> Self {
        match u32::try_from(last) {
            Ok(_) => Self::Short(Vec::with_capacity(numbers)),
            Err(_) => Self::Long(Box::new(Vec::with_capacity(numbers))),
        }
    }

    fn get(&self, at: usize) -> usize {
        match self {
            Self::Short(ends) => ends[at] as usize,
            Self::Long(ends) => ends[at],
        }
    }

    fn push(&mut self, end: usize) {
        if u32::try_from(end).is_err() {
            self.widen();
        }
        match self {
            Self::Short(ends) => ends.push(end as u32),
            Self::Long(ends) => ends.push(end),
        }
    }

    fn pop(&mut self) {
        match self {
            Self::Short(ends) => _ = ends.pop(),
            Self::Long(ends) => _ = ends.pop(),
        }
    }

    /// Appends the numbers of another list, each with `more` added.
    fn append(&mut self, later: &Self, more: usize) {
        let Some(last) = later.len().checked_sub(1) else {
            return;
        };
        let later = |at| later.get(at) + more;
        if u32::try_from(later(last)).is_err() {
            self.widen();
        }
        match self {
            Self::Short(ends) => ends.extend((0..=last).map(|at| later(at) as u32)),
            Self::Long(ends) => ends.extend((0..=last).map(later)),
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Short(ends) => ends.len(),
            Self::Long(ends) => ends.len(),
        }
    }

    fn heap_bytes(&self) -> usize {
        match self {
            Self::Short(ends) => ends.capacity() * std::mem::size_of::<u32>(),
            Self::Long(ends) => {
                std::mem::size_of::<Vec<usize>>() + ends.capacity() * std::mem::size_of::<usize>()
            }
        }
    }

    fn widen(&mut self) {
        if let Self::Short(ends) = self {
            *self = Self::Long(Box::new(ends.iter().map(|&end| end as usize).collect()));
        }
    }
}

impl Postings {
    pub(crate) fn new(positions: bool) -> Self {
        Self::with_capacity(0, positions.then_some(0))
    }

    /// An empty list with room for so many rows and, if it is to record positions, offsets.
    fn with_capacity(rows: usize, offsets: Option<usize>) -> Self {
        let places = |offsets| Places {
            ends: Ends::with_capacity(rows, offsets),
            offsets: Vec::with_capacity(offsets),
        };
        Self {
            rows: Vec::with_capacity(rows),
            places: offsets.map(places).map(Box::new),
        }
    }

    /// Adds an occurrence of the token, the `offset`-th token of the document `id`. The documents
    /// must ascend, and so must the offsets in each of them.
    pub(crate) fn add(&mut self, id: Id, offset: u32) {
        let new = self.rows.last().is_none_or(|last| last.0 != id);
        if new {
            self.rows.push((id, 0));
        }
        let last = self.rows.len() - 1;
        self.rows[last].1 += 1;
        if let Some(Places { ends, offsets }) = self.places.as_deref_mut() {
            offsets.push(offset);
            if !new {
                ends.pop();
            }
            ends.push(offsets.len());
        }
    }

    /// Adds the list of the same token from other documents. They go last, wherever they belong.
    fn append(&mut self, other: Self) {
        self.rows.extend(other.rows);
        if let (Some(places), Some(other)) = (&mut self.places, other.places) {
            places.ends.append(&other.ends, places.offsets.len());
            places.offsets.extend(other.offsets);
        }
    }

    /// Puts the documents in order again.
    fn sort(&mut self) {
        if self.rows.is_sorted() {
            return;
        }
        let mut order: Vec<usize> = (0..self.rows.len()).collect();
        order.sort_by_key(|&at| self.rows[at].0);
        let offsets = self.places.as_ref().map(|places| places.offsets.len());
        let mut sorted = Self::with_capacity(self.rows.len(), offsets);
        for at in order {
            sorted.rows.push(self.rows[at]);
            if let Some(places) = &mut sorted.places {
                places.offsets.extend(self.offsets(at));
                places.ends.push(places.offsets.len());
            }
        }
        *self = sorted;
    }

    pub(crate) fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// The offsets of the token in the document of the row `at`, ascending. Empty without
    /// positions.
    pub(crate) fn offsets(&self, at: usize) -> &[u32] {
        let Some(places) = &self.places else {
            return &[];
        };
        let end = places.ends.get(at);
        &places.offsets[end - self.rows[at].1 as usize..end]
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        let places = self.places.as_ref().map_or(0, |places| {
            std::mem::size_of::<Places>()
                + places.ends.heap_bytes()
                + places.offsets.capacity() * std::mem::size_of::<u32>()
        });
        self.rows.capacity() * std::mem::size_of::<Row>() + places
    }
}

/// Joins the lists of several parts of the documents, fastest if each part is later than the one
/// before. The tokens come in no particular order, and the lists take no more memory than they
/// need.
pub(crate) fn join(parts: Vec<Vec<(Box<str>, Postings)>>) -> Vec<(Box<str>, Postings)> {
    let mut sizes: FxHashMap<&str, (usize, Option<usize>)> = FxHashMap::default();
    for (token, list) in parts.iter().flatten() {
        let (rows, offsets) = sizes.entry(token).or_default();
        *rows += list.rows.len();
        if let Some(places) = &list.places {
            *offsets.get_or_insert(0) += places.offsets.len();
        }
    }
    let mut joined: FxHashMap<Box<str>, Postings> = (sizes.into_iter())
        .map(|(token, (rows, offsets))| (token.into(), Postings::with_capacity(rows, offsets)))
        .collect();
    for (token, list) in parts.into_iter().flatten() {
        joined.entry(token).or_default().append(list);
    }
    joined.values_mut().for_each(Postings::sort);
    joined.into_iter().collect()
}

/// Reads a list from the front, skipping what a search doesn't need.
pub(crate) struct Cursor<'a> {
    rows: &'a [Row],
    at: usize,
}

impl<'a> Cursor<'a> {
    pub(crate) fn new(rows: &'a [Row]) -> Self {
        Self { rows, at: 0 }
    }

    /// The row under the cursor.
    pub(crate) fn row(&self) -> Option<Row> {
        self.rows.get(self.at).copied()
    }

    pub(crate) fn advance(&mut self) {
        self.at += 1;
    }

    /// Moves forward to the document `id` and returns the index of its row. Without one, the
    /// cursor stops at the next later document. Costs the logarithm of the rows it skips.
    fn seek(&mut self, id: Id) -> Option<usize> {
        let mut step = 1;
        while (self.rows.get(self.at + step)).is_some_and(|row| row.0 < id) {
            self.at += step;
            step *= 2;
        }
        let end = self.rows.len().min(self.at + step);
        self.at += self.rows[self.at..end].partition_point(|row| row.0 < id);
        self.row().filter(|row| row.0 == id).map(|_| self.at)
    }
}

/// Passes each document that is in all the lists to `visit`, ascending, with the index of its
/// row in each of them. Nothing is in all of no lists.
pub(crate) fn for_each_common(lists: &[&[Row]], mut visit: impl FnMut(Id, &[usize])) {
    let mut cursors: Vec<(usize, Cursor)> =
        (lists.iter().map(|rows| Cursor::new(rows)).enumerate()).collect();
    // The shortest list says which documents to look for, and the next one rules out most.
    cursors.sort_by_key(|(_, cursor)| cursor.rows.len());
    let Some(((shortest, documents), others)) = cursors.split_first_mut() else {
        return;
    };
    let mut found = vec![0; lists.len()];
    // No document before this one can be in all the lists.
    let mut next = 0;
    for (row, &(id, _)) in documents.rows.iter().enumerate() {
        if id < next {
            continue;
        }
        found[*shortest] = row;
        let everywhere = others.iter_mut().all(|(list, cursor)| {
            if let Some(row) = cursor.seek(id) {
                found[*list] = row;
                return true;
            }
            next = cursor.row().map_or(Id::MAX, |later| later.0);
            false
        });
        if everywhere {
            visit(id, &found);
        }
    }
}

/// Whether sorting so many rows is faster than a counter for each of `ids` documents. Sorting
/// costs about as much for one row as reading 16 counters.
fn are_few(rows: usize, ids: usize) -> bool {
    rows < ids / 16
}

/// The union of several lists, with the counts of a document added up. `ids` is more than any
/// document in them.
pub(crate) fn union(lists: &[&[Row]], ids: usize) -> Vec<Row> {
    if are_few(lists.iter().map(|list| list.len()).sum(), ids) {
        let mut all = lists.concat();
        all.sort_unstable_by_key(|row| row.0);
        all.dedup_by(|next, kept| {
            let same = next.0 == kept.0;
            if same {
                kept.1 += next.1;
            }
            same
        });
        all
    } else {
        let mut counts = vec![0; ids];
        for &(id, count) in lists.iter().copied().flatten() {
            counts[id as usize] += count;
        }
        (counts.into_iter().enumerate())
            .filter(|&(_, count)| count > 0)
            .map(|(id, count)| (id as Id, count))
            .collect()
    }
}

/// The fewest other tokens between the tokens of a phrase, over all ways to find them in this
/// order in one document. `None` if they never stand in this order. `places` has the ascending
/// offsets of each token of the phrase.
pub(crate) fn smallest_gap(places: &mut [&[u32]]) -> Option<u32> {
    let (first, later) = places.split_first_mut()?;
    let mut best: Option<u32> = None;
    for &start in first.iter() {
        // The earliest place after the token before is the best one. It never moves back when
        // `start` moves on, so what is skipped once is never needed again.
        let mut last = start;
        for places in later.iter_mut() {
            let skip = places.iter().take_while(|place| **place <= last).count();
            *places = &places[skip..];
            match places.first() {
                Some(next) => last = *next,
                None => return best,
            }
        }
        let gap = last - start - later.len() as u32;
        best = Some(best.map_or(gap, |best| best.min(gap)));
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// A small generator, so that the tests need no seed from outside.
    fn numbers() -> impl FnMut(u32) -> u32 {
        let mut state = 1u64;
        move |below| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (state >> 33) as u32 % below
        }
    }

    /// A document and where in it a token stands.
    type Document<'a> = (Id, &'a [u32]);

    fn list(documents: &[Document], positions: bool) -> Postings {
        let mut list = Postings::new(positions);
        for &(id, offsets) in documents {
            offsets.iter().for_each(|&offset| list.add(id, offset));
        }
        list
    }

    fn documents(list: &Postings) -> Vec<(Id, u32, &[u32])> {
        let rows = list.rows().iter().enumerate();
        rows.map(|(at, &(id, count))| (id, count, list.offsets(at)))
            .collect()
    }

    #[test]
    fn parts_can_be_joined_in_any_order() {
        let ascending: [Document; 4] = [(2, &[0, 3]), (5, &[1]), (6, &[2, 4, 9]), (9, &[7])];
        // The second pair of parts overlaps, so do both in the third.
        for parts in [
            [[0, 1], [2, 3]],
            [[1, 3], [0, 2]],
            [[0, 3], [1, 2]],
            [[2, 3], [0, 1]],
        ] {
            for positions in [false, true] {
                let parts = parts.map(|part| {
                    let part = list(&part.map(|at| ascending[at]), positions);
                    vec![("fox".into(), part)]
                });
                let joined = join(parts.into());
                let [(token, joined)] = &joined[..] else {
                    panic!("one token");
                };
                assert_eq!(&**token, "fox");
                assert_eq!(joined, &list(&ascending, positions));
                let expected = ascending.map(|(id, offsets)| {
                    let count = offsets.len() as u32;
                    (id, count, if positions { offsets } else { &[] })
                });
                assert_eq!(documents(joined), expected, "{positions}");
                let places = std::mem::size_of::<Places>() + 4 * (4 + 7);
                let bytes = 8 * 4 + if positions { places } else { 0 };
                assert_eq!(joined.heap_bytes(), bytes);
            }
        }
    }

    #[test]
    fn joined_parts_are_one_list_without_spare_memory() {
        for positions in [false, true] {
            let part = |tokens: &[(&str, &[Document])]| -> Vec<(Box<str>, Postings)> {
                let lists = tokens.iter();
                lists
                    .map(|&(token, documents)| (token.into(), list(documents, positions)))
                    .collect()
            };
            let parts = vec![
                part(&[("fox", &[(1, &[0, 1]), (3, &[5])]), ("dog", &[(3, &[1])])]),
                part(&[]),
                part(&[("cat", &[(4, &[0])]), ("fox", &[(4, &[1, 3])])]),
                part(&[("fox", &[(7, &[2])])]),
            ];
            let joined: BTreeMap<_, _> = join(parts).into_iter().collect();
            let expected: [(&str, &[Document]); 3] = [
                ("cat", &[(4, &[0])]),
                ("dog", &[(3, &[1])]),
                ("fox", &[(1, &[0, 1]), (3, &[5]), (4, &[1, 3]), (7, &[2])]),
            ];
            assert_eq!(joined.len(), expected.len());
            for ((token, joined), (name, documents)) in joined.iter().zip(expected) {
                assert_eq!((&**token, joined), (name, &list(documents, positions)));
                let rows = documents.len();
                let offsets: usize = documents.iter().map(|(_, offsets)| offsets.len()).sum();
                let places = std::mem::size_of::<Places>() + 4 * (rows + offsets);
                let expected = 8 * rows + if positions { places } else { 0 };
                assert_eq!(joined.heap_bytes(), expected, "{name} {positions}");
            }
        }
    }

    /// The ends of lists that are too long for a test: up to the last number that fits into four
    /// bytes, and past it.
    #[test]
    fn ends_can_be_large() {
        let numbers = |ends: &Ends| (0..ends.len()).map(|at| ends.get(at)).collect::<Vec<_>>();
        let most = u32::MAX as usize;
        let short = Ends::Short(vec![7, u32::MAX - 1]);

        let mut ends = Ends::Short(Vec::with_capacity(4));
        for end in [3, most, most + 1, 2 * most] {
            ends.push(7);
            ends.pop();
            assert_eq!(matches!(ends, Ends::Long(_)), end > most + 1);
            ends.push(end);
            assert_eq!(ends.get(ends.len() - 1), end);
        }
        assert_eq!(numbers(&ends), [3, most, most + 1, 2 * most]);
        let Ends::Long(long) = &ends else {
            unreachable!()
        };
        assert_eq!(ends.heap_bytes(), 24 + 8 * long.capacity());

        for (before, last) in [(1, most), (2, most + 1), (most, 2 * most - 1)] {
            let mut ends = Ends::with_capacity(4, last);
            let capacity = ends.heap_bytes();
            ends.append(&Ends::Short(vec![0, 1]), 0);
            ends.append(&short, before);
            ends.append(&Ends::default(), before);
            assert_eq!(numbers(&ends), [0, 1, before + 7, last]);
            assert_eq!(ends.heap_bytes(), capacity, "no spare memory");
            assert_eq!(matches!(ends, Ends::Short(_)), last == most);

            // The same without the right capacity.
            let mut other = Ends::Short(vec![0, 1]);
            other.append(&short, before);
            assert_eq!(numbers(&other), numbers(&ends));
            let mut twice = Ends::default();
            twice.append(&other, 0);
            assert_eq!(numbers(&twice), numbers(&ends));
        }
    }

    /// Every jump between any two documents, and past the end.
    #[test]
    fn a_cursor_finds_what_a_scan_finds() {
        let rows: Vec<Row> = (1..40).map(|n| (n * 3, n)).collect();
        for first in 0..125 {
            for second in first..125 {
                let mut cursor = Cursor::new(&rows);
                for id in [first, second] {
                    let found = cursor.seek(id);
                    assert_eq!(found, rows.iter().position(|row| row.0 == id));
                    let next = rows.iter().find(|row| row.0 >= id).copied();
                    assert_eq!(cursor.row(), next, "{first} {second}");
                }
            }
        }
    }

    #[test]
    fn common_documents_and_unions_match_a_plain_count() {
        let mut number = numbers();
        // Few and many rows for the ids there are: both ways to unite lists.
        for (ids, below, most) in [
            (20, 20, 30),
            (4000, 20, 30),
            (4000, 4000, 30),
            (400, 400, 200),
        ] {
            for lists in 0..5 {
                let lists: Vec<Vec<Row>> = (0..lists)
                    .map(|_| {
                        let rows = (0..number(most)).map(|_| (number(below), 1 + number(5)));
                        rows.collect::<BTreeMap<_, _>>().into_iter().collect()
                    })
                    .collect();
                let lists: Vec<&[Row]> = lists.iter().map(Vec::as_slice).collect();
                let mut count: BTreeMap<Id, (usize, u32)> = BTreeMap::new();
                for &(id, tf) in lists.iter().copied().flatten() {
                    let entry = count.entry(id).or_default();
                    *entry = (entry.0 + 1, entry.1 + tf);
                }
                let all: Vec<Row> = count.iter().map(|(&id, &(_, tf))| (id, tf)).collect();
                assert_eq!(union(&lists, ids as usize), all);

                let mut common = Vec::new();
                for_each_common(&lists, |id, rows| {
                    for (list, &row) in lists.iter().zip(rows) {
                        assert_eq!(list[row].0, id);
                    }
                    assert_eq!(rows.len(), lists.len());
                    common.push(id);
                });
                count.retain(|_, (times, _)| *times == lists.len());
                assert_eq!(common, count.into_keys().collect::<Vec<_>>());
            }
        }
    }

    #[test]
    fn a_union_sorts_only_a_few_rows() {
        assert!(are_few(0, 16) && are_few(6, 112));
        assert!(!are_few(0, 15) && !are_few(7, 112) && !are_few(8, 112));
    }

    #[test]
    fn the_smallest_gap_is_the_smallest_of_all_ways() {
        /// The gaps of every way to put the rest of the phrase after `last`.
        fn all(first: u32, last: u32, rest: &[&[u32]], tokens: u32, gaps: &mut Vec<u32>) {
            let Some((places, rest)) = rest.split_first() else {
                return gaps.push(last - first - (tokens - 1));
            };
            for &place in places.iter().filter(|&&place| place > last) {
                all(first, place, rest, tokens, gaps);
            }
        }
        let mut number = numbers();
        let mut found = [0; 3];
        for _ in 0..3000 {
            // The tokens of a phrase can also be equal, and then stand in the same places.
            let places: Vec<Vec<u32>> = (0..1 + number(4))
                .map(|_| (0..12).filter(|_| number(3) == 0).collect())
                .collect();
            let mut places: Vec<&[u32]> = places.iter().map(Vec::as_slice).collect();
            if number(3) == 0 {
                places.push(places[0]);
            }
            let mut gaps = Vec::new();
            for &first in places[0] {
                all(first, first, &places[1..], places.len() as u32, &mut gaps);
            }
            let smallest = gaps.into_iter().min();
            assert_eq!(smallest_gap(&mut places.clone()), smallest, "{places:?}");
            found[smallest.map_or(0, |gap| 1 + gap.min(1) as usize)] += 1;
        }
        assert!(found.iter().all(|&times| times > 100), "{found:?}");
        assert_eq!(smallest_gap(&mut []), None);
    }
}
