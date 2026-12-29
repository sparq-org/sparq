//! What a holder proves about its input to a run of `sparq_mpc::three_party`.
//!
//! In such a run each holder evaluates a SELECT query for each input table on its own graphs, encodes
//! the rows, and commits to each of the three parts of each shared table. The commitments alone say
//! nothing about where the rows came from. [`evaluate`] checks, for all tables of one holder:
//!
//! 1. The holder has credentials that are signed by keys the verifier listed, and no two documents are the same.
//! 2. The rows of each table's query on the graphs of these credentials keep to the public limits.
//! 3. The parts encode exactly these rows, including the effect of a register used locally.
//! 4. The commitments open to the three parts.
//!
//! The rows, credentials, parts and fact placement stay private. The [`Journal`] includes the
//! commitments, the verifier's [`Statement`], the request digest and a salted credential commitment.
//!
//! The request has one query, a union that returns the rows of every table with the number of their
//! table in the first column. The dataset of the credential relation also has a graph that names the
//! issuers. It is no credential, so the query leaves it out.
//!
//! The encoding is the relation `Enc` in `research/mpc-three-party-engine.md` for plan digest
//! `/6`. It covers one join with the columns layout, so a holder shares one fact table.
//!
//! # Not established
//!
//! A holder can leave credentials out, and can choose them after it learns the run identifier. A fact
//! that is in two credentials counts twice, also when one holder has both. The status and the validity
//! period of a credential are not checked, and neither is who presents it. The computing parties can
//! still compute a wrong answer from correct inputs.

mod encoding;

pub use encoding::{Opening, Own, Shape, check as check_openings, check_sizes};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sparq_proved_evaluator_model::authenticated_rdf as auth;
use sparq_proved_evaluator_model::v3::CanonicalResult;
use std::fmt;

/// Version of the witness and the journal.
pub const VERSION: u32 = 1;
/// The largest witness that the guest reads.
pub const MAX_WITNESS_BYTES: usize = auth::MAX_WITNESS_BYTES + encoding::MAX_TABLE_BYTES;

/// Why a witness is not accepted. The reason stays with the holder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rejected(pub &'static str);

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Rejected {}

/// The public part. The verifier builds it from the plan of the run, never from what a holder sends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Statement {
    /// The digest of the plan, `Plan::digest`.
    pub plan: [u64; 4],
    /// The run identifier.
    pub run: [u8; 32],
    /// The number of the holder.
    pub holder: u32,
    /// The query that returns the rows of all tables. The request has to have the same.
    pub query: String,
    /// All the holder's tables in plan order, including a register used only locally.
    pub tables: Vec<Table>,
}

/// One input table of a holder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    /// The number of the join for a register table, or the number of joins for the fact table.
    pub number: u32,
    /// The sizes and limits of the table, and what the columns of the query are for.
    pub shape: Shape,
}

/// The private input of the proof, with the request and the statement.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Witness {
    /// The request that names the accepted issuers. Its query returns the rows of all tables.
    pub credentials: auth::Witness,
    pub statement: Statement,
    /// One per shared table in statement order, skipping `OwnRegister`.
    pub openings: Vec<Opening>,
}

/// The public output.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Journal {
    pub version: u32,
    /// `auth::request_digest` of the request.
    pub request: [u8; 32],
    pub statement: Statement,
    /// Three commitments per shared table in statement order, skipping `OwnRegister`.
    pub commitments: Vec<[[u64; 4]; 3]>,
    /// Commits to the credentials, with a salt.
    pub credentials: [u8; 32],
}

/// SHA-256 of a byte string.
pub type Sha256Fn = fn(&[u8]) -> [u8; 32];

/// Checks the relation and returns what may be published.
///
/// # Errors
/// Rejects credentials that the request does not accept, rows outside the limits, and parts that do
/// not encode the rows.
pub fn evaluate(witness: &Witness) -> Result<Journal, Rejected> {
    evaluate_with(witness, |bytes| Sha256::digest(bytes).into())
}

/// [`evaluate`] with another implementation of SHA-256 for the commitments, which are most of the
/// work. The guest passes the one that its machine has built in.
///
/// # Errors
/// Those of [`evaluate`].
pub fn evaluate_with(witness: &Witness, sha256: Sha256Fn) -> Result<Journal, Rejected> {
    check_request(&witness.credentials.request, &witness.statement)?;
    let inner = auth::evaluate(&witness.credentials)
        .map_err(|_| Rejected("the credentials or the query are not accepted"))?;
    let CanonicalResult::Select { rows, .. } = &inner.result else {
        return Err(Rejected("the query of the tables is a SELECT query"));
    };
    let commitments = encoding::check(&witness.statement, rows, &witness.openings, sha256)?;
    Ok(Journal {
        version: VERSION,
        request: inner.request_digest,
        statement: witness.statement.clone(),
        commitments,
        credentials: inner.dataset_commitment,
    })
}

/// Checks what a proof has shown against what the verifier expects. Call this after the proof itself.
/// `commitments` are all those that the computing parties agreed on for this holder, in their order.
///
/// # Errors
/// Rejects a journal about another request, run, holder, list of tables or commitment.
pub fn check_journal(
    journal: &Journal,
    request: &auth::Request,
    statement: &Statement,
    commitments: &[[[u64; 4]; 3]],
) -> Result<(), Rejected> {
    check_request(request, statement)?;
    let digest =
        auth::request_digest(request).map_err(|_| Rejected("the expected request is not valid"))?;
    if journal.version != VERSION
        || journal.request != digest
        || journal.statement != *statement
        || journal.commitments != *commitments
    {
        return Err(Rejected("the proof is about something else"));
    }
    Ok(())
}

fn check_request(request: &auth::Request, statement: &Statement) -> Result<(), Rejected> {
    if request.query != statement.query {
        return Err(Rejected("the request has another query than the statement"));
    }
    if request.policy.signature_mode != auth::SignatureMode::Hidden {
        return Err(Rejected("signatures have to stay hidden"));
    }
    if request.policy.mapping != auth::Mapping::VerifiedIssuerGraphs {
        return Err(Rejected("each credential needs its own graph"));
    }
    Ok(())
}
