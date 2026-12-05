//! Popup menus of the app window (action menu, owner-drawn window lists,
//! UniKey) and the few Win32 calls around them. Menus, fonts and drawing:
//! main thread. `window_icon`: worker (it waits up to 3 x 64 ms on a window).
#![deny(unsafe_op_in_unsafe_fn)]

use super::{rect, send_inputs, to_rect, wide, Hwnd, MAGIC};
use crate::geom::{Pt, Rect};
use std::mem::size_of;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{POINT, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, CreateFontIndirectW, CreatePen, DeleteObject, DrawTextW, FillRect, GetDC, GetSysColor, GetSysColorBrush,
    GetTextExtentPoint32W, LineTo, MonitorFromPoint, MonitorFromWindow, MoveToEx, ReleaseDC, SelectObject, SetBkColor, SetTextColor,
    HDC, HFONT, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, PS_SOLID,
};
use windows_sys::Win32::UI::Accessibility::{MSAAMENUINFO, MSAA_MENU_SIG};
use windows_sys::Win32::UI::Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_GRAYED, ODS_SELECTED, ODT_MENU};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, SystemParametersInfoForDpi, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VkKeyScanW, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, VK_BACK};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, BringWindowToTop, CreatePopupMenu, DestroyMenu, DrawIconEx, EnableMenuItem, EndMenu, GetClassLongPtrW, GetGUIThreadInfo,
    GetSystemMetrics, InsertMenuItemW, LoadIconW, MenuItemFromPoint, PostMessageW, SendMessageTimeoutW, SetCursorPos, SetForegroundWindow,
    TrackPopupMenu, DI_NORMAL, GCLP_HICON, GCLP_HICONSM, GUITHREADINFO, HMENU, ICON_BIG, ICON_SMALL, ICON_SMALL2, IDI_HAND, IDI_WINLOGO,
    MENUITEMINFOW, MFT_OWNERDRAW, MF_BYPOSITION, MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MIIM_DATA, MIIM_FTYPE, MIIM_ID,
    NONCLIENTMETRICSW, SMTO_ABORTIFHUNG, SM_MENUDROPALIGNMENT, SPI_GETNONCLIENTMETRICS, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTALIGN,
    WM_GETICON, WM_NULL,
};

/// Data of an owner-drawn item. `msaa` must come first: screen readers read
/// the MSAAMENUINFO that dwItemData points to (MSAA menu convention).
#[repr(C)]
struct OwnerItem {
    msaa: MSAAMENUINFO,
    /// Label, NUL-terminated (msaa.pszWText points here).
    text: Vec<u16>,
}

/// A popup menu; destroyed (with the owner-draw data) on drop.
pub struct PopupMenu {
    h: HMENU,
    #[allow(clippy::vec_box)] // boxed: the menu keeps pointers to them, a Vec reallocation must not move them
    items: Vec<Box<OwnerItem>>,
}

impl PopupMenu {
    pub fn new() -> Option<Self> {
        let h = unsafe { CreatePopupMenu() };
        (!h.is_null()).then(|| PopupMenu { h, items: Vec::new() })
    }
    pub fn add_string(&mut self, id: u32, text: &str, checked: bool) {
        let flags = MF_STRING | if checked { MF_CHECKED } else { 0 };
        // SAFETY: the label is NUL-terminated and AppendMenuW copies it.
        unsafe { AppendMenuW(self.h, flags, id as usize, wide(text).as_ptr()) };
    }
    pub fn add_separator(&mut self) {
        unsafe { AppendMenuW(self.h, MF_SEPARATOR, 0, null()) };
    }
    /// Appends an owner-drawn item at position `count()`; false on failure.
    pub fn add_owner_draw(&mut self, id: u32, text: &str) -> bool {
        let text = wide(text);
        let len = text.len() as u32 - 1;
        let mut item = Box::new(OwnerItem { msaa: MSAAMENUINFO { dwMSAASignature: MSAA_MENU_SIG as u32, cchWText: len, pszWText: null_mut() }, text });
        item.msaa.pszWText = item.text.as_mut_ptr();
        let mii = MENUITEMINFOW {
            cbSize: size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_DATA | MIIM_FTYPE | MIIM_ID,
            fType: MFT_OWNERDRAW,
            wID: id,
            dwItemData: &*item as *const OwnerItem as usize,
            ..Default::default()
        };
        // SAFETY: mii is fully initialised; dwItemData points into a Box this
        // menu keeps (moving the Vec never moves the boxed data) until after DestroyMenu.
        let ok = unsafe { InsertMenuItemW(self.h, self.items.len() as u32, 1, &mii) } != 0;
        if ok {
            self.items.push(item);
        }
        ok
    }
    /// Grays the item at `pos` (EnableMenuItem MF_BYPOSITION | MF_GRAYED).
    pub fn gray(&self, pos: usize) {
        unsafe { EnableMenuItem(self.h, pos as u32, MF_BYPOSITION | MF_GRAYED) };
    }
    /// Position of the item under the screen point `p` (MenuItemFromPoint).
    pub fn item_at(&self, p: Pt) -> Option<usize> {
        usize::try_from(unsafe { MenuItemFromPoint(null_mut(), self.h, POINT { x: p.x, y: p.y }) }).ok()
    }
    /// Position of the owner-drawn item whose dwItemData is `data`. Compares
    /// addresses only, so a foreign pointer is never dereferenced.
    fn position_of(&self, data: usize) -> Option<usize> {
        self.items.iter().position(|b| &**b as *const OwnerItem as usize == data)
    }
}

impl Drop for PopupMenu {
    fn drop(&mut self) {
        unsafe { DestroyMenu(self.h) };
    }
}

/// Modal TrackPopupMenu (TPM_RETURNCMD); returns the chosen id, 0 = none.
/// `foreground`: make `owner` the foreground window first so the menu takes
/// the keyboard and closes on a click elsewhere (the documented
/// SetForegroundWindow + WM_NULL pattern). Main thread, never in a hook callback.
pub fn track(menu: &PopupMenu, owner: Hwnd, p: Pt, foreground: bool) -> u32 {
    // C passed GetSystemMetrics(SM_MENUDROPALIGNMENT) itself as flags (1 = TPM_RECURSE).
    let align = if unsafe { GetSystemMetrics(SM_MENUDROPALIGNMENT) } != 0 { TPM_RIGHTALIGN } else { TPM_LEFTALIGN };
    if foreground {
        unsafe {
            BringWindowToTop(owner.raw());
            SetForegroundWindow(owner.raw());
        }
    }
    // SAFETY: menu.h lives as long as `menu`; the loop dispatches our own
    // messages meanwhile, so callers hold no RefCell borrow across this call.
    let id = unsafe { TrackPopupMenu(menu.h, TPM_RETURNCMD | align, p.x, p.y, 0, owner.raw(), null()) };
    if foreground {
        unsafe { PostMessageW(owner.raw(), WM_NULL, 0, 0) };
    }
    id as u32
}

/// Closes the menu this thread is tracking, if any.
pub fn end_menu() {
    unsafe { EndMenu() };
}

/// VkKeyScanW(ch) & 0xFF (0xFF: no key types `ch`).
pub fn vk_key_scan(ch: u16) -> u8 {
    unsafe { VkKeyScanW(ch) as u8 }
}

/// Effective DPI of the monitor under `p` (96 on failure).
pub fn dpi_at(p: Pt) -> u32 {
    let (mut x, mut y) = (0u32, 0u32);
    let hm = unsafe { MonitorFromPoint(POINT { x: p.x, y: p.y }, MONITOR_DEFAULTTONEAREST) };
    // SAFETY: both out pointers are live u32s.
    let hr = unsafe { GetDpiForMonitor(hm, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
    if hr == 0 && y != 0 { y } else { 96 }
}

/// MonitorFromWindow; `nearest` false = MONITOR_DEFAULTTONULL (0 when off-screen).
pub fn monitor_of_window(h: Hwnd, nearest: bool) -> isize {
    unsafe { MonitorFromWindow(h.raw(), if nearest { MONITOR_DEFAULTTONEAREST } else { MONITOR_DEFAULTTONULL }) as isize }
}
/// MonitorFromPoint with MONITOR_DEFAULTTONULL (0 when off-screen).
pub fn monitor_at_point(p: Pt) -> isize {
    unsafe { MonitorFromPoint(POINT { x: p.x, y: p.y }, MONITOR_DEFAULTTONULL) as isize }
}

/// Small icon of a window (C GetWindowIcon): WM_GETICON small, small2, big
/// (64 ms each, skipped after a timeout), then the class icons, then the
/// generic one. Shared handles: never destroy them. Worker thread.
pub fn window_icon(h: Hwnd) -> isize {
    let get = |kind: u32| {
        let mut icon = 0usize;
        // SAFETY: WM_GETICON carries no pointers; icon is a live out value.
        let ok = unsafe { SendMessageTimeoutW(h.raw(), WM_GETICON, kind as usize, 0, SMTO_ABORTIFHUNG, 64, &mut icon) } != 0;
        (ok, icon as isize)
    };
    let (answered, icon) = get(ICON_SMALL);
    if icon != 0 {
        return icon;
    }
    if answered {
        for kind in [ICON_SMALL2, ICON_BIG] {
            let (_, i) = get(kind);
            if i != 0 {
                return i;
            }
        }
    }
    for idx in [GCLP_HICONSM, GCLP_HICON] {
        let i = unsafe { GetClassLongPtrW(h.raw(), idx) } as isize;
        if i != 0 {
            return i;
        }
    }
    unsafe { LoadIconW(null_mut(), IDI_WINLOGO) as isize }
}

/// The "closed window" icon of grayed list entries (shared, never destroyed).
pub fn hand_icon() -> isize {
    unsafe { LoadIconW(null_mut(), IDI_HAND) as isize }
}

/// Centre of the text caret of the foreground thread, in screen coordinates.
pub fn caret_pos() -> Option<Pt> {
    let mut gui = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    // SAFETY: gui is a live struct with cbSize set.
    if unsafe { GetGUIThreadInfo(0, &mut gui) } == 0 || gui.hwndCaret.is_null() {
        return None;
    }
    let r = rect(gui.rcCaret);
    let mut p = POINT { x: (r.left + r.right) >> 1, y: (r.top + r.bottom) >> 1 };
    // SAFETY: p is a live POINT.
    (unsafe { ClientToScreen(gui.hwndCaret, &mut p) } != 0).then_some(Pt { x: p.x, y: p.y })
}

/// SetCursorPos (OriClick only).
pub fn set_cursor_pos(p: Pt) {
    unsafe { SetCursorPos(p.x, p.y) };
}

/// Backspace (erases the auto-typed letter), then `units` as Unicode key
/// presses, in one SendInput batch tagged MAGIC (our hooks skip it).
pub fn send_back_and_text(units: &[u16]) {
    let key = |vk: u16, scan: u16, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: MAGIC } },
    };
    let mut v = vec![key(VK_BACK, 0, 0), key(VK_BACK, 0, KEYEVENTF_KEYUP)];
    for &u in units {
        v.push(key(0, u, KEYEVENTF_UNICODE));
        v.push(key(0, u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
    }
    send_inputs(&v);
}

// ---------------------------------------------------------------- owner draw

/// System menu font for `dpi`; deleted on drop.
pub struct Font(HFONT);

impl Drop for Font {
    fn drop(&mut self) {
        unsafe { DeleteObject(self.0) };
    }
}

/// NONCLIENTMETRICS lfMenuFont at `dpi`.
pub fn menu_font(dpi: u32) -> Option<Font> {
    // SAFETY: NONCLIENTMETRICSW is plain old data; all-zero is a valid value.
    let mut ncm: NONCLIENTMETRICSW = unsafe { std::mem::zeroed() };
    ncm.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
    // SAFETY: the pointer and the size passed describe the live ncm.
    let ok = unsafe { SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS, ncm.cbSize, (&mut ncm as *mut NONCLIENTMETRICSW).cast(), 0, dpi) } != 0;
    if !ok {
        return None;
    }
    // SAFETY: lfMenuFont is an initialised LOGFONTW.
    let f = unsafe { CreateFontIndirectW(&ncm.lfMenuFont) };
    (!f.is_null()).then_some(Font(f))
}

/// WM_MEASUREITEM for an owner-drawn item of `menu`: `f(position, text size)`
/// returns (itemWidth, itemHeight). False when the item is not ours.
pub fn on_measure_item(lp: isize, menu: &PopupMenu, owner: Hwnd, font: &Font, f: impl FnOnce(usize, (i32, i32)) -> (u32, u32)) -> bool {
    if lp == 0 {
        return false;
    }
    // SAFETY: WM_MEASUREITEM's lParam is a MEASUREITEMSTRUCT the sender keeps alive for the call.
    let mi = unsafe { &mut *(lp as *mut MEASUREITEMSTRUCT) };
    let Some(pos) = (mi.CtlType == ODT_MENU).then(|| menu.position_of(mi.itemData)).flatten() else { return false };
    let text = &menu.items[pos].text;
    let dc = unsafe { GetDC(owner.raw()) };
    let mut sz = SIZE::default();
    if !dc.is_null() {
        // SAFETY: dc is ours until ReleaseDC; the text length excludes the NUL; sz is live.
        unsafe {
            let old = SelectObject(dc, font.0);
            GetTextExtentPoint32W(dc, text.as_ptr(), text.len() as i32 - 1, &mut sz);
            SelectObject(dc, old);
            ReleaseDC(owner.raw(), dc);
        }
    }
    (mi.itemWidth, mi.itemHeight) = f(pos, (sz.cx, sz.cy));
    true
}

/// One WM_DRAWITEM call for an item of a `PopupMenu`.
pub struct DrawItem<'a> {
    pub pos: usize,
    pub rect: Rect,
    pub selected: bool,
    pub grayed: bool,
    hdc: HDC,
    text: &'a [u16],
}

/// WM_DRAWITEM for an owner-drawn item of `menu`. False when not ours.
pub fn on_draw_item(lp: isize, menu: &PopupMenu, f: impl FnOnce(&DrawItem)) -> bool {
    if lp == 0 {
        return false;
    }
    // SAFETY: WM_DRAWITEM's lParam is a DRAWITEMSTRUCT the sender keeps alive for the call.
    let di = unsafe { &*(lp as *const DRAWITEMSTRUCT) };
    let Some(pos) = (di.CtlType == ODT_MENU).then(|| menu.position_of(di.itemData)).flatten() else { return false };
    let t = &menu.items[pos].text;
    f(&DrawItem {
        pos,
        rect: rect(di.rcItem),
        selected: di.itemState & ODS_SELECTED != 0,
        grayed: di.itemState & ODS_GRAYED != 0,
        hdc: di.hDC,
        text: &t[..t.len() - 1],
    });
    true
}

impl DrawItem<'_> {
    /// Fills the item with system colour `bg` and sets the text colours.
    pub fn background(&self, bg: i32, fg: i32) {
        // SAFETY: rc is a live RECT; the DC belongs to the menu for this call.
        unsafe {
            let rc = to_rect(self.rect);
            FillRect(self.hdc, &rc, GetSysColorBrush(bg));
            SetBkColor(self.hdc, GetSysColor(bg));
            SetTextColor(self.hdc, GetSysColor(fg));
        }
    }
    pub fn icon(&self, icon: isize, x: i32, y: i32, w: i32, h: i32) {
        unsafe { DrawIconEx(self.hdc, x, y, icon as _, w, h, 0, null_mut(), DI_NORMAL) };
    }
    /// Horizontal line from x0 to x1 at y, `width` px thick, in system colour `color`.
    pub fn hline(&self, x0: i32, x1: i32, y: i32, width: i32, color: i32) {
        // SAFETY: the pen is selected into the DC only between the two
        // SelectObject calls and deleted after it was deselected.
        unsafe {
            let pen = CreatePen(PS_SOLID, width, GetSysColor(color));
            let old = SelectObject(self.hdc, pen);
            MoveToEx(self.hdc, x0, y, null_mut());
            LineTo(self.hdc, x1, y);
            SelectObject(self.hdc, old);
            DeleteObject(pen);
        }
    }
    /// (width, height) of the item's label in `font`.
    pub fn text_size(&self, font: &Font) -> (i32, i32) {
        let mut sz = SIZE::default();
        // SAFETY: the slice length is passed; sz is live; the font is restored.
        unsafe {
            let old = SelectObject(self.hdc, font.0);
            GetTextExtentPoint32W(self.hdc, self.text.as_ptr(), self.text.len() as i32, &mut sz);
            SelectObject(self.hdc, old);
        }
        (sz.cx, sz.cy)
    }
    /// The label in `font` from the top-left of `r` ('&' underlines, DrawText flags 0).
    pub fn text(&self, font: &Font, r: Rect) {
        let mut rc: RECT = to_rect(r);
        // SAFETY: the slice length is passed; rc is live; the font is restored.
        unsafe {
            let old = SelectObject(self.hdc, font.0);
            DrawTextW(self.hdc, self.text.as_ptr(), self.text.len() as i32, &mut rc, 0);
            SelectObject(self.hdc, old);
        }
    }
}
