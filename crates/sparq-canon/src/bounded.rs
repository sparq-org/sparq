// Bound input/output before RDFC and meter its HNDQ calls and permutations.
use crate::rdfc::NQuadsSerialization;
use crate::{CanonError, Digest};
use oxrdf::{GraphName, NamedOrBlankNode, Quad, Term};
use oxttl::NQuadsParser;
#[cfg(target_os = "zkvm")]
use std::collections::{BTreeMap as WorkMap, BTreeSet as WorkSet};
#[cfg(not(target_os = "zkvm"))]
use std::collections::{HashMap as WorkMap, HashSet as WorkSet};
use std::{collections::HashMap, fmt::Write};

/// Explicit resource limits for the standard RDFC-1.0 entry points.
///
/// The permutation limit counts candidates across all HNDQ calls.
/// The input byte limit applies to the serialized quads and to any original text.
/// Before deduplication, the output check adds an allowance per blank-node occurrence.
/// Even label issuance can fail this check. Canonicalization also checks the final length.
/// These limits do not bound elapsed time or memory.
#[derive(Clone, Copy, Debug)]
pub struct CanonicalizationLimits {
    pub max_quads: usize,
    pub max_input_bytes: usize,
    pub max_output_bytes: usize,
    /// Passed explicitly to the vendored RDFC total HNDQ-call counter.
    pub max_hndq_calls: usize,
    /// Maximum total permutation-loop iterations across all HNDQ calls.
    pub max_permutation_steps: usize,
}

/// Canonicalizes RDF 1.1 N-Quads using SHA-256 and RDFC-1.0 Appendix A
/// serialization in both blank-node hashing and output.
///
/// # Errors
/// Rejects malformed N-Quads, RDF 1.2 terms and excessive input, output or work.
/// The input quad limit counts parser results before RDF set deduplication.
pub fn canonicalize_nquads_bounded(
    input: &str,
    limits: &CanonicalizationLimits,
) -> Result<String, CanonError> {
    if input.len() > limits.max_input_bytes {
        return Err(capacity("canonical input byte capacity"));
    }
    crate::check_nesting(input)?;
    let mut quads = Vec::new();
    for quad in NQuadsParser::new().for_slice(input.as_bytes()) {
        if quads.len() == limits.max_quads {
            return Err(capacity("canonical input quad capacity"));
        }
        quads.push(quad.map_err(|error| CanonError::Bridge(error.to_string()))?);
    }
    canonicalize_bounded::<sha2::Sha256>(&quads, limits, NQuadsSerialization::AppendixA)
}

/// Canonicalizes an RDF 1.1 dataset with legacy escaping and explicit limits.
///
/// # Errors
/// Rejects RDF 1.2 terms, excessive input/output/work and library failures.
pub fn canonicalize_quads_bounded_with<D: Digest>(
    dataset: &[Quad],
    limits: &CanonicalizationLimits,
) -> Result<String, CanonError> {
    canonicalize_bounded::<D>(dataset, limits, NQuadsSerialization::Legacy)
}

fn options(
    limits: &CanonicalizationLimits,
    serialization: NQuadsSerialization,
) -> crate::rdfc::CanonicalizationOptions {
    crate::rdfc::CanonicalizationOptions {
        hndq_call_limit: Some(limits.max_hndq_calls),
        permutation_limit: Some(limits.max_permutation_steps),
        serialization,
    }
}

fn canonicalize_bounded<D: Digest>(
    dataset: &[Quad],
    limits: &CanonicalizationLimits,
    serialization: NQuadsSerialization,
) -> Result<String, CanonError> {
    let quads = prepare(dataset, limits)?;
    let result = crate::rdfc::canonicalize_quads_with::<D>(&quads, &options(limits, serialization))
        .map_err(|error| CanonError::Canonicalization(error.to_string()))?;
    if result.len() > limits.max_output_bytes {
        return Err(capacity("canonical output capacity"));
    }
    Ok(result)
}

/// Issues RDFC-1.0 blank-node labels under the same limits as canonical output.
///
/// # Errors
/// Rejects RDF 1.2 terms, excessive input/output/work and library failures.
pub fn issue_quads_bounded_with<D: Digest>(
    dataset: &[Quad],
    limits: &CanonicalizationLimits,
) -> Result<HashMap<String, String>, CanonError> {
    issue_bounded_map::<D>(dataset, limits, NQuadsSerialization::Legacy)
}

/// Issues labels using the same Appendix A hashes and work limits as
/// [`canonicalize_quads_appendix_a_with`] with explicit limits.
///
/// # Errors
/// Rejects RDF 1.2 terms, excessive input, estimated output or work, and library failures.
pub fn issue_quads_appendix_a_bounded_with<D: Digest>(
    dataset: &[Quad],
    limits: &CanonicalizationLimits,
) -> Result<HashMap<String, String>, CanonError> {
    issue_bounded_map::<D>(dataset, limits, NQuadsSerialization::AppendixA)
}

fn issue_bounded_map<D: Digest>(
    dataset: &[Quad],
    limits: &CanonicalizationLimits,
    serialization: NQuadsSerialization,
) -> Result<HashMap<String, String>, CanonError> {
    let issued = issue_bounded::<D>(dataset, limits, serialization)?;
    #[cfg(target_os = "zkvm")]
    let issued = issued.into_iter().collect();
    Ok(issued)
}

/// Issues bounded RDFC-1.0 labels into an ordered map.
///
/// This has the same labels and limits as [`issue_quads_bounded_with`]. On the
/// zkVM target it avoids constructing a randomly seeded return map.
///
/// # Errors
/// Rejects RDF 1.2 terms, excessive input/output/work and library failures.
pub fn issue_quads_bounded_ordered_with<D: Digest>(
    dataset: &[Quad],
    limits: &CanonicalizationLimits,
) -> Result<std::collections::BTreeMap<String, String>, CanonError> {
    let issued = issue_bounded::<D>(dataset, limits, NQuadsSerialization::Legacy)?;
    #[cfg(not(target_os = "zkvm"))]
    let issued = issued.into_iter().collect();
    Ok(issued)
}

fn issue_bounded<D: Digest>(
    dataset: &[Quad],
    limits: &CanonicalizationLimits,
    serialization: NQuadsSerialization,
) -> Result<WorkMap<String, String>, CanonError> {
    let quads = prepare(dataset, limits)?;
    crate::rdfc::issue_quads_with::<D>(&quads, &options(limits, serialization))
        .map_err(|error| CanonError::Canonicalization(error.to_string()))
}

fn capacity(message: &str) -> CanonError {
    CanonError::Canonicalization(message.into())
}

struct Document {
    text: String,
    limit: usize,
}

impl std::fmt::Write for Document {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        if text.len() > self.limit.saturating_sub(self.text.len()) {
            return Err(std::fmt::Error);
        }
        self.text.push_str(text);
        Ok(())
    }
}

fn prepare(
    dataset: &[Quad],
    limits: &CanonicalizationLimits,
) -> Result<Vec<oxrdf02::Quad>, CanonError> {
    if dataset.len() > limits.max_quads {
        return Err(capacity("canonical input quad capacity"));
    }
    let mut document = Document {
        text: String::new(),
        limit: limits.max_input_bytes,
    };
    let mut related: WorkSet<&str> = WorkSet::new();
    let mut occurrences = 0_usize;
    for quad in dataset {
        if matches!(quad.object, Term::Triple(_)) {
            return Err(CanonError::TripleTerm);
        }
        let nodes = [
            match &quad.subject {
                NamedOrBlankNode::BlankNode(node) => Some(node.as_str()),
                _ => None,
            },
            match &quad.object {
                Term::BlankNode(node) => Some(node.as_str()),
                _ => None,
            },
            match &quad.graph_name {
                GraphName::BlankNode(node) => Some(node.as_str()),
                _ => None,
            },
        ];
        // Keep the occurrence count for the canonical-label output allowance.
        for node in nodes.iter().flatten() {
            occurrences = occurrences
                .checked_add(1)
                .ok_or_else(|| capacity("canonical input size overflow"))?;
            related.insert(*node);
        }
        let written = match &quad.graph_name {
            GraphName::DefaultGraph => {
                writeln!(
                    document,
                    "{} {} {} .",
                    quad.subject, quad.predicate, quad.object
                )
            }
            graph => writeln!(
                document,
                "{} {} {} {} .",
                quad.subject, quad.predicate, quad.object, graph
            ),
        };
        written.map_err(|_| capacity("canonical input byte capacity"))?;
    }
    // Every canonical identifier is c14n followed by an index less than the
    // number of input blank nodes. Allow its entire length as extra bytes on
    // every occurrence (source identifier bytes are already in document).
    let label_allowance = related.len().max(1).ilog10() as usize + 5;
    let output_bound = occurrences
        .checked_mul(label_allowance)
        .and_then(|extra| document.text.len().checked_add(extra))
        .ok_or_else(|| capacity("canonical output size overflow"))?;
    if output_bound > limits.max_output_bytes {
        return Err(capacity("canonical output capacity"));
    }
    crate::parse_02(&document.text)
}

/// Canonicalize using RDFC-1.0 Appendix A for blank-node hashing and output.
/// Use this profile for Data Integrity signature inputs. Pass explicit limits
/// for bounded processing, or `None` for the default RDFC work limit.
///
/// # Errors
/// Rejects unsupported RDF terms, exceeded limits and canonicalization failures.
pub fn canonicalize_quads_appendix_a_with<D: Digest>(
    dataset: &[Quad],
    limits: Option<&CanonicalizationLimits>,
) -> Result<String, CanonError> {
    if let Some(limits) = limits {
        return canonicalize_bounded::<D>(dataset, limits, NQuadsSerialization::AppendixA);
    }
    let options = crate::rdfc::CanonicalizationOptions {
        serialization: NQuadsSerialization::AppendixA,
        ..Default::default()
    };
    crate::rdfc::canonicalize_quads_with::<D>(&crate::bridge_to_02(dataset)?, &options)
        .map_err(|error| CanonError::Canonicalization(error.to_string()))
}
