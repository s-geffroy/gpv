//! C ABI of GP-V (AAPI02, slice S3.8). The header is `include/gpv.h`;
//! `docs/ABI-C.md` states the rules. The work is done by [`host`], which
//! the Python binding shares; this file only converts arguments.
//!
//! - **Handles** are opaque: `gpv_base` (an open base) and `gpv_cancel`
//!   (a cancellation flag). The library allocates and frees them.
//! - **Status codes**: every fallible call returns a `GPV_*` code, 0 on
//!   success. The message of the last failure on the calling thread is
//!   read with `gpv_last_error`.
//! - **Memory**: a string or byte buffer the library returns belongs to
//!   the caller, who frees it with `gpv_free_string` / `gpv_free_bytes`.
//!   Strings passed in are borrowed for the call only.
//! - **Panics never cross the boundary**: each entry point runs under
//!   `catch_unwind` and turns a panic into `GPV_PANIC`.
//! - **Threads**: a `gpv_base` may be used from several threads at once;
//!   reads run concurrently, writes one at a time.
//! - **Processes**: a handle belongs to the process that opened it; after
//!   `fork()` the child gets `GPV_FORKED`. A per-process registry refuses
//!   a second writer on the same base before the file lock is tried.

pub mod host;

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use host::{Fail, Handle, code};

/// ABI version, `major << 16 | minor` (`GPV_ABI_VERSION` in the header).
/// Before 1.0 nothing is guaranteed between versions (FIN27).
pub const ABI_VERSION: u32 = 2;

/// Open for reading.
pub const GPV_OPEN_READ: u32 = 0;
/// Open as the single writer.
pub const GPV_OPEN_WRITE: u32 = 1;

/// Open base (`gpv_base` in C).
pub struct GpvBase(Handle);

/// Cancellation flag shared with running queries (`gpv_cancel` in C).
pub struct GpvCancel(Arc<AtomicBool>);

thread_local! {
    static LAST_ERROR: RefCell<Option<CString>> = const { RefCell::new(None) };
}

fn set_error(message: &str) {
    let c = CString::new(message.replace('\0', " ")).ok();
    LAST_ERROR.with(|e| *e.borrow_mut() = c);
}

/// Runs one entry point: clears the thread's error, catches panics.
fn guard(f: impl FnOnce() -> Result<(), Fail>) -> i32 {
    LAST_ERROR.with(|e| *e.borrow_mut() = None);
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => code::OK,
        Ok(Err(fail)) => {
            set_error(&fail.message);
            fail.code
        }
        Err(_) => {
            set_error("panic caught at the C boundary");
            code::PANIC
        }
    }
}

/// Borrowed C string, as UTF-8.
///
/// # Safety
/// `p` is null or a valid NUL-terminated string for the call.
unsafe fn text<'a>(p: *const c_char, what: &str) -> Result<&'a str, Fail> {
    if p.is_null() {
        return Err(Fail::new(code::NULL, format!("{what} is null")));
    }
    // SAFETY: non-null, and the caller guarantees a NUL-terminated string
    // that outlives the call.
    unsafe { CStr::from_ptr(p) }
        .to_str()
        .map_err(|_| Fail::new(code::UTF8, format!("{what} is not UTF-8")))
}

/// Optional borrowed C string: null means absent.
///
/// # Safety
/// As [`text`].
unsafe fn opt_text<'a>(p: *const c_char, what: &str) -> Result<Option<&'a str>, Fail> {
    if p.is_null() {
        Ok(None)
    } else {
        // SAFETY: forwarded from the caller.
        unsafe { text(p, what) }.map(Some)
    }
}

/// The handle behind `h`.
///
/// # Safety
/// `h` is null or a handle `gpv_open` returned and not yet closed.
unsafe fn handle<'a>(h: *const GpvBase) -> Result<&'a Handle, Fail> {
    if h.is_null() {
        return Err(Fail::new(code::NULL, "base handle is null"));
    }
    // SAFETY: non-null, and the caller guarantees a live handle.
    Ok(&unsafe { &*h }.0)
}

/// Hands a string to the caller.
///
/// # Safety
/// `out` is null or valid for one pointer write.
unsafe fn give_string(out: *mut *mut c_char, s: String) -> Result<(), Fail> {
    if out.is_null() {
        return Err(Fail::new(code::NULL, "output pointer is null"));
    }
    let c = CString::new(s).map_err(|_| Fail::new(code::INVALID, "NUL in output"))?;
    // SAFETY: non-null and valid for a write, per the caller.
    unsafe { *out = c.into_raw() };
    Ok(())
}

/// # Safety
/// As [`give_string`].
unsafe fn give_json(out: *mut *mut c_char, v: &serde_json::Value) -> Result<(), Fail> {
    // SAFETY: forwarded from the caller.
    unsafe { give_string(out, v.to_string()) }
}

// ---------------------------------------------------------------------
// Versions, errors, memory

/// ABI version, `major << 16 | minor`.
#[unsafe(no_mangle)]
pub extern "C" fn gpv_abi_version() -> u32 {
    ABI_VERSION
}

/// Format version written by this library, `major << 16 | minor`.
#[unsafe(no_mangle)]
pub extern "C" fn gpv_format_version() -> u32 {
    let (major, minor) = gpv_core::store::segment::VERSION;
    u32::from(major) << 16 | u32::from(minor)
}

/// Library version, a static NUL-terminated string.
#[unsafe(no_mangle)]
pub extern "C" fn gpv_library_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast()
}

/// Message of the last failure on this thread, or null. Valid until the
/// next `gpv_*` call on this thread.
#[unsafe(no_mangle)]
pub extern "C" fn gpv_last_error() -> *const c_char {
    LAST_ERROR.with(|e| e.borrow().as_ref().map_or(std::ptr::null(), |c| c.as_ptr()))
}

/// Frees a string the library returned. Null is ignored.
///
/// # Safety
/// `s` is null or a string returned by this library, freed once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_free_string(s: *mut c_char) {
    if !s.is_null() {
        // SAFETY: produced by `CString::into_raw` in this library.
        drop(unsafe { CString::from_raw(s) });
    }
}

/// Frees a byte buffer the library returned. Null is ignored.
///
/// # Safety
/// `p` and `len` are exactly those returned by this library, freed once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_free_bytes(p: *mut u8, len: usize) {
    if !p.is_null() {
        // SAFETY: produced by `Box::<[u8]>::into_raw` with this length.
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, len)) });
    }
}

// ---------------------------------------------------------------------
// Opening

/// Creates an empty base in directory `path` (created if absent).
///
/// # Safety
/// `path` is null or a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_create(path: *const c_char) -> i32 {
    // SAFETY: per the contract.
    guard(|| host::create(unsafe { text(path, "path") }?))
}

/// Opens a base (a directory, or a portable package for reading).
/// `flags`: `GPV_OPEN_READ` or `GPV_OPEN_WRITE`.
///
/// # Safety
/// `path` is null or NUL-terminated; `out` is null or valid for a write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_open(path: *const c_char, flags: u32, out: *mut *mut GpvBase) -> i32 {
    guard(|| {
        if out.is_null() {
            return Err(Fail::new(code::NULL, "output pointer is null"));
        }
        // SAFETY: per the contract.
        let path = unsafe { text(path, "path") }?;
        let writer = match flags {
            GPV_OPEN_READ => false,
            GPV_OPEN_WRITE => true,
            f => return Err(Fail::new(code::INVALID, format!("flags {f}"))),
        };
        let h = Box::new(GpvBase(Handle::open(path, writer)?));
        // SAFETY: checked non-null; valid for a write per the contract.
        unsafe { *out = Box::into_raw(h) };
        Ok(())
    })
}

/// Closes a handle. Null is ignored. After `fork()`, the child may close
/// an inherited handle: its memory is released, the parent's lock is not.
///
/// # Safety
/// `h` is null or a live handle, closed once, with no call in progress.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_close(h: *mut GpvBase) {
    if !h.is_null() {
        // SAFETY: produced by `Box::into_raw` in `gpv_open`.
        let b = unsafe { Box::from_raw(h) };
        let _ = catch_unwind(AssertUnwindSafe(move || drop(b)));
    }
}

/// Current generation.
///
/// # Safety
/// `h` is a live handle; `out` is valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_generation(h: *const GpvBase, out: *mut u64) -> i32 {
    guard(|| {
        // SAFETY: per the contract.
        let g = unsafe { handle(h) }?.generation()?;
        if out.is_null() {
            return Err(Fail::new(code::NULL, "output pointer is null"));
        }
        // SAFETY: checked non-null; valid for a write per the contract.
        unsafe { *out = g };
        Ok(())
    })
}

// ---------------------------------------------------------------------
// Discovery

/// VQL described for a program that discovers it, as JSON. Needs no base.
///
/// # Safety
/// `out` is valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_language(out: *mut *mut c_char) -> i32 {
    guard(|| {
        // SAFETY: per the contract.
        unsafe { give_json(out, &host::language()) }
    })
}

/// What the base holds, as JSON: games, dates, results, data given.
///
/// # Safety
/// `h` is a live handle; `out` is valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_content(h: *const GpvBase, out: *mut *mut c_char) -> i32 {
    guard(|| {
        // SAFETY: per the contract.
        let v = unsafe { handle(h) }?.content()?;
        // SAFETY: per the contract.
        unsafe { give_json(out, &v) }
    })
}

// ---------------------------------------------------------------------
// Administration (non-destructive)

/// Statistics of the base, as JSON.
///
/// # Safety
/// `h` is a live handle; `out` is valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_stat(h: *const GpvBase, out: *mut *mut c_char) -> i32 {
    guard(|| {
        // SAFETY: per the contract.
        let v = unsafe { handle(h) }?.stat()?;
        // SAFETY: per the contract.
        unsafe { give_json(out, &v) }
    })
}

/// Full verification, as JSON `{generation, problems, leftovers}`.
/// Problems found are data, not a failure: the code is `GPV_OK`.
///
/// # Safety
/// `h` is a live handle; `out` is valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_verify(h: *const GpvBase, out: *mut *mut c_char) -> i32 {
    guard(|| {
        // SAFETY: per the contract.
        let v = unsafe { handle(h) }?.verify()?;
        // SAFETY: per the contract.
        unsafe { give_json(out, &v) }
    })
}

/// Online backup of the current generation into the new directory
/// `dest`; its inventory as JSON.
///
/// # Safety
/// `h` is a live handle; `dest` NUL-terminated; `out` valid for a write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_backup(
    h: *const GpvBase,
    dest: *const c_char,
    out: *mut *mut c_char,
) -> i32 {
    guard(|| {
        // SAFETY: per the contract.
        let h = unsafe { handle(h) }?;
        // SAFETY: per the contract.
        let v = h.backup(unsafe { text(dest, "dest") }?)?;
        // SAFETY: per the contract.
        unsafe { give_json(out, &v) }
    })
}

// ---------------------------------------------------------------------
// Import

/// Imports a PGN source (plain or zstd) held in memory, then publishes.
/// `options_json` (may be null): `{"origin", "partial", "keep_prefix",
/// "batch_mib"}`. Result as JSON `{generation, operations, stats}`.
///
/// # Safety
/// `h` is a live writer handle; `data` valid for `len` bytes; strings
/// NUL-terminated or null where allowed; `out` valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_import(
    h: *const GpvBase,
    data: *const u8,
    len: usize,
    options_json: *const c_char,
    out: *mut *mut c_char,
) -> i32 {
    guard(|| {
        // SAFETY: per the contract.
        let h = unsafe { handle(h) }?;
        if data.is_null() && len != 0 {
            return Err(Fail::new(code::NULL, "data is null"));
        }
        let bytes: &[u8] = if len == 0 {
            &[]
        } else {
            // SAFETY: non-null and valid for `len` bytes per the contract.
            unsafe { std::slice::from_raw_parts(data, len) }
        };
        // SAFETY: per the contract.
        let v = h.import(bytes, unsafe { opt_text(options_json, "options") }?)?;
        // SAFETY: per the contract.
        unsafe { give_json(out, &v) }
    })
}

/// Imports a PGN file (plain or zstd), then publishes. As `gpv_import`.
///
/// # Safety
/// As `gpv_import`, with `path` a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_import_file(
    h: *const GpvBase,
    path: *const c_char,
    options_json: *const c_char,
    out: *mut *mut c_char,
) -> i32 {
    guard(|| {
        // SAFETY: per the contract.
        let h = unsafe { handle(h) }?;
        // SAFETY: per the contract.
        let path = unsafe { text(path, "path") }?;
        // SAFETY: per the contract.
        let v = h.import_file(path, unsafe { opt_text(options_json, "options") }?)?;
        // SAFETY: per the contract.
        unsafe { give_json(out, &v) }
    })
}

// ---------------------------------------------------------------------
// Queries

/// A cancellation flag: `gpv_cancel_set` from any thread stops the
/// queries that were given it with `GPV_CANCELLED`. Null if allocation
/// failed.
#[unsafe(no_mangle)]
pub extern "C" fn gpv_cancel_new() -> *mut GpvCancel {
    catch_unwind(|| Box::into_raw(Box::new(GpvCancel(Arc::new(AtomicBool::new(false))))))
        .unwrap_or(std::ptr::null_mut())
}

/// Raises the flag.
///
/// # Safety
/// `c` is null or a live flag.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_cancel_set(c: *const GpvCancel) {
    if !c.is_null() {
        // SAFETY: live flag per the contract.
        unsafe { &*c }.0.store(true, Ordering::Relaxed);
    }
}

/// Lowers the flag, to reuse it.
///
/// # Safety
/// `c` is null or a live flag.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_cancel_reset(c: *const GpvCancel) {
    if !c.is_null() {
        // SAFETY: live flag per the contract.
        unsafe { &*c }.0.store(false, Ordering::Relaxed);
    }
}

/// Frees a flag; queries still running keep their own reference.
///
/// # Safety
/// `c` is null or a live flag, freed once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_cancel_free(c: *mut GpvCancel) {
    if !c.is_null() {
        // SAFETY: produced by `Box::into_raw` in `gpv_cancel_new`.
        drop(unsafe { Box::from_raw(c) });
    }
}

/// Runs a VQL query (or GP-V-IR with `"ir": true`); the page as JSON
/// (`docs/VQL.md` §3.6). `options_json` (may be null): `{"ir", "after",
/// "reference", "budget", "partial", "certify", "verify", "seed",
/// "unknown", "all"}`; `verify` is `none`, `sample` (default) or `full`
/// (K22). `cancel` may be null.
///
/// # Safety
/// `h` is a live handle; `text_` NUL-terminated; `options_json` null or
/// NUL-terminated; `cancel` null or live; `out` valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_query(
    h: *const GpvBase,
    text_: *const c_char,
    options_json: *const c_char,
    cancel: *const GpvCancel,
    out: *mut *mut c_char,
) -> i32 {
    guard(|| {
        // SAFETY: per the contract.
        let h = unsafe { handle(h) }?;
        // SAFETY: per the contract.
        let source = unsafe { text(text_, "query") }?;
        // SAFETY: per the contract.
        let options = unsafe { opt_text(options_json, "options") }?;
        let cancel = if cancel.is_null() {
            None
        } else {
            // SAFETY: live flag per the contract.
            Some(Arc::clone(&unsafe { &*cancel }.0))
        };
        let page = h.query(source, options, cancel)?;
        // SAFETY: per the contract.
        unsafe { give_string(out, page) }
    })
}

/// Bytes of a stored version, as acquired (PGN text). Free them with
/// `gpv_free_bytes(*out, *out_len)`. `GPV_NOT_FOUND` if there is none.
///
/// # Safety
/// `h` is a live handle; `out` and `out_len` valid for one write each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_game(
    h: *const GpvBase,
    version: u64,
    out: *mut *mut u8,
    out_len: *mut usize,
) -> i32 {
    guard(|| {
        // SAFETY: per the contract.
        let h = unsafe { handle(h) }?;
        if out.is_null() || out_len.is_null() {
            return Err(Fail::new(code::NULL, "output pointer is null"));
        }
        let bytes = h.game(version)?.into_boxed_slice();
        let len = bytes.len();
        let p = Box::into_raw(bytes).cast::<u8>();
        // SAFETY: both checked non-null; valid for a write per the contract.
        unsafe {
            *out = p;
            *out_len = len;
        }
        Ok(())
    })
}

// ---------------------------------------------------------------------
// Curation

/// Applies one curation operation (JSON of a journal operation, as in
/// `gpv base journal`) prepared on generation `expected`. `author` is an
/// operator identifier, not a name. Result as JSON `{generation,
/// player?, event?, link?}`: the identifiers created.
///
/// # Safety
/// `h` is a live writer handle; strings NUL-terminated (`reason` may be
/// null); `out` valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_curate(
    h: *const GpvBase,
    expected: u64,
    op_json: *const c_char,
    author: *const c_char,
    reason: *const c_char,
    out: *mut *mut c_char,
) -> i32 {
    guard(|| {
        // SAFETY: per the contract.
        let h = unsafe { handle(h) }?;
        // SAFETY: per the contract.
        let op = unsafe { text(op_json, "operation") }?;
        // SAFETY: per the contract.
        let author = unsafe { text(author, "author") }?;
        // SAFETY: per the contract.
        let reason = unsafe { opt_text(reason, "reason") }?.unwrap_or_default();
        let v = h.curate(expected, op, author, reason)?;
        // SAFETY: per the contract.
        unsafe { give_json(out, &v) }
    })
}

// ---------------------------------------------------------------------
// Packages (PKG01, PKG02)

/// Writes a portable package of the current generation to `dest`.
/// `options_json` (may be null): `{"no_sources", "notice", "key_hex"}`.
///
/// # Safety
/// `h` is a live handle; strings NUL-terminated or null where allowed;
/// `out` valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_package(
    h: *const GpvBase,
    dest: *const c_char,
    options_json: *const c_char,
    out: *mut *mut c_char,
) -> i32 {
    guard(|| {
        // SAFETY: per the contract.
        let h = unsafe { handle(h) }?;
        // SAFETY: per the contract.
        let dest = unsafe { text(dest, "dest") }?;
        // SAFETY: per the contract.
        let v = h.package(dest, unsafe { opt_text(options_json, "options") }?)?;
        // SAFETY: per the contract.
        unsafe { give_json(out, &v) }
    })
}

/// Writes a signed delta from the package `from` to the current
/// generation. As `gpv_package`.
///
/// # Safety
/// As `gpv_package`, with `from` a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_delta(
    h: *const GpvBase,
    from: *const c_char,
    dest: *const c_char,
    options_json: *const c_char,
    out: *mut *mut c_char,
) -> i32 {
    guard(|| {
        // SAFETY: per the contract.
        let h = unsafe { handle(h) }?;
        // SAFETY: per the contract.
        let from = unsafe { text(from, "from") }?;
        // SAFETY: per the contract.
        let dest = unsafe { text(dest, "dest") }?;
        // SAFETY: per the contract.
        let v = h.delta(from, dest, unsafe { opt_text(options_json, "options") }?)?;
        // SAFETY: per the contract.
        unsafe { give_json(out, &v) }
    })
}

/// Applies a signed delta, trusting the public key `trusted_hex`
/// (64 hexadecimal digits).
///
/// # Safety
/// `h` is a live writer handle; strings NUL-terminated; `out` valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_apply_delta(
    h: *const GpvBase,
    delta: *const c_char,
    trusted_hex: *const c_char,
    out: *mut *mut c_char,
) -> i32 {
    guard(|| {
        // SAFETY: per the contract.
        let h = unsafe { handle(h) }?;
        // SAFETY: per the contract.
        let delta = unsafe { text(delta, "delta") }?;
        // SAFETY: per the contract.
        let key = unsafe { text(trusted_hex, "trusted key") }?;
        let v = h.apply_delta(delta, key)?;
        // SAFETY: per the contract.
        unsafe { give_json(out, &v) }
    })
}

/// Unpacks a portable package into the new directory `dest`.
///
/// # Safety
/// Both strings null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gpv_unpack(package: *const c_char, dest: *const c_char) -> i32 {
    guard(|| {
        // SAFETY: per the contract.
        let package = unsafe { text(package, "package") }?;
        // SAFETY: per the contract.
        let dest = unsafe { text(dest, "dest") }?;
        host::unpack(package, dest)
    })
}
