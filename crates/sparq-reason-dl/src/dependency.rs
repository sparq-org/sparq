//! Choice dependencies shared by the ALCH tableau and the OWL 2 DL hypertableau.

use std::rc::Rc;

/// The branch points a fact depends on, sorted ascending.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Dep<L>(Option<Rc<[L]>>);

impl<L: Copy + Ord> Dep<L> {
    pub(crate) fn from_sorted(items: Vec<L>) -> Self {
        debug_assert!(items.windows(2).all(|w| w[0] < w[1]));
        Dep((!items.is_empty()).then(|| Rc::from(items)))
    }

    pub(crate) fn single(b: L) -> Self {
        Dep(Some(Rc::from(vec![b])))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    pub(crate) fn items(&self) -> &[L] {
        self.0.as_deref().unwrap_or(&[])
    }

    pub(crate) fn contains(&self, b: L) -> bool {
        self.items().binary_search(&b).is_ok()
    }

    pub(crate) fn union(&self, other: &Self) -> Self {
        match (&self.0, &other.0) {
            (None, _) => other.clone(),
            (_, None) => self.clone(),
            (Some(a), Some(b)) if Rc::ptr_eq(a, b) => self.clone(),
            (Some(a), Some(b)) => {
                let mut out = Vec::with_capacity(a.len() + b.len());
                let (mut i, mut j) = (0, 0);
                while i < a.len() || j < b.len() {
                    let next = match (a.get(i), b.get(j)) {
                        (Some(&x), Some(&y)) if x == y => {
                            i += 1;
                            j += 1;
                            x
                        }
                        (Some(&x), Some(&y)) if x < y => {
                            i += 1;
                            x
                        }
                        (Some(_), Some(&y)) => {
                            j += 1;
                            y
                        }
                        (Some(&x), None) => {
                            i += 1;
                            x
                        }
                        (None, Some(&y)) => {
                            j += 1;
                            y
                        }
                        (None, None) => unreachable!(),
                    };
                    out.push(next);
                }
                Dep(Some(Rc::from(out)))
            }
        }
    }

    pub(crate) fn without(&self, b: L) -> Self {
        let rest: Vec<L> = self.items().iter().copied().filter(|&x| x != b).collect();
        Self::from_sorted(rest)
    }
}
