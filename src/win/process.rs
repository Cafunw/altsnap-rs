//! Process handles of other programs for Kill / Pause / Resume / RevealExe
//! (S2a). Worker thread.
#![deny(unsafe_op_in_unsafe_fn)]

use super::{enum_child_windows, window_pid, Hwnd};
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW;
use windows_sys::Win32::System::Threading::{
    IsProcessCritical, OpenProcess, QueryFullProcessImageNameW, TerminateProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SUSPEND_RESUME, PROCESS_TERMINATE,
};

// Not in windows-sys; exported by ntdll on every Windows 10/11 build.
#[link(name = "ntdll.dll", kind = "raw-dylib", modifiers = "+verbatim")]
unsafe extern "system" {
    fn NtSuspendProcess(h: HANDLE) -> i32;
    fn NtResumeProcess(h: HANDLE) -> i32;
}

pub const TERMINATE: u32 = PROCESS_TERMINATE;
pub const SUSPEND_RESUME: u32 = PROCESS_SUSPEND_RESUME;

/// An open process handle, closed on drop. While it is open the pid cannot
/// be given to another process.
pub struct Process(HANDLE);

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: the handle came from OpenProcess and is closed only here.
        unsafe { CloseHandle(self.0) };
    }
}

/// `access` plus PROCESS_QUERY_LIMITED_INFORMATION (image name, critical flag).
pub fn open(pid: u32, access: u32) -> Option<Process> {
    if pid == 0 {
        return None;
    }
    // SAFETY: plain call; a null result means failure.
    let h = unsafe { OpenProcess(access | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    (!h.is_null()).then_some(Process(h))
}

impl Process {
    /// Full Win32 path of the executable.
    pub fn image_path(&self) -> Option<String> {
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        // SAFETY: len holds the buffer capacity; the call writes at most that many units.
        let ok = unsafe { QueryFullProcessImageNameW(self.0, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) } != 0;
        ok.then(|| String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]))
    }
    /// Ending it would stop Windows (csrss, wininit...). True when unknown.
    pub fn is_critical(&self) -> bool {
        let mut crit: BOOL = 1;
        // SAFETY: the out pointer is a live BOOL.
        let ok = unsafe { IsProcessCritical(self.0, &mut crit) } != 0;
        !ok || crit != 0
    }
    /// Needs TERMINATE access.
    pub fn terminate(&self, code: u32) -> bool {
        // SAFETY: plain call on a handle we own.
        unsafe { TerminateProcess(self.0, code) != 0 }
    }
    /// NtSuspendProcess / NtResumeProcess; needs SUSPEND_RESUME access.
    pub fn suspend(&self, pause: bool) -> bool {
        // SAFETY: plain calls on a handle we own; they return an NTSTATUS.
        let st = unsafe { if pause { NtSuspendProcess(self.0) } else { NtResumeProcess(self.0) } };
        st >= 0
    }
}

/// Full path of the executable of process `pid`.
pub fn image_path(pid: u32) -> Option<String> {
    open(pid, 0)?.image_path()
}

/// File name part of a Win32 path.
pub fn file_name(path: &str) -> &str {
    path.rsplit('\\').next().unwrap_or(path)
}

/// Process of the program a window shows (GetWindowProgNameFullPath,
/// unfuck.h:1401): for a Store app frame (ApplicationFrameHost.exe), the
/// first child window of another process; else the window's own pid.
pub fn app_pid(h: Hwnd) -> u32 {
    let pid = window_pid(h);
    if !image_path(pid).is_some_and(|p| file_name(&p).eq_ignore_ascii_case("ApplicationFrameHost.exe")) {
        return pid;
    }
    let mut app = 0;
    enum_child_windows(h, |c| {
        let p = window_pid(c);
        if p != 0 && p != pid {
            app = p;
            return false;
        }
        true
    });
    if app != 0 { app } else { pid }
}

/// Explorer window with `path` selected (ShowFileLocationInExplorer).
/// Explorer from the Windows directory, not from the search path.
pub fn reveal_in_explorer(path: &str) -> bool {
    let mut dir = [0u16; 260];
    // SAFETY: the size passed is the buffer's.
    let n = unsafe { GetWindowsDirectoryW(dir.as_mut_ptr(), dir.len() as u32) } as usize;
    if n == 0 || n >= dir.len() {
        return false;
    }
    let exe = PathBuf::from(OsString::from_wide(&dir[..n])).join("explorer.exe");
    // raw_arg: Explorer does not understand Rust's \" quoting; a path cannot contain '"'.
    std::process::Command::new(exe).raw_arg(format!("/select,\"{path}\"")).spawn().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names() {
        assert_eq!(file_name(r"C:\Windows\explorer.exe"), "explorer.exe");
        assert_eq!(file_name("notepad.exe"), "notepad.exe");
        assert_eq!(file_name(""), "");
    }
}
