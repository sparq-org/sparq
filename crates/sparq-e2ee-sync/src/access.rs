//! What a member of a branch gets for one epoch.

use sparq_e2ee_ng::broker_protocol::AdmissionGrant;
use sparq_e2ee_ng::capability::{Capability, PublicGrant};
use sparq_e2ee_ng::ids::Secret32;
use sparq_e2ee_ng::sign::SecretSigningKey;
use sparq_e2ee_ng::Result;

/// A capability for one epoch and, for a publisher, the grant that makes the
/// broker accept its uploads.
///
/// The capability holds secrets. It travels wrapped to its recipient
/// ([`wrap_capability`](sparq_e2ee_ng::capability::wrap_capability)). A client
/// never writes it to its store, so keep it where you keep other keys.
#[derive(Debug)]
pub struct Access {
    /// The capability.
    pub capability: Capability,
    /// For [`Capability`]s that can publish. Without it a client can write, but a
    /// broker takes nothing from it.
    pub admission: Option<AdmissionGrant>,
}

impl Access {
    /// Issue access to one branch in one epoch, as the admin. `grant` comes from
    /// [`base_grant`](sparq_e2ee_ng::capability::base_grant); `publisher` is for a
    /// member that may write.
    pub fn issue(
        admin: &SecretSigningKey,
        grant: PublicGrant,
        k_read: Secret32,
        publisher: Option<&SecretSigningKey>,
    ) -> Result<Self> {
        let mut capability = match publisher {
            Some(key) => Capability::new_write(grant, k_read, key)?,
            None => Capability::new_read(grant, k_read)?,
        };
        capability.grant.sign(admin);
        let grant = &capability.grant;
        let admission = publisher
            .map(|key| {
                let (topic, epoch) = (grant.topic, grant.epoch);
                AdmissionGrant::sign(admin, topic, epoch, Some(&key.public()), grant.validity)
            })
            .transpose()?;
        Ok(Access {
            capability,
            admission,
        })
    }

    /// Admin authority over the branch, for the admin's own client.
    pub fn admin(admin: &SecretSigningKey, grant: PublicGrant) -> Result<Self> {
        let mut capability = Capability::new_admin(grant, admin)?;
        capability.grant.sign(admin);
        Ok(Access {
            capability,
            admission: None,
        })
    }
}
