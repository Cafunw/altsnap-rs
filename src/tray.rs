//! Tray icon (C tray.c): three states (off / on / suspended), optional icon
//! theme, hidden state, the C click semantics and the localized menu.
//! Main thread only (the app window's thread).
#![forbid(unsafe_code)]

use crate::app::{TIMER_TRAY_RETRY, WM_TRAY};
use crate::lang::{self, Sid};
use crate::ui::{self, Req};
use crate::{config, hooks, menus, update, win, zone_ui};
use std::cell::Cell;
use win::Hwnd;
use windows_sys::Win32::UI::WindowsAndMessaging::{WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_RBUTTONUP, WM_TIMER};

// Menu ids 1..=99 (zones own 100..=199).
const ID_TOGGLE: u32 = 1;
const ID_HIDE: u32 = 2;
const ID_ELEVATE: u32 = 3;
const ID_CONFIG: u32 = 4;
const ID_ABOUT: u32 = 5;
const ID_OPENINI: u32 = 6;
const ID_EXIT: u32 = 7;
const ID_UPDATE: u32 = 8;
const ID_AUTOUPDATE: u32 = 9;

/// Index 0 off, 1 on, 2 suspended. Tooltips are not localized (C parity).
const TIPS: [&str; 3] = ["AltSnap (Off)", "AltSnap (On)", "AltSnap (suspended)"];
const THEME_FILES: [&str; 3] = ["TRAY_OFF.ico", "TRAY_ON.ico", "TRAY_SUS.ico"];

#[derive(Clone, Copy, Default)]
struct Tray {
    builtin: [isize; 3],
    /// In use: themed where a theme file loaded, else `builtin`.
    icons: [isize; 3],
    added: bool,
    hidden: bool,
    retries: u8,
    taskbar_created: u32,
}

thread_local! {
    static T: Cell<Tray> = Cell::new(Tray::default());
}

/// Main thread, once the app window exists. Respects an earlier `set_hidden(true)` (`-hide`).
pub fn init(h: Hwnd) {
    let mut t = T.get();
    t.builtin = [
        win::icon_from_ico(include_bytes!("../assets/tray-disabled.ico")),
        win::icon_from_ico(include_bytes!("../assets/tray-enabled.ico")),
        win::icon_from_ico(include_bytes!("../assets/tray-suspended.ico")),
    ];
    t.icons = t.builtin;
    t.taskbar_created = win::register_message("TaskbarCreated");
    T.set(t);
    // When elevated, UIPI would drop Explorer's broadcast (C lost the icon there).
    win::allow_message(h, t.taskbar_created);
    reload();
}

/// Removes the icon (exit, hide). Main thread.
pub fn remove(h: Hwnd) {
    let mut t = T.get();
    if t.added && win::tray(h, win::NIM_DELETE_, 0, "", 0) {
        t.added = false;
        T.set(t);
    }
}

/// Shows the current state. NIM_ADD, or NIM_MODIFY when the icon survived
/// (DPI change); two more tries 100 ms apart on a timer. Main thread.
pub fn update() {
    let mut t = T.get();
    if t.hidden {
        return;
    }
    let h = win::app_window();
    let i = index(hooks::is_enabled(), hooks::is_suspended());
    let op = if t.added { win::NIM_MODIFY_ } else { win::NIM_ADD_ };
    if win::tray(h, op, t.icons[i], TIPS[i], WM_TRAY) || (!t.added && win::tray(h, win::NIM_MODIFY_, t.icons[i], TIPS[i], WM_TRAY)) {
        t.added = true;
        t.retries = 0;
    } else if t.retries < 2 {
        t.retries += 1;
        win::set_timer(h, TIMER_TRAY_RETRY, 100);
    } else {
        t.retries = 0; // give up until the next update or TaskbarCreated
    }
    T.set(t);
}

fn index(enabled: bool, suspended: bool) -> usize {
    match (enabled, suspended) {
        (false, _) => 0,
        (true, false) => 1,
        (true, true) => 2,
    }
}

/// `-hide` / "Hide tray" (true) and WM_AS_ADDTRAY (false). Not persisted. Main thread.
pub fn set_hidden(hidden: bool) {
    let mut t = T.get();
    t.hidden = hidden;
    T.set(t);
    if hidden {
        remove(win::app_window());
    } else {
        update();
    }
}

pub fn is_hidden() -> bool {
    T.get().hidden
}

/// (Re)loads the icons (`[General] Theme`) and shows them; WM_AS_RELOAD. Main thread.
pub fn reload() {
    let mut t = T.get();
    let old = t.icons;
    t.icons = t.builtin;
    if let Some(dir) = theme_dir() {
        let size = win::sys::small_icon_size();
        for (i, f) in THEME_FILES.iter().enumerate() {
            let icon = win::sys::load_icon_file(&dir.join(f), size);
            if icon != 0 {
                t.icons[i] = icon;
            }
        }
    }
    T.set(t);
    update();
    // Previous themed icons, once the shell shows the new ones.
    for (i, &o) in old.iter().enumerate() {
        if o != t.builtin[i] {
            win::sys::destroy_icon(o);
        }
    }
}

/// `<exe dir>\Themes\<Theme>` when `[General] Theme` is set.
fn theme_dir() -> Option<std::path::PathBuf> {
    let theme = win::ini_get(&config::find_ini()?, "General", "Theme")?;
    let theme = theme.trim();
    if theme.is_empty() {
        return None;
    }
    Some(std::env::current_exe().ok()?.parent()?.join("Themes").join(theme))
}

/// Enabling re-reads AltSnap.ini (C ToggleState).
fn toggle() {
    if hooks::is_enabled() {
        hooks::disable();
    } else {
        hooks::enable();
    }
    update();
}

fn menu(h: Hwnd) {
    let l = lang::current();
    let elevated = win::sys::is_elevated();
    let auto_update = update::auto_on();
    let mut items = vec![
        (ID_TOGGLE, l.tr(if hooks::is_enabled() { Sid::MenuDisable } else { Sid::MenuEnable }), 0),
        (ID_HIDE, l.tr(Sid::MenuHideTray), 0),
        if elevated { (ID_ELEVATE, l.tr(Sid::GeneralElevated), win::MENU_GRAYED) } else { (ID_ELEVATE, l.tr(Sid::GeneralElevate), 0) },
        (0, "", 0),
        (ID_CONFIG, l.tr(Sid::MenuConfigure), 0),
        (ID_ABOUT, l.tr(Sid::MenuAbout), 0),
        (ID_OPENINI, l.tr(Sid::MenuOpenIniFile), 0),
        (0, "", 0),
        (ID_UPDATE, l.tr(Sid::MenuCheckUpdate), 0),
        (ID_AUTOUPDATE, l.tr(Sid::MenuAutoUpdate), if auto_update { win::MENU_CHECKED } else { 0 }),
    ];
    // Zone layouts own ids 100..=199 (CONTRACT.md 6).
    let zones = zone_ui::menu_items();
    if !zones.is_empty() {
        items.push((0, "", 0));
        items.extend(zones.iter().map(|(id, s, f)| (*id, s.as_str(), *f)));
    }
    items.push((0, "", 0));
    items.push((ID_EXIT, l.tr(Sid::MenuExit), 0));
    match menus::tray(|| win::popup_menu(h, &items)) {
        ID_TOGGLE => toggle(),
        ID_HIDE => set_hidden(true),
        ID_ELEVATE => ui::request(Req::Elevate { config: false }),
        ID_CONFIG => ui::request(Req::OpenConfig(0)),
        ID_ABOUT => ui::request(Req::OpenConfig(5)),
        ID_OPENINI => ui::request(Req::OpenIni),
        ID_UPDATE => update::check(true),
        ID_AUTOUPDATE => ui::request(Req::AutoUpdate(!auto_update)),
        ID_EXIT => win::quit(),
        id @ 100..=199 => {
            zone_ui::on_menu(id);
        }
        _ => {}
    }
}

/// WM_TRAY, TaskbarCreated and the retry timer. Main thread.
pub fn on_message(h: Hwnd, msg: u32, wp: usize, lp: isize) -> Option<isize> {
    let t = T.get();
    if msg == WM_TIMER && wp == TIMER_TRAY_RETRY {
        win::kill_timer(h, TIMER_TRAY_RETRY);
        update();
        return Some(0);
    }
    if msg == WM_TRAY {
        // Legacy notify-icon version: lParam is the mouse message.
        match lp as u32 & 0xFFFF {
            // A double click toggles twice (state unchanged) and opens the settings.
            WM_LBUTTONDOWN => toggle(),
            WM_LBUTTONDBLCLK => {
                toggle();
                ui::request(Req::OpenConfig(0));
            }
            WM_MBUTTONDOWN => ui::request(Req::OpenIni),
            WM_RBUTTONUP => {
                menu(h);
                win::trim_working_set(); // the menu pulled in UI pages we no longer need
            }
            _ => {}
        }
        return Some(0);
    }
    if msg != 0 && msg == t.taskbar_created {
        // Explorer restarted: the icon is gone (stays away while hidden).
        T.set(Tray { added: false, retries: 0, ..t });
        update();
        return Some(0);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_index() {
        assert_eq!(index(false, false), 0);
        assert_eq!(index(false, true), 0);
        assert_eq!(index(true, false), 1);
        assert_eq!(index(true, true), 2);
        assert!(TIPS[2].starts_with("AltSnap") && THEME_FILES[1] == "TRAY_ON.ico");
    }
}
