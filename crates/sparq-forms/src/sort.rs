//! Sorting short lists without a copy of the sort for each element type.
//!
//! The standard library compiles its sort anew for every element type and
//! comparison. This crate sorts a dozen kinds of short lists, and ships in a
//! bundle with a size limit, so all of them sort positions through one function.

use std::cmp::Ordering;

/// Stable sort by a comparison.
pub(crate) fn sort_by<T>(items: &mut Vec<T>, compare: impl Fn(&T, &T) -> Ordering) {
    let order = positions(items.len(), &|a, b| compare(&items[a], &items[b]));
    let mut slots: Vec<Option<T>> = items.drain(..).map(Some).collect();
    items.extend(order.into_iter().filter_map(|at| slots[at].take()));
}

/// Stable sort by a key, computed once per item.
pub(crate) fn sort_by_key<T, K: Ord>(items: &mut Vec<T>, key: impl Fn(&T) -> K) {
    let keys: Vec<K> = items.iter().map(key).collect();
    let order = positions(items.len(), &|a, b| keys[a].cmp(&keys[b]));
    let mut slots: Vec<Option<T>> = items.drain(..).map(Some).collect();
    items.extend(order.into_iter().filter_map(|at| slots[at].take()));
}

fn positions(len: usize, compare: &dyn Fn(usize, usize) -> Ordering) -> Vec<usize> {
    let mut order: Vec<usize> = (0..len).collect();
    order.sort_by(|a, b| compare(*a, *b));
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agrees_with_the_standard_sort_and_keeps_ties_in_order() {
        let items: Vec<(u8, usize)> = (0..200).map(|i| ((i * 37 % 11) as u8, i)).collect();
        let mut expected = items.clone();
        expected.sort_by_key(|item| item.0);
        let mut by_key = items.clone();
        sort_by_key(&mut by_key, |item| item.0);
        assert_eq!(by_key, expected);
        let mut by = items;
        sort_by(&mut by, |a, b| a.0.cmp(&b.0));
        assert_eq!(by, expected);
    }
}
