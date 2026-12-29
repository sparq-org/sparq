//! The bounded program selection of the CI runs after merges.
//!
//! An operator family is one library function that generated programs call. The
//! selection holds a program for every family, so a new operator joins it as
//! soon as a passing case uses it. It depends only on the program texts.
//! It never replaces the complete sweep, whose evidence names every program.
use sparq_zk_query::codegen::Package;
use std::collections::{BTreeMap, BTreeSet};

/// Cases that stay in the selection because only their data shape, and not
/// their operators, reaches a compiler path that the families do not cover.
pub(crate) const PINNED_CASES: [&str; 1] = ["operand-empty"];

/// The library functions called by a generated program, as `module::function`.
pub(crate) fn families(source: &str) -> BTreeSet<&str> {
    let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut found = BTreeSet::new();
    for (start, _) in source.match_indices("ops_") {
        if source[..start].ends_with(ident) {
            continue;
        }
        let path = &source[start..];
        let module = path.find(|c| !ident(c)).unwrap_or(path.len());
        let Some(name) = path[module..].strip_prefix("::") else {
            continue;
        };
        let length = name.find(|c| !ident(c)).unwrap_or(name.len());
        if name.starts_with(|c: char| c.is_ascii_lowercase()) {
            found.insert(&path[..module + 2 + length]);
        }
    }
    found
}

pub(crate) fn main_source(package: &Package) -> String {
    package.files[&format!("{}/src/main.nr", package.name)].clone()
}

/// Choose the smallest program of each family, the rarest family first. A
/// family that an earlier choice already calls adds nothing.
/// Each program is its plan hash with its cases and its generated source.
pub(crate) fn representatives(
    programs: &BTreeMap<String, (Vec<String>, String)>,
) -> BTreeSet<String> {
    let calls: BTreeMap<_, _> = programs
        .iter()
        .map(|(hash, (_, source))| (hash, families(source)))
        .collect();
    let mut users = BTreeMap::<_, usize>::new();
    for family in calls.values().flatten() {
        *users.entry(*family).or_default() += 1;
    }
    let mut order: Vec<_> = users.into_iter().map(|(f, n)| (n, f)).collect();
    order.sort();
    let mut chosen: BTreeSet<_> = programs
        .iter()
        .filter(|(_, (cases, _))| cases.iter().any(|c| PINNED_CASES.contains(&c.as_str())))
        .map(|(hash, _)| hash.clone())
        .collect();
    let mut covered: BTreeSet<_> = chosen.iter().flat_map(|h| calls[h].clone()).collect();
    for (_, family) in order {
        if covered.contains(family) {
            continue;
        }
        let smallest = calls
            .iter()
            .filter(|(_, families)| families.contains(family))
            .map(|(hash, _)| *hash)
            .min_by_key(|hash| (programs[*hash].1.len(), *hash))
            .unwrap();
        covered.extend(calls[smallest].clone());
        chosen.insert(smallest.clone());
    }
    chosen
}

#[test]
fn representatives_cover_every_family_with_the_smallest_programs() {
    assert_eq!(
        families("use core::ops_a::T; core::ops_a::f::<2>(x); my_ops_b::g(); ops_b::h(ops_c)"),
        ["ops_a::f", "ops_b::h"].into()
    );
    let program = |cases: &[&str], source: &str| {
        let cases = cases.iter().map(|c| c.to_string()).collect();
        (cases, source.to_owned())
    };
    let mut programs: BTreeMap<String, _> = [
        ("1", program(&["one"], "ops_a::f(); ops_a::g();")),
        ("2", program(&["two"], "ops_a::f();")),
        ("3", program(&["three"], "ops_b::rare(); ops_a::f(); ")),
        ("4", program(&["four"], "ops_b::rare(); ops_a::f();")),
    ]
    .map(|(hash, program)| (hash.to_owned(), program))
    .into();
    let set = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<BTreeSet<_>>();
    assert_eq!(representatives(&programs), set(&["1", "4"]));
    programs.insert("5".into(), program(&["x", PINNED_CASES[0]], "ops_a::f();"));
    assert_eq!(representatives(&programs), set(&["1", "4", "5"]));
}
