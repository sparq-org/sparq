//! Windows functions the Rust standard library (and the static CRT) import
//! that `vertdll.dll` does not export. Each is defined here under its own name
//! and as its `__imp_` import-table pointer, so the linker never looks for it
//! in an import library.
//!
//! None of them is on the evaluation path: they serve stdio, environment
//! variables, the working directory, dynamic loading, wall-clock time, fibre
//! local storage and the backtrace mutex. Inside the enclave there is no
//! console, no environment, no trusted wall clock and no loader, so each
//! reports failure (or an empty value) the way the real function would. The
//! two exceptions: `ProcessPrng` draws from the enclave's `BCryptGenRandom`,
//! and fibre local storage maps to thread local storage (destructors are not
//! run).

#![allow(non_snake_case, clippy::missing_safety_doc)]

use std::ffi::c_void;

type Bool = i32;
type Handle = *mut c_void;

const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_MOD_NOT_FOUND: u32 = 126;
const ERROR_ENVVAR_NOT_FOUND: u32 = 203;
const WAIT_FAILED: u32 = 0xFFFF_FFFF;
const STATUS_NOT_IMPLEMENTED: i32 = 0xC000_0002_u32 as i32;
const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 2;

unsafe extern "system" {
    fn SetLastError(code: u32);
    fn TlsAlloc() -> u32;
    fn TlsSetValue(index: u32, value: *mut c_void) -> Bool;
    fn TlsFree(index: u32) -> Bool;
    fn BCryptGenRandom(algorithm: Handle, buffer: *mut u8, length: u32, flags: u32) -> i32;
}

/// Defines the function under its import name `$name` and the import-table
/// pointer `__imp_$name`, both in assembly so that neither becomes a DLL
/// export (a Rust `#[no_mangle]` item would).
macro_rules! shim {
    ($imp:ident, $name:ident ( $($arg:ident : $ty:ty),* ) -> $ret:ty $body:block) => {
        unsafe extern "system" fn $name($($arg: $ty),*) -> $ret $body
        std::arch::global_asm!(
            concat!(".section .rdata,\"dr\"\n.p2align 3\n.globl ", stringify!($imp), "\n", stringify!($imp), ":\n.quad {f}\n"),
            concat!(".text\n.globl ", stringify!($name), "\n.p2align 4\n", stringify!($name), ":\njmp {f}\n"),
            f = sym $name,
        );
    };
}

shim!(__imp_ProcessPrng, ProcessPrng(data: *mut u8, length: usize) -> Bool {
    let mut done = 0usize;
    while done < length {
        let chunk = (length - done).min(u32::MAX as usize) as u32;
        if unsafe { BCryptGenRandom(std::ptr::null_mut(), data.add(done), chunk, BCRYPT_USE_SYSTEM_PREFERRED_RNG) } < 0 {
            return 0;
        }
        done += chunk as usize;
    }
    1
});

shim!(__imp_GetSystemTimePreciseAsFileTime, GetSystemTimePreciseAsFileTime(time: *mut u64) -> () {
    // No trusted wall clock in VTL1: the FILETIME epoch (1601-01-01).
    unsafe { time.write(0) };
});

shim!(__imp_GetEnvironmentVariableW, GetEnvironmentVariableW(_name: *const u16, _buffer: *mut u16, _size: u32) -> u32 {
    unsafe { SetLastError(ERROR_ENVVAR_NOT_FOUND) };
    0
});

shim!(__imp_GetCurrentDirectoryW, GetCurrentDirectoryW(_length: u32, _buffer: *mut u16) -> u32 {
    unsafe { SetLastError(ERROR_NOT_SUPPORTED) };
    0
});

shim!(__imp_WaitForSingleObjectEx, WaitForSingleObjectEx(_handle: Handle, _ms: u32, _alertable: Bool) -> u32 {
    unsafe { SetLastError(ERROR_NOT_SUPPORTED) };
    WAIT_FAILED
});

shim!(__imp_WaitForSingleObject, WaitForSingleObject(_handle: Handle, _ms: u32) -> u32 {
    unsafe { SetLastError(ERROR_NOT_SUPPORTED) };
    WAIT_FAILED
});

shim!(__imp_LoadLibraryA, LoadLibraryA(_name: *const u8) -> Handle {
    unsafe { SetLastError(ERROR_MOD_NOT_FOUND) };
    std::ptr::null_mut()
});

shim!(__imp_GetModuleHandleW, GetModuleHandleW(_name: *const u16) -> Handle {
    unsafe { SetLastError(ERROR_MOD_NOT_FOUND) };
    std::ptr::null_mut()
});

shim!(__imp_lstrlenW, lstrlenW(text: *const u16) -> i32 {
    if text.is_null() {
        return 0;
    }
    let mut n = 0;
    while unsafe { *text.add(n) } != 0 {
        n += 1;
    }
    n as i32
});

shim!(__imp_CreateMutexA, CreateMutexA(_attributes: *const c_void, _owner: Bool, _name: *const u8) -> Handle {
    unsafe { SetLastError(ERROR_NOT_SUPPORTED) };
    std::ptr::null_mut()
});

shim!(__imp_ReleaseMutex, ReleaseMutex(_mutex: Handle) -> Bool {
    unsafe { SetLastError(ERROR_NOT_SUPPORTED) };
    0
});

shim!(__imp_FormatMessageW, FormatMessageW(_flags: u32, _source: *const c_void, _id: u32, _language: u32, _buffer: *mut u16, _size: u32, _args: *mut c_void) -> u32 {
    unsafe { SetLastError(ERROR_NOT_SUPPORTED) };
    0
});

shim!(__imp_GetStdHandle, GetStdHandle(_which: u32) -> Handle {
    // A null handle: the standard library treats the stream as absent and
    // discards writes to it.
    std::ptr::null_mut()
});

shim!(__imp_GetConsoleMode, GetConsoleMode(_console: Handle, _mode: *mut u32) -> Bool {
    unsafe { SetLastError(ERROR_NOT_SUPPORTED) };
    0
});

shim!(__imp_GetConsoleOutputCP, GetConsoleOutputCP() -> u32 { 65001 });

shim!(__imp_WriteConsoleW, WriteConsoleW(_console: Handle, _buffer: *const c_void, _chars: u32, _written: *mut u32, _reserved: *mut c_void) -> Bool {
    unsafe { SetLastError(ERROR_NOT_SUPPORTED) };
    0
});

shim!(__imp_NtWriteFile, NtWriteFile(_file: Handle, _event: Handle, _apc: *mut c_void, _context: *mut c_void, _status: *mut c_void, _buffer: *const c_void, _length: u32, _offset: *mut i64, _key: *mut u32) -> i32 {
    STATUS_NOT_IMPLEMENTED
});

shim!(__imp_FlsAlloc, FlsAlloc(_callback: *const c_void) -> u32 { unsafe { TlsAlloc() } });

shim!(__imp_FlsSetValue, FlsSetValue(index: u32, value: *mut c_void) -> Bool { unsafe { TlsSetValue(index, value) } });

shim!(__imp_FlsFree, FlsFree(index: u32) -> Bool { unsafe { TlsFree(index) } });

shim!(__imp_IsThreadAFiber, IsThreadAFiber() -> Bool { 0 });
