//! The property sheet (one at a time), and what the six pages share: option
//! tables read from / written to the ini, localized labels and tooltips,
//! action combo boxes, dirty tracking.
#![forbid(unsafe_code)]

use super::ids::*;
use super::{about, advanced, blacklist, general, keyboard, mouse};
use crate::config::strtoi;
use crate::geom::{Pt, Rect, Xywh};
use crate::lang::{self, strip_accel, Sid};
use crate::win::ui::{self as wui, Dlg, PageDef};
use crate::win::{self, Hwnd};
use std::cell::Cell;
use windows_sys::Win32::UI::WindowsAndMessaging::{SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER};

thread_local! {
    /// None: closed; Some(0): PropertySheetW is starting; Some(h): open.
    static SHEET: Cell<Option<isize>> = const { Cell::new(None) };
    /// Page to reopen on after a language change re-flowed the tabs.
    static REOPEN: Cell<Option<u8>> = const { Cell::new(None) };
    /// Controls are being filled: their notifications are not user edits.
    static LOADING: Cell<bool> = const { Cell::new(false) };
}

const TABS: [Sid; 6] = [Sid::ConfigTabGeneral, Sid::ConfigTabMouse, Sid::ConfigTabKeyboard, Sid::ConfigTabBlacklist, Sid::ConfigTabAdvanced, Sid::ConfigTabAbout];

pub fn is_open() -> bool {
    SHEET.get().is_some()
}
/// The sheet window (NULL when closed): owner of the GUI's message boxes.
pub fn hwnd() -> Hwnd {
    Hwnd::from_isize(SHEET.get().unwrap_or(0))
}

/// Opens the sheet on `page`, or brings the open one to the front on it.
/// Modal: returns when the sheet closes.
pub fn open(page: u8) {
    match SHEET.get() {
        Some(0) => return, // still starting
        Some(h) => {
            wui::sheet_set_page(Hwnd::from_isize(h), page.into());
            win::set_foreground(Hwnd::from_isize(h));
            return;
        }
        None => {}
    }
    let mut page = page;
    loop {
        SHEET.set(Some(0));
        let l = lang::current();
        let procs: [(i32, wui::DlgProc); 6] = [
            (IDD_GENERALPAGE, general::proc_),
            (IDD_MOUSEPAGE, mouse::proc_),
            (IDD_KBPAGE, keyboard::proc_),
            (IDD_BLACKLISTPAGE, blacklist::proc_),
            (IDD_ADVANCEDPAGE, advanced::proc_),
            (IDD_ABOUTPAGE, about::proc_),
        ];
        let pages = procs.iter().zip(TABS).map(|(&(template, proc_), tab)| PageDef { template, title: l.tr(tab).to_string(), proc_ }).collect::<Vec<_>>();
        let caption = l.tr(Sid::ConfigTitle).to_string();
        drop(l);
        wui::property_sheet(&caption, wui::small_icon(), page.into(), &pages, on_init);
        SHEET.set(None);
        match REOPEN.take() {
            Some(p) => page = p,
            None => return,
        }
    }
}

fn on_init(h: Hwnd) {
    SHEET.set(Some(h.as_isize()));
    wui::set_big_icon(h, APP_ICON);
    // Next to the tray: the work-area corner nearest the cursor.
    let c = win::cursor_pos();
    if let Some(r) = win::window_rect(h) {
        let (x, y) = corner(c, win::monitor_at(c).work, r.w(), r.h());
        win::set_window_pos(h, Hwnd::NULL, Xywh { x, y, w: r.w(), h: r.h() }, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

/// WM_AS_CLOSECONFIG: like Cancel.
pub fn close() {
    if let Some(h) = SHEET.get().filter(|&h| h != 0) {
        wui::sheet_press_cancel(Hwnd::from_isize(h));
    }
}

/// After a language change: new caption and tab titles; if the tab rows
/// changed (pages would be covered), reopen on the same page once the
/// current Apply is done, unless the sheet is closing anyway.
pub fn relabel_sheet(page: Dlg, closing: bool) {
    let sheet = win::parent(page.0);
    let l = lang::current();
    let tabs = TABS.map(|tab| l.tr(tab).to_string());
    if wui::sheet_relabel(sheet, l.tr(Sid::ConfigTitle), &tabs) && !closing {
        REOPEN.set(Some(wui::sheet_page_index(sheet) as u8));
        wui::sheet_press_cancel(sheet); // posted: runs after every page applied
    }
}

/// Runs `f` with notifications ignored (filling controls is not an edit).
pub fn loading(f: impl FnOnce()) {
    let was = LOADING.replace(true);
    f();
    LOADING.set(was);
}

/// A user edit: enables Apply. False while loading.
pub fn edited(d: Dlg) -> bool {
    if LOADING.get() {
        return false;
    }
    d.changed();
    super::WRITE_ERR.set(false);
    true
}

/// Texts and tooltips of a page's labels in the current language.
pub fn label(d: Dlg, items: &[(i32, Sid)]) {
    let l = lang::current();
    for &(id, sid) in items {
        d.set_text(id, l.tr(sid));
        if let Some(t) = l.tip(sid) {
            d.tip(id, t);
        }
    }
}

// ------------------------------------------------------------ option tables

#[derive(Clone, Copy)]
pub enum Kind {
    Bool,
    /// One bit of an integer key (other bits kept).
    Bit(u8),
    Str,
}

/// A control bound to an ini key; `def` is the whole key's default (dni).
pub struct Opt {
    pub id: i32,
    pub kind: Kind,
    pub sec: &'static str,
    pub key: &'static str,
    pub def: &'static str,
}

pub const fn opt(id: i32, kind: Kind, sec: &'static str, key: &'static str, def: &'static str) -> Opt {
    Opt { id, kind, sec, key, def }
}

pub fn read_opts(d: Dlg, opts: &[Opt]) {
    for o in opts {
        match o.kind {
            Kind::Bool => d.check(o.id, super::num(o.sec, o.key, strtoi(o.def)) != 0),
            Kind::Bit(b) => d.check(o.id, super::num(o.sec, o.key, strtoi(o.def)) >> b & 1 != 0),
            Kind::Str => d.set_text(o.id, &super::get(o.sec, o.key).unwrap_or_else(|| o.def.to_string())),
        }
    }
}

pub fn write_opts(d: Dlg, opts: &[Opt]) {
    for o in opts {
        let v = match o.kind {
            Kind::Bool => keep_on(super::num(o.sec, o.key, strtoi(o.def)), d.checked(o.id)).to_string(),
            // Read now: another page may share the key (SmartAero bits 0-1 / 2).
            Kind::Bit(b) => set_bit(super::num(o.sec, o.key, strtoi(o.def)), b, d.checked(o.id)).to_string(),
            Kind::Str => d.text(o.id),
        };
        super::write(o.sec, o.key, Some(&v));
    }
}

// ------------------------------------------------------------ action combos

/// (ini value, label) of an editable action combo.
pub type Acts = [(&'static str, Sid)];

/// Localized labels without accelerators; `value` selected, appended verbatim if unknown.
pub fn fill_combo(d: Dlg, id: i32, list: &Acts, value: &str) {
    let l = lang::current();
    d.cb_reset(id);
    for &(_, sid) in list {
        d.cb_add(id, &strip_accel(l.tr(sid)));
    }
    let sel = list_index(list, value).unwrap_or_else(|| {
        d.cb_add(id, value);
        list.len()
    });
    d.cb_set_sel(id, sel as i32);
}

/// The ini value of a combo: a list entry, or the typed / unknown text.
pub fn read_combo(d: Dlg, id: i32, list: &Acts) -> String {
    let sel = d.cb_sel(id);
    let text = if usize::try_from(sel).is_ok_and(|s| s < list.len()) { String::new() } else { d.cb_text(id) };
    let found = if text.is_empty() { -1 } else { d.cb_find_exact(id, &text) };
    resolve(list, sel, &text, found)
}

/// Exact match: Action::parse is case-sensitive, so `move` must not show as Move.
pub fn list_index(list: &Acts, value: &str) -> Option<usize> {
    list.iter().position(|(v, _)| *v == value)
}

/// C GetActionStringFromDropList: selected entry, else typed text mapped
/// through its exact (case-insensitive) label match, else the text itself.
fn resolve(list: &Acts, sel: i32, text: &str, found: i32) -> String {
    let entry = |i: i32| usize::try_from(i).ok().and_then(|i| list.get(i)).map(|e| e.0.to_string());
    entry(sel).or_else(|| if text.is_empty() { Some(String::new()) } else { entry(found) }).unwrap_or_else(|| text.to_string())
}

// ------------------------------------------------------------ pure helpers

/// Top-left that puts a w x h window in the corner of `work` nearest `cursor`.
pub fn corner(cursor: Pt, work: Rect, w: i32, h: i32) -> (i32, i32) {
    let x = if cursor.x < (work.left + work.right) / 2 { work.left } else { work.right - w };
    let y = if cursor.y < (work.top + work.bottom) / 2 { work.top } else { work.bottom - h };
    (x, y)
}

/// A checked box keeps a nonzero value (StickyResize=2, FancyZone=2); else 1 / 0.
pub fn keep_on(v: i32, on: bool) -> i32 {
    if !on {
        0
    } else if v != 0 {
        v
    } else {
        1
    }
}

pub fn set_bit(v: i32, bit: u8, on: bool) -> i32 {
    if on {
        v | 1 << bit
    } else {
        v & !(1 << bit)
    }
}

/// Hex key lists ("A4 A5"): unknown tokens are kept.
pub fn hex_has(list: &str, vk: u32) -> bool {
    list.split_whitespace().any(|t| u32::from_str_radix(t, 16) == Ok(vk))
}
pub fn hex_set(list: &str, vk: u32, on: bool) -> String {
    if on {
        if hex_has(list, vk) {
            list.to_string()
        } else if list.trim().is_empty() {
            format!("{vk:02X}")
        } else {
            format!("{} {vk:02X}", list.trim_end())
        }
    } else {
        list.split_whitespace().filter(|t| u32::from_str_radix(t, 16) != Ok(vk)).collect::<Vec<_>>().join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners() {
        let work = Rect::new(1920, 0, 3840, 1040);
        assert_eq!(corner(Pt { x: 2000, y: 10 }, work, 400, 500), (1920, 0));
        assert_eq!(corner(Pt { x: 3800, y: 1030 }, work, 400, 500), (3440, 540));
    }

    #[test]
    fn bits_and_hex_lists() {
        assert_eq!(set_bit(5, 1, true), 7);
        assert_eq!(set_bit(7, 0, false), 6);
        assert_eq!((keep_on(2, true), keep_on(0, true), keep_on(2, false)), (2, 1, 0));
        assert_eq!(hex_set("A4", 0xA5, true), "A4 A5");
        assert_eq!(hex_set("A4 A5", 0xA4, true), "A4 A5");
        assert_eq!(hex_set("", 0x05, true), "05");
        assert_eq!(hex_set("A4 5B A5", 0x5B, false), "A4 A5");
        assert_eq!(hex_set("FF zz 5B", 0x5B, false), "FF zz");
        assert!(hex_has("a4", 0xA4) && !hex_has("A45", 0xA4));
    }

    const L: [(&str, Sid); 3] = [("Minimize", Sid::InputActionMinimize), ("Maximize", Sid::InputActionMaximize), ("Nothing", Sid::InputActionNothing)];

    #[test]
    fn action_combo_mapping() {
        assert_eq!(list_index(&L, "Maximize"), Some(1));
        assert_eq!(list_index(&L, "maximize"), None);
        assert_eq!(list_index(&L, "Step_L_10"), None);
        assert_eq!(resolve(&L, 1, "", -1), "Maximize");
        // Unknown value appended at the end (index len) reads back verbatim.
        assert_eq!(resolve(&L, 3, "Step_L_10", -1), "Step_L_10");
        // Typed label (CB_FINDSTRINGEXACT found entry 0) maps to its ini name.
        assert_eq!(resolve(&L, -1, "minimize window", 0), "Minimize");
        assert_eq!(resolve(&L, -1, "", -1), "");
    }
}
