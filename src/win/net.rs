//! HTTPS GET (WinHTTP) and SHA-256 (CNG) for the updater. Both DLLs are
//! delay-loaded (build.rs), so nothing is paid until the first check.
//! Blocking: only from a short-lived thread.
#![deny(unsafe_op_in_unsafe_fn)]

use super::wide;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};

struct Handle(*mut c_void);

impl Handle {
    fn new(h: *mut c_void) -> Result<Self, String> {
        if h.is_null() {
            Err(last_error())
        } else {
            Ok(Handle(h))
        }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: a non-null WinHTTP handle that only this struct owns.
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn last_error() -> String {
    format!("network error {}", unsafe { GetLastError() })
}

/// Body of `https://<host><path>` (status 200, at most `max` bytes). Follows
/// redirects, https only; the system proxy and certificate checks apply.
pub fn get(host: &str, path: &str, max: usize) -> Result<Vec<u8>, String> {
    let (agent, host, path, verb) = (wide("AltSnap-rs"), wide(host), wide(path), wide("GET"));
    // SAFETY: every string is NUL-terminated and outlives the handles, which are
    // closed in reverse order (request, connection, session) on every return.
    unsafe {
        let session = Handle::new(WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0))?;
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 30_000);
        let conn = Handle::new(WinHttpConnect(session.0, host.as_ptr(), 443, 0))?;
        let req = Handle::new(WinHttpOpenRequest(conn.0, verb.as_ptr(), path.as_ptr(), null(), null(), null(), WINHTTP_FLAG_SECURE))?;
        if WinHttpSendRequest(req.0, null(), 0, null(), 0, 0, 0) == 0 || WinHttpReceiveResponse(req.0, null_mut()) == 0 {
            return Err(last_error());
        }
        let (mut status, mut len) = (0u32, 4u32);
        let query = WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER;
        if WinHttpQueryHeaders(req.0, query, null(), (&mut status as *mut u32).cast(), &mut len, null_mut()) == 0 {
            return Err(last_error());
        }
        if status != 200 {
            return Err(format!("HTTP status {status}"));
        }
        let mut body = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let mut n = 0u32;
            // The size passed is the buffer's.
            if WinHttpReadData(req.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut n) == 0 {
                return Err(last_error());
            }
            if n == 0 {
                return Ok(body);
            }
            body.extend_from_slice(&buf[..n as usize]);
            if body.len() > max {
                return Err("the answer is too large".into());
            }
        }
    }
}

pub fn sha256(data: &[u8]) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    let len = u32::try_from(data.len()).ok()?;
    // SAFETY: both buffers are live and their exact sizes are passed; the
    // pseudo handle needs no opening or closing (Windows 10+).
    let e = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, null(), 0, data.as_ptr(), len, out.as_mut_ptr(), 32) };
    (e == 0).then_some(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn sha256_known_vector() {
        let h = super::sha256(b"abc").unwrap();
        assert_eq!(h.iter().map(|b| format!("{b:02x}")).collect::<String>(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
