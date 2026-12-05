//! Process, registry, elevation, shell and icon-file wrappers (S7a: app shell,
//! tray, autostart, language). Never call these from a hook callback.
#![deny(unsafe_op_in_unsafe_fn)]

use super::{wide, wide_path, Hwnd};
use std::mem::size_of;
use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_FILE_NOT_FOUND, HANDLE};
use windows_sys::Win32::Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName};
use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken, SetPriorityClass};
use windows_sys::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Lets the process `pid` take the foreground (its settings window opens in front).
pub fn allow_set_foreground(pid: u32) {
    unsafe { AllowSetForegroundWindow(pid) };
}

/// TokenElevation of our own process token.
pub fn is_elevated() -> bool {
    let mut tok: HANDLE = null_mut();
    // SAFETY: tok is a live out pointer; the current-process pseudo handle needs no closing.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) } == 0 {
        return false;
    }
    let mut e = TOKEN_ELEVATION::default();
    let mut len = 0u32;
    // SAFETY: the buffer is a live TOKEN_ELEVATION and its exact size is passed.
    let ok = unsafe { GetTokenInformation(tok, TokenElevation, (&mut e as *mut TOKEN_ELEVATION).cast(), size_of::<TOKEN_ELEVATION>() as u32, &mut len) } != 0;
    unsafe { CloseHandle(tok) };
    ok && e.TokenIsElevated != 0
}

/// Starts our own exe elevated (UAC prompt; blocks until the user answers).
/// Err(win32 error), ERROR_CANCELLED (1223) when the user declines.
pub fn shell_runas(owner: Hwnd, params: &str) -> Result<(), u32> {
    let exe = std::env::current_exe().map_err(|e| e.raw_os_error().unwrap_or(0) as u32)?;
    let (verb, file, par) = (wide("runas"), wide_path(&exe), wide(params));
    let dir = exe.parent().map(wide_path);
    let sei = &mut SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        hwnd: owner.raw(),
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        lpParameters: par.as_ptr(),
        lpDirectory: dir.as_ref().map_or(null(), |d| d.as_ptr()),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    // SAFETY: every string is NUL-terminated and outlives the call; cbSize matches the struct.
    if unsafe { ShellExecuteExW(sei) } != 0 {
        Ok(())
    } else {
        Err(unsafe { GetLastError() })
    }
}

/// SetPriorityClass of our process (REALTIME_PRIORITY_CLASS...).
pub fn set_priority_class(class: u32) {
    unsafe { SetPriorityClass(GetCurrentProcess(), class) };
}

/// The user's UI language as a locale name, e.g. "tr-TR" ("" on failure).
pub fn ui_locale_name() -> String {
    let mut buf = [0u16; 85]; // LOCALE_NAME_MAX_LENGTH
    // SAFETY: the length passed is the buffer's; MAKELCID(langid, SORT_DEFAULT) == langid.
    let n = unsafe { LCIDToLocaleName(u32::from(GetUserDefaultUILanguage()), buf.as_mut_ptr(), buf.len() as i32, 0) };
    // n counts the NUL.
    String::from_utf16_lossy(&buf[..(n.max(1) as usize - 1).min(buf.len())])
}

// ---------------------------------------------------------------- registry

#[derive(Clone, Copy, Debug)]
pub enum Root {
    CurrentUser,
    LocalMachine,
}
fn hkey(r: Root) -> HKEY {
    match r {
        Root::CurrentUser => HKEY_CURRENT_USER,
        Root::LocalMachine => HKEY_LOCAL_MACHINE,
    }
}

fn reg_get(root: Root, subkey: &str, name: &str, flags: u32) -> Option<Vec<u8>> {
    let (k, n) = (wide(subkey), wide(name));
    let mut len = 0u32;
    // SAFETY: NUL-terminated strings; null data pointer = size query.
    if unsafe { RegGetValueW(hkey(root), k.as_ptr(), n.as_ptr(), flags, null_mut(), null_mut(), &mut len) } != 0 {
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    // SAFETY: len is the buffer's size; the call writes at most that many bytes.
    let e = unsafe { RegGetValueW(hkey(root), k.as_ptr(), n.as_ptr(), flags, null_mut(), buf.as_mut_ptr().cast(), &mut len) };
    // shortcut: a value that grew between the two calls reads as missing; nothing here races with writers.
    (e == 0).then(|| {
        buf.truncate(len as usize);
        buf
    })
}

/// REG_SZ / REG_EXPAND_SZ value, None if missing.
pub fn reg_get_sz(root: Root, subkey: &str, name: &str) -> Option<String> {
    let b = reg_get(root, subkey, name, RRF_RT_REG_SZ)?;
    let w: Vec<u16> = b.as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect();
    Some(String::from_utf16_lossy(&w).trim_end_matches('\0').to_string())
}
pub fn reg_get_binary(root: Root, subkey: &str, name: &str) -> Option<Vec<u8>> {
    reg_get(root, subkey, name, RRF_RT_REG_BINARY)
}
pub fn reg_get_dword(root: Root, subkey: &str, name: &str) -> Option<u32> {
    let b = reg_get(root, subkey, name, RRF_RT_REG_DWORD)?;
    Some(u32::from_le_bytes(b.get(..4)?.try_into().ok()?))
}

/// Writes a REG_SZ value, creating the key if needed.
pub fn reg_set_sz(root: Root, subkey: &str, name: &str, value: &str) -> Result<(), u32> {
    let (k, n, v) = (wide(subkey), wide(name), wide(value));
    // SAFETY: NUL-terminated strings; the byte count covers v and its NUL.
    match unsafe { RegSetKeyValueW(hkey(root), k.as_ptr(), n.as_ptr(), REG_SZ, v.as_ptr().cast(), (v.len() * 2) as u32) } {
        0 => Ok(()),
        e => Err(e),
    }
}

/// Deletes a value; a missing value (or key) is Ok.
pub fn reg_delete_value(root: Root, subkey: &str, name: &str) -> Result<(), u32> {
    let (k, n) = (wide(subkey), wide(name));
    // SAFETY: NUL-terminated strings.
    match unsafe { RegDeleteKeyValueW(hkey(root), k.as_ptr(), n.as_ptr()) } {
        0 | ERROR_FILE_NOT_FOUND => Ok(()),
        e => Err(e),
    }
}

// ---------------------------------------------------------------- UI bits

/// Modal MessageBoxW (owner may be NULL). Blocks: never on the hook thread
/// once the hooks run.
pub fn message_box(owner: Hwnd, text: &str, caption: &str, flags: u32) -> i32 {
    // SAFETY: both strings are NUL-terminated temporaries that live until the call returns.
    unsafe { MessageBoxW(owner.raw(), wide(text).as_ptr(), wide(caption).as_ptr(), flags) }
}

/// Icon from an .ico file at `size` px; 0 on failure. Free with `destroy_icon`.
pub fn load_icon_file(path: &Path, size: i32) -> isize {
    // SAFETY: the path is a NUL-terminated temporary that lives until the call returns.
    unsafe { LoadImageW(null_mut(), wide_path(path).as_ptr(), IMAGE_ICON, size, size, LR_LOADFROMFILE) as isize }
}
pub fn destroy_icon(icon: isize) {
    if icon != 0 {
        unsafe { DestroyIcon(icon as HICON) };
    }
}

/// SM_CXSMICON at the system DPI (tray icon size).
pub fn small_icon_size() -> i32 {
    unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) }
}
