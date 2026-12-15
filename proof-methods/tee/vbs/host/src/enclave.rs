//! Host side of the VBS enclave: create, load, initialise and call it, and
//! decode the attestation report it returns.

use std::ffi::c_void;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
use windows_sys::Win32::System::Threading::GetCurrentProcess;

type Bool = i32;

// Host-side enclave API (enclaveapi.h), from onecore.lib as the VBS enclave
// development guide prescribes.
#[link(name = "onecore")]
unsafe extern "system" {
    fn IsEnclaveTypeSupported(enclave_type: u32) -> Bool;
    fn CreateEnclave(
        process: HANDLE,
        address: *const c_void,
        size: usize,
        initial_commitment: usize,
        enclave_type: u32,
        information: *const c_void,
        information_length: u32,
        enclave_error: *mut u32,
    ) -> *mut c_void;
    fn LoadEnclaveImageW(address: *const c_void, image_name: *const u16) -> Bool;
    fn InitializeEnclave(
        process: HANDLE,
        address: *const c_void,
        information: *const c_void,
        information_length: u32,
        enclave_error: *mut u32,
    ) -> Bool;
    fn CallEnclave(
        routine: isize,
        parameter: *const c_void,
        wait_for_thread: Bool,
        return_value: *mut *mut c_void,
    ) -> Bool;
    fn TerminateEnclave(address: *const c_void, wait: Bool) -> Bool;
    fn DeleteEnclave(address: *const c_void) -> Bool;
}

const ENCLAVE_TYPE_VBS: u32 = 0x10;
const ENCLAVE_VBS_FLAG_DEBUG: u32 = 1;

#[repr(C)]
struct EnclaveCreateInfoVbs {
    flags: u32,
    owner_id: [u8; 32],
}

#[repr(C)]
struct EnclaveInitInfoVbs {
    length: u32,
    thread_count: u32,
}

/// Mirrors the enclave's `ReportCall`.
#[repr(C)]
pub struct ReportCall {
    pub data: [u8; 64],
    pub out: *mut u8,
    pub out_cap: u64,
    pub out_len: u64,
    pub status: u32,
    pub hresult: i32,
}

/// Mirrors the enclave's `AttestCall`.
#[repr(C)]
pub struct AttestCall {
    pub statement: *const u8,
    pub statement_len: u64,
    pub nonce: [u8; 32],
    pub request: *const u8,
    pub request_len: u64,
    pub out: *mut u8,
    pub out_cap: u64,
    pub out_len: u64,
    pub digest: [u8; 32],
    pub status: u32,
    pub hresult: i32,
}

/// Mirrors the rung-1 enclave's `EvaluateCall`.
#[repr(C)]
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

/// Mirrors the rung-1 enclave's `BindCall`.
#[repr(C)]
pub struct BindCall {
    pub request: *const u8,
    pub request_len: u64,
    pub out: *mut u8,
    pub out_cap: u64,
    pub out_len: u64,
    pub status: u32,
    pub hresult: i32,
}

/// Status the rung-1 enclave returns when the relation rejects the request.
pub const STATUS_REJECTED: u32 = 7;

pub struct Enclave {
    base: *mut c_void,
    ping: isize,
    report: isize,
    /// Rung 2: `sparq_vbs_attest`.
    attest: Option<isize>,
    /// Rung 1: `sparq_vbs_evaluate` and `sparq_vbs_bind`.
    evaluate: Option<isize>,
    bind: Option<isize>,
}

impl Drop for Enclave {
    fn drop(&mut self) {
        // As the VBS enclave development guide does: terminate (waiting for
        // the enclave's threads), then delete.
        unsafe {
            TerminateEnclave(self.base, 1);
            DeleteEnclave(self.base);
        }
    }
}

impl Enclave {
    /// Terminates and deletes the enclave, reporting either step's failure.
    pub fn close(self) -> Result<(), String> {
        let base = self.base;
        std::mem::forget(self);
        if unsafe { TerminateEnclave(base, 1) } == 0 {
            let error = last_error();
            unsafe { DeleteEnclave(base) };
            return Err(format!("TerminateEnclave: {error}"));
        }
        if unsafe { DeleteEnclave(base) } == 0 {
            return Err(format!("DeleteEnclave: {}", last_error()));
        }
        Ok(())
    }
}

pub fn vbs_supported() -> bool {
    unsafe { IsEnclaveTypeSupported(ENCLAVE_TYPE_VBS) != 0 }
}

fn last_error() -> String {
    std::io::Error::last_os_error().to_string()
}

fn routine(base: *mut c_void, name: &[u8]) -> Result<isize, String> {
    let address = unsafe { GetProcAddress(base as _, name.as_ptr()) };
    match address {
        Some(f) => Ok(f as isize),
        None => Err(format!(
            "enclave export {} missing: {}",
            String::from_utf8_lossy(&name[..name.len() - 1]),
            last_error()
        )),
    }
}

impl Enclave {
    /// CreateEnclave, LoadEnclaveImageW, InitializeEnclave. `debug` sets
    /// ENCLAVE_VBS_FLAG_DEBUG (only effective with a debuggable image).
    pub fn load(image: &str, owner_id: [u8; 32], debug: bool) -> Result<Self, String> {
        let info = EnclaveCreateInfoVbs {
            flags: if debug { ENCLAVE_VBS_FLAG_DEBUG } else { 0 },
            owner_id,
        };
        let mut error = 0u32;
        let base = unsafe {
            CreateEnclave(
                GetCurrentProcess(),
                std::ptr::null(),
                0x1000_0000,
                0,
                ENCLAVE_TYPE_VBS,
                &info as *const _ as *const c_void,
                std::mem::size_of::<EnclaveCreateInfoVbs>() as u32,
                &mut error,
            )
        };
        if base.is_null() {
            return Err(format!(
                "CreateEnclave: {} (enclave error {error})",
                last_error()
            ));
        }
        let wide: Vec<u16> = image.encode_utf16().chain(std::iter::once(0)).collect();
        if unsafe { LoadEnclaveImageW(base, wide.as_ptr()) } == 0 {
            let e = last_error();
            unsafe { DeleteEnclave(base) };
            return Err(format!("LoadEnclaveImageW {image}: {e}"));
        }
        let init = EnclaveInitInfoVbs {
            length: std::mem::size_of::<EnclaveInitInfoVbs>() as u32,
            thread_count: 1,
        };
        if unsafe {
            InitializeEnclave(
                GetCurrentProcess(),
                base,
                &init as *const _ as *const c_void,
                init.length,
                &mut error,
            )
        } == 0
        {
            let e = last_error();
            unsafe { DeleteEnclave(base) };
            return Err(format!("InitializeEnclave: {e} (enclave error {error})"));
        }
        let routines = (|| {
            Ok::<_, String>((
                routine(base, b"sparq_vbs_ping\0")?,
                routine(base, b"sparq_vbs_report\0")?,
            ))
        })();
        let (ping, report) = match routines {
            Ok(r) => r,
            Err(e) => {
                unsafe { DeleteEnclave(base) };
                return Err(e);
            }
        };
        Ok(Self {
            base,
            ping,
            report,
            attest: routine(base, b"sparq_vbs_attest\0").ok(),
            evaluate: routine(base, b"sparq_vbs_evaluate\0").ok(),
            bind: routine(base, b"sparq_vbs_bind\0").ok(),
        })
    }

    fn call(&self, routine: isize, parameter: *mut c_void) -> Result<usize, String> {
        let mut ret = std::ptr::null_mut();
        if unsafe { CallEnclave(routine, parameter, 1, &mut ret) } == 0 {
            return Err(format!("CallEnclave: {}", last_error()));
        }
        Ok(ret as usize)
    }

    /// Round trip into the enclave and back, doing nothing.
    pub fn ping(&self) -> Result<(), String> {
        let marker = 0x5eed_usize as *mut c_void;
        match self.call(self.ping, marker)? {
            0x5eed => Ok(()),
            other => Err(format!("ping returned {other:#x}")),
        }
    }

    /// A VBS attestation report over `data`.
    pub fn report(&self, data: [u8; 64]) -> Result<Vec<u8>, String> {
        let mut out = vec![0u8; 16 * 1024];
        let mut call = ReportCall {
            data,
            out: out.as_mut_ptr(),
            out_cap: out.len() as u64,
            out_len: 0,
            status: u32::MAX,
            hresult: 0,
        };
        self.call(self.report, &mut call as *mut _ as *mut c_void)?;
        if call.status != 0 {
            return Err(format!(
                "enclave report: status {} hresult 0x{:08x}",
                call.status, call.hresult
            ));
        }
        out.truncate(call.out_len as usize);
        Ok(out)
    }

    /// The enclave hashes `statement` (its JSON), checks `request` (the
    /// `report_signed` JSON) carries rp_data = digest || nonce, and reports
    /// over SHA-512(`request`). Returns (report, digest).
    pub fn attest(
        &self,
        statement: &[u8],
        nonce: [u8; 32],
        request: &[u8],
    ) -> Result<(Vec<u8>, [u8; 32]), String> {
        let mut out = vec![0u8; 16 * 1024];
        let mut call = AttestCall {
            statement: statement.as_ptr(),
            statement_len: statement.len() as u64,
            nonce,
            request: request.as_ptr(),
            request_len: request.len() as u64,
            out: out.as_mut_ptr(),
            out_cap: out.len() as u64,
            out_len: 0,
            digest: [0; 32],
            status: u32::MAX,
            hresult: 0,
        };
        self.call(
            self.attest.ok_or("enclave has no sparq_vbs_attest")?,
            &mut call as *mut _ as *mut c_void,
        )?;
        if call.status != 0 {
            return Err(format!(
                "enclave attest: status {} hresult 0x{:08x}",
                call.status, call.hresult
            ));
        }
        out.truncate(call.out_len as usize);
        Ok((out, call.digest))
    }
}

impl Enclave {
    /// Whether this is the rung-1 image (evaluation inside the enclave).
    pub fn evaluates(&self) -> bool {
        self.evaluate.is_some() && self.bind.is_some()
    }

    /// Rung 1: the enclave evaluates `input` (the JSON of
    /// `protocol::EnclaveRequest`) and returns the statement's JSON and its
    /// digest; a rejection by the relation comes back as `Err` with its reason.
    pub fn evaluate(&self, input: &[u8]) -> Result<(Vec<u8>, [u8; 32]), String> {
        let mut out = vec![0u8; 1 << 20];
        let mut call = EvaluateCall {
            input: input.as_ptr(),
            input_len: input.len() as u64,
            out: out.as_mut_ptr(),
            out_cap: out.len() as u64,
            out_len: 0,
            digest: [0; 32],
            status: u32::MAX,
            hresult: 0,
        };
        self.call(
            self.evaluate.ok_or("enclave has no sparq_vbs_evaluate")?,
            &mut call as *mut _ as *mut c_void,
        )?;
        out.truncate(call.out_len as usize);
        match call.status {
            0 => Ok((out, call.digest)),
            STATUS_REJECTED => Err(format!(
                "rejected in enclave: {}",
                String::from_utf8_lossy(&out)
            )),
            status => Err(format!(
                "enclave evaluate: status {status} hresult 0x{:08x}",
                call.hresult
            )),
        }
    }

    /// Rung 1: the enclave checks `request` (the `report_signed` JSON) binds
    /// the statement it last evaluated and reports over SHA-512(`request`).
    pub fn bind(&self, request: &[u8]) -> Result<Vec<u8>, String> {
        let mut out = vec![0u8; 16 * 1024];
        let mut call = BindCall {
            request: request.as_ptr(),
            request_len: request.len() as u64,
            out: out.as_mut_ptr(),
            out_cap: out.len() as u64,
            out_len: 0,
            status: u32::MAX,
            hresult: 0,
        };
        self.call(
            self.bind.ok_or("enclave has no sparq_vbs_bind")?,
            &mut call as *mut _ as *mut c_void,
        )?;
        if call.status != 0 {
            return Err(format!(
                "enclave bind: status {} hresult 0x{:08x}",
                call.status, call.hresult
            ));
        }
        out.truncate(call.out_len as usize);
        Ok(out)
    }
}

/// The fields of a VBS enclave attestation report (winnt.h
/// VBS_ENCLAVE_REPORT_PKG_HEADER, VBS_ENCLAVE_REPORT, ENCLAVE_IDENTITY).
#[derive(Debug)]
pub struct ReportFields {
    pub package_size: u32,
    pub version: u32,
    pub signature_scheme: u32,
    pub signed_statement_size: u32,
    pub signature_size: u32,
    pub report_version: u32,
    pub enclave_data: Vec<u8>,
    pub owner_id: Vec<u8>,
    pub unique_id: Vec<u8>,
    pub author_id: Vec<u8>,
    pub family_id: Vec<u8>,
    pub image_id: Vec<u8>,
    pub enclave_svn: u32,
    pub secure_kernel_svn: u32,
    pub platform_svn: u32,
    pub flags: u32,
    pub signing_level: u32,
    pub enclave_type: u32,
}

pub fn parse_report(report: &[u8]) -> Result<ReportFields, String> {
    let u32_at = |at: usize| -> Result<u32, String> {
        report
            .get(at..at + 4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .ok_or_else(|| "short report".to_string())
    };
    let bytes = |at: usize, n: usize| -> Result<Vec<u8>, String> {
        report
            .get(at..at + n)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| "short report".to_string())
    };
    // Package header: 6 x u32.
    let h = 24;
    // VBS_ENCLAVE_REPORT: ReportSize, ReportVersion, EnclaveData[64], ENCLAVE_IDENTITY.
    let id = h + 8 + 64;
    Ok(ReportFields {
        package_size: u32_at(0)?,
        version: u32_at(4)?,
        signature_scheme: u32_at(8)?,
        signed_statement_size: u32_at(12)?,
        signature_size: u32_at(16)?,
        report_version: u32_at(h + 4)?,
        enclave_data: bytes(h + 8, 64)?,
        owner_id: bytes(id, 32)?,
        unique_id: bytes(id + 32, 32)?,
        author_id: bytes(id + 64, 32)?,
        family_id: bytes(id + 96, 16)?,
        image_id: bytes(id + 112, 16)?,
        enclave_svn: u32_at(id + 128)?,
        secure_kernel_svn: u32_at(id + 132)?,
        platform_svn: u32_at(id + 136)?,
        flags: u32_at(id + 140)?,
        signing_level: u32_at(id + 144)?,
        enclave_type: u32_at(id + 148)?,
    })
}
