//! Lexical validation of the typed Data Integrity proof options.
//!
//! zkp-14.3. [`check`] for readers and [`check_for_issuance`] for signers
//! validate the same options through [`check_options`] before any
//! graph materialization, RDFC-1.0 canonicalization, signing, or
//! `verificationMethod` resolution. The result, [`CheckedProofConfig`], is the only
//! input the proof-configuration RDF builder accepts, so no unchecked option value
//! reaches the hashed RDF.
//!
//! # The validation contract
//!
//! - **`verificationMethod`** must be an absolute IRI (RFC 3987, parsed by
//!   `oxrdf::NamedNode::new`). It is hashed verbatim; no normalization.
//! - **`proofPurpose`** is either exactly one of the compact terms the VC v2
//!   `@context` scopes under `proofPurpose` — [`SUPPORTED_PURPOSE_TERMS`] — or
//!   (when the value contains `:`) an absolute IRI hashed verbatim. Each compact
//!   term expands to the `@id` that scoped context gives it, which is
//!   `sec:<term>` only for `assertionMethod`:
//!
//!   | Compact term           | Hashed IRI                                           |
//!   |------------------------|------------------------------------------------------|
//!   | `assertionMethod`      | `https://w3id.org/security#assertionMethod`          |
//!   | `authentication`       | `https://w3id.org/security#authenticationMethod`     |
//!   | `capabilityDelegation` | `https://w3id.org/security#capabilityDelegationMethod` |
//!   | `capabilityInvocation` | `https://w3id.org/security#capabilityInvocationMethod` |
//!   | `keyAgreement`         | `https://w3id.org/security#keyAgreementMethod`       |
//!
//!   Any other value (another bare term, wrong case, empty) is rejected: under the
//!   VC v2 `@context` an unknown term has no scoped `@id`, so guessing an IRI
//!   could sign semantics the JSON-LD form does not carry. An absolute IRI is
//!   never appended to the `sec:` namespace. Compact IRIs are not expanded:
//!   `sec:assertionMethod` is read as an IRI with scheme `sec`, so pass the
//!   expanded IRI from the table instead (which hashes identically to its
//!   compact term).
//!
//!   **Incompatibility:** the earlier implementation hashed every
//!   compact term as `sec:<term>`. That is correct only for
//!   `assertionMethod`; proofs made with the other four compact terms signed the
//!   wrong IRI, no longer verify, and must be re-signed. There is deliberately
//!   no fallback.
//! - **`created` and `expires`**, when present, must be in the XSD 1.1 `xsd:dateTime` lexical
//!   space ([XSD 1.1 §3.3.7]), as the cryptosuite's proof-configuration algorithm
//!   requires ([vc-di-eddsa §3.3.5]): year zero (a leap year) and negative years
//!   are allowed; the year has at least four digits and no leading zero beyond
//!   four; month/day must be a real calendar date; `24:00:00` is allowed only with
//!   an all-zero fraction. Issuers must include `Z` or an offset within `±14:00`.
//!   Readers also accept legacy times without a timezone. The signed literal
//!   retains its exact spelling and rejects surrounding whitespace.
//! - `domain` and `challenge` are arbitrary strings, hashed as plain literals.
//!
//! There is no narrower capacity limit: the `created` validator is one linear
//! pass over the bytes with constant memory and no arithmetic that can overflow,
//! so arbitrarily long years/fractions and non-ASCII input are handled without
//! panicking.
//!
//! # What this is not
//!
//! This is **lexical** validation only. It does not decide whether the
//! `verificationMethod` is authorized by its controller for the purpose (issuer
//! key authorization), whether the purpose, `domain`, `challenge`, or `created`
//! match what a verifier expects (freshness, audience, replay window), or any
//! credential status. The signature-only API offers none of those checks; a
//! caller enforces them against [`crate::VerifiedProof::config`]. Unknown JSON-LD
//! proof options are not representable by the typed [`crate::ProofConfig`] at
//! all, so a caller mapping a JSON-LD `proof` node must itself reject options and
//! `@context` mappings this typed subset cannot carry.
//!
//! [XSD 1.1 §3.3.7]: https://www.w3.org/TR/xmlschema11-2/#dateTime
//! [vc-di-eddsa §3.3.5]: https://www.w3.org/TR/2025/REC-vc-di-eddsa-20250515/#proof-configuration-eddsa-rdfc-2022

use oxrdf::NamedNode;

use crate::suite::ProofConfig;

/// Compact `proofPurpose` terms accepted and expanded per the VC v2 `@context`.
///
/// These are exactly the terms <https://www.w3.org/ns/credentials/v2> defines in
/// the scoped context of `proofPurpose`. Each hashes as the `@id` that context
/// gives it, in the `https://w3id.org/security#` namespace: `assertionMethod`,
/// `authenticationMethod`, `capabilityInvocationMethod`,
/// `capabilityDelegationMethod`, `keyAgreementMethod` respectively. That is
/// `sec:<term>` only for `assertionMethod`. Adding a term here changes which
/// inputs are accepted, not how existing ones hash.
pub const SUPPORTED_PURPOSE_TERMS: [&str; 5] = [
    "assertionMethod",
    "authentication",
    "capabilityInvocation",
    "capabilityDelegation",
    "keyAgreement",
];

/// A proof option in a [`ProofConfig`] failed lexical validation.
///
/// Returned (wrapped in [`crate::VcError::InvalidProofOption`]) before any
/// canonicalization, signing, or DID resolution happens. `value` is the rejected
/// input as supplied; `reason` says which rule it broke. The [`Display`] form
/// names the option and reason but does not echo the (possibly huge) value.
///
/// [`Display`]: std::fmt::Display
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProofOptionError {
    /// `verificationMethod` is not an absolute IRI.
    VerificationMethod {
        /// The rejected value.
        value: String,
        /// Why it was rejected.
        reason: String,
    },
    /// `proofPurpose` is neither a supported compact term nor an absolute IRI.
    ProofPurpose {
        /// The rejected value.
        value: String,
        /// Why it was rejected.
        reason: String,
    },
    /// `expires` is invalid or lacks a timezone during issuance.
    Expires {
        /// The rejected value.
        value: String,
        /// Why it was rejected.
        reason: String,
    },
    /// `created` is invalid or lacks a timezone during issuance.
    Created {
        /// The rejected value.
        value: String,
        /// Why it was rejected.
        reason: String,
    },
}

impl std::fmt::Display for ProofOptionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (option, reason) = match self {
            ProofOptionError::VerificationMethod { reason, .. } => ("verificationMethod", reason),
            ProofOptionError::ProofPurpose { reason, .. } => ("proofPurpose", reason),
            ProofOptionError::Expires { reason, .. } => ("expires", reason),
            ProofOptionError::Created { reason, .. } => ("created", reason),
        };
        write!(f, "invalid proof option `{option}`: {reason}")
    }
}

impl std::error::Error for ProofOptionError {}

/// A [`ProofConfig`] whose options passed [`check`], with its IRIs pre-built.
///
/// The proof-configuration RDF builder only accepts this type, so every hashed
/// option went through the one validation seam.
pub(crate) struct CheckedProofConfig<'a> {
    /// The validated configuration; its string fields are hashed verbatim.
    pub(crate) config: &'a ProofConfig,
    /// `verificationMethod`, parsed as an absolute IRI.
    pub(crate) verification_method: NamedNode,
    /// `proofPurpose`, resolved to its absolute IRI.
    pub(crate) proof_purpose: NamedNode,
}

/// Check a proof's `created` value as XSD 1.1 `dateTime` without normalizing it.
/// Accepts older timestamps without an offset. Returns [`ProofOptionError::Created`]
/// for invalid syntax or calendar dates.
pub fn validate_created(created: &str) -> Result<(), ProofOptionError> {
    check_created(created, false)
}

/// Check a proof's `created` value as XSD 1.1 `dateTimeStamp`: like
/// [`validate_created`], and it also requires `Z` or a numeric offset within
/// `±14:00`, as Data Integrity requires of `created`. Returns
/// [`ProofOptionError::Created`] for a value without a time zone.
pub fn validate_created_zoned(created: &str) -> Result<(), ProofOptionError> {
    check_created(created, true)
}

fn check_created(created: &str, require_timezone: bool) -> Result<(), ProofOptionError> {
    check_date_time(created, require_timezone).map_err(|reason| ProofOptionError::Created {
        value: created.to_owned(),
        reason: reason.to_string(),
    })
}

/// Validates every option of `config`, in field order, and pre-builds its IRIs.
pub(crate) fn check(config: &ProofConfig) -> Result<CheckedProofConfig<'_>, ProofOptionError> {
    check_options(config, false)
}

/// Data Integrity issuers must include a timezone on both optional timestamps.
pub(crate) fn check_for_issuance(
    config: &ProofConfig,
) -> Result<CheckedProofConfig<'_>, ProofOptionError> {
    check_options(config, true)
}

fn check_options(
    config: &ProofConfig,
    require_timezone: bool,
) -> Result<CheckedProofConfig<'_>, ProofOptionError> {
    let verification_method = NamedNode::new(config.verification_method.as_str()).map_err(|e| {
        ProofOptionError::VerificationMethod {
            value: config.verification_method.clone(),
            reason: format!("not an absolute IRI: {e}"),
        }
    })?;
    let proof_purpose = purpose_iri(&config.proof_purpose)?;
    if let Some(created) = &config.created {
        check_created(created, require_timezone)?;
    }
    if let Some(expires) = &config.expires {
        check_date_time(expires, require_timezone).map_err(|reason| ProofOptionError::Expires {
            value: expires.clone(),
            reason: reason.to_string(),
        })?;
    }
    Ok(CheckedProofConfig {
        config,
        verification_method,
        proof_purpose,
    })
}

/// The `@id` the VC v2 `@context` gives a compact `proofPurpose` term, if any.
///
/// Transcribed from the `proofPurpose` scoped context of
/// <https://www.w3.org/ns/credentials/v2>. Only `assertionMethod` is `sec:` plus
/// the term; the other four end in `Method`. Changing any IRI changes the hashed
/// proof configuration, so every proof signed with that purpose stops verifying.
fn purpose_term_iri(term: &str) -> Option<&'static str> {
    Some(match term {
        "assertionMethod" => "https://w3id.org/security#assertionMethod",
        "authentication" => "https://w3id.org/security#authenticationMethod",
        "capabilityDelegation" => "https://w3id.org/security#capabilityDelegationMethod",
        "capabilityInvocation" => "https://w3id.org/security#capabilityInvocationMethod",
        "keyAgreement" => "https://w3id.org/security#keyAgreementMethod",
        _ => return None,
    })
}

/// The compact term for a `proofPurpose` given as that term or as its `@id`.
///
/// This is also the name of the verification relationship in a DID document.
pub(crate) fn purpose_term(value: &str) -> Option<&'static str> {
    SUPPORTED_PURPOSE_TERMS
        .into_iter()
        .find(|&term| term == value || purpose_term_iri(term) == Some(value))
}

/// Why [`check_validity`] refused a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValidityError {
    /// A time is not an `xsd:dateTimeStamp`, or its year is too large to compare.
    InvalidTime,
    /// The clock is before the start of the period.
    NotYetValid,
    /// The clock is at or after the end of the period.
    Expired,
}

impl std::fmt::Display for ValidityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ValidityError::InvalidTime => "a time is not a comparable xsd:dateTimeStamp",
            ValidityError::NotYetValid => "the validity period has not started",
            ValidityError::Expired => "the validity period has ended",
        })
    }
}

impl std::error::Error for ValidityError {}

/// Check that `now` is at or after `from` and before `until`, comparing exact instants.
///
/// Every time must be an `xsd:dateTimeStamp`: a value without a time zone names no
/// instant and is refused. An absent bound does not restrict the period.
///
/// ```
/// use sparq_vc::{check_validity, ValidityError};
///
/// let now = "2026-06-01T12:00:00Z";
/// assert!(check_validity(now, Some("2026-06-01T14:00:00+02:00"), None).is_ok());
/// assert_eq!(check_validity(now, None, Some(now)), Err(ValidityError::Expired));
/// ```
pub fn check_validity(
    now: &str,
    from: Option<&str>,
    until: Option<&str>,
) -> Result<(), ValidityError> {
    let instant = |lex| {
        check_date_time(lex, true)
            .ok()
            .and_then(|()| sparq_core::temporal::ExactTimeline::parse_datetime(lex))
            .ok_or(ValidityError::InvalidTime)
    };
    let now = instant(now)?;
    let from = from.map(instant).transpose()?;
    let until = until.map(instant).transpose()?;
    if from.is_some_and(|from| now.compare_total(from).is_lt()) {
        return Err(ValidityError::NotYetValid);
    }
    if until.is_some_and(|until| now.compare_total(until).is_ge()) {
        return Err(ValidityError::Expired);
    }
    Ok(())
}

/// Resolves a `proofPurpose` value to its IRI (see the module-level contract).
fn purpose_iri(value: &str) -> Result<NamedNode, ProofOptionError> {
    if let Some(iri) = purpose_term_iri(value) {
        // A fixed absolute ASCII IRI from the table above: always valid.
        return Ok(NamedNode::new_unchecked(iri));
    }
    if value.contains(':') {
        return NamedNode::new(value).map_err(|e| ProofOptionError::ProofPurpose {
            value: value.to_string(),
            reason: format!("not an absolute IRI: {e}"),
        });
    }
    Err(ProofOptionError::ProofPurpose {
        value: value.to_string(),
        reason: format!(
            "unsupported compact term; expected one of {} or an absolute IRI",
            SUPPORTED_PURPOSE_TERMS.join(", ")
        ),
    })
}

// ---------------------------------------------------------------------------
// XSD 1.1 xsd:dateTime lexical validation
// ---------------------------------------------------------------------------

/// Checks `lex` against the XSD 1.1 `dateTimeLexicalRep` plus the day-of-month
/// constraint.
///
/// Grammar (XSD 1.1 Part 2, §3.3.7 and Appendix D.3):
///
/// ```text
/// yearFrag '-' monthFrag '-' dayFrag 'T'
///     ((hourFrag ':' minuteFrag ':' secondFrag) | endOfDayFrag) timezoneFrag?
/// yearFrag     ::= '-'? (([1-9] digit digit digit+) | ('0' digit digit digit))
/// secondFrag   ::= ([0-5] digit) ('.' digit+)?
/// endOfDayFrag ::= '24:00:00' ('.' '0'+)?
/// timezoneFrag ::= 'Z' | ('+' | '-') ((('0' digit | '1' [0-3]) ':' minuteFrag) | '14:00')
/// ```
///
/// Single pass, constant memory: the only arithmetic is the year reduced modulo
/// 400 (enough for the Gregorian leap rule, which is sign-symmetric) and two-digit
/// field values, none of which can overflow.
fn check_date_time(lex: &str, require_timezone: bool) -> Result<(), &'static str> {
    let b = lex.as_bytes();
    let mut i = 0;

    // yearFrag
    if b.first() == Some(&b'-') {
        i = 1;
    }
    let year_start = i;
    // |year| mod 400. Max intermediate value is 399 * 10 + 9, well within u16.
    let mut year_mod_400: u16 = 0;
    while let Some(d) = digit_at(b, i) {
        year_mod_400 = (year_mod_400 * 10 + u16::from(d)) % 400;
        i += 1;
    }
    let year_digits = i - year_start;
    if year_digits < 4 {
        return Err("the year must have at least four digits");
    }
    if year_digits > 4 && b.get(year_start) == Some(&b'0') {
        return Err("a year of more than four digits must not start with 0");
    }

    expect(b, &mut i, b'-', "expected `-` after the year")?;
    let month = two_digits(b, &mut i).ok_or("the month must be two digits")?;
    if !(1..=12).contains(&month) {
        return Err("the month must be 01-12");
    }
    expect(b, &mut i, b'-', "expected `-` after the month")?;
    let day = two_digits(b, &mut i).ok_or("the day must be two digits")?;
    if !(1..=days_in_month(year_mod_400, month)).contains(&day) {
        return Err("the day does not exist in that month and year");
    }
    expect(b, &mut i, b'T', "expected `T` between date and time")?;

    let hour = two_digits(b, &mut i).ok_or("the hour must be two digits")?;
    expect(b, &mut i, b':', "expected `:` after the hour")?;
    let minute = two_digits(b, &mut i).ok_or("the minute must be two digits")?;
    expect(b, &mut i, b':', "expected `:` after the minute")?;
    let second = two_digits(b, &mut i).ok_or("the second must be two digits")?;
    let mut fraction_is_zero = true;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let fraction_start = i;
        while let Some(d) = digit_at(b, i) {
            fraction_is_zero &= d == 0;
            i += 1;
        }
        if i == fraction_start {
            return Err("a `.` must be followed by at least one fraction digit");
        }
    }
    if hour == 24 {
        if minute != 0 || second != 0 || !fraction_is_zero {
            return Err("hour 24 is only allowed as 24:00:00 with a zero fraction");
        }
    } else if hour > 23 {
        return Err("the hour must be 00-23 (or 24:00:00)");
    }
    if minute > 59 {
        return Err("the minute must be 00-59");
    }
    if second > 59 {
        return Err("the seconds must be below 60");
    }

    // timezoneFrag?
    match b.get(i) {
        None if require_timezone => return Err("issuance requires Z or a numeric timezone offset"),
        None => return Ok(()),
        Some(b'Z') => i += 1,
        Some(b'+' | b'-') => {
            i += 1;
            let tz_hour = two_digits(b, &mut i).ok_or("the timezone hour must be two digits")?;
            expect(b, &mut i, b':', "expected `:` in the timezone offset")?;
            let tz_minute =
                two_digits(b, &mut i).ok_or("the timezone minute must be two digits")?;
            let in_range = (tz_hour <= 13 && tz_minute <= 59) || (tz_hour == 14 && tz_minute == 0);
            if !in_range {
                return Err("the timezone offset must be within -14:00..+14:00");
            }
        }
        Some(_) => return Err("unexpected character after the seconds"),
    }
    if i == b.len() {
        Ok(())
    } else {
        Err("unexpected trailing characters after the timezone")
    }
}

/// The ASCII digit value at `b[i]`, if any.
fn digit_at(b: &[u8], i: usize) -> Option<u8> {
    b.get(i).filter(|c| c.is_ascii_digit()).map(|c| c - b'0')
}

/// Reads exactly two ASCII digits at `*i`, advancing past them.
fn two_digits(b: &[u8], i: &mut usize) -> Option<u8> {
    let tens = digit_at(b, *i)?;
    let ones = digit_at(b, *i + 1)?;
    *i += 2;
    Some(tens * 10 + ones)
}

/// Consumes the byte `want` at `*i`, or fails with `reason`.
fn expect(b: &[u8], i: &mut usize, want: u8, reason: &'static str) -> Result<(), &'static str> {
    if b.get(*i) == Some(&want) {
        *i += 1;
        Ok(())
    } else {
        Err(reason)
    }
}

/// XSD 1.1 `daysInMonth`, given `|year| mod 400` and a month in 1..=12.
///
/// Divisibility by 4, 100, and 400 is the same for `y` and `-y`, and 4 and 100
/// both divide 400, so the residue decides the leap rule for any year, including
/// year zero (a leap year) and negative years.
fn days_in_month(year_mod_400: u16, month: u8) -> u8 {
    match month {
        2 => {
            let leap = year_mod_400 == 0
                || (year_mod_400.is_multiple_of(4) && !year_mod_400.is_multiple_of(100));
            if leap {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn check_xsd11_date_time(lex: &str) -> Result<(), &'static str> {
        check_date_time(lex, false)
    }

    fn ok(lex: &str) {
        assert_eq!(check_xsd11_date_time(lex), Ok(()), "should accept {lex:?}");
    }

    fn bad(lex: &str) {
        assert!(check_xsd11_date_time(lex).is_err(), "should reject {lex:?}");
    }

    #[test]
    fn issuance_checks_the_creation_offset_before_expiration() {
        let config = ProofConfig::new("urn:key")
            .with_created("2026-02-24T23:36:38")
            .with_expires("invalid");
        assert!(matches!(
            check_for_issuance(&config),
            Err(ProofOptionError::Created { .. })
        ));
        assert!(matches!(
            check(&config),
            Err(ProofOptionError::Expires { .. })
        ));
    }

    #[test]
    fn validity_compares_exact_instants_and_refuses_unzoned_times() {
        let now = "2026-01-01T00:00:00.5Z";
        let check = |from, until| check_validity(now, from, until);
        assert_eq!(check(None, None), Ok(()));
        assert_eq!(check(Some(now), Some("2026-01-01T00:00:00.50001Z")), Ok(()));
        assert_eq!(
            check(Some("2026-01-01T00:00:00.51Z"), None),
            Err(ValidityError::NotYetValid)
        );
        assert_eq!(
            check(None, Some("2026-01-01T01:00:00.5+01:00")),
            Err(ValidityError::Expired)
        );
        for time in ["2025-01-01T00:00:00", "2025-01-01", ""] {
            assert_eq!(check(Some(time), None), Err(ValidityError::InvalidTime));
            assert_eq!(check(None, Some(time)), Err(ValidityError::InvalidTime));
            assert_eq!(
                check_validity(time, None, None),
                Err(ValidityError::InvalidTime)
            );
        }
    }

    #[test]
    fn purpose_terms_have_one_spelling_per_form() {
        for term in SUPPORTED_PURPOSE_TERMS {
            assert_eq!(purpose_term(term), Some(term));
            assert_eq!(purpose_term(purpose_term_iri(term).unwrap()), Some(term));
        }
        assert_eq!(
            purpose_term("https://w3id.org/security#authentication"),
            None
        );
        assert_eq!(purpose_term("sec:assertionMethod"), None);
    }

    #[test]
    fn accepts_xsd11_boundaries() {
        // The published W3C vc-di-eddsa proof-configuration value.
        ok("2023-02-24T23:36:38Z");
        // Year zero exists in XSD 1.1 and is a leap year; `-0000` is also lexical.
        ok("0000-01-01T00:00:00Z");
        ok("0000-02-29T12:00:00");
        ok("-0000-06-15T00:00:00Z");
        // Negative (BCE) years, with the sign-symmetric leap rule.
        ok("-0001-12-31T23:59:59Z");
        ok("-0004-02-29T00:00:00+14:00");
        ok("-0400-02-29T00:00:00Z");
        ok("-12345-01-01T00:00:00Z");
        // Gregorian leap rule.
        ok("2000-02-29T00:00:00Z");
        ok("2024-02-29T00:00:00-14:00");
        ok("2023-04-30T00:00:00Z");
        ok("2023-12-31T00:00:00Z");
        // Years beyond four digits, and beyond any machine integer.
        ok("12345-01-01T00:00:00Z");
        ok("1234567890123456789012345678902000-02-29T00:00:00Z");
        // End-of-day midnight, with and without a zero fraction.
        ok("2023-12-31T24:00:00Z");
        ok("2023-02-28T24:00:00.000");
        // Arbitrary fraction digits.
        ok("2023-01-01T00:00:00.5Z");
        ok("2023-01-01T00:00:00.123456789012345678901234567890Z");
        // Optional timezone, full offset range.
        ok("2023-01-01T00:00:00");
        ok("2023-01-01T00:00:00+13:59");
        ok("2023-01-01T00:00:00-00:00");
        ok("2023-06-30T23:59:59.5+05:30");
    }

    #[test]
    fn rejects_xsd11_violations() {
        for lex in [
            "",
            "T",
            // Calendar.
            "2023-02-29T00:00:00Z",
            "1900-02-29T00:00:00Z",
            "-0001-02-29T00:00:00Z",
            "-0100-02-29T00:00:00Z",
            "1234567890123456789012345678901900-02-29T00:00:00Z",
            "2023-04-31T00:00:00Z",
            "2023-13-01T00:00:00Z",
            "2023-00-10T00:00:00Z",
            "2023-01-00T00:00:00Z",
            "2023-01-32T00:00:00Z",
            // Year form.
            "023-01-01T00:00:00Z",
            "02023-01-01T00:00:00Z",
            "-02023-01-01T00:00:00Z",
            "+2023-01-01T00:00:00Z",
            "--2023-01-01T00:00:00Z",
            "-T",
            // Field widths and separators.
            "2023-1-01T00:00:00Z",
            "2023-01-01T0:00:00Z",
            "2023-01-01t00:00:00Z",
            "2023-01-01 00:00:00Z",
            "2023-01-01",
            "2023-01-01T00:00Z",
            // Time ranges.
            "2023-01-01T24:00:01Z",
            "2023-01-01T24:01:00Z",
            "2023-01-01T24:00:00.1Z",
            "2023-01-01T25:00:00Z",
            "2023-01-01T00:60:00Z",
            "2023-01-01T00:00:60Z",
            "2023-01-01T00:00:00.Z",
            // Timezone.
            "2023-01-01T00:00:00+14:01",
            "2023-01-01T00:00:00+15:00",
            "2023-01-01T00:00:00+1400",
            "2023-01-01T00:00:00+05",
            "2023-01-01T00:00:00+05:60",
            "2023-01-01T00:00:00z",
            "2023-01-01T00:00:00ZZ",
            "2023-01-01T00:00:00Z+00:00",
            // No whitespace collapsing, since the literal is signed verbatim.
            " 2023-01-01T00:00:00Z",
            "2023-01-01T00:00:00Z ",
            // Non-ASCII digits and bytes.
            "\u{ff12}\u{ff10}\u{ff12}\u{ff13}-01-01T00:00:00Z",
            "2023-01-01T00:00:00\u{2212}05:00",
            "2023-01-01T00:00:00Z\u{0}",
        ] {
            bad(lex);
        }
    }

    /// Million-digit years and fractions stay in one linear pass with no overflow.
    #[test]
    fn huge_inputs_are_handled_without_overflow() {
        let huge_zeros = "0".repeat(1_000_000);
        // 10^1_000_000 is divisible by 400, so its February has 29 days.
        ok(&format!("1{huge_zeros}-02-29T00:00:00Z"));
        bad(&format!("1{huge_zeros}1-02-29T00:00:00Z"));
        bad(&format!("0{huge_zeros}-01-01T00:00:00Z"));
        ok(&format!("2023-12-31T24:00:00.{huge_zeros}Z"));
        bad(&format!("2023-12-31T24:00:00.{huge_zeros}1Z"));
        bad(&"\u{1f600}".repeat(250_000));
    }

    /// The `proofPurpose` scoped-context `@id`s, written out by hand
    /// from <https://www.w3.org/ns/credentials/v2> (retrieved 2026-09-26, SHA-256
    /// `59955ced6697d61e03f2b2556febe5308ab16842846f5b586d7f1f7adec92734`). This is
    /// the primary-source oracle; it must not be derived from the production lookup.
    const W3C_V2_PURPOSE_IDS: [(&str, &str); 5] = [
        (
            "assertionMethod",
            "https://w3id.org/security#assertionMethod",
        ),
        (
            "authentication",
            "https://w3id.org/security#authenticationMethod",
        ),
        (
            "capabilityDelegation",
            "https://w3id.org/security#capabilityDelegationMethod",
        ),
        (
            "capabilityInvocation",
            "https://w3id.org/security#capabilityInvocationMethod",
        ),
        (
            "keyAgreement",
            "https://w3id.org/security#keyAgreementMethod",
        ),
    ];

    #[test]
    fn purpose_terms_expand_to_the_w3c_v2_context_ids() {
        let mut terms: Vec<&str> = W3C_V2_PURPOSE_IDS.iter().map(|(t, _)| *t).collect();
        let mut supported = SUPPORTED_PURPOSE_TERMS.to_vec();
        terms.sort_unstable();
        supported.sort_unstable();
        assert_eq!(supported, terms);

        for (term, id) in W3C_V2_PURPOSE_IDS {
            assert_eq!(purpose_iri(term).unwrap().as_str(), id, "{term}");
            // The expanded `@id` is an absolute IRI hashed verbatim, so it is the
            // same RDF term as its compact form.
            assert_eq!(purpose_iri(id).unwrap(), purpose_iri(term).unwrap());
        }

        // The old blanket `sec:<term>` mapping is right for `assertionMethod` only.
        assert_eq!(
            purpose_iri("assertionMethod").unwrap().as_str(),
            "https://w3id.org/security#assertionMethod"
        );
        for term in [
            "authentication",
            "capabilityDelegation",
            "capabilityInvocation",
            "keyAgreement",
        ] {
            let old = format!("https://w3id.org/security#{term}");
            assert_ne!(purpose_iri(term).unwrap().as_str(), old, "{term}");
            // An explicit absolute IRI is still hashed verbatim, never remapped.
            assert_eq!(purpose_iri(&old).unwrap().as_str(), old);
        }
    }

    #[test]
    fn absolute_purpose_iris_are_verbatim_and_other_terms_rejected() {
        let absolute = "https://example.test/purposes#audit";
        assert_eq!(purpose_iri(absolute).unwrap().as_str(), absolute);
        for rejected in [
            "",
            "assertionmethod",
            "AssertionMethod",
            "foo",
            "assertionMethod ",
            // An expanded IRI's local name is not itself a compact term.
            "authenticationMethod",
        ] {
            assert!(
                matches!(
                    purpose_iri(rejected),
                    Err(ProofOptionError::ProofPurpose { .. })
                ),
                "{rejected:?}"
            );
        }
        assert!(matches!(
            purpose_iri("https://exa mple.test/p"),
            Err(ProofOptionError::ProofPurpose { .. })
        ));
    }

    /// Decimal digits `0..=9` rendered as an ASCII string.
    fn digits(ds: Vec<u8>) -> String {
        ds.into_iter().map(|d| char::from(b'0' + d)).collect()
    }

    /// A strategy for valid XSD 1.1 dateTime lexical forms.
    fn valid_date_time() -> impl Strategy<Value = String> {
        let year = (
            any::<bool>(),
            prop_oneof![
                (0u16..=9999).prop_map(|y| format!("{y:04}")),
                (1u8..=9, prop::collection::vec(0u8..=9, 4..=40))
                    .prop_map(|(first, rest)| format!("{first}{}", digits(rest))),
            ],
        )
            .prop_map(|(neg, y)| if neg { format!("-{y}") } else { y });
        let fraction = prop_oneof![
            Just(String::new()),
            prop::collection::vec(0u8..=9, 1..=40).prop_map(|ds| format!(".{}", digits(ds))),
        ];
        let tz = prop_oneof![
            Just(String::new()),
            Just("Z".to_string()),
            (any::<bool>(), 0u8..=13, 0u8..=59).prop_map(|(neg, h, m)| {
                format!("{}{h:02}:{m:02}", if neg { '-' } else { '+' })
            }),
            any::<bool>().prop_map(|neg| format!("{}14:00", if neg { '-' } else { '+' })),
        ];
        (
            year,
            1u8..=12,
            1u8..=28,
            0u8..=23,
            0u8..=59,
            0u8..=59,
            fraction,
            tz,
        )
            .prop_map(|(y, mo, d, h, mi, s, frac, tz)| {
                format!("{y}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}{frac}{tz}")
            })
    }

    proptest! {
        #[test]
        fn arbitrary_strings_never_panic(s in any::<String>()) {
            let _ = check_xsd11_date_time(&s);
        }

        #[test]
        fn arbitrary_bytes_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..64)) {
            let s = String::from_utf8_lossy(&bytes);
            let _ = check_xsd11_date_time(&s);
        }

        #[test]
        fn generated_valid_values_are_accepted(lex in valid_date_time()) {
            prop_assert_eq!(check_xsd11_date_time(&lex), Ok(()));
        }

        #[test]
        fn one_byte_edits_of_valid_values_never_panic(
            lex in valid_date_time(),
            at in any::<prop::sample::Index>(),
            byte in any::<u8>(),
            delete in any::<bool>(),
        ) {
            let mut bytes = lex.into_bytes();
            let at = at.index(bytes.len() + 1);
            if delete && at < bytes.len() {
                bytes.remove(at);
            } else {
                bytes.insert(at, byte);
            }
            let _ = check_xsd11_date_time(&String::from_utf8_lossy(&bytes));
        }

        #[test]
        fn out_of_range_fields_are_rejected(
            field in 0usize..5,
            value in 0u8..=99,
        ) {
            let (mo, d, h, mi, s) = match field {
                0 => (value, 1, 0, 0, 0),
                1 => (4, value, 0, 0, 0),
                2 => (1, 1, value, 0, 0),
                3 => (1, 1, 0, value, 0),
                _ => (1, 1, 0, 0, value),
            };
            let expected_ok = match field {
                0 => (1..=12).contains(&value),
                1 => (1..=30).contains(&value),
                2 => value <= 24,
                _ => value <= 59,
            };
            let lex = format!("2023-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z");
            prop_assert_eq!(check_xsd11_date_time(&lex).is_ok(), expected_ok, "{}", lex);
        }
    }
}
