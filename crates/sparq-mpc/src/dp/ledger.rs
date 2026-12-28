//! The privacy budget of each relying party. See the parent module.

use super::noise::{DpParams, Ratio};
use crate::partial::{HolderId, MpcError};
use std::collections::BTreeMap;

/// What one relying party may spend, and what it has spent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetAccount {
    epsilon_budget: Ratio,
    delta_budget: Ratio,
    epsilon_spent: Ratio,
    delta_spent: Ratio,
    releases: u64,
}

impl BudgetAccount {
    /// The total `(epsilon, delta)` that the account allows.
    pub fn budget(&self) -> (Ratio, Ratio) {
        (self.epsilon_budget, self.delta_budget)
    }

    /// The exact sums of the `(epsilon, delta)` charged so far.
    pub fn spent(&self) -> (Ratio, Ratio) {
        (self.epsilon_spent, self.delta_spent)
    }

    /// The number of releases charged so far, failed ones included.
    pub fn releases(&self) -> u64 {
        self.releases
    }
}

/// One account for each relying party, with exact sums and basic composition.
///
/// The rule "stop when a sum would exceed the budget" also holds when the parameters of a release
/// depend on earlier released sizes. It does not cover parameters that depend on the received
/// rows, because these are exact and the plan is public. Below, a result is a released size. The
/// proof is by induction on the number of releases. Let the budget
/// be `(E, F)`. Let the first release cost `(x, y)` and have the result `o`. Whatever `o` is, the
/// later releases stay within `(E - x, F - y)`. Take a set `S` of sequences of all results, and let
/// `S_o` be the later results that complete `o` to a member of `S`. Then
/// `P[S_o | o] <= min(1, e^(E-x) P'[S_o | o]) + (F - y)`. Now average over `o`. The `min` lies
/// between 0 and 1, so by the guarantee of the first release its average under `P` is at most
/// `e^x` times its average under `P'`, plus `y`. Together, `P[S] <= e^E P'[S] + F`.
///
/// It is not `Clone`, because a copy would allow the same budget to be spent twice. There is no
/// way to refund a charge or to reset an account.
#[derive(Debug, Default)]
pub struct BudgetLedger {
    accounts: BTreeMap<HolderId, BudgetAccount>,
}

impl BudgetLedger {
    /// A ledger without accounts. It refuses every charge until an account is opened.
    pub fn new() -> Self {
        Self::default()
    }

    /// Give `party` a total budget. Refuses a party that already has an account.
    pub fn open_account(
        &mut self,
        party: HolderId,
        epsilon: Ratio,
        delta: Ratio,
    ) -> Result<(), MpcError> {
        if self.accounts.contains_key(&party) {
            return Err(MpcError::Protocol(format!(
                "privacy budget: {party} already has an account"
            )));
        }
        self.accounts.insert(
            party,
            BudgetAccount {
                epsilon_budget: epsilon,
                delta_budget: delta,
                epsilon_spent: Ratio::ZERO,
                delta_spent: Ratio::ZERO,
                releases: 0,
            },
        );
        Ok(())
    }

    /// The account of `party`, if it has one.
    pub fn account(&self, party: &HolderId) -> Option<&BudgetAccount> {
        self.accounts.get(party)
    }

    /// Record one release. Refuses, without recording anything, when there is no account, when a
    /// sum would exceed the budget, or when an exact sum needs more than 128 bits.
    pub(super) fn charge(&mut self, party: &HolderId, params: &DpParams) -> Result<(), MpcError> {
        let account = self
            .accounts
            .get_mut(party)
            .ok_or_else(|| MpcError::Protocol(format!("privacy budget: {party} has no account")))?;
        let epsilon = account.epsilon_spent.checked_add(&params.epsilon());
        let delta = account.delta_spent.checked_add(&params.delta());
        match (epsilon, delta) {
            (Some(epsilon), Some(delta))
                if epsilon <= account.epsilon_budget && delta <= account.delta_budget =>
            {
                account.epsilon_spent = epsilon;
                account.delta_spent = delta;
                account.releases += 1;
                Ok(())
            }
            _ => Err(MpcError::Protocol(format!(
                "privacy budget: {party} has spent epsilon {} of {} and delta {} of {}, so a \
                 release at epsilon {} and delta {} is refused",
                account.epsilon_spent,
                account.epsilon_budget,
                account.delta_spent,
                account.delta_budget,
                params.epsilon(),
                params.delta(),
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ratio(num: u128, den: u128) -> Ratio {
        Ratio::new(num, den).unwrap()
    }

    fn params(epsilon: (u128, u128), delta: (u128, u128)) -> DpParams {
        DpParams::new(ratio(epsilon.0, epsilon.1), ratio(delta.0, delta.1), 1).unwrap()
    }

    #[test]
    fn charges_add_exactly_up_to_the_budget() {
        let (a, b) = (HolderId::new("a"), HolderId::new("b"));
        let mut ledger = BudgetLedger::new();
        for party in [&a, &b] {
            ledger
                .open_account(party.clone(), ratio(3, 10), ratio(1, 100))
                .unwrap();
        }
        // In floating point 0.1 + 0.1 + 0.1 is above 0.3.
        let tenth = params((1, 10), (1, 1000));
        for _ in 0..3 {
            ledger.charge(&a, &tenth).unwrap();
        }
        let full = *ledger.account(&a).unwrap();
        assert_eq!(full.spent(), (ratio(3, 10), ratio(3, 1000)));
        assert_eq!(full.releases(), 3);
        // Delta has room left, but any further epsilon is refused and changes nothing.
        assert!(ledger.charge(&a, &params((1, 1000), (1, 1000))).is_err());
        assert_eq!(ledger.account(&a), Some(&full));
        // The other account is untouched.
        assert_eq!(ledger.account(&b).unwrap().releases(), 0);
        ledger.charge(&b, &tenth).unwrap();
    }

    #[test]
    fn delta_has_its_own_limit() {
        let party = HolderId::new("a");
        let mut ledger = BudgetLedger::new();
        ledger
            .open_account(party.clone(), ratio(100, 1), ratio(1, 1000))
            .unwrap();
        ledger.charge(&party, &params((1, 1), (1, 1500))).unwrap();
        assert!(ledger.charge(&party, &params((1, 1), (1, 1500))).is_err());
        ledger.charge(&party, &params((1, 1), (1, 3000))).unwrap();
    }

    #[test]
    fn unknown_parties_and_second_accounts_are_refused() {
        let party = HolderId::new("a");
        let mut ledger = BudgetLedger::new();
        assert!(ledger.charge(&party, &params((1, 1), (1, 10))).is_err());
        ledger
            .open_account(party.clone(), ratio(1, 1), ratio(1, 10))
            .unwrap();
        ledger.charge(&party, &params((1, 1), (1, 10))).unwrap();
        assert!(ledger
            .open_account(party.clone(), ratio(1, 1), ratio(1, 10))
            .is_err());
        assert_eq!(ledger.account(&party).unwrap().releases(), 1);
    }

    #[test]
    fn a_sum_that_does_not_fit_is_refused() {
        let party = HolderId::new("a");
        let mut ledger = BudgetLedger::new();
        ledger
            .open_account(party.clone(), ratio(100, 1), ratio(1, 2))
            .unwrap();
        // Large denominators without common factors: the third sum needs about 180 bits.
        let mut refused = false;
        for den in [(1u128 << 60) - 1, (1 << 60) + 1, (1 << 59) - 1] {
            let before = *ledger.account(&party).unwrap();
            let charge = ledger.charge(&party, &params((den - 1, den), (1, 100)));
            if charge.is_err() {
                refused = true;
                assert_eq!(ledger.account(&party), Some(&before));
            }
        }
        assert!(refused);
    }
}
