//! The target gate (C init_movement_and_actions checks, hooks.c:5055-5114):
//! which window an input acts on and whether AltSnap may touch it. Every
//! call here is message-free (no SendMessage), so it is safe on the hook thread.
#![forbid(unsafe_code)]
#![allow(dead_code)] // contract API: later waves use parts of it (CONTRACT.md); drop once wave 2 lands

use crate::action::Ac;
use crate::blacklist::Blacklist;
use crate::config::Config;
use crate::geom::{is_fullscreen_rect, Pt, Rect};
use crate::win::{self, Hwnd, Prop};
use std::cell::OnceCell;
use windows_sys::Win32::UI::WindowsAndMessaging::WS_THICKFRAME;

/// Prefix of every window class we create. Those windows are never targets;
/// the zone Test Window is draggable on purpose and is named `AltSnap-Test`.
pub const OWN_CLASS_PREFIX: &str = "AltSnapRs";

/// Title, class and (fetched lazily, it costs an OpenProcess) exe name of a window.
#[derive(Debug)]
pub struct Names {
    pub hwnd: Hwnd,
    pub title: String,
    pub class: String,
    exe: OnceCell<String>,
}

impl Names {
    pub fn of(h: Hwnd) -> Self {
        Names { hwnd: h, title: win::window_text(h), class: win::class_name(h), exe: OnceCell::new() }
    }
    pub fn exe(&self) -> &str {
        self.exe.get_or_init(|| win::exe_name(self.hwnd))
    }
    /// The window matches `list` (blacklisted_from_names).
    pub fn listed(&self, list: &Blacklist) -> bool {
        list.matches(if list.needs_exe() { self.exe() } else { "" }, &self.title, &self.class)
    }
}

/// A window that passed the gate.
#[derive(Debug)]
pub struct Target {
    /// Root window, or the MDI child when MDI applies.
    pub hwnd: Hwnd,
    /// MDIClient parent of `hwnd` when it is an MDI child.
    pub mdi_client: Option<Hwnd>,
    pub names: Names,
    /// GetWindowRect.
    pub wnd: Rect,
    pub maximized: bool,
    pub fullscreen: bool,
    /// Bit 0: AltSnap may resize it; bit 1: it really has WS_THICKFRAME.
    pub resizable: u8,
}

/// Mouse path: the window under `pt` (root, or MDI child) if AltSnap may act
/// on it. `hittest` != 0 (title-bar action) and `wheel` skip the Windows list,
/// like C.
pub fn target(pt: Pt, c: &Config, hittest: i32, wheel: bool) -> Option<Target> {
    target_for(pt, c, hittest, wheel, false)
}

/// `target` that also accepts a hung window when `allow_hung` (see `hung_ok`).
pub fn target_for(pt: Pt, c: &Config, hittest: i32, wheel: bool, allow_hung: bool) -> Option<Target> {
    let hit = win::window_from_point(pt);
    let (h, mdi_client) = if c.mdi { crate::mdi::pick(hit, &c.mdis) } else { (win::root(hit), None) };
    check(h, mdi_client, c, win::monitor_at(pt).full, hittest != 0 || wheel, allow_hung)
}

/// Actions that never wait on the window (posted, on its process, or our own
/// menu): they may target a hung one, like C, so a frozen app can be killed.
pub fn hung_ok(ac: Ac) -> bool {
    matches!(ac, Ac::Menu | Ac::OriClick | Ac::Kill | Ac::Pause | Ac::Resume | Ac::RevealExe | Ac::Close | Ac::Minimize | Ac::Volume | Ac::Mute)
}

/// Keyboard path (shortcuts, `-a`): `h` is the foreground window or the root
/// under the cursor. Fullscreen is judged on the window's own monitor.
pub fn allowed(h: Hwnd, c: &Config, allow_hung: bool) -> Option<Target> {
    check(h, None, c, win::monitor_of(h).full, false, allow_hung)
}

fn check(h: Hwnd, mdi_client: Option<Hwnd>, c: &Config, mon_full: Rect, skip_windows_list: bool, allow_hung: bool) -> Option<Target> {
    // Cheap tests first; a refused click goes to the app untouched.
    if h.is_null() || !win::is_window(h) || (!allow_hung && win::is_hung(h)) {
        return None;
    }
    let maximized = win::is_zoomed(h);
    if maximized && c.bl_maximized {
        return None;
    }
    let wnd = win::window_rect(h)?;
    win::placement(h)?;
    let style = win::style(h);
    let fullscreen = mdi_client.is_none() && is_fullscreen_rect(style, maximized, wnd, mon_full);
    if fullscreen && !c.full_screen {
        return None;
    }
    let names = Names::of(h);
    if is_own(&names.class) || names.listed(&c.processes) || (!skip_windows_list && names.listed(&c.windows)) {
        return None;
    }
    let resizable = resizable(c, style, win::prop_get(h, Prop::Style) != 0, &names);
    Some(Target { hwnd: h, mdi_client, names, wnd, maximized, fullscreen, resizable })
}

/// One of our own windows (pins, overlays, zone preview, app window...).
pub fn is_own(class: &str) -> bool {
    class.starts_with(OWN_CLASS_PREFIX)
}

/// MoveOnOff set on this window: no Move/Resize/wheel action, clicks pass.
pub fn move_off(h: Hwnd) -> bool {
    win::prop_get(h, Prop::MoveOff) != 0
}

/// IsResizable (hooks.c:534): bit 0 resizable, bit 1 has WS_THICKFRAME.
/// `borderless`: AltSnap's Borderless action removed its frame (Prop::Style).
/// NResize (documented in the dni, never read by C) wins over everything
/// except ResizeAll=1.
pub fn resizable(c: &Config, style: u32, borderless: bool, names: &Names) -> u8 {
    let thick = style & WS_THICKFRAME != 0;
    let mut r = u8::from(c.resize_all || thick || borderless) | u8::from(thick) << 1;
    if r == 0 && names.listed(&c.aresize) {
        r = 1;
    }
    if !c.resize_all && names.listed(&c.nresize) {
        r = 0;
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_classes() {
        assert!(is_own("AltSnapRs"));
        assert!(is_own("AltSnapRs-Pin"));
        assert!(!is_own("AltSnap-Test"));
        assert!(!is_own("Notepad"));
    }

    #[test]
    fn hung_windows_only_for_actions_that_never_wait() {
        assert!(hung_ok(Ac::Kill) && hung_ok(Ac::Menu) && hung_ok(Ac::Close) && hung_ok(Ac::Volume) && hung_ok(Ac::Mute));
        // Drags and moves would block the worker on SetWindowPos / placement.
        assert!(!hung_ok(Ac::Move) && !hung_ok(Ac::Resize) && !hung_ok(Ac::AlwaysOnTop) && !hung_ok(Ac::Center) && !hung_ok(Ac::Nothing));
    }

    #[test]
    fn resizable_rules() {
        let names = Names { hwnd: Hwnd::NULL, title: "t".into(), class: "SunAwtDialog".into(), exe: OnceCell::from("java.exe".to_string()) };
        let mut c = Config::default();
        assert_eq!(resizable(&c, WS_THICKFRAME, false, &names), 3);
        c.resize_all = false;
        assert_eq!(resizable(&c, 0, false, &names), 1); // AResize default lists SunAwtDialog
        c.aresize = Blacklist::default();
        assert_eq!(resizable(&c, 0, false, &names), 0);
        assert_eq!(resizable(&c, 0, true, &names), 1);
        c.nresize = Blacklist::parse("*|SunAwtDialog");
        assert_eq!(resizable(&c, WS_THICKFRAME, false, &names), 0);
    }
}
