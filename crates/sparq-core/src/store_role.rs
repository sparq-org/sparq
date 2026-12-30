//! The marker is an inter-build contract. Check it under the directory lock
//! before replay, seeding or replacing any store files, including in mmap-only builds.

use super::{read_store_marker, swap_dir_to_new_base, write_store_marker, Owned};
use std::io;
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Role {
    Root,
    Writer,
    Replica,
    Image,
    Child,
}

impl Role {
    pub(super) fn is_root(self) -> bool {
        self != Self::Child
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Root => "root",
            Self::Writer => "root-writer",
            Self::Replica => "root-replica",
            Self::Image => "root-image",
            Self::Child => "child",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Claim {
    Open,
    OpenOrCreate,
    ReadOnly,
    /// Save, external build or restore. Replace a writer only by staged swap.
    Write,
    #[cfg(feature = "log-shipping")]
    Writer,
    #[cfg(feature = "log-shipping")]
    DisableShipping,
    #[cfg(feature = "log-shipping")]
    Replica,
    #[cfg(feature = "log-shipping")]
    Bootstrap,
    #[cfg(feature = "log-shipping")]
    MarkImage,
    #[cfg(feature = "log-shipping")]
    NewImage,
}

impl Claim {
    pub(super) fn creates(self) -> bool {
        #[cfg(feature = "log-shipping")]
        if matches!(self, Self::Writer | Self::Bootstrap | Self::NewImage) {
            return true;
        }
        matches!(self, Self::Write | Self::OpenOrCreate)
    }

    pub(super) fn check(self, dir: &Path) -> io::Result<Role> {
        // This check precedes the normal scan of store internals. Never follow
        // a link (or open a special file) to decide which role to admit.
        let marker = dir.join(super::STORE_MARKER);
        match std::fs::symlink_metadata(&marker) {
            Ok(meta) if !meta.is_file() => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} is not a regular file", marker.display()),
                ))
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let role = read_store_marker(dir)?.unwrap_or(Role::Root);
        // A named graph's directory that was copied or moved out of its store is an ordinary
        // store. One that is still inside is refused before this check.
        let ordinary = matches!(role, Role::Root | Role::Child);
        let allowed = match self {
            Self::Open | Self::OpenOrCreate => ordinary,
            Self::ReadOnly => ordinary || cfg!(feature = "log-shipping"),
            Self::Write => ordinary || (cfg!(feature = "log-shipping") && role == Role::Writer),
            #[cfg(feature = "log-shipping")]
            Self::Writer | Self::DisableShipping => matches!(role, Role::Root | Role::Writer),
            #[cfg(feature = "log-shipping")]
            Self::Replica | Self::Bootstrap => role == Role::Replica,
            #[cfg(feature = "log-shipping")]
            Self::MarkImage => matches!(role, Role::Writer | Role::Replica),
            #[cfg(feature = "log-shipping")]
            Self::NewImage => role == Role::Image,
        };
        if !allowed {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{} is marked {} and refuses {self:?}",
                    dir.display(),
                    role.name()
                ),
            ));
        }
        Ok(role)
    }
}

impl Owned {
    /// A failed save/build over a writer must preserve its marker, WAL and
    /// position together. Only a successfully staged replacement becomes root.
    /// Keep the existing in-place save path for ordinary directories.
    pub(super) fn replace(self, write: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
        if self.role == Role::Writer {
            swap_dir_to_new_base(&self.dir, Some(self.lock), |dir, _| {
                write_store_marker(dir, Role::Root)?;
                write(dir)
            })
            .map(drop)
            .map_err(io::Error::from)
        } else {
            write(&self.dir)
        }
    }

    pub(super) fn build(
        self,
        write: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<(), String> {
        self.replace(|dir| write(dir).map_err(io::Error::other))
            .map_err(|e| e.to_string())
    }
}
