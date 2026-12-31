//! Sorting without a copy of the standard sort for each kind of list.
//!
//! The standard library compiles its sort anew for every element type and
//! comparison. That makes it fast, but in a browser build these copies are a
//! noticeable part of the download. There, the lists sorted through this module
//! share one copy that sorts positions. Other builds use the standard sort.
//!
//! Not a public interface: other sparq crates use it, and it can change at any time.

use std::cmp::Ordering;

/// Stable sort by a comparison.
pub fn sort_by<T>(items: &mut [T], compare: impl FnMut(&T, &T) -> Ordering) {
    if cfg!(target_arch = "wasm32") {
        shared_sort_by(items, compare);
    } else {
        items.sort_by(compare);
    }
}

/// Stable sort by a key that is computed once per item.
pub fn sort_by_cached_key<T, K: Ord>(items: &mut [T], key: impl FnMut(&T) -> K) {
    if cfg!(target_arch = "wasm32") {
        shared_sort_by_cached_key(items, key);
    } else {
        items.sort_by_cached_key(key);
    }
}

fn shared_sort_by<T>(items: &mut [T], mut compare: impl FnMut(&T, &T) -> Ordering) {
    let order = positions(items.len(), &mut |a, b| compare(&items[a], &items[b]));
    rearrange(items, order);
}

fn shared_sort_by_cached_key<T, K: Ord>(items: &mut [T], key: impl FnMut(&T) -> K) {
    let keys: Vec<K> = items.iter().map(key).collect();
    let order = positions(items.len(), &mut |a, b| keys[a].cmp(&keys[b]));
    rearrange(items, order);
}

/// The positions of a list with `len` items in sorted order.
#[inline(never)]
fn positions(len: usize, compare: &mut dyn FnMut(usize, usize) -> Ordering) -> Vec<usize> {
    let mut order: Vec<usize> = (0..len).collect();
    order.sort_by(|&a, &b| compare(a, b));
    order
}

/// Moves the item at `order[i]` to `i`, for every `i`.
fn rearrange<T>(items: &mut [T], mut order: Vec<usize>) {
    for start in 0..order.len() {
        let mut at = start;
        while order[at] != start {
            let next = order[at];
            items.swap(at, next);
            order[at] = at;
            at = next;
        }
        order[at] = at;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_sort_agrees_with_the_standard_one_and_keeps_ties_in_order() {
        for len in (0..70).chain([500]) {
            for kinds in [1, 3, 11, 1000] {
                // A text cannot be copied, so a lost or doubled item shows.
                let items: Vec<(usize, String)> = (0..len)
                    .map(|i| (i * 7919 % 1009 % kinds, i.to_string()))
                    .collect();
                let mut expected = items.clone();
                expected.sort_by_key(|item| item.0);
                let mut sorted = [items.clone(), items.clone(), items.clone(), items];
                sort_by(&mut sorted[0], |a, b| a.0.cmp(&b.0));
                shared_sort_by(&mut sorted[1], |a, b| a.0.cmp(&b.0));
                sort_by_cached_key(&mut sorted[2], |item| item.0);
                shared_sort_by_cached_key(&mut sorted[3], |item| item.0);
                for sorted in sorted {
                    assert_eq!(sorted, expected, "{len} items of {kinds} kinds");
                }
            }
        }
    }
}
