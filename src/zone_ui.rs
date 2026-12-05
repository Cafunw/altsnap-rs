//! Main-thread zone UI: layouts built on enable, the preview window
//! (`AltSnapRs-Zones`, created when shown and destroyed when hidden), layout
//! switching and "show on change", display changes, the zone part of the
//! tray menu (the Test Windows themselves are the UI thread's, S7b).
#![forbid(unsafe_code)]

use crate::config::{self, Config};
use crate::geom::{is_fullscreen_rect, Pt, Rect};
use crate::lang::{tr, Sid};
use crate::ui::{self, Req};
use crate::win::{self, zones as pv, Hwnd};
use crate::zones::{self, Layouts};
use crate::{app, hooks};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::AcqRel, Ordering::Acquire, Ordering::Relaxed};
use std::sync::Arc;
use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_SETWORKAREA, WM_DISPLAYCHANGE, WM_SETTINGCHANGE};

/// Tray ids: layouts 100..=109, then the layout editor.
pub const ID_LAYOUT0: u32 = 100;
pub const ID_TESTWIN: u32 = 110;
pub const ID_EDIT: u32 = 111;
pub const ID_SAVE: u32 = 112;
pub const ID_CLOSE: u32 = 113;

/// The preview should be visible (zone drag, or show on change). Set by the
/// worker; the window itself is only touched on the main thread (posted jobs).
static SHOWN: AtomicBool = AtomicBool::new(false);
/// A "show on change" display runs: the end of a drag does not hide it.
static FORCED: AtomicBool = AtomicBool::new(false);
/// LayoutNumber waiting to be written (NO_WRITE: none).
static TO_WRITE: AtomicU8 = AtomicU8::new(NO_WRITE);
const NO_WRITE: u8 = u8::MAX;

/// hooks::enable (S3 calls it): rebuild layouts, layout number, FancyZone flag. Main thread.
pub fn reload(c: &Arc<Config>) {
    let z = &c.zones;
    // FancyZones keeps a pointer-sized restore size: x64 only, like C.
    zones::set_fancy_zone(if cfg!(target_pointer_width = "64") { z.fancy_zone } else { 0 });
    // A LayoutNumber still being written is newer than the one just read from the ini.
    let pending = TO_WRITE.load(Acquire);
    zones::set_layout(if pending != NO_WRITE { pending } else { z.layout_number });
    end_preview(); // style or layouts may have changed
    let mut mons = Vec::new();
    if z.enabled() && z.grid_mode() {
        win::monitors_work(&mut mons);
    }
    zones::set_layouts(z.enabled().then(|| Layouts::build(z, &mons)));
}

/// hooks::disable (S3 calls it): destroy the preview, kill its timer. Main thread.
pub fn shutdown() {
    end_preview();
}

/// NLayout / PLayout / NPLayout. Main thread.
pub fn step_layout(c: &Config, forward: bool) {
    if let Some(n) = zones::step_layout(zones::layout(), c.zones.max_layouts, forward) {
        set_layout(n, true);
    }
}

/// Select layout `n` (tray, `-lN`, NLayout); `persist` writes LayoutNumber
/// (off-thread). Shows the new layout for ShowZonesOnChange x 100 ms. Main thread.
pub fn set_layout(n: u8, persist: bool) {
    let n = n.min(zones::MAX_LAYOUTS as u8 - 1);
    zones::set_layout(n);
    let c = hooks::conf();
    let z = &c.zones;
    if pv::preview_exists() {
        pv::preview_set_strips(strips(pv::virtual_screen()));
    }
    let ms = u32::from(z.show_on_change) * 100;
    // A running display restarts its countdown (C let it run out).
    let restarted = FORCED.load(Relaxed) && pv::preview_set_timer(ms);
    // Not over a fullscreen game or video (C popped it on top of them).
    if !restarted && !SHOWN.load(Relaxed) && ms != 0 && !fullscreen_foreground() && ensure_preview() {
        SHOWN.store(true, Relaxed);
        pv::preview_show(Hwnd::NULL);
        // C: forced only while the hide timer runs (a drag end may hide it otherwise).
        FORCED.store(pv::preview_set_timer(ms), Relaxed);
    }
    if persist && z.max_layouts > 0 {
        write_layout_number(n);
    }
}

/// Zone drag (worker): show the preview just below the dragged window. Any thread, never blocks.
pub fn show_preview(behind: Hwnd) {
    if !SHOWN.swap(true, Relaxed) {
        app::post(move || {
            if SHOWN.load(Relaxed) && ensure_preview() {
                pv::preview_show(behind);
            }
        });
    }
}

/// Zones off or end of a drag (S4 calls it in Finish). Any thread, never blocks.
pub fn hide_preview_unless_forced() {
    if !FORCED.load(Relaxed) && SHOWN.swap(false, Relaxed) {
        app::post(|| {
            if !SHOWN.load(Relaxed) {
                end_preview();
            }
        });
    }
}

/// The preview was clicked or its show-on-change time is over. Main thread.
pub fn on_preview_end() {
    end_preview();
}

fn end_preview() {
    FORCED.store(false, Relaxed);
    SHOWN.store(false, Relaxed);
    pv::preview_destroy();
}

/// Creates the preview if zones and ShowZonesPrevw are on (and AltSnap is enabled).
fn ensure_preview() -> bool {
    if pv::preview_exists() {
        return true;
    }
    let c = hooks::conf();
    let z = &c.zones;
    if !z.enabled() || !z.show_prevw || !hooks::is_enabled() {
        return false;
    }
    let vs = pv::virtual_screen();
    pv::preview_create(vs, z.prevw_opacity, z.prevw_bg, z.prevw_bd, strips(vs))
}

/// Outlines of the active layout relative to the preview's top-left corner.
fn strips(vs: Rect) -> Vec<Rect> {
    zones::layouts().map_or_else(Vec::new, |l| zones::outlines(l.get(zones::layout().into()), Pt { x: vs.left, y: vs.top }))
}

/// The foreground window is fullscreen (the desktop is not).
fn fullscreen_foreground() -> bool {
    let fg = win::foreground();
    !fg.is_null()
        && !matches!(win::class_name(fg).as_str(), "Progman" | "WorkerW")
        && win::window_rect(fg).is_some_and(|r| is_fullscreen_rect(win::style(fg), win::is_zoomed(fg), r, win::monitor_of(fg).full))
}

/// Writes LayoutNumber from a short-lived thread (file I/O is too slow for
/// the hook thread); a burst of changes ends with the last value written.
fn write_layout_number(n: u8) {
    if TO_WRITE.swap(n, AcqRel) != NO_WRITE {
        return; // the running writer picks it up
    }
    let job = || loop {
        let n = TO_WRITE.load(Acquire);
        if let Some(p) = config::find_ini() {
            win::ini_set(&p, "Zones", "LayoutNumber", Some(&n.to_string()));
        }
        if TO_WRITE.compare_exchange(n, NO_WRITE, AcqRel, Acquire).is_ok() {
            break;
        }
    };
    if std::thread::Builder::new().name("altsnap-layout".into()).spawn(job).is_err() {
        TO_WRITE.store(NO_WRITE, Relaxed);
    }
}

/// Display change: grids follow the monitors, custom mode picks the layout
/// made for the new resolution (not saved), the preview gets the new bounds.
fn on_display_change() {
    let c = hooks::conf();
    let z = &c.zones;
    if !z.enabled() {
        return;
    }
    let mut mons = Vec::new();
    win::monitors_work(&mut mons);
    if z.grid_mode() {
        zones::set_layouts(Some(Layouts::build(z, &mons)));
    } else if let Some(i) = zones::layouts().and_then(|l| zones::best_layout(&l, zones::layout(), &mons, z.max_layouts)) {
        set_layout(i, false);
    }
    if pv::preview_exists() {
        let vs = pv::virtual_screen();
        pv::preview_set_bounds(vs);
        pv::preview_set_strips(strips(vs));
    }
}

/// WM_AS_LAYOUT, WM_DISPLAYCHANGE, WM_SETTINGCHANGE on the app window. Return
/// None for the broadcasts so other modules see them too. Main thread.
pub fn on_message(_h: Hwnd, msg: u32, wp: usize, _lp: isize) -> Option<isize> {
    match msg {
        app::WM_AS_LAYOUT => {
            set_layout(wp.min(9) as u8, true);
            return Some(0);
        }
        WM_DISPLAYCHANGE => on_display_change(),
        WM_SETTINGCHANGE if wp == SPI_SETWORKAREA as usize => on_display_change(),
        _ => {}
    }
    None
}

/// `Snap layout N  (W:H)` / `(empty)` (tray.c catFullLayoutName).
fn label(i: usize) -> String {
    let name = format!("{}{}  ", tr(Sid::MenuSnapLayout), i + 1);
    match zones::layout_rez(i) {
        Some((w, h)) => format!("{name}({w}:{h})"),
        None => name + &tr(Sid::MenuEmptyZone),
    }
}

/// Tray menu entries (id, label, win::MENU_CHECKED | MENU_GRAYED); empty when
/// zones are off. Ids 100..=199 are reserved for zones. Main thread.
pub fn menu_items() -> Vec<(u32, String, u32)> {
    let c = hooks::conf();
    let z = &c.zones;
    let mut v = Vec::new();
    if !z.enabled() {
        return v;
    }
    let cur = zones::layout();
    for i in 0..z.max_layouts {
        v.push((ID_LAYOUT0 + u32::from(i), label(i.into()), if i == cur { win::MENU_CHECKED } else { 0 }));
    }
    if !z.grid_mode() {
        if !v.is_empty() {
            v.push((0, String::new(), 0));
        }
        let grey = if ui::test_windows_open() { 0 } else { win::MENU_GRAYED };
        v.push((ID_TESTWIN, tr(Sid::AdvancedTestWindow).into_owned(), 0));
        v.push((ID_EDIT, format!("{} {}", tr(Sid::MenuEditLayout), cur + 1), 0));
        v.push((ID_SAVE, tr(Sid::MenuSaveZones).into_owned(), grey));
        v.push((ID_CLOSE, tr(Sid::MenuCloseAllZones).into_owned(), grey));
    }
    v
}

/// A tray menu id from `menu_items`; true if handled. Main thread.
pub fn on_menu(id: u32) -> bool {
    match id {
        ID_LAYOUT0..=109 => set_layout((id - ID_LAYOUT0) as u8, true),
        ID_TESTWIN => ui::request(Req::NewTestWindow(None)),
        ID_EDIT => {
            // One Test Window per zone, Zone0 opened last so it ends on top.
            let gap = hooks::conf().snap_gap;
            let zs = zones::rects(zones::layout().into());
            if zs.is_empty() {
                ui::request(Req::NewTestWindow(None));
            }
            for z in zs.iter().rev() {
                ui::request(Req::NewTestWindow(Some(zones::inflate(*z, -gap))));
            }
        }
        ID_SAVE => ui::request(Req::SaveLayout(zones::layout())),
        ID_CLOSE => ui::request(Req::CloseTestWindows),
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_labels() {
        // No layouts published in tests: every layout reads as empty.
        assert_eq!(label(0), "Snap layout &1  (empty)");
        assert_eq!(label(9), "Snap layout &10  (empty)");
    }
}
