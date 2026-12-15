//! VBS enclave for TEE attestation, platform `azure-vbs`, rung 1: the whole
//! guest relation runs inside VTL1.
//!
//! What runs here: parsing the holder's request and credentials, the same
//! admission checks, credential verification and SPARQL evaluation as every
//! other platform (`sparq_vcq_disclosed::present`, the relation of
//! `protocol::evaluate`), the statement digest, the check that the Microsoft
//! Azure Attestation request carries `rp_data` = BASE64URL(statement digest ||
//! request nonce) for the statement this enclave computed, and the VBS
//! attestation report over SHA-512 of that request. The host only moves bytes
//! and talks to the TPM and MAA.
//!
//! This is a Rust `std` cdylib: the Windows API imports of the standard
//! library are redirected to `vertdll.dll` by import libraries that
//! `../build-std.ps1` generates, and the few functions `vertdll.dll` lacks are
//! supplied by [`shim`].
//!
//! Exports (each an `LPENCLAVE_ROUTINE` taking a pointer to a host-memory
//! call record): `sparq_vbs_ping`, `sparq_vbs_report`, `sparq_vbs_evaluate`
//! and `sparq_vbs_bind`.

#![cfg(windows)]

mod shim;

use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Deserialize;
use sha2::{Digest, Sha256, Sha512};
use sparq_proved_evaluator_model::authenticated_rdf::{Request, SignedCredential};

type Hresult = i32;

// From vertdll.lib.
unsafe extern "system" {
    fn EnclaveGetAttestationReport(
        enclave_data: *const u8,
        report: *mut c_void,
        buffer_size: u32,
        output_size: *mut u32,
    ) -> Hresult;
    fn EnclaveCopyIntoEnclave(
        enclave_address: *mut c_void,
        unsecure_address: *const c_void,
        bytes: usize,
    ) -> Hresult;
    fn EnclaveCopyOutOfEnclave(
        unsecure_address: *mut c_void,
        enclave_address: *const c_void,
        bytes: usize,
    ) -> Hresult;
}

/// IMAGE_ENCLAVE_CONFIG64 (winnt.h).
#[repr(C)]
pub struct ImageEnclaveConfig64 {
    size: u32,
    minimum_required_config_size: u32,
    policy_flags: u32,
    number_of_imports: u32,
    import_list: u32,
    import_entry_size: u32,
    family_id: [u8; 16],
    image_id: [u8; 16],
    image_version: u32,
    security_version: u32,
    enclave_size: u64,
    number_of_threads: u32,
    enclave_flags: u32,
}

/// IMAGE_ENCLAVE_POLICY_DEBUGGABLE, set only with the `debuggable` feature. A
/// debuggable enclave is not confidential: VTL0 debuggers can read its memory.
const POLICY_FLAGS: u32 = if cfg!(feature = "debuggable") { 1 } else { 0 };

/// Read by the loader through the /ENCLAVE linker option.
#[unsafe(no_mangle)]
#[used]
pub static __enclave_config: ImageEnclaveConfig64 = ImageEnclaveConfig64 {
    size: std::mem::size_of::<ImageEnclaveConfig64>() as u32,
    // FIELD_OFFSET(IMAGE_ENCLAVE_CONFIG64, EnclaveFlags)
    minimum_required_config_size: 76,
    policy_flags: POLICY_FLAGS,
    number_of_imports: 0,
    import_list: 0,
    import_entry_size: 0,
    // "sparq-vcq-tee" / "vbs-rung1", zero padded.
    family_id: *b"sparq-vcq-tee\0\0\0",
    image_id: *b"vbs-rung1\0\0\0\0\0\0\0",
    image_version: 1,
    security_version: 1,
    enclave_size: 0x1000_0000,
    number_of_threads: 4,
    // IMAGE_ENCLAVE_FLAG_PRIMARY_IMAGE
    enclave_flags: 1,
};

/// Domain tag of `sparq_vcq_tee::statement_digest`.
const STATEMENT_DOMAIN: &[u8] = b"sparq:vcq:tee-attestation:statement:v1\0";
/// `sparq_vcq_tee::protocol::MAX_MESSAGE_BYTES`.
const MAX_INPUT: u64 = 1 << 20;
const MAX_REQUEST: u64 = 8 << 20;
/// ENCLAVE_REPORT_DATA_LENGTH
const REPORT_DATA_LENGTH: usize = 64;

pub const OK: u32 = 0;
pub const ERR_COPY: u32 = 1;
pub const ERR_SIZE: u32 = 2;
pub const ERR_RP_DATA: u32 = 3;
pub const ERR_REPORT: u32 = 4;
pub const ERR_OUT_SMALL: u32 = 5;
pub const ERR_INPUT: u32 = 6;
pub const ERR_REJECTED: u32 = 7;
pub const ERR_STATE: u32 = 8;
pub const ERR_BUSY: u32 = 9;

/// Host-memory record for `sparq_vbs_report`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ReportCall {
    pub data: [u8; 64],
    pub out: *mut u8,
    pub out_cap: u64,
    pub out_len: u64,
    pub status: u32,
    pub hresult: i32,
}

/// Host-memory record for `sparq_vbs_evaluate`: `input` is the JSON of
/// `sparq_vcq_tee::protocol::EnclaveRequest`; on success `out` receives the
/// statement's JSON, on rejection the reason (UTF-8).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct EvaluateCall {
    pub input: *const u8,
    pub input_len: u64,
    pub out: *mut u8,
    pub out_cap: u64,
    pub out_len: u64,
    pub digest: [u8; 32],
    pub status: u32,
    pub hresult: i32,
}

/// Host-memory record for `sparq_vbs_bind`: `request` is the MAA
/// `report_signed` JSON; `out` receives the VBS report.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BindCall {
    pub request: *const u8,
    pub request_len: u64,
    pub out: *mut u8,
    pub out_cap: u64,
    pub out_len: u64,
    pub status: u32,
    pub hresult: i32,
}

/// `sparq_vcq_tee::protocol::EnclaveRequest`, the same JSON shape.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnclaveRequest {
    request: Request,
    credentials: Vec<SignedCredential>,
    salt: [u8; 32],
}

/// The last evaluated statement's binding: BASE64URL(digest || nonce). One
/// evaluation at a time; `sparq_vbs_bind` consumes it.
struct Pending {
    busy: AtomicBool,
    rp_data: UnsafeCell<Option<Vec<u8>>>,
}
unsafe impl Sync for Pending {}
static PENDING: Pending = Pending {
    busy: AtomicBool::new(false),
    rp_data: UnsafeCell::new(None),
};

fn with_pending<R>(f: impl FnOnce(&mut Option<Vec<u8>>) -> R) -> Result<R, u32> {
    if PENDING.busy.swap(true, Ordering::Acquire) {
        return Err(ERR_BUSY);
    }
    let result = f(unsafe { &mut *PENDING.rp_data.get() });
    PENDING.busy.store(false, Ordering::Release);
    Ok(result)
}

unsafe fn copy_in<T: Copy>(from: *const c_void) -> Option<T> {
    let mut value = std::mem::MaybeUninit::<T>::uninit();
    let hr = unsafe {
        EnclaveCopyIntoEnclave(
            value.as_mut_ptr() as *mut c_void,
            from,
            std::mem::size_of::<T>(),
        )
    };
    (hr >= 0).then(|| unsafe { value.assume_init() })
}

unsafe fn copy_out<T: Copy>(to: *mut c_void, value: &T) -> bool {
    unsafe {
        EnclaveCopyOutOfEnclave(
            to,
            value as *const T as *const c_void,
            std::mem::size_of::<T>(),
        ) >= 0
    }
}

unsafe fn copy_buffer_in(from: *const u8, len: u64, max: u64) -> Result<Vec<u8>, u32> {
    if len > max {
        return Err(ERR_SIZE);
    }
    let mut buffer = Vec::<u8>::with_capacity(len as usize);
    let hr = unsafe {
        EnclaveCopyIntoEnclave(
            buffer.as_mut_ptr() as *mut c_void,
            from as *const c_void,
            len as usize,
        )
    };
    if hr < 0 {
        return Err(ERR_COPY);
    }
    unsafe { buffer.set_len(len as usize) };
    Ok(buffer)
}

/// Writes the VBS attestation report over `data` to host memory at `out`.
unsafe fn report(
    data: &[u8; REPORT_DATA_LENGTH],
    out: *mut u8,
    out_cap: u64,
) -> Result<u64, (u32, i32)> {
    let mut size = 0u32;
    let hr =
        unsafe { EnclaveGetAttestationReport(data.as_ptr(), std::ptr::null_mut(), 0, &mut size) };
    if hr < 0 {
        return Err((ERR_REPORT, hr));
    }
    if u64::from(size) > out_cap {
        return Err((ERR_OUT_SMALL, 0));
    }
    let mut buffer: Vec<u8> = Vec::with_capacity(size as usize);
    let mut written = 0u32;
    let hr = unsafe {
        EnclaveGetAttestationReport(
            data.as_ptr(),
            buffer.as_mut_ptr() as *mut c_void,
            size,
            &mut written,
        )
    };
    if hr < 0 {
        return Err((ERR_REPORT, hr));
    }
    unsafe { buffer.set_len(written as usize) };
    let hr = unsafe {
        EnclaveCopyOutOfEnclave(
            out as *mut c_void,
            buffer.as_ptr() as *const c_void,
            buffer.len(),
        )
    };
    if hr < 0 {
        return Err((ERR_COPY, hr));
    }
    Ok(u64::from(written))
}

/// Enclave call overhead probe: returns its argument.
#[unsafe(no_mangle)]
pub extern "system" fn sparq_vbs_ping(context: *mut c_void) -> *mut c_void {
    context
}

/// A report over 64 bytes the host chooses (report-generation probe).
#[unsafe(no_mangle)]
pub extern "system" fn sparq_vbs_report(context: *mut c_void) -> *mut c_void {
    let Some(mut call) = (unsafe { copy_in::<ReportCall>(context) }) else {
        return ERR_COPY as usize as *mut c_void;
    };
    match unsafe { report(&call.data, call.out, call.out_cap) } {
        Ok(n) => {
            call.out_len = n;
            call.status = OK;
            call.hresult = 0;
        }
        Err((status, hr)) => {
            call.status = status;
            call.hresult = hr;
        }
    }
    unsafe { copy_out(context, &call) };
    call.status as usize as *mut c_void
}

const B64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn base64url(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        let symbols = chunk.len() + 1;
        for i in 0..symbols {
            out.push(B64URL[((n >> (18 - 6 * i)) & 63) as usize]);
        }
    }
    out
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// The bound `rp_data` member must occur exactly once and carry the value the
/// enclave computed.
fn binds_rp_data(request: &[u8], expected: &[u8]) -> bool {
    const KEY: &[u8] = b"\"rp_data\":";
    let Some(at) = find(request, KEY) else {
        return false;
    };
    if find(&request[at + KEY.len()..], KEY).is_some() {
        return false;
    }
    let rest = &request[at + KEY.len()..];
    rest.len() >= expected.len() + 2
        && rest[0] == b'"'
        && &rest[1..1 + expected.len()] == expected
        && rest[1 + expected.len()] == b'"'
}

fn copy_bytes_out(out: *mut u8, out_cap: u64, bytes: &[u8]) -> Result<u64, (u32, i32)> {
    if bytes.len() as u64 > out_cap {
        return Err((ERR_OUT_SMALL, 0));
    }
    let hr = unsafe {
        EnclaveCopyOutOfEnclave(
            out as *mut c_void,
            bytes.as_ptr() as *const c_void,
            bytes.len(),
        )
    };
    if hr < 0 {
        return Err((ERR_COPY, hr));
    }
    Ok(bytes.len() as u64)
}

unsafe fn evaluate(call: &mut EvaluateCall) -> Result<u64, (u32, i32)> {
    let input =
        unsafe { copy_buffer_in(call.input, call.input_len, MAX_INPUT) }.map_err(|s| (s, 0))?;
    let message: EnclaveRequest = serde_json::from_slice(&input).map_err(|_| (ERR_INPUT, 0))?;
    let nonce = message.request.nonce;
    let statement =
        match sparq_vcq_disclosed::present(&message.request, message.credentials, message.salt) {
            Ok((statement, _)) => statement,
            Err(rejected) => {
                let n = copy_bytes_out(call.out, call.out_cap, rejected.0.as_bytes())?;
                call.out_len = n;
                return Err((ERR_REJECTED, 0));
            }
        };
    let json = serde_json::to_vec(&statement).map_err(|_| (ERR_INPUT, 0))?;
    let mut hash = Sha256::new();
    hash.update(STATEMENT_DOMAIN);
    hash.update(&json);
    let digest: [u8; 32] = hash.finalize().into();
    call.digest = digest;
    let mut bound = [0u8; 64];
    bound[..32].copy_from_slice(&digest);
    bound[32..].copy_from_slice(&nonce);
    with_pending(|pending| *pending = Some(base64url(&bound))).map_err(|s| (s, 0))?;
    copy_bytes_out(call.out, call.out_cap, &json)
}

/// Evaluates the holder's request over its credentials inside the enclave
/// and remembers the statement's `rp_data` binding.
#[unsafe(no_mangle)]
pub extern "system" fn sparq_vbs_evaluate(context: *mut c_void) -> *mut c_void {
    let Some(mut call) = (unsafe { copy_in::<EvaluateCall>(context) }) else {
        return ERR_COPY as usize as *mut c_void;
    };
    call.out_len = 0;
    match unsafe { evaluate(&mut call) } {
        Ok(n) => {
            call.out_len = n;
            call.status = OK;
            call.hresult = 0;
        }
        Err((status, hr)) => {
            call.status = status;
            call.hresult = hr;
        }
    }
    unsafe { copy_out(context, &call) };
    call.status as usize as *mut c_void
}

unsafe fn bind(call: &mut BindCall) -> Result<u64, (u32, i32)> {
    let expected = with_pending(|pending| pending.take())
        .map_err(|s| (s, 0))?
        .ok_or((ERR_STATE, 0))?;
    let request = unsafe { copy_buffer_in(call.request, call.request_len, MAX_REQUEST) }
        .map_err(|s| (s, 0))?;
    if !binds_rp_data(&request, &expected) {
        return Err((ERR_RP_DATA, 0));
    }
    let data: [u8; REPORT_DATA_LENGTH] = Sha512::digest(&request).into();
    unsafe { report(&data, call.out, call.out_cap) }
}

/// Checks that the attestation request binds the statement this enclave
/// last evaluated and its request nonce, and reports over SHA-512 of it.
#[unsafe(no_mangle)]
pub extern "system" fn sparq_vbs_bind(context: *mut c_void) -> *mut c_void {
    let Some(mut call) = (unsafe { copy_in::<BindCall>(context) }) else {
        return ERR_COPY as usize as *mut c_void;
    };
    match unsafe { bind(&mut call) } {
        Ok(n) => {
            call.out_len = n;
            call.status = OK;
            call.hresult = 0;
        }
        Err((status, hr)) => {
            call.status = status;
            call.hresult = hr;
        }
    }
    unsafe { copy_out(context, &call) };
    call.status as usize as *mut c_void
}
