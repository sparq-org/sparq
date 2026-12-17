//! Query-independent name projections for resolving IRI references.
//! A signed pair identifies a public prefix selector and the digest of
//! the remaining normalized bytes. The issuer never sees the query base.
use super::{text::ROWS, Fr, WIDE_IRI_BYTES, WIDE_TEXT_BYTES};
use ark_ff::PrimeField;
use oxiri::Iri;
use oxrdf::{NamedNode, Term};
use sha2::{Digest, Sha256};
use sparq_core::resolve_iri_reference;
use sparq_zk::poseidon2::hash;
use std::sync::LazyLock;

pub const DOMAIN: u64 = u64::from_be_bytes(*b"IRIREF02");
const VIEWS: usize = 3;
const BARE: usize = 0;
const ROOT: usize = 1;
const NETWORK: usize = 2;

// Signed selectors. Zero denotes an expression error, the next five
// denote the empty prefix, scheme, path, query and origin respectively.
const ABSOLUTE: usize = 1;
const SCHEME: usize = 2;
const PATH: usize = 3;
const QUERY: usize = 4;
const ORIGIN: usize = 5;
const DIRECTORY: usize = 6;
const PARENTS: usize = WIDE_TEXT_BYTES.div_ceil(3);

// A relative path can remove at most one directory per "../", including
// a possible terminal "..". No input can contain a whole marker segment.
// The resolver therefore exposes exactly how many parent segments survive
// cancellation, independently of the actual base's authority and depth.
static MARKER: LazyLock<String> = LazyLock::new(|| "~".repeat(WIDE_TEXT_BYTES + 1) + "/");
static BASES: LazyLock<[Iri<String>; VIEWS]> = LazyLock::new(|| {
    [
        "v:x".to_owned(),
        "v:/x".to_owned(),
        format!("v://h/{}x", MARKER.repeat(PARENTS)),
    ]
    .map(|s| Iri::parse(s).expect("fixed IRI base"))
});

fn digest(s: &str) -> Fr {
    let h = Sha256::new_with_prefix(b"IRIPART1")
        .chain_update((s.len() as u64).to_be_bytes())
        .chain_update(s)
        .finalize();
    Fr::from_be_bytes_mod_order(&h[..30]) + Fr::from(1)
}

fn project(view: usize, raw: &str) -> Option<(usize, Fr)> {
    if Iri::parse(raw).is_ok() {
        return Some((ABSOLUTE, digest(raw)));
    }
    let resolved = resolve_iri_reference(&BASES[view], raw)?;
    let s = resolved.as_str();
    let (selector, suffix) = if raw.is_empty() || raw.starts_with('#') {
        (QUERY, raw)
    } else if raw.starts_with('?') {
        (PATH, raw)
    } else if view != NETWORK || raw.starts_with("//") {
        (SCHEME, s.strip_prefix("v:")?)
    } else if raw.starts_with('/') {
        (ORIGIN, s.strip_prefix("v://h")?)
    } else {
        let mut part = s.strip_prefix("v://h/")?;
        let mut up = PARENTS;
        while let Some(tail) = part.strip_prefix(MARKER.as_str()) {
            part = tail;
            up = up.checked_sub(1)?;
        }
        (DIRECTORY + up, part)
    };
    Some((selector, digest(suffix)))
}

#[derive(Clone, Default)]
pub struct Columns {
    pub roots: [Fr; VIEWS],
    /// Complete (selector, suffix digest) rows, padded with zero pairs.
    pub data: [Vec<[Fr; 2]>; VIEWS],
}

impl Columns {
    pub(super) fn push(&mut self, raw: &str) {
        for (i, rows) in self.data.iter_mut().enumerate() {
            let (kind, word) = project(i, raw).unwrap_or((0, Fr::from(1)));
            rows.push([Fr::from(kind as u64), word]);
        }
    }

    pub(super) fn finish(&mut self) {
        for (i, rows) in self.data.iter_mut().enumerate() {
            let mut words = vec![
                Fr::from(DOMAIN),
                Fr::from(i as u64),
                Fr::from(rows.len() as u64),
            ];
            rows.resize(ROWS, Default::default());
            words.extend(rows.iter().flatten());
            self.roots[i] = hash(&words);
        }
    }
}

/// The `IRIPATH2` issuer signs roots over prefix selectors and suffix
/// digests. The request supplies BASE, so one signed relative reference
/// can yield different result IRIs under different bases. BASE determines
/// the view and all candidate prefixes. Duplicate prefixes share one slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolver {
    base: Iri<String>,
    view: usize,
    choices: Vec<usize>,
    prefixes: Vec<String>,
}

impl Resolver {
    /// Accept a bounded base with an authority, or a root or opaque base
    /// without a further directory. Queries and fragments are allowed.
    pub fn new(raw: &str) -> Option<Self> {
        if raw.len() > WIDE_IRI_BYTES {
            return None;
        }
        let base = Iri::parse(raw.to_owned()).ok()?;
        let path = base.path();
        let view = if base.authority().is_some() {
            NETWORK
        } else if path.strip_prefix('/').unwrap_or(path).contains('/') {
            return None;
        } else if path.starts_with('/') {
            ROOT
        } else {
            BARE
        };
        let through_query = raw.split('#').next()?;
        let through_path = through_query.split('?').next()?;
        let mut prefixes = vec![String::new()];
        let mut choices = vec![0]; // only slot zero can match an unbound result
        let mut add = |s: &str| {
            let slot = prefixes[1..].iter().position(|v| v == s).map_or_else(
                || {
                    prefixes.push(s.to_owned());
                    prefixes.len() - 1
                },
                |i| i + 1,
            );
            choices.push(slot);
        };
        add("");
        add(&raw[..base.scheme().len() + 1]);
        add(through_path);
        add(through_query);
        if view == NETWORK {
            add(through_path.strip_suffix(path)?);
            for up in 0..=PARENTS {
                let rel = if up == 0 {
                    "./".to_owned()
                } else {
                    "../".repeat(up)
                };
                add(resolve_iri_reference(&base, &rel)?.as_str());
            }
        }
        Some(Self {
            base,
            view,
            choices,
            prefixes,
        })
    }

    pub fn view(&self) -> usize {
        self.view
    }
    pub fn choices(&self) -> &[usize] {
        &self.choices
    }
    pub fn width(&self) -> usize {
        self.prefixes.len()
    }
    pub fn output_bytes(&self) -> usize {
        self.base.as_str().len() + 1 + WIDE_TEXT_BYTES
    }

    /// Native result, independent of the issuer decomposition.
    pub fn resolve(&self, raw: &str) -> Option<Term> {
        let iri = resolve_iri_reference(&self.base, raw)?;
        Some(NamedNode::new_unchecked(iri.into_inner()).into())
    }

    /// Derive every possible suffix from just the BASE and the answer.
    /// Zero cannot match any live signed digest.
    pub fn candidates(&self, result: Option<&Term>) -> Option<Vec<Fr>> {
        let mut out = vec![Fr::from(0); self.width()];
        match result {
            None => out[0] = Fr::from(1),
            Some(Term::NamedNode(n)) if n.as_str().len() <= self.output_bytes() => {
                for (i, p) in self.prefixes.iter().enumerate().skip(1) {
                    if let Some(s) = n.as_str().strip_prefix(p) {
                        out[i] = digest(s);
                    }
                }
            }
            _ => return None,
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(resolver: &Resolver, raw: &str) {
        assert!(raw.len() <= WIDE_TEXT_BYTES);
        let expected = resolver.resolve(raw);
        let (tag, suffix) = project(resolver.view, raw).unwrap_or((0, Fr::from(1)));
        let candidates = resolver.candidates(expected.as_ref()).unwrap();
        assert_eq!(
            suffix, candidates[resolver.choices[tag]],
            "base={} raw={raw:?} expected={expected:?} tag={tag}",
            resolver.base
        );
        assert_eq!(tag == 0, expected.is_none());
    }

    #[test]
    fn reference_suffixes_match_direct_resolution() {
        let parent = "../".repeat(PARENTS - 1) + "..";
        let full = "x".repeat(WIDE_TEXT_BYTES);
        let deep = "x://h/".to_owned() + &"f/".repeat(65) + "b?q#f";
        for base in [
            "urn:",
            "urn:base:",
            "urn:ø?q#β",
            "x:.",
            "x:..",
            "v:/",
            "v:/root#f",
            "v://",
            "https://example.org",
            "https://u:p@h:90/a/b?q#f",
            "https://[::1]/a//b/c#j",
            "x://h/./..//z",
            &deep,
        ] {
            let resolver = Resolver::new(base).unwrap();
            for raw in [
                "",
                ".",
                "..",
                "?",
                "#x",
                "?#",
                "../q",
                "a",
                "/a",
                "//h:443/../a",
                "1:a",
                "bad iri",
                "é",
                ":bad",
                "a%2",
                "x:%",
                "a/../..",
                "//",
                "//a:b",
                "urn:x/../a",
                "a//",
                "a/./",
                ".//",
                "..//",
                ".///x",
                "/./..//",
                "x/.././/y",
                "𝄞?\u{e000}",
                &full,
                &parent,
            ] {
                check(&resolver, raw);
            }
            for a in [".", "..", "a", ""] {
                for b in [".", "..", "a", ""] {
                    for c in [".", "..", "a", "", "x:y"] {
                        for d in ["", "/..", "/../", "?x", "#z"] {
                            check(&resolver, &format!("{a}/{b}/{c}{d}"));
                        }
                    }
                }
            }
        }
        assert!(Resolver::new("v:/a/b").is_none());
        assert!(Resolver::new("not a base").is_none());
    }

    #[test]
    fn authority_references_have_pinned_selectors_and_roots() {
        let mut columns = Columns::default();
        for raw in ["//other/a/../b", "//other/b"] {
            columns.push(raw);
        }
        columns.finish();
        let suffix: Fr =
            "1152436068109838902171051970400768214645688603016471742065654086504500393"
                .parse()
                .unwrap();
        for (view, expected) in [
            "5117480294043894779728819668541167098040081847867912842591082742337740433693",
            "16982009474497065640635106644908227516798910474077158152241230588274399182670",
            "1169804049865848740100731745021868531158710765537493089918089702998600257247",
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(columns.roots[view].to_string(), *expected);
            assert_eq!(columns.data[view][..2], [[Fr::from(2), suffix]; 2]);
        }
        assert!(super::super::capacity(u64::from_be_bytes(*b"IRIPATH1")).is_none());
    }

    #[test]
    fn generated_paths_reconstruct_the_signed_suffix() {
        let mut seed = 71_u64;
        let mut choose = |items: &[&str]| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            items[(seed >> 32) as usize % items.len()].to_owned()
        };
        for base in [
            "v:x",
            "v:/x",
            "https://h/a/b",
            "https://h/./b/../c//z?q#old",
            "https://h",
            "x://h/a/b/c/d/e/f/g/h/i/j/",
        ] {
            let resolver = Resolver::new(base).unwrap();
            for _ in 0..1024 {
                let mut raw = choose(&["", ".", "..", "/", "//other/", "urn:", "%2E/", "β/"]);
                for _ in 0..24 {
                    raw += &choose(&["./", "../", "/", "p/", "..", "%2e", "é", "a"]);
                }
                raw += &choose(&["", "..", "./", "?u/../x", "#./x", "%gg", "?β#δ"]);
                check(&resolver, &raw);
            }
        }
    }

    #[test]
    fn each_reference_root_binds_view_length_and_padding() {
        let mut data = Columns::default();
        for s in ["./a", "a", "urn:a", "bad iri"] {
            data.push(s);
        }
        data.finish();
        for i in 0..VIEWS {
            let mut words = vec![Fr::from(DOMAIN), Fr::from(i as u64), Fr::from(4)];
            assert_eq!(data.data[i].len(), ROWS);
            assert!(data.data[i][4..]
                .iter()
                .all(|pair| pair == &[Fr::from(0); 2]));
            words.extend(data.data[i].iter().flatten());
            assert_eq!(hash(&words), data.roots[i]);
            for at in [0, 1, 2, 3, 4, words.len() - 1] {
                words[at] += Fr::from(1);
                assert_ne!(hash(&words), data.roots[i]);
                words[at] -= Fr::from(1);
            }
        }
    }
}
