//! Numbers for equal keys, without comparing every pair of them.
use crate::table::{Positions, positions};
use crate::term::{assert_halves_in_order, bounded_lt};

/// The different keys among the taken ones, in their order. Two taken keys have
/// one class exactly if they are equal.
///
/// A key is a list of terms, each as in `table::identity`.
pub(crate) struct Classes<let N: u32> {
    // The class of each key, and none for a key that is not taken.
    of: Positions<N, N>,
    // A key of each class, and none after the last class.
    member: Positions<N, N>,
    // One for each class, then zeros.
    pub(crate) live: [Field; N],
}

impl<let N: u32> Classes<N> {
    /// A value of each class, as its keys see it. Other keys see zero.
    pub(crate) fn share(self, values: [Field; N]) -> [Field; N] { self.of.read(values) }
    /// The value of one key of each class. After the last class it is zero.
    pub(crate) fn sample(self, values: [Field; N]) -> [Field; N] { self.member.read(values) }
    /// The number of the class of each taken key, and zero for other keys.
    pub(crate) fn slots(self, taken: [bool; N]) -> [u32; N] {
        let mut slots = [0; N];
        for i in 0..N { if taken[i] { slots[i] = self.of.at(i); } }
        slots
    }
}

/// The unused terms of the keys are zero.
pub(crate) fn classes<let N: u32, let G: u32>(
    keys: [[[Field; 2]; G]; N], taken: [bool; N], used: [bool; G],
) -> Classes<N> {
    // Safety: classes_at accepts exactly the classes described above.
    let (of, member) = unsafe { classes_of(keys, taken) };
    classes_at(keys, taken, used, of, member)
}

// The keys of the classes rise strictly, so different classes have different
// keys. Every taken key equals the one of its class.
fn classes_at<let N: u32, let G: u32>(
    keys: [[[Field; 2]; G]; N], taken: [bool; N], used: [bool; G], of: [u16; N], member: [u16; N],
) -> Classes<N> {
    let of: Positions<N, N> = positions(of);
    let member: Positions<N, N> = positions(member);
    let taken = taken.map(|t: bool| t as Field);
    let live = member.read(taken);
    let found = of.read(live);
    for i in 0..N { assert(found[i] == taken[i], "class of a key"); }
    let mut order = [[[0; 2]; G]; N];
    for g in 0..G { for f in 0..2 { if used[g] {
        // A key that is not taken has no class, which reads as zero.
        let mut values = [0; N];
        for i in 0..N { values[i] = taken[i] * keys[i][g][f]; }
        let own = member.read(values);
        let shared = of.read(own);
        for i in 0..N {
            assert(shared[i] == values[i], "class of a key");
            order[i][g][f] = own[i];
        }
    } } }
    for k in 1..N {
        assert(live[k] * (1 - live[k - 1]) == 0, "order of classes");
        assert_rises(order[k - 1], order[k], live[k] == 1);
    }
    Classes { of, member, live }
}

/// Labels of 1 to N name the classes one to one: two taken keys have one label
/// exactly if they are equal.
pub(crate) fn assert_labels<let N: u32>(keys: [[[Field; 2]; 1]; N], taken: [bool; N], labels: [u32; N]) {
    if N <= 12 {
        // So few keys are compared in pairs.
        for i in 0..N { for j in 0..i {
            let equal = (keys[i][0][0] == keys[j][0][0]) & (keys[i][0][1] == keys[j][0][1]);
            assert(!(taken[i] & taken[j]) | (equal == (labels[i] == labels[j])), "released blank label");
        } }
    } else {
        let classes = classes(keys, taken, [true]);
        // Safety: assert_labels_at accepts one place for the label of each class.
        let places = unsafe { places_of(classes, taken, labels) };
        assert_labels_at(classes, taken, labels, places);
    }
}

// The place of a label is one more than its class. The label of no class is
// zero, whose place is zero.
fn assert_labels_at<let N: u32>(classes: Classes<N>, taken: [bool; N], labels: [u32; N], places: [Field; N + 1]) {
    let mut named = [0; N];
    for i in 0..N { named[i] = if taken[i] { labels[i] } else { 0 }; }
    let names = classes.sample(named.map(|n: u32| n as Field));
    let shared = classes.share(names);
    for i in 0..N { assert(shared[i] == named[i] as Field, "released blank label"); }
    for k in 0..N {
        let place = places[crate::expr_arith::small_word(names[k])];
        assert(place == classes.live[k] * (k as Field + 1), "released blank label");
    }
}

unconstrained fn places_of<let N: u32>(classes: Classes<N>, taken: [bool; N], labels: [u32; N]) -> [Field; N + 1] {
    let mut named = [0; N];
    for i in 0..N { if taken[i] { named[i] = labels[i] as Field; } }
    let names = classes.sample(named);
    let mut places = [0; N + 1];
    for k in 0..N {
        let name = names[k] as u32;
        if (name <= N) & (name != 0) { places[name] = k as Field + 1; }
    }
    places
}

// The first term that differs decides.
fn assert_rises<let G: u32>(a: [[Field; 2]; G], b: [[Field; 2]; G], required: bool) {
    let mut x = a[G - 1];
    let mut y = b[G - 1];
    for i in 1..G {
        let g = G - 1 - i;
        if a[g] != b[g] { x = a[g]; y = b[g]; }
    }
    if !required { x = [0; 2]; y = [0; 2]; }
    // Tags are below 2^60. Terms of one encoding are ordered by their tags.
    let strict = required & !bounded_lt::<60>(x[1], y[1]);
    assert_halves_in_order(std::field::bn254::decompose(x[0]), std::field::bn254::decompose(y[0]), strict);
}

unconstrained fn classes_of<let N: u32, let G: u32>(
    keys: [[[Field; 2]; G]; N], taken: [bool; N],
) -> ([u16; N], [u16; N]) {
    let mut of = [N as u16; N];
    let mut member = [N as u16; N];
    let mut last = N;
    for k in 0..N {
        // The least key above the last one.
        let mut next = N;
        for i in 0..N {
            if taken[i] & ((last == N) | ((last != N) & is_less(keys[if last == N { i } else { last }], keys[i]))) {
                if next == N { next = i; } else if is_less(keys[i], keys[next]) { next = i; }
            }
        }
        if next != N {
            member[k] = next as u16;
            for i in 0..N { if taken[i] & (keys[i] == keys[next]) { of[i] = k as u16; } }
        } else { break; }
        last = next;
    }
    (of, member)
}

unconstrained fn is_less<let G: u32>(a: [[Field; 2]; G], b: [[Field; 2]; G]) -> bool {
    let mut less = false;
    let mut same = true;
    for g in 0..G { for f in 0..2 {
        if same & (a[g][f] != b[g][f]) { less = a[g][f].lt(b[g][f]); same = false; }
    } }
    less
}

fn labelled<let N: u32>(labels: [u32; 5], places: [Field; 5]) {
    let keys = [[9, 1], [5, 1], [9, 1], [5, 2], [7, 1]];
    let mut all = [[[0; 2]; 1]; N];
    let mut taken = [false; N];
    let mut names = [0; N];
    for i in 0..5 { all[i] = [keys[i]]; taken[i] = i < 4; names[i] = labels[i]; }
    assert_labels(all, taken, names);
    if N > 12 { assert_labels_at(classes(all, taken, [true]), taken, names, places.concat([0; N - 4])); }
}
#[test]
fn labels_name_the_classes() {
    labelled::<5>([2, 3, 2, 1, 1], [0, 3, 1, 2, 0]);
    // The order of the classes is 5, 5 with the larger tag, and 9.
    labelled::<16>([2, 3, 2, 1, 1], [0, 2, 3, 1, 0]);
}
#[test(should_fail_with="released blank label")]
fn a_small_key_has_one_label() { labelled::<5>([2, 3, 1, 4, 1], [0; 5]); }
#[test(should_fail_with="released blank label")]
fn a_key_has_one_label() { labelled::<16>([2, 3, 1, 4, 1], [0; 5]); }
#[test(should_fail_with="released blank label")]
fn a_small_label_has_one_key() { labelled::<5>([2, 3, 2, 3, 1], [0; 5]); }
#[test(should_fail_with="released blank label")]
fn a_label_has_one_key() { labelled::<16>([2, 3, 2, 3, 1], [0; 5]); }
#[test(should_fail_with="released blank label")]
fn a_label_has_the_place_of_its_class() { labelled::<16>([2, 3, 2, 1, 1], [0, 2, 1, 3, 0]); }

// Four taken keys: 9, 5, 9 and 5 with another tag, and one that is not taken.
fn numbered<let N: u32>(of: [u16; 5], member: [u16; 4]) -> [Field; 5] {
    let keys = [[9, 1], [5, 1], [9, 1], [5, 2], [7, 1]];
    let mut all = [[[0; 2]; 1]; N];
    let mut taken = [false; N];
    let mut places = [N as u16; N];
    let mut members = [N as u16; N];
    for i in 0..5 {
        all[i] = [keys[i]];
        taken[i] = i < 4;
        places[i] = if of[i] == 99 { N as u16 } else { of[i] };
        if i < 4 { members[i] = if member[i] == 99 { N as u16 } else { member[i] }; }
    }
    // Safety: a test of the hint.
    let (a, b) = unsafe { classes_of(all, taken) };
    let honest = classes_at(all, taken, [true], a, b);
    assert_eq(honest.live, [1, 1, 1, 0, 0].concat([0; N - 5]));
    let classes = classes_at(all, taken, [true], places, members);
    let mut names = [0; N];
    for k in 0..N { names[k] = k as Field + 1; }
    let shared = classes.share(names);
    let sampled = classes.sample(shared);
    for k in 0..N { assert_eq(sampled[k], classes.live[k] * names[k]); }
    let mut out = [0; 5];
    for i in 0..5 { out[i] = shared[i]; }
    out
}

#[test]
fn equal_keys_have_one_class() {
    assert_eq(numbered::<5>([2, 0, 2, 1, 99], [1, 3, 0, 99]), [3, 1, 3, 2, 0]);
    assert_eq(numbered::<9>([2, 0, 2, 1, 99], [1, 3, 2, 99]), [3, 1, 3, 2, 0]);
}
#[test(should_fail_with="field order")]
fn a_key_has_no_second_class() { let _ = numbered::<9>([2, 0, 3, 1, 99], [1, 3, 0, 2]); }
#[test(should_fail_with="field order")]
fn classes_are_in_order() { let _ = numbered::<9>([1, 0, 1, 2, 99], [1, 0, 3, 99]); }
#[test(should_fail_with="class of a key")]
fn a_key_has_the_class_of_its_equals() { let _ = numbered::<9>([2, 0, 0, 1, 99], [1, 3, 0, 99]); }
#[test(should_fail_with="class of a key")]
fn tags_belong_to_the_key() { let _ = numbered::<9>([1, 0, 1, 0, 99], [1, 0, 99, 99]); }
#[test(should_fail_with="class of a key")]
fn a_taken_key_has_a_class() { let _ = numbered::<9>([2, 0, 99, 1, 99], [1, 3, 0, 99]); }
#[test(should_fail_with="class of a key")]
fn a_key_that_is_not_taken_has_no_class() { let _ = numbered::<9>([2, 0, 2, 1, 2], [1, 3, 0, 99]); }
#[test(should_fail_with="class of a key")]
fn a_class_has_a_taken_member() { let _ = numbered::<9>([2, 0, 2, 1, 99], [1, 3, 4, 99]); }
#[test(should_fail_with="order of classes")]
fn classes_leave_no_gap() { let _ = numbered::<9>([3, 0, 3, 1, 99], [1, 3, 99, 0]); }
