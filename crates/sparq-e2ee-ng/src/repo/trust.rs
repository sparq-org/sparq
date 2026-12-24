//! What a replica must know about a branch before it can judge any commit.

use crate::capability::{Authority, PublicGrant};
use crate::epoch::EpochTransition;
use crate::error::{Error, Result};
use crate::ids::{BranchId, Epoch, RepoId, TopicId};
use crate::sign::{PublicVerifyingKey, PUBLIC_KEY_LEN};
use std::collections::BTreeSet;

/// The trust anchor of one branch, obtained with the first capability for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BranchTrust {
    /// Repository.
    pub repo: RepoId,
    /// Branch.
    pub branch: BranchId,
    /// The key that signs grants and epoch transitions.
    pub admin: PublicVerifyingKey,
}

impl BranchTrust {
    /// Check that the admin granted something on this branch that is usable in
    /// `epoch`, whose topic is `topic`: the grant's structure and signature, its
    /// repository and branch set, [`PublicGrant::check_epoch`], and its topic if
    /// it is scoped to exactly this epoch.
    ///
    /// The grant's validity window is **not** checked. It is wall-clock time, so
    /// replicas would answer differently; whoever holds the grant or admits it
    /// online (the broker) must check it.
    pub fn check_grant(&self, grant: &PublicGrant, epoch: Epoch, topic: TopicId) -> Result<()> {
        let granted_topic = self.granted_topic(grant)?;
        grant.check_epoch(epoch)?;
        if grant.epoch == epoch && granted_topic != topic {
            return Err(Error::Schema("grant names another topic for this epoch"));
        }
        Ok(())
    }

    /// The topic of this branch in an authentic grant, for the grant's epoch.
    pub(super) fn granted_topic(&self, grant: &PublicGrant) -> Result<TopicId> {
        grant.validate_structure()?;
        grant.verify(&self.admin)?;
        if grant.repo != self.repo {
            return Err(Error::Schema("grant is for another repository"));
        }
        let scope = grant.branch_scope();
        let entry = scope.iter().find(|e| e.branch == self.branch);
        Ok(entry.ok_or(Error::Schema("grant does not cover this branch"))?.topic)
    }
}

/// Who may publish in one epoch, and on which topic.
///
/// The set is fixed for the whole epoch: to add a publisher, start another epoch.
/// For epoch 0 it comes from the admin, over a channel no relay controls, and
/// must be the same for all members, or they accept different commits. For every
/// later epoch it is what the transition says; earlier grants add nothing to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpochAuthority {
    /// The epoch.
    pub epoch: Epoch,
    /// Its topic.
    pub topic: TopicId,
    /// The publishers' Ed25519 public keys.
    pub publishers: BTreeSet<[u8; PUBLIC_KEY_LEN]>,
}

impl EpochAuthority {
    /// The publishers that `grants` name, each checked with
    /// [`BranchTrust::check_grant`] and required to carry publish authority.
    ///
    /// `grants` must be the grants of **all** publishers of the epoch. A grant
    /// speaks only for itself, so this cannot be checked here: with one missing,
    /// this replica rejects that publisher's commits and everything built on
    /// them, for good.
    pub fn from_grants(
        trust: &BranchTrust,
        epoch: Epoch,
        topic: TopicId,
        grants: &[PublicGrant],
    ) -> Result<Self> {
        let mut publishers = BTreeSet::new();
        for grant in grants {
            trust.check_grant(grant, epoch, topic)?;
            match grant.publisher_pub {
                Some(key) if grant.authority.contains(&Authority::Publish) => publishers.insert(key),
                _ => return Err(Error::Separation("grant carries no publish authority")),
            };
        }
        Ok(EpochAuthority { epoch, topic, publishers })
    }
}

impl From<&EpochTransition> for EpochAuthority {
    /// The authority a transition establishes. Verify the transition first.
    fn from(t: &EpochTransition) -> Self {
        EpochAuthority {
            epoch: t.new_epoch,
            topic: t.new_topic,
            publishers: t.new_publishers.iter().copied().collect(),
        }
    }
}
