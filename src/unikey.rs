//! UniKeyHoldMenu: holding a letter until it auto-repeats pops a menu of
//! accented variants near the caret (strings `lang::Sid::a..z`); the chosen
//! one replaces the auto-typed letter. C hooks.c:2910-2944, altsnap.c:221-275.
#![forbid(unsafe_code)]

use crate::app;
use crate::config::Config;
use crate::gate::Names;
use crate::geom::is_fullscreen_rect;
use crate::lang::{self, Sid};
use crate::menus::{self, Kind};
use crate::win::menu::{self as wm, PopupMenu};
use crate::win::{self, Hwnd, KeyEvent};
use std::cell::Cell;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    VK_APPS, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_DELETE, VK_END, VK_HOME, VK_LEFT, VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR, VK_RIGHT,
    VK_RWIN, VK_SHIFT, VK_SNAPSHOT, VK_SPACE, VK_TAB,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{WM_KEYDOWN, WM_SYSKEYDOWN};

const LETTERS: [Sid; 26] = [
    Sid::a, Sid::b, Sid::c, Sid::d, Sid::e, Sid::f, Sid::g, Sid::h, Sid::i, Sid::j, Sid::k, Sid::l, Sid::m, Sid::n, Sid::o, Sid::p,
    Sid::q, Sid::r, Sid::s, Sid::t, Sid::u, Sid::v, Sid::w, Sid::x, Sid::y, Sid::z,
];

/// Keys that close the menu and still reach the program.
const POPDOWN: [u16; 11] = [VK_BACK, VK_TAB, VK_APPS, VK_DELETE, VK_SPACE, VK_LEFT, VK_RIGHT, VK_PRIOR, VK_NEXT, VK_END, VK_HOME];

thread_local! {
    /// Letters A..Z we saw go down and not up yet (bit per letter).
    static DOWN: Cell<u32> = const { Cell::new(0) };
}

/// Keyboard hook, last step of the key proc (S3 calls it). True = block the
/// key. Must not block: shows the menu with `app::post`.
pub fn on_key(ev: &KeyEvent, hotkey_held: bool, c: &Config) -> bool {
    let vk = ev.vk;
    let bit = if (0x41..=0x5A).contains(&vk) { 1u32 << (vk - 0x41) } else { 0 };
    if ev.msg != WM_KEYDOWN && ev.msg != WM_SYSKEYDOWN {
        DOWN.set(DOWN.get() & !bit);
        return false;
    }
    if !c.menus.unikey {
        return false;
    }
    // Auto-repeat: we saw its press, and the system has it down (guards a lost release).
    let repeat = bit != 0 && DOWN.get() & bit != 0 && win::async_key_down(vk);
    DOWN.set(DOWN.get() | bit);
    let open = menus::unikey_open();
    if open && !repeat {
        // The program keeps the focus: hand the key to the menu ourselves.
        if vk == VK_SNAPSHOT as u8 {
            return false;
        }
        if POPDOWN.contains(&u16::from(vk)) {
            menus::close_menus();
            return false;
        }
        win::post(win::app_window(), WM_KEYDOWN, usize::from(vk), 0);
        return true;
    }
    if !repeat || hotkey_held || [VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN].iter().any(|&k| win::async_key_down(k as u8)) {
        return false;
    }
    if open {
        return true; // swallow the letter's auto-repeat while the menu is up
    }
    if !eligible(win::foreground(), c) {
        return false;
    }
    menus::close_menus();
    menus::set_unikey_pending(true);
    let upper = win::async_key_down(VK_SHIFT as u8) || win::input::key_toggled(VK_CAPITAL as u8);
    app::post(move || show(vk, upper));
    true
}

/// The foreground window may get the menu: not ours, not fullscreen (games:
/// always, whatever FullScreen says), not blacklisted. Message-free.
fn eligible(fg: Hwnd, c: &Config) -> bool {
    if fg.is_null() || win::window_pid(fg) == win::current_pid() {
        return false;
    }
    let full = win::window_rect(fg).is_some_and(|r| is_fullscreen_rect(win::style(fg), win::is_zoomed(fg), r, win::monitor_of(fg).full));
    let n = Names::of(fg);
    !full && !n.listed(&c.processes) && !n.listed(&c.windows)
}

/// The menu of `ITEMS` for letter `vk` near the caret, without taking the
/// focus from the program. Main thread.
fn show(vk: u8, upper: bool) {
    if !menus::unikey_pending() {
        return; // closed by a hotkey, Esc or another menu meanwhile
    }
    if menus::later(move || show(vk, upper)) {
        return;
    }
    menus::set_unikey_pending(false);
    let Some(&sid) = LETTERS.get(usize::from(vk.wrapping_sub(0x41))) else { return };
    let list = items(&lang::tr(sid), upper);
    if list.is_empty() {
        return;
    }
    let Some(mut menu) = PopupMenu::new() else { return };
    for (i, e) in list.iter().enumerate() {
        match e {
            Some((accel, ch)) => menu.add_string(i as u32 + 1, &format!("&{accel}\t{ch}"), false),
            None => menu.add_separator(),
        }
    }
    let pt = wm::caret_pos().unwrap_or_else(win::cursor_pos);
    let id = menus::run(Kind::Unikey, &menu, pt, false);
    menus::done(false);
    if let Some(Some((_, ch))) = list.get((id as usize).wrapping_sub(1)) {
        let mut buf = [0u16; 2];
        wm::send_back_and_text(ch.encode_utf16(&mut buf));
    }
}

/// Menu entries of one letter's map (altsnap.c:229): `%` = separator, `x|X`
/// gives an explicit upper case, else the single-char upper case (or the char
/// itself). Accelerators A..Z, then 1, 2... None = separator.
pub(crate) fn items(map: &str, upper: bool) -> Vec<Option<(char, char)>> {
    let mut out = Vec::new();
    let mut accel = b'A';
    let mut it = map.chars().peekable();
    while let Some(c) = it.next() {
        if c == '%' {
            out.push(None);
            continue;
        }
        let ch = if it.next_if_eq(&'|').is_some() {
            let up = it.next().unwrap_or(c); // C read past the end for a trailing '|'
            if upper { up } else { c }
        } else if upper {
            let mut u = c.to_uppercase();
            match (u.next(), u.next()) {
                (Some(x), None) => x,
                _ => c, // no single-char upper case (ß), like CharUpper
            }
        } else {
            c
        };
        if accel > b'Z' {
            accel = b'1';
        }
        out.push(Some((accel as char, ch)));
        accel = accel.wrapping_add(1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letter_items() {
        assert_eq!(items("àá%ā|Ā", false), [Some(('A', 'à')), Some(('B', 'á')), None, Some(('C', 'ā'))]);
        assert_eq!(items("àá%ā|Ā", true), [Some(('A', 'À')), Some(('B', 'Á')), None, Some(('C', 'Ā'))]);
        assert_eq!(items("ß", true), [Some(('A', 'ß'))]);
        assert_eq!(items("x|", true), [Some(('A', 'x'))]);
        let v = items(&"e".repeat(28), false);
        assert_eq!((v[25], v[26], v[27]), (Some(('Z', 'e')), Some(('1', 'e')), Some(('2', 'e'))));
    }

    #[test]
    fn every_builtin_map_parses() {
        for sid in LETTERS {
            let v = items(crate::lang_en::EN_US[sid as usize].1, true);
            assert!(v.iter().any(Option::is_some), "{sid:?}");
        }
    }
}
