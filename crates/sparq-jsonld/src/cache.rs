//! Small, thread-local cache storage shared by framing and context processing.

// Eight entries keep linear lookup cheap while allowing small alternating workloads.
// Compaction's per-root memo/derived-context bounds apply to each entry.
const CAPACITY: usize = 8;

/// The JSON [size](crate::Json::size) of the keys that one cache keeps. A processed context, an
/// inverse context or an expanded frame takes a multiple of its key.
const MAX_SIZE: usize = 512 << 10;

pub(crate) struct Lru<T> {
    /// With the size of each key.
    entries: Vec<(T, usize)>,
    #[cfg(test)]
    pub(crate) hits: usize,
}

impl<T> Lru<T> {
    pub(crate) const fn new() -> Self {
        Self {
            entries: Vec::new(),
            #[cfg(test)]
            hits: 0,
        }
    }

    // Most recent last: repeated calls inspect one key, without cloning or hashing it.
    pub(crate) fn get(&mut self, mut matches: impl FnMut(&T) -> bool) -> Option<&T> {
        let index = self.entries.iter().rposition(|(entry, _)| matches(entry))?;
        self.entries[index..].rotate_left(1);
        #[cfg(test)]
        {
            self.hits += 1;
        }
        self.entries.last().map(|(entry, _)| entry)
    }

    // Called only after a cache miss, with no cache borrow held during processing.
    pub(crate) fn insert(&mut self, entry: T, size: usize) {
        if size > MAX_SIZE {
            return;
        }
        let mut total: usize = self.entries.iter().map(|(_, size)| size).sum();
        while self.entries.len() == CAPACITY || total + size > MAX_SIZE {
            total -= self.entries.remove(0).1;
        }
        self.entries.push((entry, size));
    }

    #[cfg(test)]
    pub(crate) fn last(&self) -> Option<&T> {
        self.entries.last().map(|(entry, _)| entry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_least_recent_entry_at_eight_entries() {
        let mut cache = Lru::new();
        for i in 0..8 {
            cache.insert(i, 0);
        }
        assert_eq!(cache.get(|&i| i == 0), Some(&0));
        cache.insert(8, 0);
        assert_eq!(cache.entries.len(), 8);
        assert_eq!(cache.get(|&i| i == 1), None);
        for i in [0, 2, 3, 4, 5, 6, 7, 8] {
            assert_eq!(cache.get(|&entry| entry == i), Some(&i));
        }
        // A miss must not change recency; the previous loop left 0 least recent.
        cache.insert(9, 0);
        assert_eq!(cache.get(|&i| i == 0), None);
        assert_eq!(cache.entries.len(), 8);
    }

    #[test]
    fn keeps_no_more_than_the_maximum_size() {
        let mut cache = Lru::new();
        for i in 0..3 {
            cache.insert(i, MAX_SIZE / 2);
        }
        assert_eq!(cache.get(|&i| i == 0), None);
        cache.insert(3, MAX_SIZE + 1);
        assert_eq!(cache.get(|&i| i == 3), None);
        assert_eq!(cache.entries.len(), 2);
        cache.insert(4, MAX_SIZE);
        assert_eq!(cache.entries.len(), 1);
    }
}
