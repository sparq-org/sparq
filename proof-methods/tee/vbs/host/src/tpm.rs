//! Raw TPM 2.0 commands through the Windows TPM Base Services (TBS): the
//! measured-boot log, PCR values, the Azure vTPM attestation key (AK) and its
//! certificate, and quotes. Only what the Azure Attestation TPM protocol needs.

use std::ffi::c_void;

use windows_sys::Win32::System::TpmBaseServices::{
    TBS_COMMAND_LOCALITY_ZERO, TBS_COMMAND_PRIORITY_NORMAL, TBS_CONTEXT_PARAMS2,
    TBS_CONTEXT_VERSION_TWO, TBS_TCGLOG_SRTM_CURRENT, Tbsi_Context_Create, Tbsi_Get_TCG_Log_Ex,
    Tbsip_Context_Close, Tbsip_Submit_Command,
};

/// Persistent handle of the Azure vTPM attestation key.
pub const AZURE_AK_HANDLE: u32 = 0x8100_0003;
/// NV index of the Azure vTPM AK certificate.
pub const AZURE_AK_CERT_NV: u32 = 0x01C1_01D0;

const ST_NO_SESSIONS: u16 = 0x8001;
const ST_SESSIONS: u16 = 0x8002;
const CC_NV_READ: u32 = 0x0000_014E;
const CC_QUOTE: u32 = 0x0000_0158;
const CC_NV_READ_PUBLIC: u32 = 0x0000_0169;
const CC_READ_PUBLIC: u32 = 0x0000_0173;
const CC_PCR_READ: u32 = 0x0000_017E;
const RS_PW: u32 = 0x4000_0009;
const RH_OWNER: u32 = 0x4000_0001;
pub const ALG_SHA256: u16 = 0x000B;
const ALG_NULL: u16 = 0x0010;
const ALG_RSASSA: u16 = 0x0014;
const ALG_RSA: u16 = 0x0001;

pub struct Tpm(*mut c_void);

impl Drop for Tpm {
    fn drop(&mut self) {
        unsafe { Tbsip_Context_Close(self.0) };
    }
}

/// Big-endian reader over a TPM response.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.0.len() < n {
            return Err("short TPM response".into());
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Ok(head)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn tpm2b(&mut self) -> Result<&'a [u8], String> {
        let n = self.u16()? as usize;
        self.take(n)
    }
}

fn command(tag: u16, code: u32, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(10 + body.len());
    out.extend_from_slice(&tag.to_be_bytes());
    out.extend_from_slice(&((10 + body.len()) as u32).to_be_bytes());
    out.extend_from_slice(&code.to_be_bytes());
    out.extend_from_slice(body);
    out
}

/// An empty-password authorisation area for one handle.
fn password_session() -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&9u32.to_be_bytes());
    out.extend_from_slice(&RS_PW.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes()); // nonce
    out.push(0); // session attributes
    out.extend_from_slice(&0u16.to_be_bytes()); // hmac
    out
}

fn pcr_selection(hash: u16, mask: u32) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&1u32.to_be_bytes());
    out.extend_from_slice(&hash.to_be_bytes());
    out.push(3);
    out.extend_from_slice(&[mask as u8, (mask >> 8) as u8, (mask >> 16) as u8]);
    out
}

/// The AK's public area, decoded for the JWK.
pub struct RsaPublic {
    pub modulus: Vec<u8>,
    pub exponent: u32,
    pub scheme: u16,
    pub scheme_hash: u16,
    pub tpmt_public: Vec<u8>,
}

/// A quote's TPMS_ATTEST and TPMT_SIGNATURE, as the TPM returned them.
pub struct Quote {
    pub attest: Vec<u8>,
    pub signature: Vec<u8>,
}

impl Tpm {
    pub fn open() -> Result<Self, String> {
        let mut params = TBS_CONTEXT_PARAMS2 {
            version: TBS_CONTEXT_VERSION_TWO,
            ..Default::default()
        };
        // includeTpm20
        params.Anonymous.asUINT32 = 1 << 2;
        let mut context = std::ptr::null_mut();
        let rc = unsafe { Tbsi_Context_Create(&params as *const _ as *const _, &mut context) };
        if rc != 0 {
            return Err(format!("Tbsi_Context_Create: 0x{rc:08x}"));
        }
        Ok(Self(context))
    }

    fn submit(&self, cmd: &[u8]) -> Result<Vec<u8>, String> {
        let mut out = vec![0u8; 8192];
        let mut len = out.len() as u32;
        let rc = unsafe {
            Tbsip_Submit_Command(
                self.0,
                TBS_COMMAND_LOCALITY_ZERO,
                TBS_COMMAND_PRIORITY_NORMAL,
                cmd.as_ptr(),
                cmd.len() as u32,
                out.as_mut_ptr(),
                &mut len,
            )
        };
        if rc != 0 {
            return Err(format!("Tbsip_Submit_Command: 0x{rc:08x}"));
        }
        out.truncate(len as usize);
        let mut r = Reader(&out);
        let _tag = r.u16()?;
        let _size = r.u32()?;
        let code = r.u32()?;
        if code != 0 {
            return Err(format!("TPM response code 0x{code:08x}"));
        }
        Ok(out)
    }

    /// TPM2_ReadPublic of an RSA key.
    pub fn read_public(&self, handle: u32) -> Result<RsaPublic, String> {
        let response = self.submit(&command(
            ST_NO_SESSIONS,
            CC_READ_PUBLIC,
            &handle.to_be_bytes(),
        ))?;
        let mut r = Reader(&response[10..]);
        let tpmt_public = r.tpm2b()?.to_vec();
        let mut p = Reader(&tpmt_public);
        if p.u16()? != ALG_RSA {
            return Err("AK is not an RSA key".into());
        }
        let _name_alg = p.u16()?;
        let _attributes = p.u32()?;
        let _policy = p.tpm2b()?;
        let symmetric = p.u16()?;
        if symmetric != ALG_NULL {
            p.u16()?;
            p.u16()?;
        }
        let scheme = p.u16()?;
        let scheme_hash = if scheme != ALG_NULL { p.u16()? } else { 0 };
        let _bits = p.u16()?;
        let exponent = match p.u32()? {
            0 => 65537,
            e => e,
        };
        let modulus = p.tpm2b()?.to_vec();
        Ok(RsaPublic {
            modulus,
            exponent,
            scheme,
            scheme_hash,
            tpmt_public,
        })
    }

    /// The contents of an NV index, read with the index's own (empty) auth,
    /// or with the owner's if that fails.
    pub fn nv_read(&self, index: u32) -> Result<Vec<u8>, String> {
        let response = self.submit(&command(
            ST_NO_SESSIONS,
            CC_NV_READ_PUBLIC,
            &index.to_be_bytes(),
        ))?;
        let mut r = Reader(&response[10..]);
        let nv_public = r.tpm2b()?;
        let mut p = Reader(nv_public);
        let _index = p.u32()?;
        let _name_alg = p.u16()?;
        let _attributes = p.u32()?;
        let _policy = p.tpm2b()?;
        let size = p.u16()? as usize;
        let mut out = Vec::with_capacity(size);
        let mut auth = index;
        while out.len() < size {
            let chunk = (size - out.len()).min(768) as u16;
            let mut body = Vec::new();
            body.extend_from_slice(&auth.to_be_bytes());
            body.extend_from_slice(&index.to_be_bytes());
            body.extend_from_slice(&password_session());
            body.extend_from_slice(&chunk.to_be_bytes());
            body.extend_from_slice(&(out.len() as u16).to_be_bytes());
            let response = match self.submit(&command(ST_SESSIONS, CC_NV_READ, &body)) {
                Ok(response) => response,
                Err(e) if auth == index && out.is_empty() => {
                    auth = RH_OWNER;
                    let _ = e;
                    continue;
                }
                Err(e) => return Err(format!("NV_Read 0x{index:08x}: {e}")),
            };
            let mut r = Reader(&response[10..]);
            let _parameter_size = r.u32()?;
            out.extend_from_slice(r.tpm2b()?);
        }
        Ok(out)
    }

    /// SHA-256 PCRs 0-23, in index order.
    pub fn pcrs_sha256(&self) -> Result<Vec<(u32, Vec<u8>)>, String> {
        let mut wanted: u32 = 0x00FF_FFFF;
        let mut out = Vec::new();
        while wanted != 0 {
            let response = self.submit(&command(
                ST_NO_SESSIONS,
                CC_PCR_READ,
                &pcr_selection(ALG_SHA256, wanted),
            ))?;
            let mut r = Reader(&response[10..]);
            let _counter = r.u32()?;
            let count = r.u32()?;
            let mut got = 0u32;
            for _ in 0..count {
                let _hash = r.u16()?;
                let n = r.u8()? as usize;
                let bytes = r.take(n)?;
                for (i, b) in bytes.iter().enumerate() {
                    got |= u32::from(*b) << (8 * i);
                }
            }
            let digests = r.u32()?;
            let mut values = Vec::new();
            for _ in 0..digests {
                values.push(r.tpm2b()?.to_vec());
            }
            let indices: Vec<u32> = (0..24).filter(|i| got & (1 << i) != 0).collect();
            if indices.is_empty() || indices.len() != values.len() {
                return Err("PCR_Read returned no PCRs".into());
            }
            for (index, value) in indices.into_iter().zip(values) {
                out.push((index, value));
            }
            wanted &= !got;
        }
        out.sort_by_key(|(i, _)| *i);
        Ok(out)
    }

    /// TPM2_Quote over SHA-256 PCRs 0-23 with `qualifying_data`, signed by the
    /// key at `handle` with its own scheme (RSASSA-SHA256 if it has none).
    pub fn quote(&self, handle: u32, scheme: u16, qualifying_data: &[u8]) -> Result<Quote, String> {
        let mut body = Vec::new();
        body.extend_from_slice(&handle.to_be_bytes());
        body.extend_from_slice(&password_session());
        body.extend_from_slice(&(qualifying_data.len() as u16).to_be_bytes());
        body.extend_from_slice(qualifying_data);
        if scheme == ALG_NULL {
            body.extend_from_slice(&ALG_RSASSA.to_be_bytes());
            body.extend_from_slice(&ALG_SHA256.to_be_bytes());
        } else {
            body.extend_from_slice(&ALG_NULL.to_be_bytes());
        }
        body.extend_from_slice(&pcr_selection(ALG_SHA256, 0x00FF_FFFF));
        let response = self.submit(&command(ST_SESSIONS, CC_QUOTE, &body))?;
        let mut r = Reader(&response[10..]);
        let _parameter_size = r.u32()?;
        let attest = r.tpm2b()?.to_vec();
        let start = r.0;
        let sig_alg = r.u16()?;
        if sig_alg != ALG_RSASSA && sig_alg != 0x0016 {
            return Err(format!(
                "unexpected quote signature algorithm 0x{sig_alg:04x}"
            ));
        }
        let _hash = r.u16()?;
        let sig = r.tpm2b()?;
        let signature = start[..4 + 2 + sig.len()].to_vec();
        Ok(Quote { attest, signature })
    }
}

/// The current SRTM measured-boot (TCG) log.
pub fn tcg_log() -> Result<Vec<u8>, String> {
    let mut size = 0u32;
    let rc =
        unsafe { Tbsi_Get_TCG_Log_Ex(TBS_TCGLOG_SRTM_CURRENT, std::ptr::null_mut(), &mut size) };
    if rc != 0 && size == 0 {
        return Err(format!("Tbsi_Get_TCG_Log_Ex size: 0x{rc:08x}"));
    }
    let mut out = vec![0u8; size as usize];
    let rc = unsafe { Tbsi_Get_TCG_Log_Ex(TBS_TCGLOG_SRTM_CURRENT, out.as_mut_ptr(), &mut size) };
    if rc != 0 {
        return Err(format!("Tbsi_Get_TCG_Log_Ex: 0x{rc:08x}"));
    }
    out.truncate(size as usize);
    Ok(out)
}
