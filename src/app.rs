//! The hidden app window (class `AltSnapRs`, main thread): message routing to
//! each module, the main-thread closure queue, and the registries of app
//! messages, timer ids and window classes. See CONTRACT.md.
#![forbid(unsafe_code)]
#![allow(dead_code)] // contract API: later waves use parts of it (CONTRACT.md); drop once wave 2 lands

use crate::win::{self, Hwnd};
use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};
use windows_sys::Win32::UI::WindowsAndMessaging::{WM_APP, WM_CLOSE, WM_DESTROY, WM_ENDSESSION};

// ------------------------------------------------------------ app-window messages (WM_APP + n)

/// Tray icon callback (wp = icon id, lp = mouse message). S7a.
pub const WM_TRAY: u32 = WM_APP + 1;
/// Show the tray icon again (second instance, `-show`). S7a.
pub const WM_AS_ADDTRAY: u32 = WM_APP + 2;
/// Run queued closures (`post`). F.
pub const WM_RUN: u32 = WM_APP + 3;
/// Refresh the tray icon (suspend state, Scroll Lock). S7a.
pub const WM_AS_UPDATETRAY: u32 = WM_APP + 5;
/// Open the settings window, wp = page 0..=5. S7b.
pub const WM_AS_OPENCONFIG: u32 = WM_APP + 6;
pub const WM_AS_CLOSECONFIG: u32 = WM_APP + 7;
/// Re-read the ini (settings applied, `-r`). F routes, hooks reload.
pub const WM_AS_RELOAD: u32 = WM_APP + 8;
pub const WM_AS_HIDETRAY: u32 = WM_APP + 10;
/// `-af`/`-ap` from a second instance: wp = 1 pointed / 0 foreground, lp = `Action::pack`. S6.
pub const WM_AS_ACTION: u32 = WM_APP + 20;
/// `-lN`: wp = layout 0..=9. S5.
pub const WM_AS_LAYOUT: u32 = WM_APP + 21;
// Ranges each group may use for messages to its OWN windows (not the app window):
// S4 0x40..=0x4F, S5 0x50..=0x5F, S6 0x60..=0x6F, S2 0x70..=0x7F, S1 0x80..=0x8F,
// S3 0x90..=0x9F, S7 0xA0..=0xAF (all WM_APP + n).

/// Messages a lower-integrity process may post to us when we run elevated.
/// WM_AS_ACTION is left out on purpose (it could Kill/Close elevated windows).
pub const FROM_LOWER_IL: [u32; 8] =
    [WM_TRAY, WM_AS_ADDTRAY, WM_AS_UPDATETRAY, WM_AS_OPENCONFIG, WM_AS_CLOSECONFIG, WM_AS_RELOAD, WM_AS_HIDETRAY, WM_AS_LAYOUT];

// ------------------------------------------------------------ app-window timer ids

/// NIM_ADD retry. S7a.
pub const TIMER_TRAY_RETRY: usize = 1;
/// Re-install a mouse hook Windows removed (LowLevelHooksTimeout). S3.
pub const TIMER_REHOOK: usize = 2;
/// LongClickMove delay. S3.
pub const TIMER_GRAB: usize = 4;
/// Free for the zones group if it needs one on the app window. S5.
pub const TIMER_ZONES: usize = 5;
/// Next update check, or the restart into an installed update (`update.rs`).
pub const TIMER_UPDATE: usize = 6;

// ------------------------------------------------------------ window classes

/// Every class we register starts with `gate::OWN_CLASS_PREFIX` so the gate
/// refuses it, except the Test Window which users Alt-drag on purpose.
pub const APP_CLASS: &str = "AltSnapRs";
pub const PIN_CLASS: &str = "AltSnapRs-Pin"; // S2a
pub const FRAME_CLASS: &str = "AltSnapRs-Frame"; // S4
pub const CURSOR_CLASS: &str = "AltSnapRs-Cursor"; // S4
pub const ZONES_CLASS: &str = "AltSnapRs-Zones"; // S5 preview
pub const UI_CLASS: &str = "AltSnapRs-UI"; // S7b message-only window
pub const FINDER_CLASS: &str = "AltSnapRs-Finder"; // S7b
pub const TEST_CLASS: &str = "AltSnap-Test"; // S7b, draggable

// ------------------------------------------------------------ closure queue

type Job = Box<dyn FnOnce() + Send>;
static QUEUE: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());

/// Runs `f` on the main thread, after the current hook callback or message
/// returns. Any thread; never blocks. Use it for anything that must own a
/// window, a menu or hook state (TrackPopupMenu, pins, tray, timers).
pub fn post(f: impl FnOnce() + Send + 'static) {
    QUEUE.lock().unwrap_or_else(PoisonError::into_inner).push_back(Box::new(f));
    // No window yet, or a failed post: the job waits for the next WM_RUN.
    // (PostMessageW(NULL) would become a thread message on the caller's queue.)
    let app = win::app_window();
    if !app.is_null() {
        win::post(app, WM_RUN, 0, 0);
    }
}

fn run_queue() {
    // One job at a time, lock released: a job may run a modal loop that
    // dispatches WM_RUN again (nested runs keep FIFO order).
    loop {
        let job = QUEUE.lock().unwrap_or_else(PoisonError::into_inner).pop_front();
        match job {
            Some(f) => f(),
            None => return,
        }
    }
}

// ------------------------------------------------------------ routing

/// Main thread, once the app window exists.
pub fn init(h: Hwnd) {
    for m in FROM_LOWER_IL {
        win::allow_message(h, m);
    }
    win::post(h, WM_RUN, 0, 0); // jobs queued before the window existed
}

/// The app window procedure: each module gets the message in turn; the first
/// `Some` wins. Broadcasts (WM_DISPLAYCHANGE, WM_SETTINGCHANGE, TaskbarCreated)
/// must return None from a module that only observes them.
pub fn on_message(h: Hwnd, msg: u32, wp: usize, lp: isize) -> Option<isize> {
    match msg {
        WM_RUN => {
            run_queue();
            return Some(0);
        }
        // Alt+F4 on the hidden window or taskkill without /f: exit cleanly
        // instead of hooking on with no window and no icon.
        WM_CLOSE => {
            win::quit();
            return Some(0);
        }
        WM_DESTROY => win::quit(),
        WM_ENDSESSION if wp != 0 => win::quit(),
        WM_AS_UPDATETRAY => {
            crate::tray::update();
            return Some(0);
        }
        WM_AS_ADDTRAY => {
            crate::tray::set_hidden(false);
            return Some(0);
        }
        WM_AS_HIDETRAY => {
            crate::tray::set_hidden(true);
            return Some(0);
        }
        WM_AS_OPENCONFIG => {
            crate::ui::request(crate::ui::Req::OpenConfig(wp.min(5) as u8));
            return Some(0);
        }
        WM_AS_CLOSECONFIG => {
            crate::ui::request(crate::ui::Req::CloseConfig);
            return Some(0);
        }
        WM_AS_RELOAD => {
            if crate::hooks::is_enabled() {
                crate::hooks::enable(); // re-reads the ini
            }
            crate::lang::reload_from_ini();
            crate::tray::reload();
            return Some(0);
        }
        _ => {}
    }
    crate::hooks::on_message(h, msg, wp, lp)
        .or_else(|| crate::shortcuts::on_message(h, msg, wp, lp))
        .or_else(|| crate::menus::on_message(h, msg, wp, lp))
        .or_else(|| crate::zone_ui::on_message(h, msg, wp, lp))
        .or_else(|| crate::tray::on_message(h, msg, wp, lp))
        .or_else(|| crate::update::on_message(h, msg, wp, lp))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

    #[test]
    fn queue_runs_in_order() {
        static N: AtomicU32 = AtomicU32::new(0);
        post(|| assert_eq!(N.fetch_add(1, Relaxed), 0));
        post(|| assert_eq!(N.fetch_add(1, Relaxed), 1));
        run_queue();
        assert_eq!(N.load(Relaxed), 2);
        assert!(crate::gate::is_own(PIN_CLASS) && crate::gate::is_own(APP_CLASS) && !crate::gate::is_own(TEST_CLASS));
    }
}
