//! Settings window and the other S7 windows (property sheet, action-parameter
//! dialog, Identify finder, Test Windows / zone layout editor, message boxes,
//! UAC relaunch, opening the ini). They run on a UI thread started by the
//! first `request` and ending when its last window closes, so an idle
//! AltSnap has no UI thread, no comctl32 and no GUI memory. The main thread
//! (hooks) never waits for it; the UI thread never touches `hooks::*` or
//! `Config`: it reads and writes the ini and posts WM_AS_RELOAD.
#![forbid(unsafe_code)]

mod about;
mod action_dlg;
mod advanced;
mod blacklist;
pub(crate) mod finder;
mod general;
#[allow(dead_code)]
pub mod ids;
pub(crate) mod keyboard;
mod mouse;
mod sheet;
pub(crate) mod testwin;

use crate::app::WM_AS_RELOAD;
use crate::config::{self, strtoi};
use crate::geom::Rect;
use crate::lang::{self, Sid};
use crate::win::{self, ui::message_box, Hwnd};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, WM_APP, WM_CLOSE};

/// Work for the UI thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Req {
    /// Settings window on page 0..=5 (General, Mouse, Keyboard, Blacklist, Advanced, About).
    OpenConfig(u8),
    CloseConfig,
    /// Relaunch elevated (`-multi`, plus `-config` if `config`), then close this instance.
    Elevate { config: bool },
    /// Open the ini in the default editor (creates it with `config::ensure_ini`).
    OpenIni,
    /// New Test Window, optionally with this visible rect (zone editor: the
    /// zone deflated by SnapGap, so SaveLayout gives the same zone back).
    NewTestWindow(Option<Rect>),
    /// Save the open Test Windows as zone layout `n` (asks first).
    SaveLayout(u8),
    CloseTestWindows,
    /// `[General] AutoUpdate` (tray menu).
    AutoUpdate(bool),
    /// Shows how "Check for updates" ended, then restarts into the new version.
    UpdateResult { text: String, restart: bool },
}

/// Wakes the UI window to drain the queue (S7 range of own-window messages).
const WM_UI_REQ: u32 = WM_APP + 0xA0;

struct Queue {
    /// The UI thread's message window; 0 while it is not (yet) running.
    hwnd: isize,
    running: bool,
    reqs: VecDeque<Req>,
}
static QUEUE: Mutex<Queue> = Mutex::new(Queue { hwnd: 0, running: false, reqs: VecDeque::new() });

fn queue() -> MutexGuard<'static, Queue> {
    QUEUE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Any thread: some Test Window is open (the tray grays "Save test windows
/// as snap layout" and "Close all test windows" otherwise).
pub fn test_windows_open() -> bool {
    testwin::OPEN.load(std::sync::atomic::Ordering::Relaxed) != 0
}

/// Any thread, never blocks: queues `r` for the UI thread (starting it if needed).
pub fn request(r: Req) {
    let mut q = queue();
    q.reqs.push_back(r);
    if q.hwnd != 0 {
        win::post(Hwnd::from_isize(q.hwnd), WM_UI_REQ, 0, 0);
    } else if !q.running {
        q.running = std::thread::Builder::new().name("ui".into()).spawn(thread_main).is_ok();
    }
}

/// Any thread: a window or message box of the UI thread is open.
pub fn busy() -> bool {
    queue().running
}

/// Held for a UI thread's whole life: a new one waits until the previous one
/// has destroyed its windows and unregistered the shared window classes
/// (else its class could vanish between registering and creating a window).
static LIFE: Mutex<()> = Mutex::new(());

fn thread_main() {
    let _life = LIFE.lock().unwrap_or_else(PoisonError::into_inner);
    let session = win::ui::Session::start();
    let Some(h) = win::ui::create_message_window() else {
        queue().running = false; // the requests wait for the next attempt
        return;
    };
    queue().hwnd = h.as_isize();
    drain();
    win::ui::run_loop(|| {
        if sheet::is_open() || testwin::count() > 0 {
            return true;
        }
        let mut q = queue();
        if !q.reqs.is_empty() {
            return true; // its WM_UI_REQ is on the way
        }
        q.hwnd = 0;
        q.running = false;
        false
    });
    win::ui::destroy_window(h);
    drop(session);
    win::trim_working_set();
}

fn drain() {
    loop {
        // The lock is released before handling: handlers run modal loops.
        let r = queue().reqs.pop_front();
        match r {
            Some(r) => handle(r),
            None => return,
        }
    }
}

fn handle(r: Req) {
    match r {
        Req::OpenConfig(page) => sheet::open(page.min(5)),
        Req::CloseConfig => sheet::close(),
        Req::Elevate { config } => elevate(config, Hwnd::NULL),
        Req::OpenIni => match config::ensure_ini() {
            Ok(p) => win::shell_open(&p),
            Err(e) => cannot_create(&e),
        },
        Req::NewTestWindow(at) => {
            testwin::new_window(at);
        }
        Req::SaveLayout(n) => testwin::save_layout(n),
        Req::CloseTestWindows => testwin::close_all(),
        Req::AutoUpdate(on) => write("General", "AutoUpdate", Some(if on { "1" } else { "0" })),
        Req::UpdateResult { text, restart } => {
            msg_box(Hwnd::NULL, &text, MB_ICONINFORMATION | MB_OK);
            if restart {
                crate::app::post(crate::update::restart);
            }
        }
    }
}

/// The `AltSnapRs-UI` window procedure (UI thread).
pub(crate) fn on_message(_h: Hwnd, msg: u32, _wp: usize, _lp: isize) -> Option<isize> {
    (msg == WM_UI_REQ).then(|| {
        drain();
        0
    })
}

/// Elevate now (tray, General page): UAC relaunch with `-multi`, then this instance exits.
fn elevate(config: bool, owner: Hwnd) {
    if win::sys::shell_runas(owner, if config { "-config -multi" } else { "-multi" }).is_ok() {
        win::post(win::app_window(), WM_CLOSE, 0, 0);
    } else {
        msg_box(owner, &lang::tr(Sid::GeneralElevationAborted), MB_ICONINFORMATION | MB_OK);
    }
}

/// Without an owner the box would open behind the active window.
fn msg_box(owner: Hwnd, text: &str, flags: u32) -> i32 {
    message_box(owner, text, if owner.is_null() { flags | MB_SETFOREGROUND } else { flags })
}

// ------------------------------------------------------------ ini access (UI thread)

thread_local! {
    static INI: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    /// A failed write was reported; reset when the user edits again.
    static WRITE_ERR: Cell<bool> = const { Cell::new(false) };
}

fn cannot_create(e: &std::io::Error) {
    let p = config::user_ini().unwrap_or_default();
    msg_box(Hwnd::NULL, &format!("Cannot create {}: {e}", p.display()), MB_ICONWARNING | MB_OK);
}

/// The ini the GUI reads and writes, created from the template if missing.
fn ini_path() -> PathBuf {
    if let Some(p) = INI.with_borrow(Clone::clone) {
        return p;
    }
    let p = config::ensure_ini().unwrap_or_else(|e| {
        cannot_create(&e); // then read-only: reads give defaults, writes report
        config::user_ini().unwrap_or_else(|| PathBuf::from("AltSnap.ini"))
    });
    INI.set(Some(p.clone()));
    p
}

fn get(sec: &str, key: &str) -> Option<String> {
    win::ini_get(&ini_path(), sec, key)
}
/// Missing: `def`; present: C strtoi (like GetPrivateProfileInt).
fn num(sec: &str, key: &str, def: i32) -> i32 {
    get(sec, key).map_or(def, |v| strtoi(&v))
}
/// `None` deletes the key. A failure (read-only ini) is reported once.
fn write(sec: &str, key: &str, val: Option<&str>) {
    let p = ini_path();
    if !win::ini_set(&p, sec, key, val) && !WRITE_ERR.replace(true) {
        msg_box(sheet::hwnd(), &format!("Cannot save settings to {}", p.display()), MB_ICONWARNING | MB_OK);
    }
}
/// Main thread: re-read the ini (hooks, language, tray).
fn reload() {
    win::post(win::app_window(), WM_AS_RELOAD, 0, 0);
}

// ------------------------------------------------------------ pure helpers shared by the pages

/// `[Zones]` rect format: "l,t,r,b," (trailing comma, like C RectToStr).
fn rect_str(r: Rect) -> String {
    format!("{},{},{},{},", r.left, r.top, r.right, r.bottom)
}
fn inflate(r: Rect, d: i32) -> Rect {
    Rect::new(r.left - d, r.top - d, r.right + d, r.bottom + d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_helpers() {
        assert_eq!(rect_str(Rect::new(1, 2, 3, 4)), "1,2,3,4,");
        assert_eq!(rect_str(inflate(Rect::new(10, 10, 20, 20), -2)), "12,12,18,18,");
    }

    /// Every id in ids::ALL equals its #define in res/resource.h (S7a's copy;
    /// skipped until res/ is merged in).
    #[test]
    fn ids_match_resource_h() {
        let Ok(h) = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/res/resource.h")) else { return };
        for (name, v) in ids::ALL {
            let def = h.lines().find_map(|l| {
                let mut t = l.split_whitespace();
                (t.next() == Some("#define") && t.next() == Some(name)).then(|| t.next()).flatten()
            });
            assert_eq!(def.and_then(|d| d.trim_matches(['(', ')']).parse::<i32>().ok()), Some(*v), "{name}");
        }
    }
}
