//! Prove that the public key lies in this signed predecessor interval.
//! The ordinary scan still tests every row against its original atoms.
use super::*;
use sparq_merkle_suite::columns::directory::{Window, LEAF, NODE};

pub(super) fn authenticate(
    cs: &Cs,
    root: &Wire,
    live: &Bit,
    which: usize,
    w: &Window,
    key: &Wire,
    mut words: Vec<Wire>,
) -> Result<()> {
    let lo = alloc(cs, w.lower)?;
    let hi = alloc(cs, w.upper)?;
    order::before(key, &lo)?.conditional_enforce_equal(&Bit::FALSE, live)?;
    order::before(key, &hi)?.conditional_enforce_equal(&Bit::TRUE, live)?;
    if !cs.is_none() {
        words[0] = constant(LEAF);
        words[1] = constant(which as u64);
        words.splice(3..3, [lo, hi]);
        let mut value = sponge(&words)?;
        for (other, right) in w.path {
            let sibling = alloc(cs, other)?;
            let side = Bit::new_witness(cs.clone(), || Ok(right))?;
            let a = side.select(&sibling, &value)?;
            let b = side.select(&value, &sibling)?;
            value = sponge(&[constant(NODE), a, b])?;
        }
        value.conditional_enforce_equal(root, live)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_relations::gr1cs::ConstraintSystem;
    use sparq_merkle_suite::columns::directory::{DEPTH, GROUP};
    use sparq_zk::poseidon2::hash;
    #[test]
    fn interval_and_branch_are_bound() {
        let (lo, hi) = (Fr::from(2), Fr::from(7));
        let mut w = Window {
            lower: lo,
            upper: hi,
            rows: vec![],
            path: [(Fr::from(11), false); DEPTH],
        };
        let mut input = vec![Fr::from(LEAF), Fr::from(0), Fr::from(0), lo, hi];
        input.resize(5 + GROUP * 6, Fr::from(0));
        let mut root = hash(&input);
        for (sibling, _) in w.path {
            root = hash(&[Fr::from(NODE), root, sibling]);
        }
        let valid = |w: &Window, k: u64, which, edit| {
            let cs = ConstraintSystem::new_ref();
            let mut data = vec![constant(0); 3 + GROUP * 6];
            data[3] = alloc(&cs, Fr::from(edit as u64)).unwrap();
            let key = alloc(&cs, Fr::from(k)).unwrap();
            authenticate(&cs, &Wire::Constant(root), &Bit::TRUE, which, w, &key, data).is_ok()
                && cs.is_satisfied().unwrap_or(false)
        };
        assert!(valid(&w, 2, 0, false));
        assert!(valid(&w, 6, 0, false));
        assert!(!valid(&w, 1, 0, false));
        assert!(!valid(&w, 7, 0, false));
        assert!(!valid(&w, 3, 1, false));
        assert!(!valid(&w, 3, 0, true));
        for i in 0..DEPTH {
            w.path[i].1 = true;
            assert!(!valid(&w, 3, 0, false));
            w.path[i].1 = false;
            w.path[i].0 += Fr::from(1);
            assert!(!valid(&w, 3, 0, false));
            w.path[i].0 -= Fr::from(1);
        }
        w.lower += Fr::from(1);
        assert!(!valid(&w, 3, 0, false));
        w.lower = lo;
        w.upper += Fr::from(1);
        assert!(!valid(&w, 3, 0, false));
    }
}
