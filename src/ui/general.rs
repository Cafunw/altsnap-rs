//! General page (config.c GeneralPageDialogProc).
#![forbid(unsafe_code)]

use super::ids::*;
use super::sheet::{self, opt, Kind::*, Opt};
use crate::autostart;
use crate::lang::{self, LangInfo, Sid};
use crate::win::ui::{Dlg, DlgMsg};
use std::cell::{Cell, RefCell};
use windows_sys::Win32::UI::Controls::{PSN_APPLY, PSN_SETACTIVE};
use windows_sys::Win32::UI::WindowsAndMessaging::{BN_CLICKED, CBN_SELCHANGE, MB_ICONINFORMATION, MB_OK};

const OPTS: [Opt; 10] = [
    opt(IDC_AUTOFOCUS, Bool, "General", "AutoFocus", "0"),
    opt(IDC_AERO, Bool, "General", "Aero", "1"),
    opt(IDC_SMARTAERO, Bit(0), "General", "SmartAero", "1"),
    opt(IDC_SMARTERAERO, Bit(1), "General", "SmartAero", "1"),
    // C GUI default 1; the runtime and the dni say 0.
    opt(IDC_STICKYRESIZE, Bool, "General", "StickyResize", "0"),
    opt(IDC_INACTIVESCROLL, Bool, "General", "InactiveScroll", "0"),
    opt(IDC_MDI, Bool, "General", "MDI", "1"),
    opt(IDC_RESIZEALL, Bool, "Advanced", "ResizeAll", "1"),
    opt(IDC_USEZONES, Bit(0), "Zones", "UseZones", "0"),
    opt(IDC_PIERCINGCLICK, Bool, "Advanced", "PiercingClick", "0"),
];

const LABELS: [(i32, Sid); 23] = [
    (IDC_GENERAL_BOX, Sid::GeneralBox),
    (IDC_AUTOFOCUS, Sid::GeneralAutoFocus),
    (IDC_AERO, Sid::GeneralAero),
    (IDC_SMARTAERO, Sid::GeneralSmartAero),
    (IDC_SMARTERAERO, Sid::GeneralSmarterAero),
    (IDC_STICKYRESIZE, Sid::GeneralStickyResize),
    (IDC_INACTIVESCROLL, Sid::GeneralInactiveScroll),
    (IDC_MDI, Sid::GeneralMDI),
    (IDC_AUTOSNAP_HEADER, Sid::GeneralAutoSnap),
    (IDC_LANGUAGE_HEADER, Sid::GeneralLanguage),
    (IDC_USEZONES, Sid::GeneralUseZones),
    (IDC_PIERCINGCLICK, Sid::GeneralPiercingClick),
    (IDC_RESIZEALL, Sid::GeneralResizeAll),
    (IDC_RESIZECENTER, Sid::GeneralResizeCenter),
    (IDC_RZCENTER_NORM, Sid::GeneralResizeCenterNorm),
    (IDC_RZCENTER_BR, Sid::GeneralResizeCenterBr),
    (IDC_RZCENTER_MOVE, Sid::GeneralResizeCenterMove),
    (IDC_RZCENTER_CLOSE, Sid::GeneralResizeCenterClose),
    (IDC_AUTOSTART_BOX, Sid::GeneralAutostartBox),
    (IDC_AUTOSTART, Sid::GeneralAutostart),
    (IDC_AUTOSTART_HIDE, Sid::GeneralAutostartHide),
    (IDC_AUTOSTART_ELEVATE, Sid::GeneralAutostartElevate),
    (IDC_ELEVATE, Sid::GeneralElevate),
];

/// ResizeCenter value -> radio (1 all directions, 2 move, 3 closest side, else bottom right).
const RZ: [(i32, i32); 4] = [(1, IDC_RZCENTER_NORM), (2, IDC_RZCENTER_MOVE), (3, IDC_RZCENTER_CLOSE), (0, IDC_RZCENTER_BR)];

thread_local! {
    static DIRTY: Cell<bool> = const { Cell::new(false) };
    static GEN: Cell<u32> = const { Cell::new(0) };
    static LANGS: RefCell<Vec<LangInfo>> = const { RefCell::new(Vec::new()) };
    /// Autostart as read once at init (written back only if changed).
    static AUTOSTART: Cell<autostart::State> = Cell::new(autostart::State::default());
}

pub fn proc_(d: Dlg, m: DlgMsg) -> isize {
    match m {
        DlgMsg::Init => sheet::loading(|| init(d)),
        DlgMsg::Command { id, code } => command(d, id, code),
        DlgMsg::Notify { code: PSN_SETACTIVE, .. } => sheet::loading(|| {
            d.enable(IDC_INACTIVESCROLL, d.checked(IDC_INACTIVESCROLL));
            if GEN.get() != lang::generation() {
                relabel(d);
            }
        }),
        DlgMsg::Notify { code: PSN_APPLY, closing } if DIRTY.replace(false) => apply(d, closing),
        DlgMsg::Destroy => LANGS.set(Vec::new()),
        _ => {}
    }
    0
}

fn init(d: Dlg) {
    DIRTY.set(false); // the UI thread may outlive a cancelled sheet (Test Windows)
    sheet::read_opts(d, &OPTS);
    let rc = super::num("General", "ResizeCenter", 1);
    d.check_radio(IDC_RZCENTER_NORM, IDC_RZCENTER_CLOSE, RZ.iter().find(|r| r.0 == rc).map_or(IDC_RZCENTER_BR, |r| r.1));
    let langs = lang::list().to_vec();
    let cur = lang::current();
    for (i, l) in langs.iter().enumerate() {
        d.cb_add(IDC_LANGUAGE, &l.native);
        if l.code.eq_ignore_ascii_case(&cur.code) {
            d.cb_set_sel(IDC_LANGUAGE, i as i32);
        }
    }
    LANGS.set(langs);
    let a = autostart::read();
    AUTOSTART.set(a);
    d.check(IDC_AUTOSTART, a.on);
    d.check(IDC_AUTOSTART_HIDE, a.hide);
    d.check(IDC_AUTOSTART_ELEVATE, a.elevate);
    d.enable(IDC_AUTOSTART_HIDE, a.on);
    d.enable(IDC_AUTOSTART_ELEVATE, a.on);
    d.enable(IDC_ELEVATE, !crate::win::sys::is_elevated());
    // Fix: C left Smarter Aero enabled at start even with Smart Aero off.
    d.enable(IDC_SMARTERAERO, d.checked(IDC_SMARTAERO));
    // Windows 10 scrolls inactive windows itself: the box only turns it off.
    d.enable(IDC_INACTIVESCROLL, d.checked(IDC_INACTIVESCROLL));
    relabel(d);
    // Default 2 like the runtime (C read 0: a missing key showed and saved "Disabled").
    d.cb_set_sel(IDC_AUTOSNAP, super::num("General", "AutoSnap", 2).clamp(0, 3));
}

/// Labels, the Elevate button text and the AutoSnap items (selection kept).
fn relabel(d: Dlg) {
    sheet::label(d, &LABELS);
    if crate::win::sys::is_elevated() {
        d.set_text(IDC_ELEVATE, &lang::tr(Sid::GeneralElevated));
    }
    let sel = d.cb_sel(IDC_AUTOSNAP);
    d.cb_reset(IDC_AUTOSNAP);
    let l = lang::current();
    for sid in [Sid::GeneralAutoSnap0, Sid::GeneralAutoSnap1, Sid::GeneralAutoSnap2, Sid::GeneralAutoSnap3] {
        d.cb_add(IDC_AUTOSNAP, l.tr(sid));
    }
    d.cb_set_sel(IDC_AUTOSNAP, sel);
    GEN.set(lang::generation());
}

fn command(d: Dlg, id: i32, code: u32) {
    if id != IDC_ELEVATE && (code == BN_CLICKED || code == CBN_SELCHANGE) && sheet::edited(d) {
        DIRTY.set(true);
    }
    if code != BN_CLICKED {
        return;
    }
    match id {
        IDC_SMARTAERO => d.enable(IDC_SMARTERAERO, d.checked(IDC_SMARTAERO)),
        IDC_AUTOSTART => {
            let on = d.checked(IDC_AUTOSTART);
            d.enable(IDC_AUTOSTART_HIDE, on);
            d.enable(IDC_AUTOSTART_ELEVATE, on);
            if !on {
                d.check(IDC_AUTOSTART_HIDE, false);
                d.check(IDC_AUTOSTART_ELEVATE, false);
            }
        }
        // Fix: C only checked UAC when itself elevated, so users never saw the tip.
        IDC_AUTOSTART_ELEVATE if d.checked(id) && autostart::uac_enabled() => {
            super::msg_box(sheet::hwnd(), &lang::tr(Sid::GeneralAutostartElevateTip), MB_ICONINFORMATION | MB_OK);
        }
        IDC_ELEVATE => super::elevate(true, sheet::hwnd()),
        _ => {}
    }
}

fn apply(d: Dlg, closing: bool) {
    sheet::write_opts(d, &OPTS);
    let snap = d.cb_sel(IDC_AUTOSNAP);
    if snap >= 0 {
        super::write("General", "AutoSnap", Some(&snap.to_string()));
    }
    let rc = RZ.iter().find(|r| d.checked(r.1)).map_or(0, |r| r.0);
    super::write("General", "ResizeCenter", Some(&rc.to_string()));
    apply_language(d, closing);
    let a = autostart::State { on: d.checked(IDC_AUTOSTART), hide: d.checked(IDC_AUTOSTART_HIDE), elevate: d.checked(IDC_AUTOSTART_ELEVATE) };
    if a != AUTOSTART.get() {
        match autostart::write(a) {
            Ok(()) => AUTOSTART.set(a),
            Err(e) => {
                super::msg_box(sheet::hwnd(), &format!("Cannot change the autostart entry (error {e})."), MB_OK);
            }
        }
    }
    super::testwin::refresh_all();
    super::reload();
}

/// A different language selected: `Language` = its code, or Auto when it is
/// the user's UI language; load it now and relabel the sheet.
fn apply_language(d: Dlg, closing: bool) {
    let i = usize::try_from(d.cb_sel(IDC_LANGUAGE)).unwrap_or(usize::MAX);
    let value = LANGS.with_borrow(|ls| {
        let l = ls.get(i)?;
        if l.code.eq_ignore_ascii_case(&lang::current().code) {
            return None;
        }
        Some(if lang::pick(&lang::auto_code(), ls) == i { "Auto".to_string() } else { l.code.clone() })
    });
    if let Some(v) = value {
        super::write("General", "Language", Some(&v));
        lang::reload_from_ini();
        sheet::loading(|| relabel(d));
        sheet::relabel_sheet(d, closing);
    }
}
