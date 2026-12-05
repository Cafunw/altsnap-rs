//! Blacklist page (config.c BlacklistPageDialogProc) and its Identify group.
#![forbid(unsafe_code)]

use super::ids::*;
use super::sheet::{self, opt, Kind::Str, Opt};
use crate::config::{DEF_MDIS, DEF_PROCESSES, DEF_WINDOWS};
use crate::lang::{self, Sid};
use crate::win::ui::{Dlg, DlgMsg};
use std::cell::Cell;
use windows_sys::Win32::UI::Controls::{PSN_APPLY, PSN_SETACTIVE};
use windows_sys::Win32::UI::WindowsAndMessaging::{EN_UPDATE, STN_CLICKED};

/// [Blacklist] Pause default (dni).
const DEF_PAUSE: &str = "taskmgr.exe,explorer.exe,dwm.exe,Virtual PC.exe,AltSnap.exe";

// Fix: read with the runtime defaults (C read "", so one Apply erased the built-in lists).
const OPTS: [Opt; 5] = [
    opt(IDC_PROCESSBLACKLIST, Str, "Blacklist", "Processes", DEF_PROCESSES),
    opt(IDC_BLACKLIST, Str, "Blacklist", "Windows", DEF_WINDOWS),
    opt(IDC_SCROLLLIST, Str, "Blacklist", "Scroll", ""),
    opt(IDC_MDIS, Str, "Blacklist", "MDIs", DEF_MDIS),
    opt(IDC_PAUSEBL, Str, "Blacklist", "Pause", DEF_PAUSE),
];

const LABELS: [(i32, Sid); 7] = [
    (IDC_BLACKLIST_BOX, Sid::BlacklistBox),
    (IDC_PROCESSBLACKLIST_HEADER, Sid::BlacklistProcessBlacklist),
    (IDC_BLACKLIST_HEADER, Sid::BlacklistBlacklist),
    (IDC_SCROLLLIST_HEADER, Sid::BlacklistScrolllist),
    (IDC_MDISBL_HEADER, Sid::BlacklistMDIs),
    (IDC_PAUSEBL_HEADER, Sid::BlacklistPause),
    (IDC_FINDWINDOW_BOX, Sid::BlacklistFindWindowBox),
];

/// Identify outputs: filled by the finder, never saved.
const OUTPUTS: [i32; 7] = [IDC_NEWRULE, IDC_NEWPROGNAME, IDC_DWMCAPBUTTON, IDC_GWLEXSTYLE, IDC_NCHITTEST, IDC_GWLSTYLE, IDC_RECT];

thread_local! {
    static DIRTY: Cell<bool> = const { Cell::new(false) };
    static GEN: Cell<u32> = const { Cell::new(0) };
}

pub fn proc_(d: Dlg, m: DlgMsg) -> isize {
    match m {
        DlgMsg::Init => sheet::loading(|| {
            DIRTY.set(false);
            sheet::read_opts(d, &OPTS);
            relabel(d);
            enable_rules(d);
        }),
        DlgMsg::Command { id, code } => {
            if code == EN_UPDATE && !OUTPUTS.contains(&id) && sheet::edited(d) {
                DIRTY.set(true);
            } else if code == STN_CLICKED && id == IDC_FINDWINDOW {
                super::finder::start(d);
            }
        }
        DlgMsg::Notify { code: PSN_SETACTIVE, .. } => sheet::loading(|| {
            enable_rules(d);
            if GEN.get() != lang::generation() {
                relabel(d);
            }
        }),
        DlgMsg::Notify { code: PSN_APPLY, .. } if DIRTY.replace(false) => {
            sheet::write_opts(d, &OPTS);
            super::reload();
        }
        DlgMsg::Destroy => super::finder::cancel(),
        _ => {}
    }
    0
}

fn relabel(d: Dlg) {
    sheet::label(d, &LABELS);
    let fmt = lang::tr(Sid::BlacklistFormat);
    for o in &OPTS {
        d.tip(o.id, &fmt);
    }
    GEN.set(lang::generation());
}

/// MDIs only matter with [General] MDI; Pause only with a Kill shortcut or
/// the Kill item (bit 14) of the action menu (fix: C tested bit 13).
fn enable_rules(d: Dlg) {
    d.enable(IDC_MDIS, super::num("General", "MDI", 1) != 0);
    d.enable(IDC_PAUSEBL, super::num("KBShortcuts", "Kill", 0) != 0 || super::num("Advanced", "ACMenuItems", -1) & 1 << 14 != 0);
}
