//! The action menu (`Menu`, ACMenuItems, "Send original click") and the menu
//! state the hooks query. Every menu runs on the main thread (posted with
//! `app::post`, never inside a hook callback); the app window owns them.
#![forbid(unsafe_code)]

use crate::action::{self, Ac, Action, Ctx, Source};
use crate::config::{hex_tokens, Ini};
use crate::geom::{Pt, ROLLED};
use crate::lang::{self, Sid};
use crate::win::menu::{self as wm, PopupMenu};
use crate::win::{self, Hwnd, Prop};
use crate::{app, gate, winlist, worker};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_CONTROL, VK_RMENU};
use windows_sys::Win32::UI::WindowsAndMessaging::{SM_CXSIZEFRAME, SM_CYCAPTION, SM_CYSIZEFRAME, WS_EX_TOPMOST};

/// [Advanced] ACMenuItems, MenuZoom, MaxMenuWidth, RCCloseMItem, NumberMenuItems,
/// MenuShowEmptyLabelWin, MenuShowOffscreenWin; [Input] MenuAccelMap,
/// UniKeyHoldMenu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuConf {
    /// ACMenuItems: bit i shows `ITEMS[i]` (-1 = all).
    pub items: u32,
    /// MenuZoom in percent (0 reads as 100).
    pub zoom: u32,
    /// MaxMenuWidth: title length in list entries, 0 = no limit.
    pub max_width: u8,
    /// RCCloseMItem: right-click minimizes, middle-click / Shift+accelerator closes.
    pub rc_close: bool,
    /// NumberMenuItems: digits before letters in list accelerators.
    pub numbers: bool,
    /// List accelerators (virtual keys): MenuAccelMap, then the default order.
    pub accel: [u8; 36],
    /// MenuShowEmptyLabelWin: lists include untitled windows.
    pub show_empty: bool,
    /// MenuShowOffscreenWin: AltTab lists include off-screen windows.
    pub show_offscreen: bool,
    /// UniKeyHoldMenu.
    pub unikey: bool,
}

impl Default for MenuConf {
    /// The dni defaults (no ini).
    fn default() -> Self {
        MenuConf::load(&Ini::default())
    }
}

impl MenuConf {
    pub fn load(ini: &Ini) -> Self {
        let numbers = ini.flag("Advanced", "NumberMenuItems", false);
        let user: Vec<u8> = hex_tokens(ini.str("Input", "MenuAccelMap", ""), 36).into_iter().map(|v| v as u8).collect();
        MenuConf {
            items: ini.num("Advanced", "ACMenuItems", -1) as u32,
            zoom: match ini.byte("Advanced", "MenuZoom", 100) {
                0 => 100,
                z => u32::from(z),
            },
            max_width: ini.byte("Advanced", "MaxMenuWidth", 80),
            rc_close: ini.flag("Advanced", "RCCloseMItem", true),
            numbers,
            accel: accel_map(&user, numbers),
            show_empty: ini.flag("Advanced", "MenuShowEmptyLabelWin", false),
            show_offscreen: ini.flag("Advanced", "MenuShowOffscreenWin", false),
            unikey: ini.flag("Input", "UniKeyHoldMenu", false),
        }
    }
}

/// C MenuAccelMap (hooks.c:6803): the user's keys first, then A-Z 0-9
/// (NumberMenuItems: 0-9 A-Z). A 0 entry gives that item no accelerator.
pub fn accel_map(user: &[u8], numbers_first: bool) -> [u8; 36] {
    std::array::from_fn(|j| match user.get(j) {
        Some(&k) => k,
        None if numbers_first => if j < 10 { b'0' + j as u8 } else { b'A' + j as u8 - 10 },
        None => if j < 26 { b'A' + j as u8 } else { b'0' + j as u8 - 26 },
    })
}

// ------------------------------------------------------------ menu state (main thread)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    None,
    Action,
    List,
    Unikey,
    /// The tray menu (`tray`).
    Tray,
}

type Job = Box<dyn FnOnce() + Send>;

thread_local! {
    static OPEN: Cell<Kind> = const { Cell::new(Kind::None) };
    /// A UniKey menu was requested by the hook and is not shown yet.
    static UNIKEY_PENDING: Cell<bool> = const { Cell::new(false) };
    /// Foreground window before our menus took the keyboard.
    static PREV: Cell<Hwnd> = const { Cell::new(Hwnd::NULL) };
    /// A menu request that came while one of ours was open: runs after it.
    static AGAIN: Cell<Option<Job>> = const { Cell::new(None) };
}
/// Bumped by `close_menus`: a window list built on the worker meanwhile is dropped.
static GEN: AtomicU32 = AtomicU32::new(0);
/// `OPEN != None`, for the worker.
static TRACKING: AtomicBool = AtomicBool::new(false);

pub(crate) fn generation() -> u32 {
    GEN.load(Relaxed)
}
pub(crate) fn unikey_open() -> bool {
    OPEN.get() == Kind::Unikey || UNIKEY_PENDING.get()
}
pub(crate) fn unikey_pending() -> bool {
    UNIKEY_PENDING.get()
}
pub(crate) fn set_unikey_pending(on: bool) {
    UNIKEY_PENDING.set(on);
}

/// True when one of our menus is open, i.e. we run nested in its modal loop
/// (a request queued meanwhile): it is closed and `again` runs once it is
/// gone (re-queueing at once would spin in the nested `app::post` queue).
pub(crate) fn later(again: impl FnOnce() + Send + 'static) -> bool {
    if OPEN.get() == Kind::None {
        return false;
    }
    AGAIN.set(Some(Box::new(again)));
    wm::end_menu();
    true
}

/// Shows `menu` modally on the app window; 0 = nothing chosen. `foreground`:
/// the menu takes the keyboard (action and list menus, not UniKey).
pub(crate) fn run(kind: Kind, menu: &PopupMenu, pt: Pt, foreground: bool) -> u32 {
    let (app, fg) = (win::app_window(), win::foreground());
    if foreground && !fg.is_null() && fg != app {
        PREV.set(fg);
    }
    OPEN.set(kind);
    TRACKING.store(true, Relaxed);
    let id = wm::track(menu, app, pt, foreground);
    OPEN.set(Kind::None);
    TRACKING.store(false, Relaxed);
    id
}

/// A menu is over: a request that waited for it runs next; else, with
/// `refocus`, the keyboard goes back to the window that had it before (unless
/// something else took the foreground from our hidden window). Queued on the
/// worker, so it runs before any action dispatched after this call.
pub(crate) fn done(refocus: bool) {
    if let Some(f) = AGAIN.take() {
        app::post(f);
        return;
    }
    // Taken, not read: a later menu opened from our own window must not refocus this one.
    let (app, prev) = (win::app_window(), PREV.replace(Hwnd::NULL));
    if !refocus || prev.is_null() || prev == app {
        return;
    }
    worker::run(move || {
        if !TRACKING.load(Relaxed) && win::foreground() == app && win::is_window(prev) {
            win::set_foreground(prev);
        }
    });
}

/// Runs the tray menu `show` as one of ours: a menu request made meanwhile
/// closes it and runs next, instead of failing (TrackPopupMenu cannot nest)
/// and refocusing. Nested in one of ours it cannot open: 0. Main thread.
pub(crate) fn tray(show: impl FnOnce() -> u32) -> u32 {
    if OPEN.get() != Kind::None {
        return 0;
    }
    OPEN.set(Kind::Tray);
    TRACKING.store(true, Relaxed);
    let id = show();
    OPEN.set(Kind::None);
    TRACKING.store(false, Relaxed);
    if let Some(f) = AGAIN.take() {
        app::post(f);
    }
    id
}

/// Closes any AltSnap menu (EndMenu) and drops pending ones; true if one was
/// open or pending. Main thread (hooks).
pub fn close_menus() -> bool {
    GEN.fetch_add(1, Relaxed);
    drop(AGAIN.take());
    let pending = UNIKEY_PENDING.replace(false);
    if OPEN.get() != Kind::None {
        wm::end_menu();
        return true;
    }
    pending
}

/// An AltSnap menu (action, window list or UniKey) is open. Main thread (hooks).
pub fn menu_open() -> bool {
    OPEN.get() != Kind::None
}

/// Owner-draw and menu messages sent to the app window. None unless one of
/// our window lists is open (the tray menu has the same owner). Main thread.
pub fn on_message(h: Hwnd, msg: u32, wp: usize, lp: isize) -> Option<isize> {
    match OPEN.get() {
        Kind::List => winlist::on_message(h, msg, wp, lp),
        _ => None,
    }
}

// ------------------------------------------------------------ action menu

/// Entries in ACMenuItems bit order (altsnap.c:146-176); None = separator.
const ITEMS: [Option<(Ac, Sid)>; 21] = [
    Some((Ac::AlwaysOnTop, Sid::InputActionAlwaysOnTop)),
    Some((Ac::Borderless, Sid::InputActionBorderless)),
    Some((Ac::Center, Sid::InputActionCenter)),
    Some((Ac::Center2, Sid::InputActionCenter2)),
    Some((Ac::Roll, Sid::InputActionRoll)),
    Some((Ac::Lower, Sid::InputActionLower)),
    Some((Ac::MaximizeHV, Sid::InputActionMaximizeHV)),
    Some((Ac::MinAllOther, Sid::InputActionMinAllOther)),
    Some((Ac::SideSnap, Sid::InputActionSideSnap)),
    None,
    Some((Ac::Maximize, Sid::InputActionMaximize)),
    Some((Ac::Minimize, Sid::InputActionMinimize)),
    Some((Ac::Close, Sid::InputActionClose)),
    None,
    Some((Ac::Kill, Sid::InputActionKill)),
    Some((Ac::RevealExe, Sid::InputActionRevealExe)),
    None,
    Some((Ac::MoveOnOff, Sid::InputActionMoveOnOff)),
    None,
    Some((Ac::OriClick, Sid::InputActionOriClick)),
    Some((Ac::Nothing, Sid::InputActionNothing)),
];

/// The entries ACMenuItems `mask` shows, without leading, trailing or double
/// separators. "Send original click" only when there is a click to resend.
pub(crate) fn entries(mask: u32, oriclick: bool) -> Vec<Option<(Ac, Sid)>> {
    let mut out: Vec<Option<(Ac, Sid)>> = Vec::with_capacity(ITEMS.len());
    for (i, e) in ITEMS.iter().enumerate() {
        if mask >> i & 1 == 0 || (!oriclick && matches!(e, Some((Ac::OriClick, _)))) {
            continue;
        }
        if e.is_some() || out.last().is_some_and(Option::is_some) {
            out.push(*e);
        }
    }
    if out.last() == Some(&None) {
        out.pop();
    }
    out
}

/// Shows the action menu for `ctx.hwnd` and runs the chosen action on it
/// (`Source::Menu`, Shift/Ctrl as held when the item is chosen). Main thread.
pub fn action_menu(ctx: Ctx) {
    let h = ctx.hwnd;
    if !win::is_window(h) {
        return;
    }
    if OPEN.get() != Kind::None {
        later(move || action_menu(ctx));
        return;
    }
    let c = &ctx.conf;
    // C LP_NOALTACTION: a click without the keyboard hotkey (hotclick, title bar)
    // opened it, so that click can be sent on (rows LMB..MB5 only).
    let oriclick = ctx.source == Source::Mouse && ctx.button < 5 && !c.hotkeys.iter().any(|&k| win::async_key_down(k));
    let list = entries(c.menus.items, oriclick);
    if list.is_empty() {
        return;
    }
    let pt = if ctx.ignore_pt() {
        // Keyboard on the foreground window: below its title bar (altsnap.c:134).
        let r = win::window_rect(h).unwrap_or_default();
        let dpi = win::dpi_for_window(h);
        Pt { x: r.left + win::metric(SM_CXSIZEFRAME, dpi), y: r.top + win::metric(SM_CYSIZEFRAME, dpi) + win::metric(SM_CYCAPTION, dpi) }
    } else {
        win::cursor_pos()
    };
    let checked = |ac: Ac| match ac {
        Ac::AlwaysOnTop => win::exstyle(h) & WS_EX_TOPMOST != 0,
        Ac::Borderless => win::prop_get(h, Prop::Style) != 0,
        Ac::Roll => worker::restore_flag(h) & ROLLED != 0,
        Ac::Maximize => win::is_zoomed(h),
        Ac::MoveOnOff => gate::move_off(h),
        _ => false,
    };
    let Some(mut menu) = PopupMenu::new() else { return };
    for (i, e) in list.iter().enumerate() {
        match *e {
            Some((ac, sid)) => menu.add_string(i as u32 + 1, &lang::tr(sid), checked(ac)),
            None => menu.add_separator(),
        }
    }
    let id = run(Kind::Action, &menu, pt, true);
    drop(menu);
    // Focus back first: Minimize/Lower/Close of the focused window then hand it on as usual.
    done(true);
    match list.get((id as usize).wrapping_sub(1)).copied().flatten() {
        None | Some((Ac::Nothing, _)) => {}
        Some((Ac::OriClick, _)) => ori_click(ctx),
        Some((ac, _)) => {
            if win::is_hung(h) && !gate::hung_ok(ac) {
                return; // menu opened on a frozen window: this item would block the worker on it
            }
            let shift = c.shiftkeys.iter().any(|&k| win::async_key_down(k));
            let ctrl = win::async_key_down(VK_CONTROL as u8) && !win::async_key_down(VK_RMENU as u8);
            action::dispatch(Action::from(ac), chosen(ctx, shift, ctrl));
        }
    }
}

/// Context of an item chosen from the action menu: run as a click (C), so no
/// wheel delta; a menu opened by a keyboard shortcut on the foreground window
/// keeps that source, so Center/MaximizeHV use the window's monitor (mon_pt).
fn chosen(ctx: Ctx, shift: bool, ctrl: bool) -> Ctx {
    let source = if ctx.ignore_pt() { ctx.source } else { Source::Menu };
    Ctx { shift, ctrl, delta: 0, source, ..ctx }
}

/// "Send original click": replays the click that opened the menu at its
/// point. Main thread.
pub fn ori_click(ctx: Ctx) {
    wm::set_cursor_pos(ctx.pt);
    worker::send(worker::Cmd::Click { button: ctx.button, pt: ctx.pt, tick: win::tick() });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn acs(v: &[Option<(Ac, Sid)>]) -> Vec<Option<Ac>> {
        v.iter().map(|e| e.map(|(a, _)| a)).collect()
    }

    #[test]
    fn menu_entries() {
        let all = entries(u32::MAX, true);
        assert_eq!(all.len(), 21);
        assert_eq!(all[0].unwrap().0, Ac::AlwaysOnTop);
        assert_eq!(all[19].unwrap().0, Ac::OriClick);
        assert_eq!(all[20].unwrap().0, Ac::Nothing);
        assert_eq!(entries(u32::MAX, false).len(), 20);
        assert_eq!(acs(&entries(1 | 2 | 16 | 524288, true)), [Some(Ac::AlwaysOnTop), Some(Ac::Borderless), Some(Ac::Roll), Some(Ac::OriClick)]);
        assert_eq!(acs(&entries(1 | 2 | 16 | 524288, false)), [Some(Ac::AlwaysOnTop), Some(Ac::Borderless), Some(Ac::Roll)]);
        assert!(entries(512, true).is_empty());
        assert_eq!(acs(&entries(1 | 512 | 1024, true)), [Some(Ac::AlwaysOnTop), None, Some(Ac::Maximize)]);
        // Two separators in a row and a trailing one collapse.
        assert_eq!(acs(&entries(4096 | 8192 | 65536 | 131072 | 262144, true)), [Some(Ac::Close), None, Some(Ac::MoveOnOff)]);
        // OriClick alone without a hotclick leaves a lone separator: dropped.
        assert!(entries(262144 | 524288, false).is_empty());
    }

    #[test]
    fn chosen_item_context() {
        let conf = std::sync::Arc::new(crate::config::Config::from_ini(&Ini::default()));
        let wheel = Ctx { delta: -120, source: Source::Wheel, ..Ctx::new(Hwnd::NULL, Pt::default(), conf) };
        let c = chosen(wheel, true, false);
        assert_eq!((c.delta, c.source, c.shift, c.ctrl), (0, Source::Menu, true, false));
        let key = Ctx { source: Source::Keyboard { pointed: false }, ..c.clone() };
        assert!(chosen(key, false, true).ignore_pt());
        let pointed = Ctx { source: Source::Keyboard { pointed: true }, ..c };
        assert_eq!(chosen(pointed, false, false).source, Source::Menu);
    }

    #[test]
    fn menu_end_forgets_the_previous_window() {
        PREV.set(Hwnd::from_isize(0x1234));
        done(false);
        assert!(PREV.get().is_null());
    }

    #[test]
    fn accelerators() {
        let d = accel_map(&[], false);
        assert_eq!((d[0], d[25], d[26], d[35]), (b'A', b'Z', b'0', b'9'));
        let n = accel_map(&[], true);
        assert_eq!((n[0], n[9], n[10], n[35]), (b'0', b'9', b'A', b'Z'));
        let u = accel_map(&[0x31, 0x32], false);
        assert_eq!((u[0], u[1], u[2]), (b'1', b'2', b'C'));
    }

    #[test]
    fn conf_defaults_and_values() {
        let d = MenuConf::load(&Ini::default());
        assert_eq!((d.items, d.zoom, d.max_width, d.rc_close, d.numbers), (u32::MAX, 100, 80, true, false));
        assert!(!d.show_empty && !d.show_offscreen && !d.unikey);
        assert_eq!(d.accel, accel_map(&[], false));
        let c = MenuConf::load(&Ini::from_text(
            "[Advanced]\nACMenuItems=524307\nMenuZoom=0\nNumberMenuItems=1\n[Input]\nMenuAccelMap=31 00 5A\nUniKeyHoldMenu=1\n",
        ));
        assert_eq!((c.items, c.zoom, c.unikey), (524307, 100, true));
        assert_eq!(&c.accel[..4], &[0x31, 0, 0x5A, b'3']);
    }

    #[test]
    fn template_has_the_defaults() {
        let t = crate::config::TEMPLATE;
        for k in ["ACMenuItems=-1", "MenuZoom=100", "MaxMenuWidth=80", "RCCloseMItem=1", "UniKeyHoldMenu=0", "MenuAccelMap="] {
            assert!(t.contains(k), "{k}");
        }
        assert_eq!(MenuConf::load(&Ini::from_text(t)), MenuConf::default());
        // MMB=Menu, as in the dni.
        let c = crate::config::Config::from_ini(&Ini::from_text(t));
        assert_eq!(c.input.actions.normal(2, false).ac, Ac::Menu);
    }
}
