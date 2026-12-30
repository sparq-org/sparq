//! A branch and its members.
#![allow(dead_code)] // each test file uses a part of this

use sparq_e2ee_ng::capability::Validity;
use sparq_e2ee_sync::{BranchKeys, Client, Invitation, MemoryStore, Settings, Store};
use sparq_engine::QueryBudget;
use std::path::Path;

pub const TOKEN: &str = "0123456789abcdef0123456789abcdef";

/// Good for as long as anybody may run these tests.
pub const VALIDITY: Validity = Validity {
    not_before: 0,
    not_after: 1 << 40,
};

pub fn keys() -> BranchKeys {
    BranchKeys::generate(["alice"], VALIDITY).unwrap()
}

pub fn member(invitation: &Invitation) -> Client<MemoryStore> {
    let branch = invitation.branch.clone();
    Client::open(
        MemoryStore::default(),
        branch,
        &invitation.access,
        Settings::default(),
    )
    .unwrap()
}

pub fn update<S: Store>(client: &mut Client<S>, update: &str) {
    let done = client.update(update, &QueryBudget::unlimited()).unwrap();
    assert!(done.is_some(), "changed nothing");
}

/// Put an invitation into a directory as an administrator should.
pub fn invite(dir: &Path, name: &str, invitation: &Invitation) {
    let hidden = dir.join(format!(".{name}"));
    std::fs::write(&hidden, invitation.encode()).unwrap();
    std::fs::rename(hidden, dir.join(name)).unwrap();
}
