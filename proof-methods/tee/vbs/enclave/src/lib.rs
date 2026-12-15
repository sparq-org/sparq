//! VBS enclave for TEE attestation, platform `azure-vbs`, rung 2.
//!
//! What runs here, inside VTL1: the statement digest (SHA-256 over the method's
//! domain tag and the statement's JSON, exactly as
//! `sparq_vcq_tee::statement_digest`), the check that the Microsoft Azure
//! Attestation request the host assembled carries `rp_data` =
//! BASE64URL(statement digest || request nonce), the SHA-512 of that request's
//! `report_signed` member, and the VBS attestation report over that hash
//! (`EnclaveGetAttestationReport`). Credential verification and SPARQL
//! evaluation run in the host process, outside the enclave.
//!
//! Exports (each an `LPENCLAVE_ROUTINE` taking a pointer to a host-memory
//! call record, copied in and out with the enclave memory accessors):
//! `sparq_vbs_ping`, `sparq_vbs_report` and `sparq_vbs_attest`.

#![no_std]

extern crate alloc;

use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};
use core::ffi::c_void;
use sha2::{Digest, Sha256, Sha512};

type Hresult = i32;

// Resolved from vertdll.lib, which build.rs passes to the linker.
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
    fn GetProcessHeap() -> *mut c_void;
    fn HeapAlloc(heap: *mut c_void, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: *mut c_void, flags: u32, memory: *mut c_void) -> i32;
}

/// The enclave heap (vertdll's process heap inside VTL1). Allocations are
/// 16-byte aligned; larger alignments are refused.
struct EnclaveHeap;

unsafe impl GlobalAlloc for EnclaveHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.align() > 16 {
            return core::ptr::null_mut();
        }
        unsafe { HeapAlloc(GetProcessHeap(), 0, layout.size().max(1)) as *mut u8 }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, _layout: Layout) {
        unsafe {
            HeapFree(GetProcessHeap(), 0, pointer as *mut c_void);
        }
    }
}

#[global_allocator]
static HEAP: EnclaveHeap = EnclaveHeap;

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo<'_>) -> ! {
    // Fail fast: an illegal instruction ends the host process rather than
    // leaving the calling thread spinning in VTL1.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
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
    size: core::mem::size_of::<ImageEnclaveConfig64>() as u32,
    // FIELD_OFFSET(IMAGE_ENCLAVE_CONFIG64, EnclaveFlags)
    minimum_required_config_size: 76,
    policy_flags: POLICY_FLAGS,
    number_of_imports: 0,
    import_list: 0,
    import_entry_size: 0,
    // "sparq-vcq-tee" / "vbs-rung2", zero padded.
    family_id: *b"sparq-vcq-tee\0\0\0",
    image_id: *b"vbs-rung2\0\0\0\0\0\0\0",
    image_version: 1,
    security_version: 1,
    enclave_size: 0x1000_0000,
    number_of_threads: 4,
    // IMAGE_ENCLAVE_FLAG_PRIMARY_IMAGE
    enclave_flags: 1,
};

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(
    _instance: *mut c_void,
    _reason: u32,
    _reserved: *mut c_void,
) -> i32 {
    1
}

/// Domain tag of `sparq_vcq_tee::statement_digest`.
const STATEMENT_DOMAIN: &[u8] = b"sparq:vcq:tee-attestation:statement:v1\0";
const MAX_STATEMENT: u64 = 1 << 20;
const MAX_REQUEST: u64 = 8 << 20;
/// ENCLAVE_REPORT_DATA_LENGTH
const REPORT_DATA_LENGTH: usize = 64;

pub const OK: u32 = 0;
pub const ERR_COPY: u32 = 1;
pub const ERR_SIZE: u32 = 2;
pub const ERR_RP_DATA: u32 = 3;
pub const ERR_REPORT: u32 = 4;
pub const ERR_OUT_SMALL: u32 = 5;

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

/// Host-memory record for `sparq_vbs_attest`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct AttestCall {
    pub statement: *const u8,
    pub statement_len: u64,
    pub nonce: [u8; 32],
    pub request: *const u8,
    pub request_len: u64,
    pub out: *mut u8,
    pub out_cap: u64,
    pub out_len: u64,
    /// The statement digest the enclave computed, for the host's log.
    pub digest: [u8; 32],
    pub status: u32,
    pub hresult: i32,
}

unsafe fn copy_in<T: Copy>(from: *const c_void) -> Option<T> {
    let mut value = core::mem::MaybeUninit::<T>::uninit();
    let hr = unsafe {
        EnclaveCopyIntoEnclave(
            value.as_mut_ptr() as *mut c_void,
            from,
            core::mem::size_of::<T>(),
        )
    };
    (hr >= 0).then(|| unsafe { value.assume_init() })
}

unsafe fn copy_out<T: Copy>(to: *mut c_void, value: &T) -> bool {
    unsafe {
        EnclaveCopyOutOfEnclave(
            to,
            value as *const T as *const c_void,
            core::mem::size_of::<T>(),
        ) >= 0
    }
}

unsafe fn copy_buffer_in(from: *const u8, len: u64, max: u64) -> Result<Vec<u8>, u32> {
    if len > max {
        return Err(ERR_SIZE);
    }
    let mut buffer = Vec::with_capacity(len as usize);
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
        unsafe { EnclaveGetAttestationReport(data.as_ptr(), core::ptr::null_mut(), 0, &mut size) };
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

unsafe fn attest(call: &mut AttestCall) -> Result<u64, (u32, i32)> {
    let statement = unsafe { copy_buffer_in(call.statement, call.statement_len, MAX_STATEMENT) }
        .map_err(|s| (s, 0))?;
    let mut hash = Sha256::new();
    hash.update(STATEMENT_DOMAIN);
    hash.update(&statement);
    let digest: [u8; 32] = hash.finalize().into();
    call.digest = digest;
    let mut bound = [0u8; 64];
    bound[..32].copy_from_slice(&digest);
    bound[32..].copy_from_slice(&call.nonce);
    let expected = base64url(&bound);

    let request = unsafe { copy_buffer_in(call.request, call.request_len, MAX_REQUEST) }
        .map_err(|s| (s, 0))?;
    if !binds_rp_data(&request, &expected) {
        return Err((ERR_RP_DATA, 0));
    }
    let data: [u8; REPORT_DATA_LENGTH] = Sha512::digest(&request).into();
    unsafe { report(&data, call.out, call.out_cap) }
}

/// Hashes the statement, checks the attestation request binds it and the
/// nonce through `rp_data`, and reports over SHA-512(`report_signed`).
#[unsafe(no_mangle)]
pub extern "system" fn sparq_vbs_attest(context: *mut c_void) -> *mut c_void {
    let Some(mut call) = (unsafe { copy_in::<AttestCall>(context) }) else {
        return ERR_COPY as usize as *mut c_void;
    };
    match unsafe { attest(&mut call) } {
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
