//! Win32 side of the settings GUI (S7b). UI thread only: comctl32 and COM
//! for the thread's lifetime, the message-only window, property-sheet and
//! dialog plumbing, controls and tooltips, the Identify overlay, Test
//! Windows, the pick-keys cover, painting, elevation, locale and UAC reads.
#![deny(unsafe_op_in_unsafe_fn)]

use super::{class_name, enum_child_windows, is_window_visible, rect, wide, window_rect, Hwnd};
use crate::geom::{Pt, Rect};
use std::cell::Cell;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use windows_sys::core::{w, BOOL, PCWSTR};
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontIndirectW, CreatePen, DeleteObject, DrawTextW, EndPaint, FillRect, GetObjectW, GetStockObject, GetSysColor,
    GetSysColorBrush, GetUpdateRect, InvalidateRect, MapWindowPoints, PolyPolyline, Rectangle, ScreenToClient, SelectObject, SetBkMode,
    SetTextColor, COLOR_BTNFACE, COLOR_BTNTEXT, DEFAULT_GUI_FONT, DT_NOCLIP, DT_TABSTOP, HDC, HFONT, HGDIOBJ, HOLLOW_BRUSH, HPEN, LOGFONTW,
    PAINTSTRUCT, PS_DOT, PS_SOLID, TRANSPARENT,
};
use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::WindowsProgramming::MulDiv;
use windows_sys::Win32::UI::Controls::{
    CheckDlgButton, CheckRadioButton, IsDlgButtonChecked, BST_CHECKED, BST_UNCHECKED, ICC_STANDARD_CLASSES, ICC_WIN95_CLASSES,
    INITCOMMONCONTROLSEX, NMHDR, PROPSHEETHEADERW_V2, PROPSHEETHEADERW_V2_0, PROPSHEETHEADERW_V2_1, PROPSHEETHEADERW_V2_2, PROPSHEETPAGEW,
    PROPSHEETPAGEW_0, PSBTN_CANCEL, PSCB_INITIALIZED, PSHNOTIFY, PSH_NOCONTEXTHELP, PSH_PROPSHEETPAGE, PSH_USECALLBACK, PSH_USEHICON,
    PSM_CHANGED, PSM_GETCURRENTPAGEHWND, PSM_GETTABCONTROL, PSM_HWNDTOINDEX, PSM_PRESSBUTTON, PSM_SETCURSEL, PSM_SETTITLEW, PSN_APPLY,
    PSP_USETITLE, TCIF_TEXT, TCITEMW, TCM_GETROWCOUNT, TCM_SETITEMW, TOOLTIPS_CLASSW, TTDT_AUTOPOP, TTF_IDISHWND, TTF_SUBCLASS,
    TTM_ADDTOOLW, TTM_DELTOOLW, TTM_SETDELAYTIME, TTM_SETMAXTIPWIDTH, TTS_ALWAYSTIP, TTTOOLINFOW,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, GetKeyNameTextW, MapVirtualKeyW, SetFocus, MAPVK_VK_TO_VSC};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const UI_CLASS: PCWSTR = w!("AltSnapRs-UI"); // app::UI_CLASS
const FINDER_CLASS: PCWSTR = w!("AltSnapRs-Finder"); // app::FINDER_CLASS
const TEST_CLASS: PCWSTR = w!("AltSnap-Test"); // app::TEST_CLASS (outside the gate's prefix: draggable)
const PICK_CLASS: PCWSTR = w!("AltSnapRs-Pick");
/// Dialog extra bytes: DWLP_MSGRESULT, DWLP_DLGPROC, then DWLP_USER (the page's tooltip).
const DWLP_USER: i32 = 2 * size_of::<isize>() as i32;

fn hinst() -> HMODULE {
    unsafe { GetModuleHandleW(null()) }
}
fn send(h: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    unsafe { SendMessageW(h, msg, wp, lp) }
}
fn client_rect_of(h: HWND) -> Rect {
    let mut r = RECT::default();
    unsafe { GetClientRect(h, &mut r) };
    rect(r)
}

// ---------------------------------------------------------------- session

type PropSheetFn = unsafe extern "system" fn(*mut PROPSHEETHEADERW_V2) -> isize;
type InitCcFn = unsafe extern "system" fn(*const INITCOMMONCONTROLSEX) -> BOOL;

thread_local! {
    static COMCTL: Cell<HMODULE> = const { Cell::new(null_mut()) };
    static PSHEET: Cell<Option<PropSheetFn>> = const { Cell::new(None) };
    static ICON: Cell<isize> = const { Cell::new(0) };
    static ON_INIT: Cell<Option<fn(Hwnd)>> = const { Cell::new(None) };
}

/// COM (STA, for ShellExecuteEx) and comctl32, loaded only while the UI
/// thread runs. Dropping it frees them, the shared icon and our classes.
pub struct Session {
    com: bool,
}

impl Session {
    pub fn start() -> Session {
        let com = unsafe { CoInitializeEx(null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32) } >= 0;
        let lib = unsafe { LoadLibraryW(w!("comctl32.dll")) };
        if !lib.is_null() {
            // SAFETY: the names are NUL-terminated; each export is transmuted to its documented signature.
            unsafe {
                if let Some(f) = GetProcAddress(lib, c"InitCommonControlsEx".as_ptr().cast()) {
                    let icc = std::mem::transmute::<unsafe extern "system" fn() -> isize, InitCcFn>(f);
                    let init = INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_WIN95_CLASSES | ICC_STANDARD_CLASSES };
                    icc(&init);
                }
                let ps = GetProcAddress(lib, c"PropertySheetW".as_ptr().cast());
                PSHEET.set(ps.map(|f| std::mem::transmute::<unsafe extern "system" fn() -> isize, PropSheetFn>(f)));
            }
        }
        COMCTL.set(lib);
        Session { com }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Every window of this thread is gone by now; a class still in use just stays.
        for c in [UI_CLASS, FINDER_CLASS, TEST_CLASS, PICK_CLASS] {
            unsafe { UnregisterClassW(c, hinst()) };
        }
        let icon = ICON.replace(0);
        if icon != 0 {
            unsafe { DestroyIcon(icon as HICON) };
        }
        PSHEET.set(None);
        let lib = COMCTL.replace(null_mut());
        if !lib.is_null() {
            unsafe { FreeLibrary(lib) };
        }
        if self.com {
            unsafe { CoUninitialize() };
        }
    }
}

/// The tray "on" icon for the sheet and Test Windows, made on first use and
/// destroyed with the Session.
pub fn small_icon() -> isize {
    if ICON.get() == 0 {
        ICON.set(super::icon_from_ico(include_bytes!("../../assets/tray-enabled.ico")));
    }
    ICON.get()
}

fn register(class: PCWSTR, proc_: WNDPROC, style: u32, cursor: HCURSOR) {
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style,
        lpfnWndProc: proc_,
        hInstance: hinst(),
        hCursor: cursor,
        lpszClassName: class,
        ..Default::default()
    };
    // SAFETY: wc and the static class name are live; a second registration just fails.
    unsafe { RegisterClassExW(&wc) };
}

fn arrow() -> HCURSOR {
    unsafe { LoadCursorW(null_mut(), IDC_ARROW) }
}

// ---------------------------------------------------------------- message-only window, loop

unsafe extern "system" fn ui_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match crate::ui::on_message(Hwnd::of(h), msg, wp, lp) {
        Some(r) => r,
        None => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

/// `AltSnapRs-UI` under HWND_MESSAGE: requests reach it even inside modal loops.
pub fn create_message_window() -> Option<Hwnd> {
    register(UI_CLASS, Some(ui_proc), 0, null_mut());
    // SAFETY: the class is registered above; all pointers are null or static strings.
    let h = unsafe { CreateWindowExW(0, UI_CLASS, null(), 0, 0, 0, 0, 0, HWND_MESSAGE, null_mut(), hinst(), null()) };
    (!h.is_null()).then(|| Hwnd::of(h))
}

pub fn destroy_window(h: Hwnd) {
    unsafe { DestroyWindow(h.raw()) };
}

/// Pumps this thread's messages while `keep()` is true.
pub fn run_loop(mut keep: impl FnMut() -> bool) {
    let mut msg = MSG { hwnd: null_mut(), message: 0, wParam: 0, lParam: 0, time: 0, pt: POINT::default() };
    // SAFETY: msg is a live MSG filled by GetMessageW before it is translated / dispatched.
    while keep() && unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

pub fn message_box(owner: Hwnd, text: &str, flags: u32) -> i32 {
    unsafe { MessageBoxW(owner.raw(), wide(text).as_ptr(), w!("AltSnap"), flags) }
}

// ---------------------------------------------------------------- dialogs

/// A dialog or property page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dlg(pub Hwnd);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DlgMsg {
    Init,
    Command { id: i32, code: u32 },
    /// `closing`: PSN_APPLY from OK (the sheet closes afterwards).
    Notify { code: u32, closing: bool },
    Destroy,
}

/// Returns the dialog-procedure result (0 = not handled).
pub type DlgProc = fn(Dlg, DlgMsg) -> isize;

fn text_of(h: HWND) -> String {
    let n = unsafe { GetWindowTextLengthW(h) }.max(0) as usize;
    let mut buf = vec![0u16; n + 1];
    // SAFETY: the length passed is the buffer's.
    let got = unsafe { GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..got.min(n)])
}

impl Dlg {
    fn h(self) -> HWND {
        self.0.raw()
    }
    fn send(self, id: i32, msg: u32, wp: usize, lp: isize) -> isize {
        unsafe { SendDlgItemMessageW(self.h(), id, msg, wp, lp) }
    }
    pub fn item(self, id: i32) -> Hwnd {
        Hwnd::of(unsafe { GetDlgItem(self.h(), id) })
    }
    pub fn set_text(self, id: i32, s: &str) {
        unsafe { SetDlgItemTextW(self.h(), id, wide(s).as_ptr()) };
    }
    /// Whole text, any length.
    pub fn text(self, id: i32) -> String {
        text_of(self.item(id).raw())
    }
    pub fn check(self, id: i32, on: bool) {
        unsafe { CheckDlgButton(self.h(), id, if on { BST_CHECKED } else { BST_UNCHECKED }) };
    }
    pub fn checked(self, id: i32) -> bool {
        unsafe { IsDlgButtonChecked(self.h(), id) == BST_CHECKED }
    }
    pub fn check_radio(self, first: i32, last: i32, id: i32) {
        unsafe { CheckRadioButton(self.h(), first, last, id) };
    }
    /// EnableDlgItem: moves the focus on first when disabling the focused control.
    pub fn enable(self, id: i32, on: bool) {
        let c = self.item(id).raw();
        if !on && unsafe { GetFocus() } == c {
            send(self.h(), WM_NEXTDLGCTL, 0, 0);
        }
        unsafe { EnableWindow(c, BOOL::from(on)) };
    }
    pub fn show(self, id: i32, on: bool) {
        unsafe { ShowWindowAsync(self.item(id).raw(), if on { SW_SHOW } else { SW_HIDE }) };
    }
    pub fn item_rect(self, id: i32) -> Option<Rect> {
        window_rect(self.item(id))
    }
    pub fn focus(self, id: i32) {
        send(self.h(), WM_NEXTDLGCTL, self.item(id).raw() as usize, 1);
    }
    pub fn set_title(self, s: &str) {
        unsafe { SetWindowTextW(self.h(), wide(s).as_ptr()) };
    }
    pub fn cb_reset(self, id: i32) {
        self.send(id, CB_RESETCONTENT, 0, 0);
    }
    pub fn cb_add(self, id: i32, s: &str) -> i32 {
        self.send(id, CB_ADDSTRING, 0, wide(s).as_ptr() as isize) as i32
    }
    pub fn cb_sel(self, id: i32) -> i32 {
        self.send(id, CB_GETCURSEL, 0, 0) as i32
    }
    pub fn cb_set_sel(self, id: i32, i: i32) {
        self.send(id, CB_SETCURSEL, i as usize, 0);
    }
    /// CB_FINDSTRINGEXACT from the start (case-insensitive), -1 if absent.
    pub fn cb_find_exact(self, id: i32, s: &str) -> i32 {
        self.send(id, CB_FINDSTRINGEXACT, usize::MAX, wide(s).as_ptr() as isize) as i32
    }
    /// Text of the selected item, or of the edit part when nothing is selected.
    pub fn cb_text(self, id: i32) -> String {
        let i = self.cb_sel(id);
        if i < 0 {
            return self.text(id);
        }
        let n = self.send(id, CB_GETLBTEXTLEN, i as usize, 0).max(0) as usize;
        let mut buf = vec![0u16; n + 1];
        // SAFETY: the buffer holds the item's length plus the NUL CB_GETLBTEXT writes.
        let got = self.send(id, CB_GETLBTEXT, i as usize, buf.as_mut_ptr() as isize).max(0) as usize;
        String::from_utf16_lossy(&buf[..got.min(n)])
    }
    /// PSM_CHANGED: enables the sheet's Apply button.
    pub fn changed(self) {
        let sheet = unsafe { GetParent(self.h()) };
        send(sheet, PSM_CHANGED, self.h() as usize, 0);
    }
    /// Tooltip on a control (static controls by their rectangle); one tooltip
    /// window per dialog, made on first use, owned (and destroyed) with it.
    pub fn tip(self, id: i32, text: &str) {
        let (h, ctl) = (self.h(), self.item(id).raw());
        if ctl.is_null() {
            return;
        }
        let mut tt = unsafe { GetWindowLongPtrW(h, DWLP_USER) } as HWND;
        if tt.is_null() {
            // SAFETY: a system class; all pointers are null or static.
            tt = unsafe {
                CreateWindowExW(0, TOOLTIPS_CLASSW, null(), WS_POPUP | TTS_ALWAYSTIP, CW_USEDEFAULT, CW_USEDEFAULT, CW_USEDEFAULT, CW_USEDEFAULT, h, null_mut(), hinst(), null())
            };
            if tt.is_null() {
                return;
            }
            unsafe { SetWindowLongPtrW(h, DWLP_USER, tt as isize) };
            send(tt, TTM_SETDELAYTIME, TTDT_AUTOPOP as usize, 32767);
            let w = client_rect_of(h).w();
            send(tt, TTM_SETMAXTIPWIDTH, 0, (w * 3 / 4) as isize);
        }
        let mut txt = wide(text);
        let mut ti = TTTOOLINFOW {
            cbSize: size_of::<TTTOOLINFOW>() as u32,
            uFlags: TTF_IDISHWND | TTF_SUBCLASS,
            hwnd: h,
            uId: ctl as usize,
            lpszText: txt.as_mut_ptr(),
            ..Default::default()
        };
        if class_name(Hwnd::of(ctl)).eq_ignore_ascii_case("Static") {
            // Statics get no mouse messages: the tool is their rectangle.
            ti.uFlags = TTF_SUBCLASS;
            // SAFETY: ti.rect is a live RECT, mapped as its two POINTs.
            unsafe {
                GetWindowRect(ctl, &mut ti.rect);
                MapWindowPoints(null_mut(), h, (&mut ti.rect as *mut RECT).cast(), 2);
            }
        }
        // Delete then add: no pile-up of tools (or tooltip windows) on relabels.
        // SAFETY: ti and its text live during both sends; the tooltip copies the text.
        send(tt, TTM_DELTOOLW, 0, &ti as *const TTTOOLINFOW as isize);
        send(tt, TTM_ADDTOOLW, 0, &ti as *const TTTOOLINFOW as isize);
    }
    /// Enables or disables every visible child (C EnableAllControlsProc).
    pub fn enable_children(self, on: bool) {
        enum_child_windows(self.0, |c| {
            if is_window_visible(c) {
                unsafe { EnableWindow(c.raw(), BOOL::from(on)) };
            }
            true
        });
    }
}

fn dispatch(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    let v = unsafe { GetWindowLongPtrW(h, GWLP_USERDATA) };
    if v == 0 {
        return 0; // before WM_INITDIALOG
    }
    // SAFETY: only page_proc / modal_proc store this value, always a DlgProc cast to isize.
    let f = unsafe { std::mem::transmute::<isize, DlgProc>(v) };
    let m = match msg {
        WM_INITDIALOG => DlgMsg::Init,
        WM_COMMAND => DlgMsg::Command { id: (wp & 0xFFFF) as i32, code: ((wp >> 16) & 0xFFFF) as u32 },
        WM_NOTIFY => {
            // SAFETY: WM_NOTIFY's lParam is an NMHDR valid during the call, a PSHNOTIFY for PSN_APPLY.
            let code = unsafe { (*(lp as *const NMHDR)).code };
            let closing = code == PSN_APPLY && unsafe { (*(lp as *const PSHNOTIFY)).lParam } != 0;
            DlgMsg::Notify { code, closing }
        }
        WM_DESTROY => DlgMsg::Destroy,
        _ => return 0,
    };
    f(Dlg(Hwnd::of(h)), m)
}

unsafe extern "system" fn page_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if msg == WM_INITDIALOG {
        // SAFETY: a page's WM_INITDIALOG lParam is its PROPSHEETPAGEW, whose lParam holds the DlgProc.
        let f = unsafe { (*(lp as *const PROPSHEETPAGEW)).lParam };
        unsafe { SetWindowLongPtrW(h, GWLP_USERDATA, f) };
    }
    dispatch(h, msg, wp, lp)
}

unsafe extern "system" fn modal_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if msg == WM_INITDIALOG {
        unsafe { SetWindowLongPtrW(h, GWLP_USERDATA, lp) }; // DialogBoxParamW passed the DlgProc
    }
    dispatch(h, msg, wp, lp)
}

unsafe extern "system" fn sheet_cb(h: HWND, msg: u32, _: LPARAM) -> i32 {
    if msg == PSCB_INITIALIZED {
        if let Some(f) = ON_INIT.get() {
            f(Hwnd::of(h));
        }
    }
    0
}

pub struct PageDef {
    pub template: i32,
    pub title: String,
    pub proc_: DlgProc,
}

/// Modal PropertySheetW (OK / Cancel / Apply, no "?"); `on_init` runs at
/// PSCB_INITIALIZED with the sheet. -1 when comctl32 or the templates are missing.
pub fn property_sheet(caption: &str, icon: isize, start: usize, pages: &[PageDef], on_init: fn(Hwnd)) -> isize {
    let Some(ps) = PSHEET.get() else { return -1 };
    let titles: Vec<Vec<u16>> = pages.iter().map(|p| wide(&p.title)).collect();
    let mut psp: Vec<PROPSHEETPAGEW> = pages
        .iter()
        .zip(&titles)
        .map(|(p, t)| PROPSHEETPAGEW {
            dwSize: size_of::<PROPSHEETPAGEW>() as u32,
            dwFlags: PSP_USETITLE,
            hInstance: hinst(),
            Anonymous1: PROPSHEETPAGEW_0 { pszTemplate: p.template as usize as PCWSTR },
            pszTitle: t.as_ptr(),
            pfnDlgProc: Some(page_proc),
            lParam: p.proc_ as usize as isize,
            ..Default::default()
        })
        .collect();
    let cap = wide(caption);
    let mut psh = PROPSHEETHEADERW_V2 {
        dwSize: size_of::<PROPSHEETHEADERW_V2>() as u32,
        dwFlags: PSH_PROPSHEETPAGE | PSH_USECALLBACK | PSH_USEHICON | PSH_NOCONTEXTHELP,
        hInstance: hinst(),
        Anonymous1: PROPSHEETHEADERW_V2_0 { hIcon: icon as HICON },
        pszCaption: cap.as_ptr(),
        nPages: psp.len() as u32,
        Anonymous2: PROPSHEETHEADERW_V2_1 { nStartPage: start as u32 },
        Anonymous3: PROPSHEETHEADERW_V2_2 { ppsp: psp.as_mut_ptr() },
        pfnCallback: Some(sheet_cb),
        ..Default::default()
    };
    ON_INIT.set(Some(on_init));
    // SAFETY: psh, the pages, their titles and the caption all live until PropertySheetW returns.
    unsafe { ps(&mut psh) }
}

pub fn sheet_set_page(sheet: Hwnd, i: usize) {
    send(sheet.raw(), PSM_SETCURSEL, i, 0);
}
/// Presses Cancel after the current message (also closes the sheet from outside).
pub fn sheet_press_cancel(sheet: Hwnd) {
    super::post(sheet, PSM_PRESSBUTTON, PSBTN_CANCEL as usize, 0);
}
pub fn sheet_page_index(sheet: Hwnd) -> usize {
    let page = send(sheet.raw(), PSM_GETCURRENTPAGEHWND, 0, 0);
    send(sheet.raw(), PSM_HWNDTOINDEX, page as usize, 0).max(0) as usize
}
/// New caption and tab titles; true when the tab row count changed.
pub fn sheet_relabel(sheet: Hwnd, title: &str, tabs: &[String]) -> bool {
    let s = sheet.raw();
    let t = wide(title);
    send(s, PSM_SETTITLEW, 0, t.as_ptr() as isize);
    let tab = send(s, PSM_GETTABCONTROL, 0, 0) as HWND;
    let before = send(tab, TCM_GETROWCOUNT, 0, 0);
    for (i, title) in tabs.iter().enumerate() {
        let mut w = wide(title);
        let item = TCITEMW { mask: TCIF_TEXT, pszText: w.as_mut_ptr(), ..Default::default() };
        // SAFETY: item and its text live during the send.
        send(tab, TCM_SETITEMW, i, &item as *const TCITEMW as isize);
    }
    before != send(tab, TCM_GETROWCOUNT, 0, 0)
}
/// Taskbar / Alt+Tab icon from the exe resources (shared, never destroyed).
pub fn set_big_icon(h: Hwnd, res_id: i32) {
    let icon = unsafe { LoadIconW(hinst(), res_id as usize as PCWSTR) };
    if !icon.is_null() {
        send(h.raw(), WM_SETICON, ICON_BIG as usize, icon as isize);
    }
}

pub fn dialog_box(template: i32, owner: Hwnd, proc_: DlgProc) -> isize {
    unsafe { DialogBoxParamW(hinst(), template as usize as PCWSTR, owner.raw(), Some(modal_proc), proc_ as usize as isize) }
}
pub fn end_dialog(d: Dlg, code: isize) {
    unsafe { EndDialog(d.h(), code) };
}

// ---------------------------------------------------------------- custom windows

unsafe extern "system" fn finder_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match crate::ui::finder::on_message(Hwnd::of(h), msg) {
        Some(r) => r,
        None => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

/// Identify overlay: an invisible (alpha 1) top-most tool window over the
/// whole virtual screen, with the finder cursor `cursor_res`.
pub fn create_finder_overlay(cursor_res: i32) -> Option<Hwnd> {
    let mut cur = unsafe { LoadCursorW(hinst(), cursor_res as usize as PCWSTR) };
    if cur.is_null() {
        cur = unsafe { LoadCursorW(null_mut(), IDC_CROSS) };
    }
    register(FINDER_CLASS, Some(finder_proc), 0, cur);
    let m = |i| super::metric(i, 0);
    let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED;
    // SAFETY: the class is registered above; all pointers are null or static strings.
    let h = unsafe {
        CreateWindowExW(ex, FINDER_CLASS, null(), WS_POPUP, m(SM_XVIRTUALSCREEN), m(SM_YVIRTUALSCREEN), m(SM_CXVIRTUALSCREEN), m(SM_CYVIRTUALSCREEN), null_mut(), null_mut(), hinst(), null())
    };
    if h.is_null() {
        return None;
    }
    unsafe {
        SetLayeredWindowAttributes(h, 0, 1, LWA_ALPHA);
        ShowWindow(h, SW_SHOWNA);
    }
    Some(Hwnd::of(h))
}

/// Hides synchronously (before WindowFromPoint).
pub fn hide(h: Hwnd) {
    unsafe { ShowWindow(h.raw(), SW_HIDE) };
}

pub fn destroy_finder(h: Hwnd) {
    unsafe {
        DestroyWindow(h.raw());
        UnregisterClassW(FINDER_CLASS, hinst());
    }
}

unsafe extern "system" fn test_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match crate::ui::testwin::on_message(Hwnd::of(h), msg, wp, lp) {
        Some(r) => r,
        None => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

/// A shown `AltSnap-Test` window (WS_OVERLAPPEDWINDOW, default position).
pub fn create_test_window(title: &str, icon: isize) -> Option<Hwnd> {
    register(TEST_CLASS, Some(test_proc), CS_HREDRAW | CS_VREDRAW, arrow());
    let t = wide(title);
    let d = CW_USEDEFAULT;
    // SAFETY: the class is registered above; the title lives during the call.
    let h = unsafe { CreateWindowExW(0, TEST_CLASS, t.as_ptr(), WS_OVERLAPPEDWINDOW, d, d, d, d, null_mut(), null_mut(), hinst(), null()) };
    if h.is_null() {
        return None;
    }
    if icon != 0 {
        send(h, WM_SETICON, ICON_SMALL as usize, icon);
        send(h, WM_SETICON, ICON_BIG as usize, icon);
    }
    unsafe { ShowWindow(h, SW_SHOW) };
    Some(Hwnd::of(h))
}

unsafe extern "system" fn pick_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match crate::ui::keyboard::pick_on_message(Hwnd::of(h), msg, wp) {
        Some(r) => r,
        None => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

/// Pick-keys cover: a child window over the whole page, focused by the caller.
pub fn create_pick_window(parent: Dlg) -> Option<Hwnd> {
    register(PICK_CLASS, Some(pick_proc), CS_PARENTDC, arrow());
    let r = client_rect_of(parent.h());
    // SAFETY: the class is registered above; all pointers are null or static.
    let h = unsafe { CreateWindowExW(WS_EX_TOPMOST, PICK_CLASS, null(), WS_CHILD | WS_VISIBLE, 0, 0, r.w(), r.h(), parent.h(), null_mut(), hinst(), null()) };
    (!h.is_null()).then(|| Hwnd::of(h))
}

pub fn enable_window(h: Hwnd, on: bool) {
    unsafe { EnableWindow(h.raw(), BOOL::from(on)) };
}
pub fn set_focus(h: Hwnd) {
    unsafe { SetFocus(h.raw()) };
}
pub fn set_window_text(h: Hwnd, s: &str) {
    unsafe { SetWindowTextW(h.raw(), wide(s).as_ptr()) };
}
pub fn invalidate(h: Hwnd, r: Option<Rect>) {
    let rc = r.map(super::to_rect);
    // SAFETY: the RECT (if any) lives during the call; null means the whole client area.
    unsafe { InvalidateRect(h.raw(), rc.as_ref().map_or(null(), |r| r as *const RECT), 0) };
}
pub fn client_rect(h: Hwnd) -> Rect {
    client_rect_of(h.raw())
}
/// The window rect's top-left in client coordinates (negative: the frame).
pub fn client_origin(h: Hwnd) -> Pt {
    let r = window_rect(h).unwrap_or_default();
    let mut p = POINT { x: r.left, y: r.top };
    unsafe { ScreenToClient(h.raw(), &mut p) };
    Pt { x: p.x, y: p.y }
}
/// New GWL_STYLE of our own window, frame recomputed (async, no move / size / z-order).
pub fn set_frame_style(h: Hwnd, style: u32) {
    unsafe {
        SetWindowLongPtrW(h.raw(), GWL_STYLE, style as isize);
        SetWindowPos(h.raw(), null_mut(), 0, 0, 0, 0, SWP_ASYNCWINDOWPOS | SWP_NOSIZE | SWP_NOMOVE | SWP_FRAMECHANGED | SWP_NOZORDER);
    }
}
/// Synchronous WM_SYSCOMMAND to our own window.
pub fn send_sys_command(h: Hwnd, sc: u32) {
    send(h.raw(), WM_SYSCOMMAND, sc as usize, 0);
}

// ---------------------------------------------------------------- painting

/// BeginPaint .. EndPaint for a Test Window: button-face background, a
/// SM_CXEDGE-wide button-text pen, an 11 pt GUI font. Frees its GDI objects on drop.
pub struct Paint {
    h: HWND,
    hdc: HDC,
    ps: PAINTSTRUCT,
    pen: HPEN,
    font: HFONT,
    old: [HGDIOBJ; 3],
}

impl Paint {
    /// None when nothing needs painting (the update region is empty).
    pub fn begin(h: Hwnd) -> Option<Paint> {
        let h = h.raw();
        if unsafe { GetUpdateRect(h, null_mut(), 0) } == 0 {
            return None;
        }
        let dpi = unsafe { GetDpiForWindow(h) };
        let mut ps = PAINTSTRUCT::default();
        let hdc = unsafe { BeginPaint(h, &mut ps) };
        let color = unsafe { GetSysColor(COLOR_BTNTEXT) };
        let pen = unsafe { CreatePen(PS_SOLID, GetSystemMetricsForDpi(SM_CXEDGE, dpi), color) };
        let mut lf = LOGFONTW::default();
        // SAFETY: GetObjectW writes at most size_of::<LOGFONTW>() bytes into lf.
        unsafe { GetObjectW(GetStockObject(DEFAULT_GUI_FONT), size_of::<LOGFONTW>() as i32, (&mut lf as *mut LOGFONTW).cast()) };
        lf.lfHeight = -unsafe { MulDiv(11, dpi as i32, 72) };
        let font = unsafe { CreateFontIndirectW(&lf) };
        // SAFETY: hdc comes from BeginPaint; the objects are ours or stock ones.
        let old = unsafe {
            FillRect(hdc, &ps.rcPaint, GetSysColorBrush(COLOR_BTNFACE));
            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, color);
            [SelectObject(hdc, pen), SelectObject(hdc, font), SelectObject(hdc, GetStockObject(HOLLOW_BRUSH))]
        };
        Some(Paint { h, hdc, ps, pen, font, old })
    }
    /// Outline (hollow brush) of `r`, right / bottom exclusive like Rectangle.
    pub fn rect(&self, r: Rect) {
        unsafe { Rectangle(self.hdc, r.left, r.top, r.right, r.bottom) };
    }
    /// 1-px dotted outline.
    pub fn dotted_rect(&self, r: Rect) {
        // SAFETY: the dot pen is selected only for this Rectangle and deleted after.
        unsafe {
            let dot = CreatePen(PS_DOT, 1, GetSysColor(COLOR_BTNTEXT));
            let prev = SelectObject(self.hdc, dot);
            Rectangle(self.hdc, r.left, r.top, r.right, r.bottom);
            SelectObject(self.hdc, prev);
            DeleteObject(dot);
        }
    }
    pub fn segments(&self, segs: &[(Pt, Pt)]) {
        let pts: Vec<POINT> = segs.iter().flat_map(|(a, b)| [POINT { x: a.x, y: a.y }, POINT { x: b.x, y: b.y }]).collect();
        let counts = vec![2u32; segs.len()];
        // SAFETY: pts holds 2 points per entry of counts.
        unsafe { PolyPolyline(self.hdc, pts.as_ptr(), counts.as_ptr(), counts.len() as u32) };
    }
    pub fn text(&self, s: &str, r: Rect) {
        let w: Vec<u16> = s.encode_utf16().collect();
        let mut rc = super::to_rect(r);
        // SAFETY: the length passed is the text's; rc is a live RECT.
        unsafe { DrawTextW(self.hdc, w.as_ptr(), w.len() as i32, &mut rc, DT_NOCLIP | DT_TABSTOP) };
    }
}

impl Drop for Paint {
    fn drop(&mut self) {
        // SAFETY: restores the DC's objects before deleting ours, then ends the paint.
        unsafe {
            for o in self.old {
                SelectObject(self.hdc, o);
            }
            EndPaint(self.h, &self.ps);
            DeleteObject(self.pen);
            DeleteObject(self.font);
        }
    }
}

// ---------------------------------------------------------------- keys

pub fn scan_code(vk: u8) -> u32 {
    unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC) }
}
/// GetKeyNameTextW of a key-message lParam ("" if none).
pub fn key_name(lp: i32) -> String {
    let mut buf = [0u16; 64];
    // SAFETY: the length passed is the buffer's.
    let n = unsafe { GetKeyNameTextW(lp, buf.as_mut_ptr(), buf.len() as i32) }.clamp(0, 64) as usize;
    String::from_utf16_lossy(&buf[..n])
}

#[cfg(test)]
mod tests {
    #[test]
    fn dwlp_user_offset() {
        // DWLP_USER = DWLP_DLGPROC + sizeof(DLGPROC) on x64.
        assert_eq!(super::DWLP_USER, 16);
    }
}
