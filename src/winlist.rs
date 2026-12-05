//! Window lists (alt-tab-able, stacked and topmost windows) and the
//! owner-drawn window-list menus (StackList, StackList2, AltTabList,
//! AltTabFullList, pin right-click; C TrackMenuOfWindows). The enumerations
//! are shared with S1 (AltTab / NPStacked cycling). Lists are built on the
//! worker (WM_GETICON can wait on a hung window) and shown on the main thread.
#![forbid(unsafe_code)]

use crate::action::{Ac, Action, Ctx, Source};
use crate::config::Config;
use crate::gate::Names;
use crate::geom::{Pt, Rect};
use crate::menus::{self, Kind};
use crate::win::menu::{self as wm, Font, PopupMenu};
use crate::win::{self, Hwnd, Prop};
use crate::{actions, app, hooks, mdi, pin, worker};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use windows_sys::Win32::Graphics::Gdi::{COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_MENU, COLOR_MENUTEXT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_SHIFT;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    MNC_CLOSE, MNC_EXECUTE, SC_CLOSE, SC_MINIMIZE, SC_RESTORE, SM_CXFIXEDFRAME, SM_CXSMICON, SM_CYFIXEDFRAME, SM_CYSMICON, SW_RESTORE, WM_DRAWITEM,
    WM_MBUTTONUP, WM_MDIACTIVATE, WM_MEASUREITEM, WM_MENUCHAR, WM_MENURBUTTONUP, WS_CAPTION, WS_EX_APPWINDOW, WS_EX_MDICHILD, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

/// Most entries a list menu shows (36 accelerators).
const MAX_ITEMS: usize = 36;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListKind {
    /// Windows stacked under the cursor with ctx.hwnd (`laser`: any window under the cursor).
    Stacked { laser: bool },
    /// Alt-tab-able windows of one monitor, or of all monitors. Monitor and
    /// minimized windows follow C: `Source::Wheel` = the monitor at ctx.pt,
    /// no minimized windows (ActionAltTab); other sources = ctx.hwnd's monitor,
    /// minimized ones included (TrackMenuOfWindows with TRK_LASERMODE).
    AltTab { all_monitors: bool },
    /// Alt-tab-able topmost windows (pin right-click).
    Topmost,
}

/// IsAltTabAble (hooks.c:3047): visible, activatable, titled (unless
/// MenuShowEmptyLabelWin), not Bottommost. Any thread, message-free.
pub fn alt_tab_able(h: Hwnd, c: &Config) -> bool {
    if !win::is_visible(h) {
        return false;
    }
    let ex = win::exstyle(h);
    if ex & WS_EX_NOACTIVATE != 0 {
        return false;
    }
    let app_like = ex & WS_EX_TOOLWINDOW == 0
        || win::style(h) & WS_CAPTION == WS_CAPTION
        || ex & WS_EX_APPWINDOW != 0
        || win::prop_get(h, Prop::Style) != 0; // made borderless by us
    if !app_like {
        return false;
    }
    let names = Names::of(h);
    (c.menus.show_empty || !names.title.is_empty()) && !names.listed(&c.bottommost)
}

/// RectInRectT: `w` inside `big` with tolerance `t`.
fn in_t(big: &Rect, w: &Rect, t: i32) -> bool {
    w.left + t >= big.left && w.top + t >= big.top && w.right <= big.right + t && w.bottom <= big.bottom + t
}
/// StackedRectsT: one rect holds the other, with tolerance `t`.
fn stacked(a: &Rect, b: &Rect, t: i32) -> bool {
    in_t(a, b, t) || in_t(b, a, t)
}
fn inflate(r: Rect, d: i32) -> Rect {
    Rect::new(r.left - d, r.top - d, r.right + d, r.bottom + d)
}

/// Appends the windows of `kind` to `out`, top of the Z-order first. Worker thread.
pub fn collect(kind: ListKind, ctx: &Ctx, out: &mut Vec<Hwnd>) {
    collect_in(kind, ctx, None, out);
}

/// `collect` among the documents of MDI `client` (direct children) when it
/// is Some, as C TrackMenuOfWindows; the topmost list stays top-level.
fn collect_in(kind: ListKind, ctx: &Ctx, client: Option<Hwnd>, out: &mut Vec<Hwnd>) {
    let c = &*ctx.conf;
    let each = |f: &mut dyn FnMut(Hwnd)| match client {
        Some(client) => mdi::Mdi { client, ..Default::default() }.children(f),
        None => win::enum_windows(|w| {
            f(w);
            true
        }),
    };
    match kind {
        // EnumStackedWindowsProc (hooks.c:3110).
        ListKind::Stacked { laser } => {
            let Some(refrc) = worker::gap_rect(ctx.hwnd, c.snap_gap) else { return };
            let t = c.snap_threshold;
            let ignore_pt = ctx.ignore_pt();
            each(&mut |w| {
                if alt_tab_able(w, c) && !win::is_iconic(w) {
                    if let Some(rc) = worker::gap_rect(w, c.snap_gap) {
                        if (laser || stacked(&refrc, &rc, t / 2)) && (ignore_pt || inflate(rc, t).contains(ctx.pt)) {
                            out.push(w);
                        }
                    }
                }
            });
        }
        // EnumAltTabWindows / EnumAllAltTabWindows (hooks.c:3068-3091).
        ListKind::AltTab { all_monitors } => {
            let wheel = ctx.source == Source::Wheel;
            let with_min = !wheel;
            let origin = if wheel { win::monitor_at(ctx.pt).handle } else { wm::monitor_of_window(ctx.hwnd, true) };
            let off = c.menus.show_offscreen;
            each(&mut |w| {
                let shown = !win::is_iconic(w) || (with_min && win::exstyle(w) & WS_EX_TOOLWINDOW == 0);
                if shown && alt_tab_able(w, c) {
                    let on_screen = if all_monitors { off || wm::monitor_of_window(w, false) != 0 } else { wm::monitor_of_window(w, off) == origin };
                    if on_screen {
                        out.push(w);
                    }
                }
            });
        }
        // EnumTopMostWindows (hooks.c:3093).
        ListKind::Topmost => win::enum_windows(|w| {
            if win::exstyle(w) & WS_EX_TOPMOST != 0 && alt_tab_able(w, c) {
                out.push(w);
            }
            true
        }),
    }
}

/// StackList / StackList2 / AltTabList / AltTabFullList: builds the list on
/// the worker, then shows the menu on the main thread. Any thread.
pub fn track(a: Action, ctx: Ctx) {
    let s = ctx.shift;
    let (kind, to_monitor) = match a.ac {
        Ac::StackList => (ListKind::Stacked { laser: s }, false),
        Ac::StackList2 => (ListKind::Stacked { laser: !s }, false),
        Ac::AltTabList => (ListKind::AltTab { all_monitors: s }, true),
        Ac::AltTabFullList => (ListKind::AltTab { all_monitors: !s }, true),
        _ => return,
    };
    let gen = menus::generation();
    // On a wheel slot it is still a list menu (C TrackMenuOfWindows: minimized windows,
    // the target's monitor); the wheel rules of `collect` are ActionAltTab's.
    let ctx = if ctx.source == Source::Wheel { Ctx { source: Source::Mouse, ..ctx } } else { ctx };
    worker::run(move || build(kind, ctx, to_monitor, gen));
}

/// Menu of topmost windows at `pt` (pin right-click). Main thread.
pub fn track_topmost(pt: Pt) {
    let ctx = Ctx::new(Hwnd::NULL, pt, hooks::conf());
    let gen = menus::generation();
    worker::run(move || build(ListKind::Topmost, ctx, false, gen));
}

/// One list entry, built on the worker.
struct Item {
    hwnd: Hwnd,
    label: String,
    icon: isize,
}

/// `&X - title`, the title cut to `max_width` chars (0 = no limit); no
/// accelerator part for a 0 key (C wrote a lone "&" there). A '&' of the
/// title is doubled: DrawText would underline the next char instead.
fn label(accel: u8, title: &str, max_width: u8) -> String {
    let n = if max_width == 0 { usize::MAX } else { usize::from(max_width) };
    let title = title.chars().take(n).collect::<String>().replace('&', "&&");
    if accel == 0 { title } else { format!("&{} - {}", accel as char, title) }
}

/// Worker: enumerate, read titles and icons, then queue the menu.
fn build(kind: ListKind, ctx: Ctx, to_monitor: bool, gen: u32) {
    if menus::generation() != gen {
        return;
    }
    let mut hwnds = Vec::new();
    // An MDI document (gate::target with MDI=1) lists its sibling documents.
    let client = (win::exstyle(ctx.hwnd) & WS_EX_MDICHILD != 0).then(|| win::parent(ctx.hwnd));
    collect_in(kind, &ctx, client, &mut hwnds);
    hwnds.truncate(MAX_ITEMS);
    if hwnds.is_empty() {
        return;
    }
    let m = &ctx.conf.menus;
    let items: Vec<Item> =
        hwnds.iter().zip(m.accel).map(|(&h, k)| Item { hwnd: h, label: label(k, &win::window_text(h), m.max_width), icon: wm::window_icon(h) }).collect();
    let origin = wm::monitor_of_window(ctx.hwnd, true);
    app::post(move || show(items, ctx.conf, origin, to_monitor, client, gen));
}

/// The open list menu; owner-draw messages read it.
struct ListMenu {
    menu: PopupMenu,
    items: Vec<Item>,
    font: Font,
    dpi: u32,
    conf: Arc<Config>,
}

thread_local! {
    static LIST: RefCell<Option<Rc<ListMenu>>> = const { RefCell::new(None) };
}

/// Main thread: the menu itself. A choice restores, raises and focuses the
/// window (AltTab lists also bring it to the cursor's monitor); a document of
/// MDI `client` is activated inside its frame.
fn show(items: Vec<Item>, conf: Arc<Config>, origin: isize, to_monitor: bool, client: Option<Hwnd>, gen: u32) {
    if menus::generation() != gen {
        return; // closed (hotkey, other action, disable) while it was being built
    }
    if menus::menu_open() {
        menus::later(move || show(items, conf, origin, to_monitor, client, gen));
        return;
    }
    let pt = win::cursor_pos();
    let dpi = wm::dpi_at(pt) * conf.menus.zoom / 100;
    let (Some(font), Some(mut menu)) = (wm::menu_font(dpi), PopupMenu::new()) else { return };
    for (i, it) in items.iter().enumerate() {
        if !menu.add_owner_draw(i as u32 + 1, &it.label) {
            return;
        }
    }
    let lm = Rc::new(ListMenu { menu, items, font, dpi, conf });
    LIST.set(Some(Rc::clone(&lm)));
    let id = menus::run(Kind::List, &lm.menu, pt, true);
    LIST.set(None);
    let chosen = (id as usize).checked_sub(1).and_then(|i| lm.items.get(i)).map(|it| it.hwnd);
    menus::done(chosen.is_none());
    let Some(w) = chosen else { return };
    let conf = Arc::clone(&lm.conf);
    worker::run(move || {
        // A hung window would block the worker: only the posted restore (as C).
        if !win::wm::responds(w, win::wm::ALIVE_MS) {
            if win::is_iconic(w) {
                win::sys_command(w, SC_RESTORE);
            }
            return;
        }
        // Synchronous restore: the monitor test below needs the restored rect
        // (C posted SC_RESTORE and read the minimized one).
        if win::is_iconic(w) {
            win::show_window(w, SW_RESTORE);
        }
        if let Some(m) = client {
            // C SetForegroundWindowL; no monitor move, a document stays in its frame.
            actions::really_set_foreground(m);
            win::post(m, WM_MDIACTIVATE, w.as_isize() as usize, 0);
            return;
        }
        actions::really_set_foreground(w);
        if to_monitor {
            // MoveToCurrentMonitorIfNeeded: centre off the clicked window's monitor.
            if let Some(r) = win::window_rect(w) {
                let centre = Pt { x: r.left + r.w() / 2, y: r.top + r.h() / 2 };
                if wm::monitor_at_point(centre) != origin {
                    actions::center(w, win::cursor_pos(), &conf, false, false, true);
                }
            }
        }
    });
}

/// Item size: text + small icon + 4 margins wide, the taller of text and
/// icon + a margin high (MeasureMenuItem).
fn item_size(m: Metrics, text: (i32, i32)) -> (u32, u32) {
    ((text.0 + m.iw + 4 * m.xm).max(0) as u32, (text.1.max(m.ih) + m.ym).max(0) as u32)
}

#[derive(Clone, Copy)]
struct Metrics {
    xm: i32,
    ym: i32,
    iw: i32,
    ih: i32,
}
fn metrics(dpi: u32) -> Metrics {
    let m = |i| win::metric(i, dpi);
    Metrics { xm: m(SM_CXFIXEDFRAME), ym: m(SM_CYFIXEDFRAME), iw: m(SM_CXSMICON), ih: m(SM_CYSMICON) }
}

/// Owner messages while a list menu is open (main thread, inside its modal loop).
pub(crate) fn on_message(owner: Hwnd, msg: u32, wp: usize, lp: isize) -> Option<isize> {
    let lm = LIST.with_borrow(|l| l.clone())?;
    let n = lm.items.len();
    let rc_close = lm.conf.menus.rc_close;
    match msg {
        WM_MEASUREITEM => {
            let m = metrics(lm.dpi);
            wm::on_measure_item(lp, &lm.menu, owner, &lm.font, |_, text| item_size(m, text)).then_some(1)
        }
        WM_DRAWITEM => wm::on_draw_item(lp, &lm.menu, |d| draw(&lm, d)).then_some(1),
        WM_MENUCHAR => {
            let ch = wp as u16;
            if ch == 0x1B {
                return Some((MNC_CLOSE << 16) as isize);
            }
            let vk = wm::vk_key_scan(ch);
            let i = lm.conf.menus.accel.iter().position(|&k| k == vk).filter(|&i| i < n)?; // C accepted i == n
            if win::key_state(VK_SHIFT as u8) & 0x8000 != 0 && !lm.conf.menus.numbers && rc_close {
                close_item(&lm, i);
                return Some(0); // MNC_IGNORE: the menu stays open
            }
            Some((MNC_EXECUTE << 16 | i as u32) as isize)
        }
        // wp = position of the item under the cursor.
        WM_MENURBUTTONUP => {
            if rc_close && wp < n && win::is_window(lm.items[wp].hwnd) {
                win::sys_command(lm.items[wp].hwnd, SC_MINIMIZE);
            }
            Some(0)
        }
        WM_MBUTTONUP => {
            if let Some(i) = lm.menu.item_at(win::message_pos()).filter(|&i| rc_close && i < n) {
                close_item(&lm, i);
            }
            Some(0)
        }
        _ => None,
    }
}

/// Middle-click / Shift+accelerator: close that window and gray its entry.
fn close_item(lm: &ListMenu, i: usize) {
    let w = lm.items[i].hwnd;
    if !win::is_window(w) {
        return;
    }
    if win::exstyle(w) & WS_EX_TOPMOST != 0 {
        pin::destroy_for(w);
    }
    win::sys_command(w, SC_CLOSE);
    lm.menu.gray(i);
}

/// DrawMenuItem (hooks.c:5906): icon (hand when grayed, a bar under it when
/// minimized), then the label.
fn draw(lm: &ListMenu, d: &wm::DrawItem) {
    let m = metrics(lm.dpi);
    let (bg, mut fg) = if d.selected { (COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT) } else { (COLOR_MENU, COLOR_MENUTEXT) };
    if d.grayed {
        fg = COLOR_GRAYTEXT;
    }
    d.background(bg, fg);
    let it = &lm.items[d.pos];
    let r = d.rect;
    let iy = r.top + (r.h() - m.ih) / 2;
    d.icon(if d.grayed { wm::hand_icon() } else { it.icon }, r.left + m.xm, iy, m.iw, m.ih);
    if win::is_iconic(it.hwnd) {
        d.hline(r.left + m.xm, r.left + m.xm + m.iw, iy + m.ih - 1, m.ih / 5, fg);
    }
    let (_, th) = d.text_size(&lm.font);
    d.text(&lm.font, Rect::new(r.left + m.iw + 3 * m.xm, r.top + (r.h() - th) / 2, r.right, r.bottom));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stacked_tolerance() {
        let big = Rect::new(0, 0, 100, 100);
        assert!(stacked(&big, &Rect::new(10, 10, 90, 90), 0));
        assert!(stacked(&Rect::new(10, 10, 90, 90), &big, 0)); // either way round
        assert!(stacked(&big, &Rect::new(-5, 0, 105, 100), 5));
        assert!(!stacked(&big, &Rect::new(-6, 0, 50, 50), 5));
        assert!(!stacked(&big, &Rect::new(50, 50, 150, 150), 10));
        assert!(inflate(Rect::new(0, 0, 10, 10), 3).contains(Pt { x: -3, y: 12 }));
    }

    #[test]
    fn labels() {
        assert_eq!(label(b'A', "Notepad", 80), "&A - Notepad");
        assert_eq!(label(b'0', "abcdef", 3), "&0 - abc");
        assert_eq!(label(b'B', "çğüşöı", 2), "&B - çğ"); // chars, never half a code point
        assert_eq!(label(0, "x", 0), "x");
        assert_eq!(label(b'C', "Q&A", 80), "&C - Q&&A"); // a literal '&', not a mnemonic
        assert_eq!(label(b'D', "a&b", 2), "&D - a&&");
        assert_eq!(label(b'Z', &"y".repeat(300), 0).len(), 305);
    }

    #[test]
    fn item_sizes() {
        let m = Metrics { xm: 3, ym: 3, iw: 16, ih: 16 };
        assert_eq!(item_size(m, (100, 15)), (128, 19));
        assert_eq!(item_size(m, (100, 20)), (128, 23));
    }
}
