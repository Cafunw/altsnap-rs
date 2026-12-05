//! Keyboard and mouse hook logic (port of LowLevelKeyboardProc /
//! LowLevelMouseProc and the input features around them). Runs on the main
//! thread and must return fast: anything that can block on another program
//! goes to the worker thread; the only wait here is the short title-bar hit
//! test (TTBActions).
//!
//! State lives in a `Cell` of a `Copy` struct, so a re-entrant hook call can
//! at worst lose an update, never panic on a borrow.
#![forbid(unsafe_code)]

mod titlebar;

use crate::action::{self, Ac, Action, Ctx, INFO_CLOSE, INFO_MOVE, INFO_RESIZE};
use crate::app::{self, TIMER_GRAB, TIMER_REHOOK};
use crate::buttons::{self, KEY_TRIGGER, ROW_SCROLL};
use crate::config::Config;
use crate::gate::{self, Target};
use crate::geom::{resize_edges, Pt};
use crate::speed::RateGate;
use crate::win::{self, input, overlay, Hwnd, KeyEvent, MouseEvent};
use crate::worker::{self, Cmd, StartInfo, CTRL, LAST_PT, SNAP};
use crate::{actions, feedback, menus, pin, shortcuts, unikey, wheel, zone_ui, zones};
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};
use std::sync::Arc;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    VK_CONTROL, VK_LBUTTON, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_MENU, VK_RBUTTON, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_SCROLL,
    VK_SHIFT, VK_SPACE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_MDIACTIVATE, WM_MOUSEMOVE, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WM_XBUTTONDOWN,
    WM_XBUTTONUP,
};

#[derive(Clone, Copy, Default)]
struct St {
    keyhook: isize,
    mousehook: isize,
    /// Trigger held: hotkey vk, or hotclick button code (row + 2); 0 = none.
    alt: u8,
    /// KeyCombo: the first hotkey pressed.
    alt1: u8,
    /// Send EndSendKey on hotkey release so the app's menu does not open.
    blockaltup: bool,
    shift: bool,
    /// A real Ctrl key is down (not AltGr's fake LCtrl, not a ModKey).
    ctrl: bool,
    /// Ongoing Move/Resize, else Nothing.
    action: Action,
    /// Row of the button that started it, or `KEY_TRIGGER | vk` (GrabWithAlt).
    action_button: usize,
    /// Last action run (C sactiondone): no click is replayed after a real one.
    sactiondone: Action,
    /// Target of the last action and what the gate said about it.
    hwnd: Hwnd,
    mdi: Option<Hwnd>,
    resizable: u8,
    /// Title-bar area of the last press, 0 elsewhere.
    hittest: i32,
    /// Maximized/snapped window: wait for a real drag before moving it.
    drag_wait: bool,
    moved: bool,
    /// A combo moved, resized or closed the window: it stops following the cursor.
    locked: bool,
    /// LongClickMove drag: the app already got its click.
    long_click: bool,
    /// Bit `1 << row`: swallow that button's next release.
    blockmouseup: u32,
    /// Let the next button release through (hotclick on a blacklisted window).
    fwmouseup: bool,
    /// Bit `1 << (row - 5)`: an XXButtons key is down and was simulated.
    xxdown: u16,
    prevpt: Pt,
    clickpt: Pt,
    clicktime: u32,
    clickbutton: usize,
    rate: RateGate,
    wheel_acc: i32,
}

thread_local! {
    static ST: Cell<St> = Cell::new(St::default());
    static CONF: RefCell<Arc<Config>> = RefCell::new(Arc::new(Config::load()));
}

/// ASOnOff soft suspend: the hooks pass everything, shortcuts keep working.
static SUSPENDED: AtomicBool = AtomicBool::new(false);
/// ScrollLockState of the loaded config, for `is_suspended` on any thread.
static SCROLL_LOCK: AtomicU8 = AtomicU8::new(0);

/// KBDLLHOOKSTRUCT scan code bit of the fake LCtrl that AltGr sends.
const SCANCODE_SIMULATED: u32 = 0x200;

/// The current settings. Main thread only (the hooks' thread).
pub(crate) fn conf() -> Arc<Config> {
    CONF.with_borrow(Arc::clone)
}

/// (Re)loads the ini and installs the keyboard hook (and the mouse hook if
/// the settings need it permanently).
pub fn enable() {
    let c = Arc::new(Config::load());
    let app = win::app_window();
    if is_enabled() {
        shortcuts::disable(app); // reload: the bindings may have changed
    }
    SNAP.store(c.auto_snap, Relaxed);
    SUSPENDED.store(false, Relaxed);
    SCROLL_LOCK.store(c.input.scroll_lock_state, Relaxed);
    CONF.set(Arc::clone(&c));
    if !c.act.topmost_indicator {
        pin::destroy_all(); // TopmostIndicator turned off: the pins go, their owners stay topmost
    }
    shortcuts::enable(app, &c);
    zone_ui::reload(&c);
    overlay::configure(c.mv.frame, c.mv.use_cursor != 0);
    // Taken after the calls above: creating windows may run hook callbacks.
    let mut s = ST.get();
    if s.keyhook == 0 {
        s.keyhook = win::hook_keyboard();
    }
    if c.input.keep_mousehook {
        hook_mouse(&mut s, &c);
        win::set_timer(app, TIMER_REHOOK, 5000);
    } else {
        win::kill_timer(app, TIMER_REHOOK);
        if s.alt == 0 && s.action.is_nothing() {
            unhook_mouse_only(&mut s, &c);
        }
    }
    ST.set(s);
}

/// Stops any drag and removes both hooks: zero CPU cost while disabled.
pub fn disable() {
    let mut s = ST.get();
    if s.keyhook == 0 && s.mousehook == 0 {
        return;
    }
    let c = conf();
    let app = win::app_window();
    shortcuts::disable(app);
    pin::destroy_all();
    zone_ui::shutdown();
    menus::close_menus();
    win::kill_timer(app, TIMER_GRAB);
    win::kill_timer(app, TIMER_REHOOK);
    if !s.action.is_nothing() {
        worker::send(Cmd::Finish { cancel: true, shift: s.shift });
    }
    SUSPENDED.store(false, Relaxed);
    unhook_mouse(&mut s, &c);
    CTRL.store(false, Relaxed); // a held Ctrl survives unhook_mouse, St::default() below forgets it
    win::unhook(s.mousehook);
    win::unhook(s.keyhook);
    ST.set(St::default());
}

pub fn is_enabled() -> bool {
    ST.get().keyhook != 0
}

/// ASOnOff or the ScrollLockState rule: the hooks pass everything. Any thread.
pub fn is_suspended() -> bool {
    let sl = SCROLL_LOCK.load(Relaxed);
    SUSPENDED.load(Relaxed) || (sl & 1 != 0 && buttons::scroll_lock_suspends(sl, input::key_toggled(VK_SCROLL as u8)))
}

/// ASOnOff. Main thread. A running drag ends at the next input event.
pub fn toggle_suspend() {
    if is_enabled() {
        SUSPENDED.fetch_xor(true, Relaxed);
        crate::tray::update();
    }
}

/// App-window messages for the hooks (GRAB / REHOOK timers). Main thread.
pub fn on_message(_h: Hwnd, msg: u32, wp: usize, _lp: isize) -> Option<isize> {
    if msg != WM_TIMER {
        return None;
    }
    match wp {
        TIMER_GRAB => grab_timer(),
        TIMER_REHOOK => rehook(),
        _ => return None,
    }
    Some(0)
}

// ------------------------------------------------------------ helpers

fn hook_mouse(s: &mut St, c: &Config) {
    if c.input.keep_mousehook {
        // Check at once that Windows did not drop the permanent hook (lParam 0: no TIMERPROC).
        win::post(win::app_window(), WM_TIMER, TIMER_REHOOK, 0);
        if s.mousehook == 0 {
            s.mousehook = win::hook_mouse();
        }
        return;
    }
    // Windows silently removes a low-level hook that once answered too slowly, and
    // its handle still looks installed (one kept by a pending release): start every
    // hotkey press with a fresh one. Only arm() gets here, never during a drag.
    win::unhook(s.mousehook);
    s.mousehook = win::hook_mouse();
}
fn unhook_mouse_only(s: &mut St, c: &Config) {
    if s.mousehook != 0 && s.blockmouseup == 0 && !c.input.keep_mousehook {
        win::unhook(s.mousehook);
        s.mousehook = 0;
    }
}
fn unhook_mouse(s: &mut St, c: &Config) {
    s.action = Action::NOTHING;
    s.drag_wait = false;
    s.locked = false;
    s.long_click = false;
    s.wheel_acc = 0;
    // A Ctrl / Shift still held stays on: it does not autorepeat after the hotkey went down, so no new press would set it again.
    if !win::async_key_down(VK_CONTROL as u8) {
        s.ctrl = false;
        CTRL.store(false, Relaxed);
    }
    if !c.shiftkeys.iter().any(|&k| win::async_key_down(k)) {
        reset_shift(s, c);
    }
    input::clip_cursor_once(None);
    zones::set_active(false);
    overlay::cursor_hide();
    unhook_mouse_only(s, c);
}

fn send_move(s: &St, pt: Pt) {
    // Snap mode and Shift as they were at this move, not when the worker gets to it.
    worker::send(Cmd::Move { pt, snap: SNAP.load(Relaxed), shift: s.shift });
}

fn reset_shift(s: &mut St, c: &Config) {
    s.shift = false;
    SNAP.store(c.auto_snap, Relaxed);
}

fn toggle_snap() {
    SNAP.store(if SNAP.load(Relaxed) != 0 { 0 } else { 3 }, Relaxed);
}

fn send_end_key(c: &Config) {
    if c.end_send_key != 0 {
        win::send_key_tap(c.end_send_key);
    }
}

/// IsSamePTT: within the double-click rectangle.
fn same_ptt(a: Pt, b: Pt) -> bool {
    let t = win::double_click_size();
    (a.x - b.x).abs() <= t.x && (a.y - b.y).abs() <= t.y
}

fn is_double_click(s: &St, c: &Config, button: usize) -> bool {
    !c.input.piercing_click && s.clickbutton == button && win::tick().wrapping_sub(s.clicktime) <= win::double_click_time()
}

/// A ModKey is held: the B action slots apply.
fn modk(c: &Config) -> bool {
    c.modkeys.iter().any(|&k| win::async_key_down(k))
}

/// Pending-release bit of a button row (wheels have no release).
fn up_bit(row: usize) -> u32 {
    if row < ROW_SCROLL { 1 << row } else { 0 }
}

/// IsCtrlDown: our Ctrl flag, double-checked.
fn ctrl_down(s: &St) -> bool {
    s.ctrl && win::async_key_down(VK_CONTROL as u8)
}

fn alt_is_hotclick(s: &St, c: &Config) -> bool {
    s.alt != 0 && c.input.hotclicks.contains(&s.alt)
}

fn hotkeys_down(c: &Config) -> usize {
    c.hotkeys.iter().filter(|&&k| win::async_key_down(k)).count()
}

/// TotNumberOfKeysDown (only read when MaxKeysNum is set).
fn keys_down() -> u8 {
    buttons::count_keys(&input::keyboard_state())
}

/// IsHotkeyDown: enough hotkeys held (two with KeyCombo), not too many keys.
fn hotkey_down(c: &Config) -> bool {
    let max = c.input.max_keys_num;
    hotkeys_down(c) > usize::from(c.input.key_combo) && (max == 0 || keys_down() <= max)
}

/// NumKeysDown: hotkeys and ModKeys held.
fn num_keys_down(c: &Config) -> usize {
    hotkeys_down(c) + c.modkeys.iter().filter(|&&k| win::async_key_down(k)).count()
}

/// The logical left button is physically down (GetAsyncKeyState reads physical buttons).
fn left_button_down() -> bool {
    win::async_key_down(if win::swap_buttons() { VK_RBUTTON } else { VK_LBUTTON } as u8)
}

fn ctx(s: &St, c: &Arc<Config>, hwnd: Hwnd, pt: Pt, button: usize) -> Ctx {
    Ctx { shift: s.shift, ctrl: ctrl_down(s), button, hittest: s.hittest, ..Ctx::new(hwnd, pt, Arc::clone(c)) }
}

/// AutoFocus / Ctrl: raise and activate the target (SetForegroundWindowL).
fn focus(h: Hwnd, mdi: Option<Hwnd>) {
    worker::run(move || match mdi {
        Some(m) => {
            actions::really_set_foreground(m);
            win::post(m, WM_MDIACTIVATE, h.as_isize() as usize, 0);
        }
        None => actions::really_set_foreground(h),
    });
}

/// The input desktop changed (lock, UAC, Ctrl+Alt+Del): the releases of the
/// drag button and the hotkey happen there and never reach the hooks, so end
/// the drag now instead of letting the window follow the bare cursor. Main thread.
pub fn on_desktop_switch() {
    let c = conf();
    let mut s = ST.get();
    stop(&mut s, &c);
    // A keyboard hook Windows dropped silently (it answered too slowly, e.g. paged
    // out over sleep) would leave AltSnap dead for good: renew it whenever the user
    // comes back through the lock screen. Out of any hook callback here, so no
    // event can reach both hooks; the old one goes only once the new one is in.
    if s.keyhook != 0 {
        let k = win::hook_keyboard();
        if k != 0 {
            win::unhook(s.keyhook);
            s.keyhook = k;
        }
    }
    ST.set(s);
}

/// Suspended: end everything and let input through.
fn stop(s: &mut St, c: &Config) {
    if !s.action.is_nothing() {
        finish(s, c);
    }
    if s.alt != 0 || s.alt1 != 0 {
        s.alt = 0;
        s.alt1 = 0;
        unhook_mouse(s, c);
    }
    // Ctrl / Shift releases skip key_up from here on (suspended, other desktop): forget them now.
    s.ctrl = false;
    CTRL.store(false, Relaxed);
    reset_shift(s, c);
    s.xxdown = 0; // their releases now reach the apps
}

// ------------------------------------------------------------ keyboard

pub fn on_key(ev: KeyEvent) -> bool {
    let c = conf();
    let down = ev.msg == WM_KEYDOWN || ev.msg == WM_SYSKEYDOWN;
    // An XXButtons key may hit a title bar: test before taking the state (it may wait).
    // Only on its first press: key_down swallows the autorepeat without using `hit`.
    let hit = match buttons::xx_row(ev.vk, &c.input.xxbuttons) {
        Some(row) if down && ST.get().xxdown & (1 << (row - 5)) == 0 => titlebar::prehit(&ST.get(), &c, row, win::cursor_pos()),
        _ => 0,
    };
    let mut s = ST.get();
    let block = key(&mut s, &c, ev, hit);
    ST.set(s);
    block
}

fn key(s: &mut St, c: &Arc<Config>, ev: KeyEvent, hit: i32) -> bool {
    if ev.vk == VK_SCROLL as u8 {
        app::post(crate::tray::update); // the icon shows the ScrollLockState suspension
    }
    let up = ev.msg == WM_KEYUP || ev.msg == WM_SYSKEYUP;
    if is_suspended() {
        if up && c.is_hotkey(ev.vk) && s.blockaltup {
            send_end_key(c);
            s.blockaltup = false;
        }
        stop(s, c);
        return false;
    }
    if ev.msg == WM_KEYDOWN || ev.msg == WM_SYSKEYDOWN {
        key_down(s, c, ev, hit)
    } else if up {
        key_up(s, c, ev)
    } else {
        false
    }
}

fn key_down(s: &mut St, c: &Arc<Config>, ev: KeyEvent, hit: i32) -> bool {
    let vk = ev.vk;
    // s.alt can be stale when its release went elsewhere; the key being
    // processed still reads as up here, autorepeat of a held one does not.
    let free = s.alt == 0 || (!alt_is_hotclick(s, c) && !win::async_key_down(s.alt));
    let max = c.input.max_keys_num;
    if free
        && s.action.is_nothing()
        && c.is_hotkey(vk)
        && (!c.input.key_combo || (s.alt1 != 0 && s.alt1 != vk))
        && (max == 0 || keys_down() < max)
    {
        arm(s, c, vk);
    } else if c.input.key_combo && s.alt1 == 0 && s.action.is_nothing() && c.is_hotkey(vk) {
        s.alt1 = vk;
    } else if c.is_shiftkey(vk) {
        if !s.shift && !c.is_modkey(vk) {
            s.shift = true;
            if c.shift_snaps {
                SNAP.store(if c.auto_snap == 3 { 0 } else { 3 }, Relaxed);
            }
            zone_shift(s, c, true);
        }
        // Alt+Shift would switch the keyboard layout while dragging.
        return s.alt != 0 && s.action.is_drag();
    } else if vk == VK_SPACE as u8 && s.action.is_drag() && !same_ptt(s.clickpt, s.prevpt) {
        toggle_snap();
        return true;
    } else if s.alt != 0 && s.action.ac == c.input.actions.grab(modk(c)).ac && buttons::is_killkey(vk, &c.killkeys) {
        // Alt+Tab, Alt+Del, Alt+letter are shortcuts, not a drag.
        hotkey_up(s, c);
    } else if c.input.esc_keys.contains(&vk) {
        reset_shift(s, c);
        s.ctrl = false;
        CTRL.store(false, Relaxed);
        if menus::close_menus() {
            return true;
        }
        if !s.action.is_nothing() || s.alt != 0 {
            let was = !s.action.is_nothing();
            if was {
                worker::send(Cmd::Finish { cancel: true, shift: false });
                // The drag button is still down: its release must not reach the app.
                s.blockmouseup |= up_bit(s.action_button);
            }
            s.alt = 0;
            s.alt1 = 0;
            unhook_mouse(s, c);
            return was;
        }
    } else if !s.ctrl
        && s.alt != vk
        && (vk == VK_LCONTROL as u8 || vk == VK_RCONTROL as u8)
        && (!c.is_hotkey(vk) || !s.action.is_nothing())
        && ev.scan & SCANCODE_SIMULATED == 0
        && !c.is_modkey(vk)
    {
        // Real Ctrl: the worker traps the cursor in its monitor; it also focuses.
        s.ctrl = true;
        CTRL.store(true, Relaxed);
        zones::on_ctrl(s.prevpt);
        if !s.action.is_nothing() {
            focus(s.hwnd, s.mdi);
        }
    } else if s.alt != 0 && (vk == VK_LMENU as u8 || vk == VK_RMENU as u8) && menus::menu_open() {
        return true; // Alt autorepeat would put the open AltSnap menu in menu mode
    } else if let Some(row) = buttons::xx_row(vk, &c.input.xxbuttons).filter(|&r| xx_used(c, r)) {
        let bit = 1 << (row - 5);
        if s.xxdown & bit == 0 {
            s.xxdown |= bit; // autorepeat is swallowed without a new press
            simulate_xbutton(s, c, true, row, hit);
        }
        return true;
    } else {
        return unikey::on_key(&ev, s.alt != 0, c);
    }
    false
}

fn key_up(s: &mut St, c: &Arc<Config>, ev: KeyEvent) -> bool {
    let vk = ev.vk;
    let mut handled = true;
    if c.is_hotkey(vk) {
        hotkey_up(s, c);
    } else if c.is_shiftkey(vk) {
        reset_shift(s, c);
        zone_shift(s, c, false);
        if s.alt != 0 && s.blockaltup && (vk == VK_LSHIFT as u8 || vk == VK_RSHIFT as u8) {
            send_end_key(c);
        }
    } else if s.blockaltup && c.is_modkey(vk) {
        // ModKey released before the hotkey after an action.
        send_end_key(c);
        s.blockaltup = num_keys_down(c) > 1;
    } else if let Some(row) = buttons::xx_row(vk, &c.input.xxbuttons) {
        let bit = 1 << (row - 5);
        if s.xxdown & bit != 0 {
            s.xxdown &= !bit;
            simulate_xbutton(s, c, false, row, 0);
            return true;
        }
        handled = false; // its press reached the app: so does the release
    } else {
        handled = false;
    }
    if vk == VK_LCONTROL as u8 || vk == VK_RCONTROL as u8 {
        input::clip_cursor_once(None);
        s.ctrl = false;
        CTRL.store(false, Relaxed);
        // AltGr is LCtrl+RAlt: releasing Ctrl must not leave an Alt-drag armed.
        if s.action.is_nothing() {
            s.alt = 0;
        }
    }
    !handled && unikey::on_key(&ev, s.alt != 0, c)
}

/// Hotkey down: arm AltSnap; GrabWithAlt acts at once on the window under the cursor.
fn arm(s: &mut St, c: &Arc<Config>, vk: u8) {
    s.alt = vk;
    s.blockaltup = false;
    menus::close_menus();
    if s.shift && !c.shiftkeys.iter().any(|&k| win::async_key_down(k)) {
        reset_shift(s, c); // Shift release went to an elevated window
    }
    hook_mouse(s, c);
    let mk = c.is_modkey(vk) || (c.modkeys.first().is_some_and(|&k| !c.is_hotkey(k)) && modk(c));
    let g = c.input.actions.grab(mk);
    if !g.is_nothing() {
        s.hittest = 0;
        if !init(s, c, win::cursor_pos(), g, KEY_TRIGGER | usize::from(vk)) {
            unhook_mouse(s, c);
        }
    }
}

fn hotkey_up(s: &mut St, c: &Config) {
    if s.blockaltup || !s.action.is_nothing() {
        send_end_key(c);
        // Another hotkey still down: its release must be masked too.
        s.blockaltup = num_keys_down(c) > 1;
    }
    s.alt = 0;
    s.alt1 = 0;
    if !s.action.is_nothing() && c.input.actions.grab_finishes_on_release() {
        finish(s, c); // GrabWithAlt drags end with the hotkey
    }
    if s.action.is_nothing() {
        unhook_mouse(s, c);
    }
}

fn zone_shift(s: &St, c: &Config, down: bool) {
    // Only a Move that already follows the cursor: a nudge before the drag threshold would start it.
    if zones::on_shift(c, down, s.prevpt) && s.action.ac == Ac::Move && s.moved && !s.drag_wait && !s.locked {
        send_move(s, s.prevpt);
    }
}

/// An XXButtons key does something as a button (MBn, MBnT or a hotclick).
fn xx_used(c: &Config, row: usize) -> bool {
    let (mk, a) = (modk(c), &c.input.actions);
    !a.normal(row, mk).is_nothing() || !a.title(row, mk).is_nothing() || c.input.hotclicks.contains(&((row + 2) as u8))
}

/// SimulateXButton: an XXButtons key goes through the mouse logic as button `row`.
fn simulate_xbutton(s: &mut St, c: &Arc<Config>, down: bool, row: usize, hit: i32) {
    let msg = if down { WM_XBUTTONDOWN } else { WM_XBUTTONUP };
    let ev = MouseEvent { msg, pt: win::cursor_pos(), hi: (row - 2) as u16, flags: 0, time: win::tick() };
    mouse(s, c, ev, hit);
}

// ------------------------------------------------------------ mouse

pub fn on_mouse(ev: MouseEvent) -> bool {
    let c = conf();
    let hit = match buttons::decode(ev.msg, ev.hi) {
        Some((row, true)) => titlebar::prehit(&ST.get(), &c, row, ev.pt),
        _ => 0,
    };
    let mut s = ST.get();
    let block = mouse(&mut s, &c, ev, hit);
    ST.set(s);
    block
}

fn mouse(s: &mut St, c: &Arc<Config>, ev: MouseEvent, hit: i32) -> bool {
    let decoded = buttons::decode(ev.msg, ev.hi);
    if is_suspended() {
        // Releases of presses we already swallowed stay swallowed.
        let swallowed = matches!(decoded, Some((row, false)) if take_up_block(s, c, row));
        stop(s, c);
        return swallowed;
    }
    if ev.msg == WM_MOUSEMOVE {
        mouse_move(s, c, ev);
        return false;
    }
    let Some((row, down)) = decoded else { return false };
    if buttons::is_wheel_row(row) {
        return wheel(s, c, ev, row, hit);
    }
    let pt = ev.pt;
    let mk = modk(c);
    let acts = &c.input.actions;
    let action = acts.normal(row, mk);
    if down {
        // A press proves the previous release of this button is gone.
        s.blockmouseup &= !up_bit(row);
        if !s.action.is_nothing() && s.action.ac != acts.grab(mk).ac {
            return combo(s, c, row, action, mk);
        }
        s.hittest = hit;
        if hit != 0 {
            return init(s, c, pt, acts.title(row, mk), row);
        }
    }

    // Hotclicks: a held button that arms AltSnap like the hotkey.
    let bt = (row + 2) as u8;
    if c.input.hotclicks.contains(&bt) {
        if down && s.alt == 0 {
            s.alt = bt;
            if action.is_nothing() {
                s.sactiondone = Action::NOTHING;
                s.clickpt = pt;
            }
            if init(s, c, pt, action, row) {
                if !action.is_nothing() {
                    s.alt = 0;
                }
                return true;
            }
            // Blacklisted window: the press and its release go through.
            s.alt = 0;
            s.fwmouseup = true;
            return false;
        }
        if !down && s.alt == bt {
            s.alt = 0;
            // A hotclick that did nothing is replayed (MB4 still means Back).
            if !(action.is_nothing() && (c.input.ablock_hotclick || !s.sactiondone.is_nothing())) {
                worker::send(Cmd::Click { button: row, pt, tick: win::tick() });
            }
            return true;
        }
    }

    if !down {
        if s.fwmouseup {
            s.fwmouseup = false;
            return false;
        }
        if take_up_block(s, c, row) {
            return true;
        }
    }

    if c.input.long_click_move && s.action.is_nothing() && s.alt == 0 {
        let app = win::app_window();
        if ev.msg == WM_LBUTTONDOWN {
            s.clickpt = pt;
            let d = c.input.long_click_delay;
            win::set_timer(app, TIMER_GRAB, if d == 0 { win::double_click_time() } else { d });
        } else {
            win::kill_timer(app, TIMER_GRAB);
            return false;
        }
    }

    if down {
        if action.is_nothing() || s.alt == 0 {
            return false;
        }
        // The hotkey release may have been eaten by another program.
        if s.action.is_nothing() && !alt_is_hotclick(s, c) && !hotkey_down(c) {
            s.alt = 0;
            unhook_mouse(s, c);
            return false;
        }
        return init(s, c, pt, action, row);
    }
    button_up(s, c, row, pt, action, mk)
}

fn mouse_move(s: &mut St, c: &Config, ev: MouseEvent) {
    if ev.pt == s.prevpt {
        return;
    }
    if s.drag_wait {
        let t = c.drag_out_threshold;
        if (ev.pt.x - s.prevpt.x).abs() <= t && (ev.pt.y - s.prevpt.y).abs() <= t {
            return;
        }
        s.drag_wait = false;
        s.moved = true;
        if !s.locked {
            send_move(s, s.prevpt);
        }
    }
    s.prevpt = ev.pt;
    if !same_ptt(ev.pt, s.clickpt) {
        s.clicktime = 0;
    }
    if s.action.is_drag() {
        overlay::cursor_follow(ev.pt);
        LAST_PT.store(ev.pt.pack(), Relaxed);
        if !s.locked {
            s.moved = true;
            let rate = if s.action.ac == Ac::Move { c.mv.move_rate } else { c.mv.resize_rate };
            if s.rate.pass(ev.time, c.mv.rez_timer, rate) {
                send_move(s, ev.pt);
            }
        }
    }
}

/// A swallowed press's release: swallow it too.
fn take_up_block(s: &mut St, c: &Config, row: usize) -> bool {
    let bit = up_bit(row);
    if s.blockmouseup & bit == 0 {
        return false;
    }
    s.blockmouseup &= !bit;
    if s.blockmouseup == 0 && s.action.is_nothing() && s.alt == 0 {
        unhook_mouse_only(s, c);
    }
    true
}

/// Release of a button while a drag runs.
fn button_up(s: &mut St, c: &Arc<Config>, row: usize, pt: Pt, action: Action, mk: bool) -> bool {
    if s.action.is_nothing() {
        return false;
    }
    let same = !action.is_nothing() && (s.action.ac == action.ac || (s.action.ac == Ac::Move && action.ac == Ac::Resize));
    if same
        && !s.moved
        && matches!(s.sactiondone.ac, Ac::Nothing | Ac::Move | Ac::Resize)
        && !ctrl_down(s)
        && same_ptt(pt, s.clickpt)
        && !is_double_click(s, c, row)
    {
        // Alt+click without a drag, held longer than a double-click: MoveUp /
        // ResizeUp, else the click goes to the window.
        let long_click = s.long_click;
        finish(s, c);
        let u = c.input.actions.up_action(action, mk, s.hittest != 0);
        if u.is_click() {
            s.sactiondone = u;
            action::dispatch(u, ctx(s, c, s.hwnd, pt, row));
        } else if !long_click {
            worker::send(Cmd::Click { button: row, pt, tick: win::tick() });
        }
        return true;
    }
    // The drag button's release always ends the drag, even if it maps to Nothing now.
    if !action.is_nothing() || row == s.action_button {
        finish(s, c);
        return true;
    }
    false
}

/// Another button pressed during a drag (DoComboActions). Always swallowed.
fn combo(s: &mut St, c: &Arc<Config>, row: usize, action: Action, mk: bool) -> bool {
    s.blockmouseup |= up_bit(row);
    if row == s.action_button {
        // The drag button again: its release was lost (UAC, Ctrl+Alt+Del).
        // GetAsyncKeyState cannot tell, it never sees a press we blocked.
        finish(s, c);
        return true;
    }
    let a = c.input.actions.while_dragging(row, s.action, mk);
    if a.info() & (INFO_MOVE | INFO_RESIZE | INFO_CLOSE) != 0 {
        lock(s);
    }
    if !a.is_nothing() {
        s.sactiondone = a;
        action::dispatch(a, ctx(s, c, s.hwnd, s.prevpt, row));
    } else if c.input.mm_maximize & 1 != 0 && s.action.ac == Ac::Move && action.ac == Ac::Resize {
        // Move + Resize buttons: maximize at the cursor (restore if not moved).
        s.moved = true;
        s.drag_wait = false;
        worker::send(Cmd::MaxCombo { pt: s.prevpt });
        if alt_is_hotclick(s, c) && !win::is_zoomed(s.hwnd) && s.resizable & 1 != 0 {
            // C ends a hotclick drag here; its button's release stays ours.
            s.blockmouseup |= up_bit(s.action_button);
            finish(s, c);
        }
    } else if row == 4 {
        toggle_snap(); // MB5
    } else if s.action.ac == Ac::Move && zones::toggle(c) && !s.locked && !s.drag_wait {
        send_move(s, s.prevpt); // C ActionToggleSnapToZoneMode: Move drags only
    }
    true
}

/// LockMovement: the window stops following the cursor until the drag ends.
fn lock(s: &mut St) {
    s.moved = true;
    s.drag_wait = false;
    if !s.locked {
        s.locked = true;
        worker::send(Cmd::Lock);
    }
}

/// Wheel event: pick the slot (combo, title bar, plain) and hand it to the wheel group.
fn wheel(s: &mut St, c: &Arc<Config>, ev: MouseEvent, row: usize, hit: i32) -> bool {
    let mk = modk(c);
    let acts = &c.input.actions;
    let busy = !s.action.is_nothing() && s.action.ac != acts.grab(mk).ac;
    let action = if busy {
        // During a drag the wheel is always swallowed.
        let a = acts.while_dragging(row, s.action, mk);
        if a.info() & (INFO_MOVE | INFO_RESIZE | INFO_CLOSE) != 0 {
            lock(s);
        }
        if a.is_nothing() {
            return true;
        }
        a
    } else {
        s.hittest = hit;
        if hit != 0 {
            acts.title(row, mk)
        } else {
            if c.input.long_click_move && s.alt == 0 && s.action.is_nothing() {
                win::kill_timer(win::app_window(), TIMER_GRAB);
            }
            let a = acts.normal(row, mk);
            if a.is_nothing() || s.alt == 0 {
                return false;
            }
            if s.action.is_nothing() && !alt_is_hotclick(s, c) && !hotkey_down(c) {
                s.alt = 0;
                unhook_mouse(s, c);
                return false;
            }
            a
        }
    };
    let i = wheel::WheelIn {
        action,
        msg: ev.msg,
        delta: ev.hi as i16,
        pt: ev.pt,
        alt: s.alt != 0,
        shift: s.shift,
        ctrl: ctrl_down(s),
        hittest: if busy { 0 } else { s.hittest },
        drag: busy.then_some(s.hwnd),
    };
    let o = wheel::on_wheel(c, &i, &mut s.wheel_acc);
    if o.lock {
        lock(s);
    }
    if o.acted {
        s.sactiondone = action;
    }
    s.blockaltup |= o.blockaltup;
    o.block || busy
}

/// init_movement_and_actions: true when the press is ours (blocked).
/// `button` is a row, or `KEY_TRIGGER | vk` for GrabWithAlt.
fn init(s: &mut St, c: &Arc<Config>, pt: Pt, action: Action, button: usize) -> bool {
    s.prevpt = pt;
    overlay::cursor_hide(); // WindowFromPoint would find it instead of the target
    // A refused click goes to the app untouched, release and Alt-up included
    // (also an Alt+click on an open AltSnap menu, class #32768: it picks the item).
    let Some(t) = gate::target_for(pt, c, s.hittest, false, gate::hung_ok(action.ac)) else { return false };
    menus::close_menus();
    if action.is_nothing() {
        return true; // probe: a hotclick without its own action
    }
    // Every action, not only drags: releasing Alt must not open the menu bar.
    s.blockaltup = s.alt != 0;
    (s.hwnd, s.mdi, s.resizable) = (t.hwnd, t.mdi_client, t.resizable);
    if action.is_drag() {
        s.sactiondone = action;
        if gate::move_off(t.hwnd) {
            return false;
        }
        if c.auto_focus || ctrl_down(s) {
            focus(t.hwnd, t.mdi_client);
        }
        if c.input.drag_sends_alt_ctrl && !win::async_key_down(VK_MENU as u8) && !win::async_key_down(VK_SHIFT as u8) {
            worker::run(input::send_alt_ctrl); // closes context menus
        }
        if action.ac == Ac::Resize && t.resizable & 1 == 0 {
            return false;
        }
        if is_double_click(s, c, button) {
            double_click(s, c, &t, pt, action, button);
            return true;
        }
        start_drag(s, c, &t, pt, action, button);
    } else {
        s.sactiondone = action;
        action::dispatch(action, ctx(s, c, t.hwnd, pt, button));
        if action.ac == Ac::Restore && s.hittest == buttons::HTCAPTION && button == 0 {
            return false; // the caption keeps the press, so it can still be dragged
        }
        s.blockmouseup |= up_bit(button);
    }
    s.clicktime = win::tick();
    s.clickpt = pt;
    s.clickbutton = button;
    true
}

/// Double-click with a Move / Resize button: its M / R action, else the defaults.
fn double_click(s: &mut St, c: &Arc<Config>, t: &Target, pt: Pt, action: Action, button: usize) {
    let a = c.input.actions.while_dragging(button, action, modk(c));
    let cx = ctx(s, c, t.hwnd, pt, button);
    let run = if a.is_click() {
        s.sactiondone = a;
        a
    } else if action.ac == Ac::Resize {
        // SnapToCorner; AeroTopMaximizes&2 swaps it with the extend form.
        Action::from(if c.aero_top_maximizes & 2 != 0 { Ac::ExtendSnap } else { Ac::SideSnap })
    } else if s.shift {
        Action::from(Ac::Roll)
    } else if cx.ctrl {
        Action::from(Ac::Minimize)
    } else if t.resizable & 1 != 0 {
        Action::from(Ac::Maximize)
    } else {
        Action::NOTHING
    };
    action::dispatch(run, cx);
    s.action = Action::NOTHING;
    s.clicktime = 0;
    // Block the release, it could open a context menu.
    s.blockmouseup |= up_bit(button);
}

fn start_drag(s: &mut St, c: &Arc<Config>, t: &Target, pt: Pt, mut action: Action, button: usize) {
    let mut edges = None;
    if action.ac == Ac::Resize {
        let (rx, ry, off, to_move) = resize_edges(&t.wnd, pt, c.center_fraction, c.sides_fraction, c.resize_center);
        if to_move {
            action = Action::MOVE; // ResizeCenter=2 in the middle
        } else {
            edges = Some((rx, ry, off));
        }
        s.drag_wait = c.drag_threshold >= 3;
    } else {
        s.drag_wait = c.input.mm_maximize & 2 == 0
            && (c.drag_threshold >= 2 || (c.drag_threshold == 1 && worker::is_any_snapped_for(t.hwnd, c.smart_aero)));
    }
    s.action = action;
    s.action_button = button;
    s.moved = false;
    s.locked = false;
    s.long_click = false;
    s.rate = RateGate::default();
    LAST_PT.store(pt.pack(), Relaxed); // the speed meter must not see the previous drag's point
    zones::on_drag_start(c, pt, s.shift);
    let info = StartInfo {
        resizable: t.resizable,
        ssizemove: t.names.listed(&c.mv.ssizemove),
        fullscreen: t.fullscreen,
        maximized: t.maximized,
        mdi_client: t.mdi_client,
        edges,
    };
    worker::send(Cmd::Start { hwnd: t.hwnd, pt, action, conf: Arc::clone(c), info });
    if let Some(shape) = feedback::cursor_shape(c.mv.use_cursor, action, edges) {
        overlay::cursor_show(pt, shape);
    }
    if action.ac == Ac::Move && c.input.mm_maximize & 2 != 0 {
        // MMMaximize&2: a simple Alt+click already restores a maximized window.
        s.moved = true;
        send_move(s, pt);
    }
}

fn finish(s: &mut St, c: &Config) {
    if s.rate.pending() && !s.locked {
        send_move(s, s.prevpt);
    }
    worker::send(Cmd::Finish { cancel: false, shift: s.shift });
    overlay::cursor_hide();
    s.action = Action::NOTHING;
    s.drag_wait = false;
    s.locked = false;
    s.long_click = false;
    SNAP.store(c.auto_snap, Relaxed);
    if s.alt == 0 {
        unhook_mouse(s, c);
    }
}

// ------------------------------------------------------------ timers

/// LongClickMove: LMB held still for the delay. The hit test may wait on the
/// app, so it runs on the worker; the drag starts back on this thread.
fn grab_timer() {
    win::kill_timer(win::app_window(), TIMER_GRAB);
    let s = ST.get();
    let pt = win::cursor_pos();
    if !s.action.is_nothing() || s.alt != 0 || is_suspended() || !same_ptt(pt, s.clickpt) || !left_button_down() {
        return;
    }
    let c = conf();
    worker::run(move || {
        let w = win::window_from_point(pt);
        if !w.is_null() && !buttons::is_long_clickable(titlebar::hit_test_bl(&c, w, pt)) {
            app::post(move || long_click(pt));
        }
    });
}

fn long_click(pt: Pt) {
    let c = conf();
    let mut s = ST.get();
    if s.mousehook == 0 || !s.action.is_nothing() || s.alt != 0 || is_suspended() || !left_button_down() || !same_ptt(win::cursor_pos(), pt) {
        return; // disabled, busy or released meanwhile
    }
    if gate::target(pt, &c, 0, false).is_some_and(|t| !gate::move_off(t.hwnd)) {
        s.hittest = 0;
        s.clicktime = 0; // never a double-click
        // The app gets its release now; ours becomes the drag's.
        input::send_button_up(0);
        s.long_click = init(&mut s, &c, pt, Action::MOVE, 0);
    }
    ST.set(s);
}

/// Windows silently removes a low-level hook that once took too long
/// (LowLevelHooksTimeout, after sleep or lock): put the permanent one back.
fn rehook() {
    let mut s = ST.get();
    if s.mousehook != 0 && win::cursor_pos() != s.prevpt {
        win::unhook(s.mousehook);
        s.mousehook = win::hook_mouse();
    }
    ST.set(s);
}
