//! The only module in the workspace that uses `unsafe` (`CLAUDE.md` §1.3).
//!
//! It wraps the few libplctag functions LoopAdvisor needs to read: create a
//! tag, start a read, poll its status, copy out the bytes and the type
//! bytes, decode an error code, and destroy the tag. It calls no function
//! that sends data to a controller, and none that changes a tag's local
//! buffer or attributes. `cargo xtask check-readonly` and
//! `cargo xtask check-unsafe` enforce both.
//!
//! Safety argument for every call below: libplctag's API takes and returns
//! plain integers (tag handles, status codes, offsets). The only pointers
//! passed are (a) a NUL-terminated attribute string that lives until the
//! call returns, and (b) a Rust-owned byte buffer together with its exact
//! length, which libplctag writes at most that many bytes into. The only
//! pointer received is from `plc_tag_decode_error`, which returns a pointer
//! to a static, NUL-terminated string (libplctag `lib.c`).

#![allow(unsafe_code)]

use super::attrs::TagAttrs;
use plctag_sys as sys;
use std::ffi::{CStr, CString};
use std::os::raw::c_int;

/// The state of a tag operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Finished successfully.
    Ok,
    /// Still in progress.
    Pending,
    /// Failed with a libplctag error code (negative).
    Error(i32),
}

impl Status {
    fn from_code(code: c_int) -> Self {
        if code == sys::PLCTAG_STATUS_OK as c_int {
            Status::Ok
        } else if code == sys::PLCTAG_STATUS_PENDING as c_int {
            Status::Pending
        } else {
            Status::Error(code)
        }
    }
}

/// libplctag's description of an error code.
pub fn describe(code: i32) -> String {
    // SAFETY: plc_tag_decode_error returns a pointer to a static string for
    // every input, including unknown codes.
    let p = unsafe { sys::plc_tag_decode_error(code) };
    if p.is_null() {
        return format!("libplctag error {code}");
    }
    // SAFETY: non-null, static and NUL-terminated (see the module docs).
    let s = unsafe { CStr::from_ptr(p) };
    s.to_string_lossy().into_owned()
}

/// libplctag's code for a timed-out operation.
pub const ERR_TIMEOUT: i32 = sys::PLCTAG_ERR_TIMEOUT;

/// A libplctag tag that can only be read.
#[derive(Debug)]
pub struct ReadTag {
    handle: i32,
}

impl ReadTag {
    /// Creates the tag without waiting (libplctag connects and does a first
    /// read in the background). Poll [`ReadTag::status`] until it is not
    /// pending.
    pub fn create(attrs: &TagAttrs) -> Result<Self, String> {
        let text = attrs.attribute_string();
        let c = CString::new(text).map_err(|_| "attribute string contains NUL".to_owned())?;
        // SAFETY: `c` is NUL-terminated and outlives the call; timeout 0
        // makes the call return at once.
        let handle = unsafe { sys::plc_tag_create(c.as_ptr(), 0) };
        if handle < 0 {
            return Err(describe(handle));
        }
        Ok(Self { handle })
    }

    /// Starts a read and returns at once.
    pub fn start_read(&self) -> Status {
        // SAFETY: integer arguments only; timeout 0 means asynchronous.
        Status::from_code(unsafe { sys::plc_tag_read(self.handle, 0) })
    }

    /// The status of the last operation.
    pub fn status(&self) -> Status {
        // SAFETY: integer argument only.
        Status::from_code(unsafe { sys::plc_tag_status(self.handle) })
    }

    /// Cancels a pending operation (local only; nothing is sent).
    pub fn abort(&self) {
        // SAFETY: integer argument only.
        unsafe { sys::plc_tag_abort(self.handle) };
    }

    /// A copy of the tag's data after a successful read.
    pub fn bytes(&self) -> Result<Vec<u8>, String> {
        // SAFETY: integer argument only.
        let size = unsafe { sys::plc_tag_get_size(self.handle) };
        if size < 0 {
            return Err(describe(size));
        }
        let mut buf = vec![0u8; size as usize];
        if size == 0 {
            return Ok(buf);
        }
        // SAFETY: `buf` is a Rust-owned buffer of exactly `size` bytes and
        // the length passed is `size`.
        let rc = unsafe { sys::plc_tag_get_raw_bytes(self.handle, 0, buf.as_mut_ptr(), size) };
        if rc < 0 {
            return Err(describe(rc));
        }
        Ok(buf)
    }

    /// The CIP type bytes the controller returned with the last read (two
    /// bytes for an atomic type; four for a structure: 0xA0 0x02 and the
    /// structure handle).
    pub fn type_bytes(&self) -> Vec<u8> {
        let mut buf = [0u8; 16];
        let name = c"raw_tag_type_bytes";
        // SAFETY: `name` is a static NUL-terminated string; `buf` is
        // Rust-owned with its exact length passed.
        let n = unsafe {
            sys::plc_tag_get_byte_array_attribute(
                self.handle,
                name.as_ptr(),
                buf.as_mut_ptr(),
                buf.len() as c_int,
            )
        };
        if n <= 0 {
            return Vec::new();
        }
        buf[..(n as usize).min(buf.len())].to_vec()
    }
}

impl Drop for ReadTag {
    fn drop(&mut self) {
        // SAFETY: integer argument only; the handle is not used again.
        unsafe { sys::plc_tag_destroy(self.handle) };
    }
}
