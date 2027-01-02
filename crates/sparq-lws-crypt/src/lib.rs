//! Native key providers, the versioned e1 blob envelope and the s1 sealed stream.
//!
//! See the crate README for the binary formats, key lifecycle and threat model.
//! This crate has no server or environment-variable wiring.

#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

#[cfg(feature = "attested")]
pub mod attested;
#[cfg(feature = "aws-kms")]
pub mod aws_kms;
#[cfg(feature = "azure-kv")]
pub mod azure_kv;
#[cfg(all(feature = "attested", feature = "gcp-kms"))]
pub mod confidential_space;
mod envelope;
#[cfg(feature = "gcp-kms")]
pub mod gcp_kms;
#[cfg(feature = "cloud")]
pub mod http;
mod key;
mod local;
mod stream;
mod wire;

#[cfg(feature = "attested")]
pub use attested::{
    AttestedKeyProvider, AttestedOptions, AttestedRelease, Evidence, EvidenceRequest,
    EvidenceSource, Grant,
};
#[cfg(feature = "aws-kms")]
pub use aws_kms::{
    AwsCredentialSource, AwsCredentials, AwsKmsKeyProvider, AwsKmsOptions, ContainerToken,
};
#[cfg(feature = "azure-kv")]
pub use azure_kv::{
    AzureIdentitySource, AzureKeyVaultKeyProvider, AzureKeyVaultOptions, WrapAlgorithm,
};
#[cfg(all(feature = "attested", feature = "gcp-kms"))]
pub use confidential_space::{ConfidentialSpaceRelease, LauncherToken};
pub use envelope::{is_envelope, open, parse_header, seal, Dek, Header, MAX_SEALS_PER_DEK};
#[cfg(feature = "gcp-kms")]
pub use gcp_kms::{GcpKmsKeyProvider, GcpKmsOptions};
#[cfg(feature = "cloud")]
pub use http::{HttpRequest, HttpResponse, HttpTransport, ReqwestTransport};
pub use key::{KeyContext, KeyProvider, SecretKey, WrappedKey};
pub use local::LocalKeyProvider;
pub use stream::{StreamHeader, StreamOpener, StreamSealer};

/// An error that carries no caller-supplied data or key material.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Invalid framing, lengths, UTF-8, or key-file size.
    MalformedInput,
    /// The framing identifies an unsupported format version.
    UnsupportedVersion,
    /// The wrapped key names another provider.
    WrongProvider,
    /// The wrapped key names a different KEK, or the key service reports that
    /// another key wrapped it. Nothing was decrypted.
    WrongKek,
    /// Authentication failed, including a different DEK or context.
    AuthenticationFailed,
    /// Key-file I/O, random generation, cryptographic setup, or a key-service
    /// request failed.
    ProviderUnavailable,
    /// The workload identity's credentials are missing or could not be fetched.
    CredentialsUnavailable,
    /// The platform or its attestation service produced no usable evidence.
    AttestationUnavailable,
    /// The authority that guards the key refused to release it. Its answer often does not
    /// say whether the identity or the measurement was the reason. This is not a sign of
    /// tampering.
    ReleaseDenied,
    /// A key-service endpoint is not a bare HTTPS (or loopback HTTP) origin.
    InvalidEndpoint,
    /// The name of a key or of an identity provider does not have the documented form.
    InvalidKeyName,
    /// A Unix KEK file grants permissions to group or other users.
    InsecureKeyFilePermissions,
    /// The DEK has exhausted its seal-attempt budget.
    SealLimitReached,
    /// A length cannot be represented by this format.
    InputTooLong,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::MalformedInput => "malformed encryption input",
            Self::UnsupportedVersion => "unsupported encryption format version",
            Self::WrongProvider => "wrong key provider",
            Self::WrongKek => "wrong KEK",
            Self::AuthenticationFailed => "encryption authentication failed",
            Self::ProviderUnavailable => "key provider unavailable",
            Self::CredentialsUnavailable => "workload credentials unavailable",
            Self::AttestationUnavailable => "attestation evidence unavailable",
            Self::ReleaseDenied => "key release denied",
            Self::InvalidEndpoint => {
                "key service endpoint must be an https origin with no path (http only for loopback)"
            }
            Self::InvalidKeyName => "malformed name of a key or identity provider",
            Self::InsecureKeyFilePermissions => "KEK file must grant no group or other permissions",
            Self::SealLimitReached => "DEK seal limit reached; rotate the data key",
            Self::InputTooLong => "input exceeds encryption format length limit",
        })
    }
}

impl std::error::Error for Error {}

/// Result type for key-provider and envelope operations.
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests;
