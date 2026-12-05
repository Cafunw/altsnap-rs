//! Advanced page (config.c AdvancedPageDialogProc).
#![forbid(unsafe_code)]

use super::ids::*;
use super::sheet::{self, opt, Kind::*, Opt};
use crate::lang::{self, Sid};
use crate::win::ui::{Dlg, DlgMsg};
use std::cell::Cell;
use windows_sys::Win32::UI::Controls::{PSN_APPLY, PSN_SETACTIVE};
use windows_sys::Win32::UI::WindowsAndMessaging::{BN_CLICKED, EN_UPDATE};

// Defaults: the dni (C code had FullScreen 1, TopmostIndicator 0), except a
// missing SidesFraction shows 255 ("same as center") like C and the runtime,
// so an Apply never changes it.
const OPTS: [Opt; 20] = [
    opt(IDC_CENTERFRACTION, Str, "General", "CenterFraction", "24"),
    opt(IDC_SIDESFRACTION, Str, "General", "SidesFraction", "255"),
    opt(IDC_AEROHOFFSET, Str, "General", "AeroHoffset", "50"),
    opt(IDC_AEROVOFFSET, Str, "General", "AeroVoffset", "50"),
    opt(IDC_SNAPTHRESHOLD, Str, "Advanced", "SnapThreshold", "20"),
    opt(IDC_AEROTHRESHOLD, Str, "Advanced", "AeroThreshold", "5"),
    opt(IDC_SNAPGAP, Str, "Advanced", "SnapGap", "0"),
    opt(IDC_AEROSPEED, Str, "Advanced", "AeroMaxSpeed", "65535"),
    opt(IDC_MOVETRANS, Str, "General", "MoveTrans", "255"),
    opt(IDC_MULTIPLEINSTANCES, Bool, "Advanced", "MultipleInstances", "0"),
    opt(IDC_AUTOREMAXIMIZE, Bool, "Advanced", "AutoRemaximize", "0"),
    opt(IDC_AEROTOPMAXIMIZES, Bit(0), "Advanced", "AeroTopMaximizes", "1"),
    opt(IDC_AERODBCLICKSHIFT, Bit(1), "Advanced", "AeroTopMaximizes", "1"),
    opt(IDC_MAXWITHLCLICK, Bit(0), "General", "MMMaximize", "1"),
    opt(IDC_RESTOREONCLICK, Bit(1), "General", "MMMaximize", "1"),
    opt(IDC_FULLSCREEN, Bool, "Advanced", "FullScreen", "0"),
    opt(IDC_BLMAXIMIZED, Bool, "Advanced", "BLMaximized", "0"),
    opt(IDC_FANCYZONE, Bool, "Zones", "FancyZone", "0"),
    opt(IDC_NORESTORE, Bit(2), "General", "SmartAero", "1"),
    opt(IDC_TOPMOSTINDICATOR, Bool, "Advanced", "TopmostIndicator", "1"),
];

const LABELS: [(i32, Sid); 22] = [
    (IDC_METRICS_BOX, Sid::AdvancedMetricsBox),
    (IDC_CENTERFRACTION_H, Sid::AdvancedCenterFraction),
    (IDC_AEROHOFFSET_H, Sid::AdvancedAeroHoffset),
    (IDC_AEROVOFFSET_H, Sid::AdvancedAeroVoffset),
    (IDC_SNAPTHRESHOLD_H, Sid::AdvancedSnapThreshold),
    (IDC_AEROTHRESHOLD_H, Sid::AdvancedAeroThreshold),
    (IDC_SNAPGAP_H, Sid::AdvancedSnapGap),
    (IDC_AEROSPEED_H, Sid::AdvancedAeroSpeed),
    (IDC_MOVETRANS_H, Sid::AdvancedMoveTrans),
    (IDC_TESTWINDOW, Sid::AdvancedTestWindow),
    (IDC_BEHAVIOR_BOX, Sid::AdvancedBehaviorBox),
    (IDC_MULTIPLEINSTANCES, Sid::AdvancedMultipleInstances),
    (IDC_AUTOREMAXIMIZE, Sid::AdvancedAutoRemaximize),
    (IDC_AEROTOPMAXIMIZES, Sid::AdvancedAeroTopMaximizes),
    (IDC_AERODBCLICKSHIFT, Sid::AdvancedAeroDBClickShift),
    (IDC_MAXWITHLCLICK, Sid::AdvancedMaxWithLClick),
    (IDC_RESTOREONCLICK, Sid::AdvancedRestoreOnClick),
    (IDC_FULLSCREEN, Sid::AdvancedFullScreen),
    (IDC_BLMAXIMIZED, Sid::AdvancedBLMaximized),
    (IDC_FANCYZONE, Sid::AdvancedFancyZone),
    (IDC_NORESTORE, Sid::AdvancedNoRestore),
    (IDC_TOPMOSTINDICATOR, Sid::AdvancedTopmostIndicator),
];

thread_local! {
    static DIRTY: Cell<bool> = const { Cell::new(false) };
    static GEN: Cell<u32> = const { Cell::new(0) };
}

pub fn proc_(d: Dlg, m: DlgMsg) -> isize {
    match m {
        DlgMsg::Init => sheet::loading(|| {
            DIRTY.set(false);
            sheet::read_opts(d, &OPTS);
            // Shown only (a static), so never written back.
            d.set_text(IDC_AEROSPEEDTAU, &super::get("Advanced", "AeroSpeedTau").unwrap_or_else(|| "64".into()));
            relabel(d);
        }),
        DlgMsg::Command { id: IDC_TESTWINDOW, code: BN_CLICKED } => {
            super::testwin::new_window(None);
        }
        DlgMsg::Command { code: BN_CLICKED | EN_UPDATE, .. } if sheet::edited(d) => DIRTY.set(true),
        DlgMsg::Notify { code: PSN_SETACTIVE, .. } if GEN.get() != lang::generation() => sheet::loading(|| relabel(d)),
        DlgMsg::Notify { code: PSN_APPLY, .. } if DIRTY.replace(false) => {
            sheet::write_opts(d, &OPTS);
            super::testwin::refresh_all();
            super::reload();
        }
        _ => {}
    }
    0
}

fn relabel(d: Dlg) {
    sheet::label(d, &LABELS);
    GEN.set(lang::generation());
}
