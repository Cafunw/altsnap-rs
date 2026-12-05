//! Autostart: HKCU Run value `AltSnapRs` = `"<exe>"` [+ ` -hide`] [+ ` -elevate`].
//! Task Manager's Startup apps can disable it through StartupApproved\Run
//! (first byte odd = disabled); C ignored that and showed such an entry as on.
#![forbid(unsafe_code)]

use crate::win::sys::{self, Root};
use std::path::Path;

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const NAME: &str = "AltSnapRs";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub on: bool,
    pub hide: bool,
    pub elevate: bool,
}

pub fn run_value(exe: &Path, s: State) -> String {
    let mut v = format!("\"{}\"", exe.display());
    if s.hide {
        v.push_str(" -hide");
    }
    if s.elevate {
        v.push_str(" -elevate");
    }
    v
}

/// On = the value starts with the quoted path of `exe` (case-insensitive; a
/// moved exe reads as off, C parity).
pub fn parse_run(value: &str, exe: &Path) -> State {
    let (v, prefix) = (value.to_lowercase(), format!("\"{}\"", exe.display()).to_lowercase());
    match v.strip_prefix(&prefix) {
        Some(rest) => State { on: true, hide: rest.contains(" -hide"), elevate: rest.contains(" -elevate") },
        None => State::default(),
    }
}

/// StartupApproved data: first byte even (02, 06) = enabled; missing = enabled.
fn approved(data: Option<&[u8]>) -> bool {
    data.and_then(|d| d.first()).is_none_or(|b| b & 1 == 0)
}

/// UI thread (registry access).
pub fn read() -> State {
    let Ok(exe) = std::env::current_exe() else { return State::default() };
    let mut s = parse_run(&sys::reg_get_sz(Root::CurrentUser, RUN, NAME).unwrap_or_default(), &exe);
    s.on &= approved(sys::reg_get_binary(Root::CurrentUser, APPROVED, NAME).as_deref());
    s
}

/// UI thread. Err(win32 error) on failure. Turning it on also drops a Task
/// Manager "disabled" mark, so the entry really starts.
pub fn write(s: State) -> Result<(), u32> {
    if s.on {
        let exe = std::env::current_exe().map_err(|e| e.raw_os_error().unwrap_or(0) as u32)?;
        sys::reg_set_sz(Root::CurrentUser, RUN, NAME, &run_value(&exe, s))?;
    } else {
        sys::reg_delete_value(Root::CurrentUser, RUN, NAME)?;
    }
    sys::reg_delete_value(Root::CurrentUser, APPROVED, NAME)
}

/// UAC on (HKLM ...\Policies\System EnableLUA, missing = on): an elevated
/// autostart through the Run key then prompts at every logon.
pub fn uac_enabled() -> bool {
    sys::reg_get_dword(Root::LocalMachine, r"Software\Microsoft\Windows\CurrentVersion\Policies\System", "EnableLUA").is_none_or(|v| v != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_value_round_trip() {
        let exe = Path::new(r"C:\Tools\AltSnap.exe");
        for (hide, elevate) in [(false, false), (true, false), (false, true), (true, true)] {
            let s = State { on: true, hide, elevate };
            assert_eq!(parse_run(&run_value(exe, s), exe), s);
        }
        assert_eq!(run_value(exe, State { on: true, hide: true, elevate: true }), r#""C:\Tools\AltSnap.exe" -hide -elevate"#);
        assert!(!parse_run(r#""C:\Other\AltSnap.exe" -hide"#, exe).on);
        assert!(parse_run(r#""c:\tools\altsnap.EXE""#, exe).on);
        // A longer path that starts with ours: the closing quote is part of the prefix.
        assert!(!parse_run(r#""C:\Tools\AltSnap.exe2" -hide"#, exe).on);
        assert_eq!(parse_run("", exe), State::default());
    }

    #[test]
    fn startup_approved() {
        assert!(approved(Some(&[2, 0, 0])));
        assert!(!approved(Some(&[3, 0])));
        assert!(approved(Some(&[6])));
        assert!(!approved(Some(&[7])));
        assert!(approved(None) && approved(Some(&[])));
    }
}
