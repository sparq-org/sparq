//! The RSA-2048 key that signs attestation requests, made and held by Windows
//! CNG. The private key stays inside CNG and signs PS256 (RSASSA-PSS, SHA-256).

use std::ptr::null_mut;

use sha2::{Digest, Sha256};
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_KEY_HANDLE, BCRYPT_PAD_PSS, BCRYPT_PSS_PADDING_INFO, BCRYPT_RSA_ALG_HANDLE,
    BCRYPT_RSAKEY_BLOB, BCRYPT_RSAPUBLIC_BLOB, BCRYPT_RSAPUBLIC_MAGIC, BCRYPT_SHA256_ALGORITHM,
    BCryptDestroyKey, BCryptExportKey, BCryptFinalizeKeyPair, BCryptGenerateKeyPair,
    BCryptSignHash,
};

const BITS: u32 = 2048;
/// RFC 7518, section 3.5: a PS256 salt is as long as the hash.
const SALT_LEN: u32 = 32;
const BLOB_HEADER: usize = size_of::<BCRYPT_RSAKEY_BLOB>();

pub struct RequestKey {
    handle: BCRYPT_KEY_HANDLE,
    /// Big-endian modulus.
    pub n: Vec<u8>,
    /// Big-endian public exponent.
    pub e: Vec<u8>,
}

impl Drop for RequestKey {
    fn drop(&mut self) {
        // SAFETY: `handle` came from BCryptGenerateKeyPair and is destroyed once.
        unsafe { BCryptDestroyKey(self.handle) };
    }
}

fn check(call: &str, status: i32) -> Result<(), String> {
    if status < 0 {
        return Err(format!("request key: {call}: NTSTATUS {status:#010x}"));
    }
    Ok(())
}

/// The modulus and public exponent of a `BCRYPT_RSAPUBLIC_BLOB`.
fn public_parts(blob: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let field = |i: usize| -> Option<u32> {
        Some(u32::from_le_bytes(
            blob.get(4 * i..4 * i + 4)?.try_into().ok()?,
        ))
    };
    if field(0)? != BCRYPT_RSAPUBLIC_MAGIC || field(1)? != BITS {
        return None;
    }
    let (e_len, n_len) = (field(2)? as usize, field(3)? as usize);
    let (e, n) = blob.get(BLOB_HEADER..)?.split_at_checked(e_len)?;
    (n.len() == n_len && n_len == (BITS / 8) as usize).then(|| (n.to_vec(), e.to_vec()))
}

impl RequestKey {
    pub fn generate() -> Result<Self, String> {
        let mut key = Self {
            handle: null_mut(),
            n: Vec::new(),
            e: Vec::new(),
        };
        // SAFETY: the algorithm pseudo-handle is always valid and `key.handle` is writable.
        let status =
            unsafe { BCryptGenerateKeyPair(BCRYPT_RSA_ALG_HANDLE, &mut key.handle, BITS, 0) };
        check("BCryptGenerateKeyPair", status)?;
        // SAFETY: `key.handle` is the key pair just created.
        check("BCryptFinalizeKeyPair", unsafe {
            BCryptFinalizeKeyPair(key.handle, 0)
        })?;
        let mut blob = [0u8; BLOB_HEADER + 8 + (BITS / 8) as usize];
        let mut written = 0u32;
        // SAFETY: the output pointer and length describe `blob`.
        let status = unsafe {
            BCryptExportKey(
                key.handle,
                null_mut(),
                BCRYPT_RSAPUBLIC_BLOB,
                blob.as_mut_ptr(),
                blob.len() as u32,
                &mut written,
                0,
            )
        };
        check("BCryptExportKey", status)?;
        (key.n, key.e) = blob
            .get(..written as usize)
            .and_then(public_parts)
            .ok_or("request key: unexpected public key blob")?;
        Ok(key)
    }

    /// PS256 signature over `message`.
    pub fn sign(&self, message: &[u8]) -> Result<Vec<u8>, String> {
        let hash = Sha256::digest(message);
        let padding = BCRYPT_PSS_PADDING_INFO {
            pszAlgId: BCRYPT_SHA256_ALGORITHM,
            cbSalt: SALT_LEN,
        };
        let mut signature = vec![0u8; self.n.len()];
        let mut written = 0u32;
        // SAFETY: `padding` is the structure BCRYPT_PAD_PSS asks for, and every
        // pointer and length pair describes a live buffer.
        let status = unsafe {
            BCryptSignHash(
                self.handle,
                (&raw const padding).cast(),
                hash.as_ptr(),
                hash.len() as u32,
                signature.as_mut_ptr(),
                signature.len() as u32,
                &mut written,
                BCRYPT_PAD_PSS,
            )
        };
        check("BCryptSignHash", status)?;
        if written as usize != signature.len() {
            return Err("request key: short signature".into());
        }
        Ok(signature)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{RSA_PSS_2048_8192_SHA256, RsaPublicKeyComponents};

    #[test]
    fn signatures_verify_as_ps256() {
        let key = RequestKey::generate().unwrap();
        let signature = key.sign(b"request").unwrap();
        let public = RsaPublicKeyComponents {
            n: &key.n,
            e: &key.e,
        };
        let verify = |message: &[u8]| public.verify(&RSA_PSS_2048_8192_SHA256, message, &signature);
        verify(b"request").unwrap();
        assert!(verify(b"another request").is_err());
        assert_ne!(key.n, RequestKey::generate().unwrap().n);
    }

    #[test]
    fn malformed_public_blobs_are_refused() {
        let mut blob = Vec::new();
        for field in [BCRYPT_RSAPUBLIC_MAGIC, BITS, 3, BITS / 8, 0, 0] {
            blob.extend_from_slice(&field.to_le_bytes());
        }
        blob.extend_from_slice(&[1, 0, 1]);
        blob.extend_from_slice(&[0xAB; (BITS / 8) as usize]);
        let (n, e) = public_parts(&blob).unwrap();
        assert_eq!((n.len(), e.as_slice()), (256, &[1u8, 0, 1][..]));
        assert!(public_parts(&blob[..blob.len() - 1]).is_none());
        assert!(public_parts(&blob[..10]).is_none());
        blob[0] ^= 1;
        assert!(public_parts(&blob).is_none());
    }
}
