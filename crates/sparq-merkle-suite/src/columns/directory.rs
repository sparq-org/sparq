//! Optional sorted access to complete subject or predicate groups.
//! The issuer attests disjoint adjacent intervals covering the entire
//! identifier space. A predecessor leaf also proves an empty lookup.
use super::{Error, Fr, INVALID};
use sparq_zk::poseidon2::hash;
use std::collections::BTreeMap;

pub const GROUP: usize = 8;
pub const DEPTH: usize = 9;
pub const LEAF: u64 = u64::from_be_bytes(*b"EXACTLP1");
pub const NODE: u64 = u64::from_be_bytes(*b"EXACTND1");
pub type Row = [Fr; 6];

#[derive(Clone, Default)]
pub struct Directory {
    pub root: Fr,
    groups: BTreeMap<Fr, (usize, Vec<Row>)>,
    levels: Vec<Vec<Fr>>,
}
/// Private authentication data. Never include the interval, adjacent
/// values, path or index in the presentation.
#[derive(Clone)]
pub struct Window {
    pub lower: Fr,
    pub upper: Fr,
    pub rows: Vec<Row>,
    pub path: [(Fr, bool); DEPTH],
}
fn end() -> Fr {
    Fr::from(1u128 << 125) * Fr::from(1u128 << 124)
}
impl Directory {
    pub(super) fn build(
        group_by: usize,
        rows: &[Row],
        skip: &[Fr],
        registry: bool,
    ) -> Result<Self, Error> {
        let mut groups = BTreeMap::new();
        groups.insert(Fr::from(0), (0, vec![]));
        for row in rows {
            let key = if group_by == 0 { row[0] } else { row[2] };
            if skip.contains(&key) {
                continue;
            }
            let (_, group) = groups.entry(key).or_default();
            if group.len() == GROUP || key == Fr::from(0) || key >= end() {
                return Err(INVALID);
            }
            group.push(*row);
        }
        let mut leaves = vec![Fr::from(0); 1 << DEPTH];
        let mut upper = end();
        for (i, (&lower, (index, group))) in groups.iter_mut().enumerate().rev() {
            *index = i;
            let mut words = vec![
                Fr::from(LEAF),
                Fr::from(group_by as u64),
                Fr::from(group.len() as u64),
                lower,
                upper,
            ];
            let width = if registry {
                words.extend(group.iter().flat_map(|row| super::registry::row(0, row)));
                super::registry::row(0, &Row::default()).len()
            } else {
                words.extend(group.iter().flatten());
                Row::default().len()
            };
            words.resize(5 + GROUP * width, Fr::from(0));
            leaves[i] = hash(&words);
            upper = lower;
        }
        let mut levels = vec![leaves];
        for i in 0..DEPTH {
            levels.push(
                levels[i]
                    .chunks_exact(2)
                    .map(|pair| hash(&[Fr::from(NODE), pair[0], pair[1]]))
                    .collect(),
            );
        }
        Ok(Self {
            root: levels[DEPTH][0],
            groups,
            levels,
        })
    }
    pub fn lookup(&self, key: Fr) -> Window {
        let mut out = Window {
            lower: Fr::from(0),
            upper: end(),
            rows: vec![],
            path: Default::default(),
        };
        if let Some((&lower, (position, rows))) = self.groups.range(..=key).next_back() {
            out.lower = lower;
            out.rows = rows.clone();
            if let Some((upper, _)) = self
                .groups
                .range((std::ops::Bound::Excluded(lower), std::ops::Bound::Unbounded))
                .next()
            {
                out.upper = *upper;
            }
            for (level, branch) in out.path.iter_mut().enumerate() {
                let i = *position >> level;
                *branch = (self.levels[level][i ^ 1], i & 1 == 1);
            }
        }
        out
    }
}
