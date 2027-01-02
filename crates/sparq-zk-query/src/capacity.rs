//! Public request bounds determine buckets; private cardinalities never select a key.

use crate::{plan::Plan, Error};
use std::{collections::BTreeSet, sync::OnceLock};

/// Holder-approved plan hashes and their public `rows_per_table` limits.
/// Each plan hash binds the ordered table buckets. An empty policy refuses all plans.
#[derive(Clone, Debug, Default)]
pub struct BucketPolicy {
    allowed: BTreeSet<([u8; 32], u32)>,
}

impl BucketPolicy {
    /// The row policies published in the Node package's pinned catalogue.
    pub fn catalogue() -> Result<&'static Self, Error> {
        static POLICY: OnceLock<Result<BucketPolicy, Error>> = OnceLock::new();
        POLICY
            .get_or_init(|| {
                let invalid = || Error::Infrastructure("invalid row bucket catalogue".into());
                let catalogue: serde_json::Value = serde_json::from_str(include_str!(
                    "../../../js/zk-query/assets/catalogue.json"
                ))
                .map_err(|_| invalid())?;
                let entries = catalogue["entries"].as_array().ok_or_else(invalid)?;
                let allowed = entries
                    .iter()
                    .map(|entry| {
                        let hash = entry["planHash"].as_str().ok_or_else(invalid)?;
                        let hash = blake3::Hash::from_hex(hash).map_err(|_| invalid())?;
                        let limit = entry["example"]["bounds"]["rowsPerTable"]
                            .as_u64()
                            .and_then(|n| u32::try_from(n).ok())
                            .ok_or_else(invalid)?;
                        Ok((*hash.as_bytes(), limit))
                    })
                    .collect::<Result<_, Error>>()?;
                Ok(Self { allowed })
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Approve a plan selected independently by the holder, including its exact row limit.
    pub fn allow_plan(&mut self, plan: &Plan) {
        self.allowed
            .insert((plan.hash(), plan.bounds().rows_per_table));
    }

    /// Check the request's reconstructed plan before accessing private inputs.
    pub fn check(&self, plan: &Plan) -> Result<(), Error> {
        if self
            .allowed
            .contains(&(plan.hash(), plan.bounds().rows_per_table))
        {
            Ok(())
        } else {
            Err(Error::RowBucketsNotAllowed)
        }
    }
}

/// Verifier-selected opening bounds, compiled into the query program.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OpeningProfile {
    #[default]
    Solid,
    LongObjects,
    Extended,
    /// Resource, object and datatype IRIs use up to 256 bytes, language tags up to 128.
    Wide,
    /// Indexed suite. Selector and value reads use the full object backing. Presence admits
    /// true positive ASK only.
    Indexed {
        run: u32,
        presence: bool,
    },
    EcdsaRdfc2019(EcdsaBounds),
}

/// Exact byte capacities per credential, including the final line feeds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EcdsaBounds {
    pub document_bytes: u32,
    pub config_bytes: u32,
}

impl EcdsaBounds {
    pub(crate) fn check(self, document: usize, config: usize) -> Result<(), Error> {
        if !(1..=16384).contains(&self.document_bytes) || document > self.document_bytes as usize {
            return Err(Error::Capacity("ecdsa-rdfc-2019 document bytes".into()));
        }
        if !(1..=1024).contains(&self.config_bytes) || config > self.config_bytes as usize {
            return Err(Error::Capacity("ecdsa-rdfc-2019 config bytes".into()));
        }
        Ok(())
    }
}

/// Lexical backing limits for one opening profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpeningLimits {
    pub resource: u32,
    pub object: u32,
    pub scalar: u32,
    pub datatype: u32,
    pub language: u32,
    pub created: u32,
    pub method: u32,
}

impl OpeningProfile {
    pub const fn suite(self) -> &'static str {
        match self {
            Self::Indexed { .. } => crate::request::INDEXED_SUITE,
            Self::EcdsaRdfc2019(_) => crate::request::ECDSA_SUITE,
            _ => crate::request::SUITE,
        }
    }
    pub const fn ecdsa_bounds(self) -> Option<EcdsaBounds> {
        match self {
            Self::EcdsaRdfc2019(bounds) => Some(bounds),
            _ => None,
        }
    }
    pub const fn name(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::LongObjects => "long-objects",
            Self::Extended => "extended",
            Self::Wide => "wide",
            Self::Indexed {
                presence: false, ..
            } => "indexed",
            Self::Indexed { presence: true, .. } => "indexed-presence",
            Self::EcdsaRdfc2019(_) => "ecdsa-rdfc-2019",
        }
    }
    pub const fn limits(self) -> OpeningLimits {
        let (resource, object, method) = match self {
            Self::Solid | Self::Indexed { .. } => (64, 65, 32),
            Self::LongObjects => (64, 137, 32),
            Self::Extended => (128, 160, 128),
            Self::Wide => (256, 256, 128),
            Self::EcdsaRdfc2019(_) => (64, 65, 128),
        };
        let (datatype, language) = match self {
            Self::Wide => (256, 128),
            Self::EcdsaRdfc2019(_) => (53, 16),
            _ => (
                crate::credential::DATATYPE_CAPACITY as u32,
                crate::credential::LANGUAGE_CAPACITY as u32,
            ),
        };
        OpeningLimits {
            resource,
            object,
            scalar: if matches!(self, Self::Indexed { .. }) {
                object
            } else {
                32
            },
            datatype,
            language,
            created: 32,
            method,
        }
    }
}

/// Request limits. They apply before rounding to a compiled capacity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub credentials: u32,
    pub quads_per_credential: u32,
    pub rows_per_table: u32,
}

/// Compiled capacities, revealed by the verification key and method parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capacity {
    pub credentials: u32,
    pub quads_per_credential: u32,
    pub rows_per_table: u32,
}

/// Maximum number of credential slots supported by the query method.
pub const MAX_CREDENTIALS: u32 = 4;
pub(crate) const MAX_QUADS: u32 = 256;
pub(crate) const MAX_ROWS: u32 = 64;

fn bucket(value: u32, choices: &[u32], name: &str) -> Result<u32, Error> {
    choices
        .iter()
        .copied()
        .find(|&n| value > 0 && value <= n)
        .ok_or_else(|| Error::Capacity(name.into()))
}

pub(crate) fn row_bucket(rows: u32) -> Result<u32, Error> {
    bucket(rows, &[2, 4, 8, 16, 32, MAX_ROWS], "rows per table")
}

impl Bounds {
    /// Choose the smallest bucket admitting each public request bound.
    pub fn capacity(self) -> Result<Capacity, Error> {
        Ok(Capacity {
            credentials: bucket(self.credentials, &[1, 2, MAX_CREDENTIALS], "credentials")?,
            quads_per_credential: bucket(
                self.quads_per_credential,
                &[4, 8, 16, 32, 64, 128, MAX_QUADS],
                "quads per credential",
            )?,
            rows_per_table: row_bucket(self.rows_per_table)?,
        })
    }

    /// Check private counts against the request, without changing its bucket.
    pub fn check_credentials(self, quad_counts: &[usize]) -> Result<(), Error> {
        self.capacity()?;
        if quad_counts.len() > self.credentials as usize
            || quad_counts
                .iter()
                .any(|&n| n > self.quads_per_credential as usize)
        {
            return Err(Error::Capacity("credential dataset".into()));
        }
        Ok(())
    }
}
