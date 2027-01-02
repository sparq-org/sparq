//! Lists with room for `N` entries of which the first `count` are in use, such as the triples
//! of a committed graph. Research-stage, not externally audited (sq-qhy4).
//!
//! The obvious form, `i < count` for each place, compares numbers of 32 bits. The first such
//! comparison brings a table of ranges into the program that costs more than the hashes of a
//! graph with sixteen triples. Here each place has a flag. The flags never rise, and their sum
//! is the count, which leaves one choice.

use poseidon::poseidon2_permutation;

unconstrained fn find_flags<let N: u32>(count: Field) -> [Field; N] {
    let mut flags = [0; N];
    for i in 0..N {
        if (i as Field).lt(count) {
            flags[i] = 1;
        }
    }
    flags
}

fn check_flags<let N: u32>(count: Field, flags: [Field; N]) {
    let mut sum = 0;
    for i in 0..N {
        flags[i].assert_max_bit_size::<1>();
        if i > 0 {
            assert(flags[i] * (1 - flags[i - 1]) == 0, "a place in use behind an unused one");
        }
        sum += flags[i];
    }
    assert(sum == count, "count exceeds circuit bucket");
}

/// One for each of the first `count` places, zero for the others. Refuses a count above `N`.
pub fn places_in_use<let N: u32>(count: Field) -> [Field; N] {
    // Safety: `check_flags` accepts the right flags only.
    let flags = unsafe { find_flags::<N>(count) };
    check_flags(count, flags);
    flags
}

/// `hashes::commit_fold(leaves, count)`, where `used` are the places in use. The leaves in the
/// other places don't count.
///
/// The sponge takes three leaves at a time. Adding zero changes nothing within a step, so all
/// steps run, and the result is the state after the last one that has a leaf.
pub fn commitment<let N: u32>(leaves: [Field; N], used: [Field; N], count: Field) -> Field {
    let mut state = [0, 0, 0, count * 0x10000000000000000];
    let mut result = 0;
    for step in 0..(N + 2) / 3 {
        for k in 0..3 {
            if 3 * step + k < N {
                state[k] += used[3 * step + k] * leaves[3 * step + k];
            }
        }
        state = poseidon2_permutation(state);
        // An empty list takes one step as well.
        let has_leaf = if step == 0 { 1 } else { used[3 * step] };
        let goes_on = if 3 * step + 3 < N {
            used[3 * step + 3]
        } else {
            0
        };
        result += (has_leaf - goes_on) * state[0];
    }
    result
}

/// Is `leaf` one of the leaves in use? It must not be zero, which stands for the other places,
/// and no triple with this hash is known.
///
/// The product of all differences is zero exactly if one of them is. That needs no hint, and
/// the answer is as sure for a leaf that is missing.
pub fn holds<let N: u32>(leaves: [Field; N], used: [Field; N], leaf: Field) -> bool {
    let mut product = 1;
    for i in 0..N {
        let difference = used[i] * leaves[i] - leaf;
        std::as_witness(difference);
        product *= difference;
    }
    product == 0
}

/// A place in a list of `N` entries, for reading one that the prover chose. `N` is a power of
/// two up to 128. The program needs no other check that the place is in the list.
pub fn place<let N: u32>(index: Field) -> u32 {
    std::as_witness(index);
    if N == 1 {
        assert(index == 0, "a list of one has one place");
    } else if N == 2 {
        index.assert_max_bit_size::<1>();
    } else if N == 4 {
        index.assert_max_bit_size::<2>();
    } else if N == 8 {
        index.assert_max_bit_size::<3>();
    } else if N == 16 {
        index.assert_max_bit_size::<4>();
    } else if N == 32 {
        index.assert_max_bit_size::<5>();
    } else if N == 64 {
        index.assert_max_bit_size::<6>();
    } else {
        std::static_assert(N == 128, "no power of two up to 128");
        index.assert_max_bit_size::<7>();
    }
    index as u32
}

use crate::hashes::commit_fold;

fn first_places<let N: u32>() {
    for count in 0..N + 1 {
        let used = places_in_use::<N>(count as Field);
        for i in 0..N {
            assert(used[i] == (i < count) as Field);
        }
    }
}

#[test]
fn the_first_places_are_in_use() {
    first_places::<1>();
    first_places::<2>();
    first_places::<16>();
    first_places::<64>();
}

#[test(should_fail_with = "count exceeds circuit bucket")]
fn a_count_above_the_places_is_refused() {
    let _ = places_in_use::<4>(5);
}

#[test(should_fail_with = "count exceeds circuit bucket")]
fn a_negative_count_is_refused() {
    let _ = places_in_use::<4>(-1);
}

#[test(should_fail_with = "count exceeds circuit bucket")]
fn too_few_places_are_refused() {
    check_flags(3, [1, 1, 0, 0]);
}

#[test(should_fail_with = "a place in use behind an unused one")]
fn a_gap_is_refused() {
    check_flags(2, [1, 0, 1, 0]);
}

#[test(should_fail_with = "a place in use behind an unused one")]
fn a_gap_at_the_start_is_refused() {
    check_flags(1, [0, 1]);
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn a_place_counts_once() {
    check_flags(2, [2, 0]);
}

// The leaves behind the graph are not zero here.
fn same_as_commit_fold<let N: u32>() {
    let mut leaves = [0; N];
    for i in 0..N {
        leaves[i] = 100 + i as Field;
    }
    for count in 0..N + 1 {
        let used = places_in_use::<N>(count as Field);
        assert(commitment(leaves, used, count as Field) == commit_fold(leaves, count));
    }
}

#[test]
fn commitments_are_those_of_the_hash_module() {
    same_as_commit_fold::<1>();
    same_as_commit_fold::<2>();
    same_as_commit_fold::<3>();
    same_as_commit_fold::<4>();
    same_as_commit_fold::<8>();
    same_as_commit_fold::<16>();
}

#[test]
fn leaves_in_use_are_held() {
    let leaves = [5, 6, 7, 8];
    let used = places_in_use::<4>(3);
    assert(holds(leaves, used, 5));
    assert(holds(leaves, used, 7));
    assert(!holds(leaves, used, 8));
    assert(!holds(leaves, used, 9));
    assert(!holds(leaves, places_in_use::<4>(0), 5));
    assert(holds([5, 5], [1, 1], 5));
}

#[test]
fn the_last_place_of_each_size() {
    assert(place::<1>(0) == 0);
    assert(place::<2>(1) == 1);
    assert(place::<4>(3) == 3);
    assert(place::<8>(7) == 7);
    assert(place::<16>(15) == 15);
    assert(place::<32>(31) == 31);
    assert(place::<64>(63) == 63);
    assert(place::<128>(127) == 127);
}

#[test(should_fail_with = "a list of one has one place")]
fn a_place_behind_one_entry_is_refused() {
    let _ = place::<1>(1);
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn a_place_behind_two_entries_is_refused() {
    let _ = place::<2>(2);
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn a_place_behind_four_entries_is_refused() {
    let _ = place::<4>(4);
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn a_place_behind_eight_entries_is_refused() {
    let _ = place::<8>(8);
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn a_place_behind_sixteen_entries_is_refused() {
    let _ = place::<16>(16);
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn a_place_behind_thirty_two_entries_is_refused() {
    let _ = place::<32>(32);
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn a_place_behind_sixty_four_entries_is_refused() {
    let _ = place::<64>(64);
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn a_place_behind_all_entries_is_refused() {
    let _ = place::<128>(128);
}
