# altsnap-rs interface contract (wave 1a)

This file fixes who owns which file, the shared types, every cross-module
function (exact signature + thread), the config split, the message / timer /
prop / class registries and the threading rules. Every call point listed here
already exists in the crate as a compiling stub marked `STUB(<group>)`, so the
groups can work in parallel without touching each other's files.

Waves: **F** (this step) -> **S3** (hooks) -> **S4** (worker) -> wave 2 in
parallel: **S1** wheel, **S2a** actions, **S2b** menus, **S5** zones,
**S6** shortcuts, **S7a** app shell, **S7b** settings GUI.

## 1. Ownership

| Group | Files (may edit only these) |
|---|---|
| F | `src/win/mod.rs`, `src/action.rs`, `src/config.rs`, `src/app.rs`, `src/gate.rs`, `src/lang.rs` (API), `src/lang_en.rs`, `src/geom.rs`, `src/blacklist.rs`, `Cargo.toml`, `CONTRACT.md` |
| S3 | `src/hooks.rs`, `src/hooks/*.rs`, `src/buttons.rs`, `src/corner.rs`, `src/win/input.rs` |
| S4 | `src/worker.rs`, `src/movecfg.rs`, `src/mdi.rs`, `src/speed.rs`, `src/smart.rs`, `src/sticky.rs`, `src/feedback.rs`, `src/movetrans.rs`, `src/win/wm.rs`, `src/win/overlay.rs` |
| S1 | `src/wheel.rs`, `src/wheel_act.rs`, `src/wheel_math.rs`, `src/win/wheel.rs`, `src/win/audio.rs` |
| S2a | `src/actions.rs`, `src/actgeom.rs`, `src/pin.rs`, `src/win/wnd.rs`, `src/win/process.rs`, `src/win/pinwin.rs` |
| S2b | `src/menus.rs`, `src/winlist.rs`, `src/unikey.rs`, `src/win/menu.rs` |
| S5 | `src/zones.rs`, `src/zone_move.rs`, `src/zone_ui.rs`, `src/win/zones.rs` |
| S6 | `src/shortcuts.rs`, `src/inputseq.rs`, `src/win/hk.rs` |
| S7a | `build.rs`, `res/*`, `assets/tray-suspended.ico`, `src/lang.rs` (loader part), `src/cmdline.rs`, `src/instance.rs`, `src/autostart.rs`, `src/tray.rs`, `src/main.rs`, `src/win/sys.rs` |
| S7b | `src/ui/*.rs`, `src/win/ui.rs` |

`AltSnap.ini` (template) and `README.md`: each group appends its own keys /
lines; on conflict the integrator merges.

### Shared-edit protocol (wave 2)

* Never edit a file you do not own, not even a one-liner.
* Need a change elsewhere (new field in a core struct, new `win` wrapper in
  `win/mod.rs`, new call site in `hooks.rs` / `worker.rs`, a signature
  change)? Put a **request** in your result: file, exact edit (old -> new
  text or the new item), reason. The integrator applies it after the wave.
* Until then, call the existing stub as is. Adding new `pub` items, files of
  your own (`src/<yourmodule>/...`), tests and wrappers in your own `win/*.rs`
  is free.
* Keep every signature in section 4 exactly as written (other groups compile
  against it). Remove the `STUB(..)` marker and the module-level
  `#![allow(dead_code, unused_variables)]` when your module is real.
* Generic Win32 wrappers go in `win/mod.rs` (request to F); group-specific
  ones in your own `win/*.rs` (they may use `win`'s private helpers
  `Hwnd::raw/of`, `rect`, `to_rect`, `wide`, `wide_path`, `MAGIC`, `send_inputs`).

## 2. Threads

| Thread | Owns / runs | Never |
|---|---|---|
| **Main** | LL keyboard + mouse hooks (`hooks.rs`), hook state and `Config` (`hooks::conf()`), the app window, tray, menus (TrackPopupMenu), pins, zone preview, overlay windows, RegisterHotKey, app-window timers | block on another program |
| hook callbacks (`on_key`, `on_mouse`, on main) | block/pass decision; only message-free calls (GetWindowLongPtr, GetProp, IsZoomed, GetWindowRect, GetWindowText of another process, class name, OpenProcess for the exe name), PostMessage, SendInput (EndSendKey), atomics, SetTimer/KillTimer on the app window | SendMessage to another process (except `win::input::nc_hit_test` with its short timeout, S3), SetWindowPos/placement of foreign windows, file I/O, Shell_NotifyIcon, modal loops (menus): queue them with `app::post` |
| **Worker** (`worker.rs`, mpsc) | everything that may block on another program: SetWindowPos, SetWindowPlacement, WM_GETMINMAXINFO, WM_SIZING, ShowWindow, SetForegroundWindow/BringWindowToTop, SetWindowLongPtr, enumerations with WM_GETICON, process ops, COM audio, SendInput of actions | wait for the main thread (only `app::post` / PostMessage to it); SendMessage to our own windows |
| **UI** (S7b) | settings window, dialogs, finder, Test Windows, MessageBox, ShellExecute, ini/registry writes from the GUI. Started by the first `ui::request`, ends when its last window closes | touch `hooks::*` or `Config` (thread-locals of main); it posts `WM_AS_RELOAD` etc. |
| short-lived threads | ini writes requested by the main thread (e.g. LayoutNumber), the update check and download (`update.rs`), slow one-offs | live longer than the job |

No other long-lived thread. Keep allocations reused, no big statics, keep the
`win::trim_working_set()` calls (worker `finish`, after tray menus).

Cross-thread hand-offs: `app::post(closure)` (to main), `worker::run(closure)`
(to the worker), `ui::request(Req)` (to the UI thread). `Arc<Config>` is
`Send + Sync` (compile-time asserted); every group config struct must stay so.

## 3. The Action type (`src/action.rs`, F)

`Ac` (`#[repr(u8)]`, discriminant = C ACTION_MAP index, never reorder) and
`Action { ac: Ac, fl: u8, wp: i16 }` (C `action_t`). Ini spelling = `NAMES[i]`.

| # | Ac | info | owner / thread (`dispatch`) |
|---|---|---|---|
| 0 | Nothing | 0 | - |
| 1 | Move | MR | hooks drag (S3/S4) |
| 2 | Resize | MR | hooks drag (S3/S4) |
| 3 | Restore | MR | S2a `actions::run`, worker |
| 4 | Menu | CL | S2b `menus::action_menu`, main |
| 5 | Minimize | MR | S2a, worker |
| 6 | Maximize | MR | S2a, worker (wheel form: ctx.delta) |
| 7 | Center | MR | S2a, worker |
| 8 | Center2 | MR | S2a, worker |
| 9 | AlwaysOnTop | ZO | S2a, worker (+ pin via `app::post`) |
| 10 | Close | CL | S2a, worker |
| 11 | Lower | ZO | S2a, worker (wheel form: ctx.delta) |
| 12 | Focus | ZO | S2a, worker (`_L/_U/_R/_D` or none) |
| 13 | Borderless | 0 | S2a, worker |
| 14 | Kill | CL | S2a, worker |
| 15 | Pause | CL | S2a, worker |
| 16 | Resume | CL | S2a, worker |
| 17 | RevealExe | ZO | S2a, worker |
| 18 | MaximizeHV | MR | S2a, worker |
| 19 | MinAllOther | 0 | S2a, worker |
| 20 | Mute | 0 | S1 `wheel_act::run`, worker |
| 21 | SideSnap | MR | **S3** `worker::snap_corner`, worker (pure math in `corner.rs`; done) |
| 22 | ExtendSnap | MR | S3 `worker::snap_corner`, worker |
| 23 | ExtendTNEdge | MR | S3 `worker::snap_corner`, worker |
| 24 | MoveTNEdge | MV | S3 `worker::snap_corner`, worker |
| 25-28 | NStacked, NStacked2, PStacked, PStacked2 | ZO | **S1** `wheel_act::run` (one C ActionAltTab for wheel and click, delta +-120), worker |
| 29-32 | StackList, StackList2, AltTabList, AltTabFullList | CL | S2b `winlist::track` (build on worker, menu on main) |
| 33 | ASOnOff | CL | `hooks::toggle_suspend`, main |
| 34 | MoveOnOff | CL | S2a, worker (Prop::MoveOff) |
| 35 | MZone | MR | S5 `zone_move::run`, worker |
| 36 | XZone | MR | S5 `zone_move::run`, worker |
| 37 | Step | MR | S2a, worker (`Step_<dir>_<px>`) |
| 38 | NLayout | 0 | S5 `zone_ui::step_layout(c, true)`, main |
| 39 | PLayout | 0 | S5 `zone_ui::step_layout(c, false)`, main |
| 40 | Shrt | 0 | S6 `inputseq::play(c, fl)`, worker |
| 41 | NPLayout | 0 | S5 step_layout by sign of ctx.delta (wheel only), main |
| 42 | Roll | MR | S2a, worker (`_U`, `_D`, none = toggle; wheel form ctx.delta) |
| 43 | AltTab | ZO | S1, worker (wheel only) |
| 44 | Volume | 0 | S1, worker (wheel only) |
| 45 | Transparency | 0 | S1, worker (`_U/_D/_S/_T` + `_N`; wheel and click forms) |
| 46 | HScroll | 0 | S1, worker (wheel only) |
| 47 | Zoom | MR | S1, worker (wheel only) |
| 48 | Zoom2 | MR | S1, worker (wheel only) |
| 49 | NPStacked | ZO | S1, worker (wheel only) |
| 50 | NPStacked2 | ZO | S1, worker (wheel only) |
| 51 | OriClick | 0 | S2b `menus::ori_click`, main (menu item only, no ini name) |

info bits: `INFO_MOVE=1 INFO_RESIZE=2 INFO_ZORDER=4 INFO_CLOSE=8` (MR = 3).
Param constants: `LEFT=1 UP=2 RIGHT=3 DOWN=4 SET=5 TOGGLE=6`; `Action::dir() -> Option<Dir>`
(`Dir { Left, Up, Right, Down }`, the only direction enum: S2/S5 use it).

Parsing (`Action::parse(&str) -> Action`, port of MapActionW): trimmed;
`Name`, `Name_P1`, `Name_P1_P2`, optionally followed by `=value` (raw
[KBShortcuts] lines). Name: exact, case-sensitive, whole-name match (fix: C
parsed `AltTab` as `AltTabList`). P1: first char `L U R D S T` -> 1..6, else
the chars up to `_`/`=` accumulated as decimal digits in a wrapping u8 (no
digit check, C parity). P2: `config::strtoi` truncated to i16. Legacy
`Shrt0`..`ShrtZ` (fl = index, `:`..`@` -> 3..9, clamped to 35). Aliases
`MLZone MTZone MRZone MBZone XLZone XTZone XRZone XBZone` -> MZone/XZone with
fl 1..4. Unknown -> `Action::NOTHING`. Other helpers: `is_nothing`,
`is_drag` (Move/Resize), `is_click` (not Nothing/Move/Resize), `info`,
`is_wheel_only`, `Ac::from_index`, `Ac::name`.

Wire format (`-af`/`-ap`, `WM_AS_ACTION`): `Action::pack(self) -> isize` =
`ac << 24 | fl << 16 | (wp as u16)`; `Action::unpack(isize) -> Option<Action>`
(None for an unknown `ac`).

### Context and dispatch

```rust
pub enum Source { Mouse, Wheel, Keyboard { pointed: bool }, Menu }
pub struct Ctx {          // Clone + Send; one Arc inside
    pub hwnd: Hwnd,       // target, already through the gate
    pub child: Hwnd,      // deepest window under the cursor (HScroll), else NULL
    pub pt: Pt,           // click / wheel / hotkey point (GetMessagePos for keys)
    pub delta: i16,       // wheel delta (+-120 per notch), 0 for clicks, keys, menus
    pub shift: bool,      // Shiftkeys held (false from the keyboard, C parity)
    pub ctrl: bool,       // real Ctrl held (not AltGr's LCtrl; false from the keyboard)
    pub button: usize,    // buttons::ROW_* or buttons::KEY_TRIGGER | vk
    pub hittest: i32,     // title-bar hit test, else 0
    pub source: Source,
    pub conf: Arc<Config>,
}
impl Ctx { pub fn new(hwnd: Hwnd, pt: Pt, conf: Arc<Config>) -> Self; pub fn ignore_pt(&self) -> bool }
pub fn dispatch(a: Action, ctx: Ctx)   // any thread, never blocks
```

`dispatch` routes per the table above (main-thread actions through
`app::post`, worker ones through `worker::run`). Callers gate first (mouse:
`gate::target`; keyboard: `gate::allowed`, except Kill/Pause/Resume/ASOnOff
which C runs ungated) and decide block/pass themselves. Every click action of
every group goes through `dispatch`: hooks (clicks, double-click overrides,
combos, MoveUp/ResizeUp), wheel (`on_wheel`), shortcuts, menus.

## 4. Cross-module API

Thread column: M = main, H = inside a hook callback (main, must be O(1) and
message-free), W = worker, U = UI thread, any = any thread.

### F

| Item | Thread |
|---|---|
| `app::post(f: impl FnOnce() + Send + 'static)` - run on main after the current callback | any |
| `app::init(h: Hwnd)`, `app::on_message(h, msg, wp, lp) -> Option<isize>` (the wndproc) | M |
| `worker::run(f: impl FnOnce() + Send + 'static)` - one-shot work on the worker (S4 keeps it) | any |
| `gate::target(pt: Pt, c: &Config, hittest: i32, wheel: bool) -> Option<gate::Target>` (refuses hung windows; `target_for(.., allow_hung)` with `gate::hung_ok(ac)` lets Menu/Kill/Close... through) | H |
| `gate::allowed(h: Hwnd, c: &Config) -> Option<gate::Target>` (keyboard path; fullscreen on the window's own monitor) | M |
| `gate::Target { hwnd, mdi_client: Option<Hwnd>, names: Names, wnd: Rect, maximized, fullscreen, resizable: u8 }` | |
| `gate::Names::of(h) -> Names` (`title`, `class`, lazy `exe()`), `Names::listed(&self, &Blacklist) -> bool` | H |
| `gate::resizable(c, style, borderless: bool, names) -> u8` (bit0 resizable, bit1 WS_THICKFRAME; ResizeAll, AResize, NResize), `gate::move_off(h) -> bool`, `gate::is_own(class) -> bool` | H |
| `config::Config::load()`, `Config::from_ini(&Ini)`, `Config::default()`, `config::ensure_ini() -> io::Result<PathBuf>` (not on H) | M |
| `config::strtoi(&str) -> i32`, `parse_keys(&str) -> Vec<u8>`, `hex_tokens(&str, max) -> Vec<u32>` (C readhotkeys, keeps zeros: Shrt, MenuAccelMap, PinColor, FrameColor, zone colours) | any |
| `lang::tr(Sid) -> Cow<'static, str>`, `lang::current() -> Arc<Lang>` (`tr`, `tip`), `set_current(Lang)`, `generation() -> u32`, `Sid` (227, from `lang_en.rs`) | any |
| `geom`: `Pt::pack/unpack` (u64 for atomics), restore flags `SNAPPED ROLLED SNLEFT SNRIGHT SNTOP SNBOTTOM SNMAXH SNMAXW SNCLEAR TORESIZE SNTHENROLLED SNZONE SNMIN SNAPPEDSIDE`, `resize_snap_xy`, `is_fullscreen_rect` (the fullscreen rule: no full caption and rect == monitor, or not maximized and covering it; keep it, bug #0) | any |

`win/mod.rs` shared wrappers (use these, do not re-wrap): `foreground`, `owner`,
`parent`, `next`, `prev`, `set_style`/`set_exstyle` (W), `layered_attrs`,
`set_layered_attrs`, `set_foreground`/`bring_to_top`/`show_window` (W),
`show_window_async`, `is_window_visible`, `is_visible` (+cloak, size),
`window_pid`, `current_pid`, `metric(idx, dpi)`, `message_pos`, `key_state`,
`async_key_down` (never sees a press our hook blocked), `swap_buttons`,
`post(h, msg, wp, lp) -> bool`, `set_timer`/`kill_timer`, `app_window()`,
`find_app_window()`, `allow_message`, `monitor_at/of/of_rect` (`Monitor { handle, work, full }`),
`monitors_work`, `Placement::set_async`, `notify_size_move(h, start, post_msg, win_event)`,
`popup_menu(owner, &[(id, label, MENU_CHECKED | MENU_GRAYED)])`,
`ini_section(path, sec) -> Vec<String>`, `ini_get`, `ini_set(path, sec, key, Option<&str>) -> bool`
(not on H), `shell_open` (not on H), `send_key_tap`, `send_click`,
`Hwnd::from_isize/as_isize`, `KeyEvent { msg, vk, scan, flags, time }`,
`MouseEvent { msg, pt, hi, flags, time }`.

### S3 (hooks)

| Item | Thread |
|---|---|
| `hooks::enable()`, `disable()`, `is_enabled() -> bool` | M |
| `hooks::on_desktop_switch()` (ends a drag; `win::hook_desktop_switch()` calls it on EVENT_SYSTEM_DESKTOPSWITCH) | M |
| `hooks::conf() -> Arc<Config>` (pub(crate)) | M |
| `hooks::is_suspended() -> bool` (atomic: ASOnOff and the ScrollLockState rule), `hooks::toggle_suspend()` (refreshes the tray) | any / M |
| `hooks::on_message(h, msg, wp, lp) -> Option<isize>` (TIMER_GRAB, TIMER_REHOOK) | M |
| `buttons::ButtonActions { load(&Ini), get(row, slot), normal(row, modk), title(row, modk), while_dragging(button, drag, modk), grab(modk), grab_finishes_on_release(), up_action(drag, modk, in_title), any_title() }`, consts `NROWS ROW_SCROLL ROW_GRAB ROW_MOVEUP ROW_RESIZEUP KEY_TRIGGER ROW_NAMES SUFFIX`, `dni_default(key)` | any |
| `buttons::InputConf` fields (all `pub`, see the struct), pure rules `decode(msg, hi)`, `is_wheel_row`, `bl_bit`, `xx_row`, `is_killkey`, `count_keys`, `scroll_lock_suspends`, `is_any_cap`, `is_top_rz`, `is_long_clickable`, `titlebar_accepts`, `HT*` area consts | any |
| `corner::{snap_to_corner(&CornerIn, ctrl) -> CornerOut, next_borders, which_side, aero_metrics, smart_metrics(metrics, mon, snapped, min, max)}`, flags `CNSNAP EXTEND NEXTBD MOVETO`, `TNEDGE_DIRS` (ExtendTNEdge_X / MoveTNEdge_X edges by `fl - 1`). `CornerOut::Place(r, flags)`: the caller ORs `SNAPPED` into the restore flag. Pure; S2a and S4 use them | any |
| `win::input::nc_hit_test(h, pt, timeout_ms) -> Option<i32>` (S7b finder uses it), `caption_buttons_rect(h)` | H/U |
| `win::input::{clip_cursor_once(Option<Rect>), clip_rect(), key_toggled(vk), keyboard_state(), send_button_up(button), send_alt_ctrl()}` | any |
| `worker::CTRL` (written by S3, real Ctrl state), `worker::SNAP` (snap mode), `worker::LAST_PT` | any |

### S4 (worker / movement)

`worker::Cmd` is final: `Start { hwnd, pt, action, conf, info: StartInfo }`,
`Move { pt, snap, shift }`, `Finish { cancel, shift }`, `Click { button, pt, tick }`,
`Lock`, `MaxCombo { pt }`, `Run(Box<dyn FnOnce() + Send>)`.
`StartInfo { resizable, ssizemove, fullscreen, maximized, mdi_client, edges: Option<(u8, u8, Pt)> }`
(filled by S3 from `gate::Target`; `edges` from `geom::resize_edges` so cursor and resize agree).
Wave-2 groups never add Cmd variants: they use `worker::run`.

Shared worker helpers S4 must keep (W unless noted):
`restore_flag(h) -> u32` (H-safe), `set_restore_flag(h, u32)`,
`restore_data(h) -> (u32, i32, i32)`, `set_restore_data(h, w, h, flag, dpi)`,
`clear_restore_data(h)`, `clear_restore_on_resize(h)` (keeps SNZONE / side / ROLLED data, the
SmartAero&1 rule), `is_window_snapped(h) -> bool` (H-safe),
`is_any_snapped(h) -> bool` and `is_any_snapped_for(h, smart_aero) -> bool` (H-safe; SmartAero&4
ignores our own snap flag), `restore_window_to(h, Xywh) -> Xywh`,
`gap_rect(h, snap_gap) -> Option<Rect>` / `gap_borders(h, snap_gap) -> Rect` (SnapGap forms of
`visible_rect` / `borders`),
`snap_corner(a: Action, ctx: &Ctx)` (S3, the four SnapToCorner actions),
`restore_to_monitor_size(h) -> Option<Rect>`, `kick_back(h, rx, ry, &mut Xywh)`,
`snap_targets(me, &Config, snap, &mut Vec<Rect>, &mut Vec<SnapWnd>)`,
`should_snap_to(h, &Config) -> bool`, `place(h, Xywh, &Config)` (one-shot
move with notifications, restore of maximized/snapped windows, WM_SIZING; SSizeMove,
IgnoreMinMaxInfo; a window that does not answer within `wm::ALIVE_MS` gets the move posted with
SWP_ASYNCWINDOWPOS, or nothing when it is maximized or snapped).
The restore-data helpers include FancyZones' `FzRestoreSize` / `FzZones` when `zones::fancy_zone() != 0`.
A target that does not answer (`win::wm::responds(h, wm::ALIVE_MS)`, 50 ms) still gets its drag
session (without MoveTrans), frames are skipped while it does not answer, and the hollow-frame
commit is posted like `place` does (bug #13).

| Item | Thread |
|---|---|
| `movecfg::MoveConfig` fields read by S3: `use_cursor`, `rez_timer` (2: the worker paces the frames, `frame_time`), `move_rate`, `resize_rate`, `frame: Option<(FrameStyle, u32)>`, `ssizemove`; others: `sticky`, `move_trans`, `auto_remax`, `aero_max_speed`, `aero_speed_tau`, `ignore_mmi`, `refresh_ms`, `speed_on()` | |
| `win::wm::{responds(h, ms), ALIVE_MS, defer_positions, client_rect_screen, monitor_dpi, primary_refresh_hz, drag_full_windows, min_max_flags(h, ignore_mmi)}` (`responds` / `min_max_flags` send messages: W) | W / any |
| `feedback::mul_div` (Win32 MulDiv rounding), `smart::snapped_list(me, mdi, c, out)` (SmartAero list, W), `sticky::*` | any / W |
| `mdi::pick(hit, &Blacklist) -> (Hwnd, Option<Hwnd>)` (called by `gate::target`), `mdi::info(client) -> Option<Mdi>` | H / W |
| `speed::RateGate { pass(&mut self, time, rez, rate) -> bool, pending(&self) -> bool }` (Copy, in hook state) | H |
| `feedback::cursor_shape(use_cursor, action, edges) -> Option<CursorShape>` | H |
| `win::overlay::{configure(frame, cursor) (M), frame_show(Rect), frame_hide() (any), cursor_show(pt, shape), cursor_follow(pt), cursor_hide() (H)}`, `FrameStyle`, `CursorShape` | |

### S1 (wheel)

| Item | Thread |
|---|---|
| `wheel::on_wheel(c: &Arc<Config>, i: &WheelIn, acc: &mut i32) -> WheelOut` | H |
| `WheelIn { action, msg, delta, pt, alt, shift, ctrl, hittest, drag: Option<Hwnd> }`, `WheelOut { block, lock, acted, blockaltup }` | |
| `wheel_act::run(a: Action, ctx: &Ctx)` (via dispatch) | W |

### S2a (actions)

| Item | Thread |
|---|---|
| `actions::run(a: Action, ctx: &Ctx)` (via dispatch) | W |
| `actions::really_set_foreground(h)` (real now; S1, S2b, S3 AutoFocus use it) | W |
| `actions::center(h, pt, &Config, restore_size, full, trim)` (S2b window lists use it) | W |
| `pin::create(owner)`, `pin::destroy_for(owner)`, `pin::destroy_all()`, `pin::on_message(h, msg, wp, lp)` | M |

### S2b (menus)

| Item | Thread |
|---|---|
| `menus::action_menu(ctx: Ctx)`, `menus::ori_click(ctx: Ctx)` | M (via dispatch) |
| `menus::close_menus() -> bool`, `menus::menu_open() -> bool` | H |
| `menus::on_message(h, msg, wp, lp) -> Option<isize>` (owner-draw, WM_MENUCHAR... on the app window) | M |
| `winlist::ListKind { Stacked { laser }, AltTab { all_monitors }, Topmost }`; AltTab follows C: `Source::Wheel` = monitor at ctx.pt, no minimized windows; other sources = ctx.hwnd's monitor, minimized included | |
| `winlist::alt_tab_able(h, &Config) -> bool` (S1 uses it) | any |
| `winlist::collect(kind, &Ctx, &mut Vec<Hwnd>)` (S1 uses it for AltTab / stacked cycling) | W |
| `winlist::track(a: Action, ctx: Ctx)`, `winlist::track_topmost(pt)` (pin right-click) | any / M |
| `unikey::on_key(ev: &KeyEvent, hotkey_held: bool, c: &Config) -> bool` | H |

### S5 (zones)

| Item | Thread |
|---|---|
| `zones::{active, set_active, shift_pt, ctrl_pt, fancy_zone, layout}` (atomics), `ZoneConf::enabled(&self) -> bool` (UseZones & 1) | any |
| `zones::on_drag_start(c, pt, shift)`, `zones::on_shift(c, down, pt) -> bool`, `zones::on_ctrl(pt)`, `zones::toggle(c) -> bool` | H |
| `zones::rects(i) -> Vec<Rect>`, `zones::layout_rez(i) -> Option<(i32, i32)>` | M/U |
| `zone_move::drag_zone(c, hwnd, pt, fast: bool) -> Option<Rect>` (S4 calls it only for a resizable, non-MDI session; `fast` = speed meter too fast), `zone_move::outer(hwnd, vis, &ResizeCtx) -> Xywh` | W |
| `zone_move::run(a, &Ctx)` (via dispatch) | W |
| `zone_ui::{reload(&Arc<Config>), shutdown(), step_layout(c, forward), set_layout(n, persist), on_message(..)}` | M |
| `zone_ui::hide_preview_unless_forced()` | any |
| `zone_ui::menu_items() -> Vec<(u32, String, u32)>` (ids 100..=199), `zone_ui::on_menu(id) -> bool` | M |

### S6 (shortcuts)

| Item | Thread |
|---|---|
| `shortcuts::enable(app: Hwnd, c: &Config)`, `shortcuts::disable(app: Hwnd)` | M |
| `shortcuts::on_message(h, msg, wp, lp) -> Option<isize>` (WM_HOTKEY, WM_AS_ACTION) | M |
| `inputseq::play(c: &Config, idx: u8)`, `inputseq::{KeyOp, Seq}` | W |

### S7a / S7b (shell, GUI)

| Item | Thread |
|---|---|
| `tray::init(h)`, `tray::remove(h)`, `tray::update()`, `tray::set_hidden(bool)`, `tray::reload()`, `tray::on_message(..)`; the tray menu shows `zone_ui::menu_items()` and sends ids 100..=199 to `zone_ui::on_menu` (wired, keep it) | M |
| tray icon state: disabled = `!hooks::is_enabled()`, suspended = `hooks::is_suspended()`, else enabled. Tooltips "AltSnap (Off)" / "AltSnap (On)" / "AltSnap (suspended)" | |
| `lang::reload_from_ini()`, `Lang::from_text` (loader, S7a) | M/U |
| `cmdline::parse(args) -> CmdLine`, `instance::forward(prev, &CmdLine)`, `autostart::{read, write}` | M / U |
| `ui::request(r: ui::Req)` - `Req { OpenConfig(u8), CloseConfig, Elevate { config }, OpenIni, NewTestWindow(Option<Rect>), SaveLayout(u8), CloseTestWindows }` | any |

## 5. Config

`config::Ini` reads each section of `SECTIONS` once with
GetPrivateProfileSectionW (lines `key=value` trimmed around `=`, comments and
blanks dropped, duplicates kept, first section of a name only; `Ini::from_text`
applies the same rules and a test checks both agree). API: `lines(sec)`,
`get(sec, key) -> Option<&str>` (first match, case-insensitive key),
`str(sec, key, def)` (present-but-empty = ""), `num` (missing = def, present =
strtoi), `byte` (outside 0..=255 = def), `flag`, `keys`, `list`, `action`.
Need another section? Request it (F).

`Config` = core keys (F, shared by several groups) + one struct per group,
each `#[derive(Clone, Debug, Default)]` with `pub fn load(ini: &Ini) -> Self`,
owned and filled by its group, `Send + Sync`:

| Field | Struct (owner) | Keys |
|---|---|---|
| core | `Config` (F) | Input: Hotkeys, Shiftkeys, Killkeys, EndSendKey, ModKey. General: AutoSnap, Aero, AeroHoffset, AeroVoffset, ResizeCenter, CenterFraction, SidesFraction (255 = Center), SmartAero, AutoFocus, MDI. Advanced: AeroThreshold, AeroTopMaximizes, SnapThreshold, DragThreshold, DragOutThresholdPx, ShiftSnaps, NotifyWinEvent, FullScreen, BLMaximized, ResizeAll, SnapGap. Blacklist: Processes, Windows, Snaplist, AResize, NResize, MDIs, Bottommost |
| `input` | `buttons::InputConf` (S3) | every action slot (`<row><suffix>`, rows LMB..MB20, Scroll, ScrollUp, HScroll, HScrollUp, GrabWithAlt, MoveUp, ResizeUp), TTBActions, KeyCombo, ScrollLockState, LongClickMove, Hotclicks, XXButtons, ESCKeys, MMMaximize, PiercingClick, DragSendsAltCtrl, MaxKeysNum, AblockHotclick, BLCapButtons, BLUpperBorder, LongClickMoveDelay, NCHittest, MMBLower |
| `mv` | `movecfg::MoveConfig` (S4) | StickyResize, MoveTrans, AutoRemaximize, AeroMaxSpeed, AeroSpeedTau, UseCursor, IgnoreMinMaxInfo, FullWin, TransWinOpacity, RefreshRate, MoveRate, ResizeRate, RezTimer, FrameColor, SSizeMove |
| `wheel` | `wheel::WheelConf` (S1) | MinAlpha, AlphaDelta, AlphaDeltaShift, ZoomFrac, ZoomFracShift, Blacklist Scroll, IScroll (wheel action slots are in `input`) |
| `act` | `actions::ActionsConf` (S2a) | TopmostIndicator, PinColor, PinRate, Blacklist Pause |
| `menus` | `menus::MenuConf` (S2b) | ACMenuItems, MenuZoom, MaxMenuWidth, RCCloseMItem, NumberMenuItems, MenuAccelMap, MenuShowEmptyLabelWin, MenuShowOffscreenWin, UniKeyHoldMenu |
| `zones` | `zones::ZoneConf` (S5) | the whole [Zones] section |
| `kb` | `shortcuts::KbConf` (S6) | [KBShortcuts] (UsePtWindow + binding lines), Input Shrt0..ShrtZ |

Not in Config (read on demand by S7 with `Ini`/`win::ini_get`): Language,
AutoUpdate, Theme, MultipleInstances, AlwaysElevate, ProcessPriority. The GUI writes with
`win::ini_set` and then posts `WM_AS_RELOAD`. Defaults = shipped dni values
(`git show HEAD:AltSnap.dni`, UTF-16LE).

## 6. Registries

### App-window messages (`app.rs`)

| Const | Value | Meaning, handler |
|---|---|---|
| `WM_TRAY` | WM_APP+1 | tray callback -> `tray::on_message` |
| `WM_AS_ADDTRAY` | WM_APP+2 | show tray again (second instance) -> `tray::set_hidden(false)` |
| `WM_RUN` | WM_APP+3 | `app::post` queue |
| `WM_AS_UPDATETRAY` | WM_APP+5 | -> `tray::update()` |
| `WM_AS_OPENCONFIG` | WM_APP+6 | wp = page -> `ui::request(OpenConfig)` |
| `WM_AS_CLOSECONFIG` | WM_APP+7 | -> `ui::request(CloseConfig)` |
| `WM_AS_RELOAD` | WM_APP+8 | `hooks::enable()` if enabled, `lang::reload_from_ini()`, `tray::reload()` |
| `WM_AS_HIDETRAY` | WM_APP+10 | -> `tray::set_hidden(true)` |
| `WM_AS_ACTION` | WM_APP+20 | wp 1 pointed / 0 foreground, lp `Action::pack` -> `shortcuts::on_message` |
| `WM_AS_LAYOUT` | WM_APP+21 | wp layout 0..=9 -> `zone_ui::on_message` |
| TaskbarCreated | registered | -> `tray::on_message` |

Routing order in `app::on_message`: WM_RUN, lifecycle (WM_CLOSE / WM_DESTROY /
WM_ENDSESSION -> quit), WM_AS_* above, then `hooks` -> `shortcuts` -> `menus`
-> `zone_ui` -> `tray`; first `Some` wins, broadcasts return None.
`app::FROM_LOWER_IL` lists what UIPI lets in when elevated (not WM_AS_ACTION).
Messages to a group's own windows: S4 WM_APP+0x40..0x4F, S5 0x50..0x5F,
S6 0x60..0x6F, S2 0x70..0x7F, S1 0x80..0x8F, S3 0x90..0x9F, S7 0xA0..0xAF.

### App-window timers

`TIMER_TRAY_RETRY = 1` (S7a), `TIMER_REHOOK = 2` (S3), `TIMER_GRAB = 4` (S3),
`TIMER_ZONES = 5` (S5), `TIMER_UPDATE = 6` (`update.rs`). Timers on a group's own windows are free.

### Window props (`win::Prop`)

`Flag` (restore flags), `Size` (w | h << 16), `Dpi`, `MoveOff` (MoveOnOff),
`Style` (Borderless saved style), `FzRestoreSize`, `FzZones` (FancyZones',
read/remove only). New props: request to F.

### Window classes (`app.rs`)

`AltSnapRs` (app), `AltSnapRs-Pin` (S2a), `AltSnapRs-Frame`,
`AltSnapRs-Cursor` (S4), `AltSnapRs-Zones` (S5), `AltSnapRs-UI`,
`AltSnapRs-Finder`, `AltSnapRs-Pick` (S7b pick-keys cover), `AltSnap-Test` (S7b Test Window). The gate refuses
every class starting with `AltSnapRs`; the Test Window is deliberately
outside the prefix so it can be Alt-dragged (zone editor).

### Tray menu ids

S7a owns 1..=99, zones 100..=199 (`zone_ui::menu_items`).

## 7. Call sites S3 must add (hooks.rs)

**Done (wave 1b).** Notes for the callees:

* Every click action goes through `action::dispatch` with `Ctx { hwnd, pt, shift, ctrl (IsCtrlDown), button (row or KEY_TRIGGER|vk), hittest, source: Mouse }`; `child` stays NULL. Double-click defaults dispatch `Roll` (Shift, fl 0 = toggle), `Minimize` (Ctrl), `Maximize` (shift false, resizable windows only); the Alt+double right-click dispatches `SideSnap`, or `ExtendSnap` when `AeroTopMaximizes & 2` (both with `ctx.shift`, `ctx.ctrl`). Combos dispatch with `pt = prevpt`.
* Wheel (S1): the hook picks the slot and calls `on_wheel` only for a non-Nothing action: during a drag (M/R slot, `drag: Some(hwnd)`, `hittest: 0`; the hook already locked for MV/RZ/CL actions and always blocks), on a title bar (T slot, `hittest`), or with a trigger held (plain/B slot, the hotkey-still-down check done). `on_wheel`'s gate must also refuse `gate::move_off(hwnd)`. `WheelOut.acted` sets the hook's `sactiondone` (no click replay), `lock` locks the drag, `blockaltup` is ORed.
* Permanent mouse hook: `InputConf::keep_mousehook` (TTBActions&1 with a T slot set, Hotclicks, LongClickMove). InactiveScroll is not ported (Windows 10 scrolls inactive windows itself); a group that needs the hook without a trigger requests an OR there.
* Locked drag: after a MV/RZ/CL combo the hook stops sending `Move` and sends `Cmd::Lock` once; `Finish { cancel: false }` still follows at release (S4: a locked session must not commit a hollow frame). MaxCombo does not lock in the hook (the worker decides).

The hooks are the only caller of these; every target exists as a stub.

1. Remove the temporary `legacy()` filter: look actions up with
   `c.input.actions` (slots, ModKey, title bar, while-dragging rows) and send
   every click action through `action::dispatch` (incl. double-click
   overrides, combos, MoveUp/ResizeUp, the double-right-click SideSnap /
   ExtendSnap default).
2. Gate: `gate::target(pt, c, hittest, is_wheel)`; for drags and wheel
   refuse `gate::move_off(hwnd)`; Resize on `t.resizable & 1 == 0` passes.
   Fill `StartInfo` (resizable, ssizemove = `t.names.listed(&c.mv.ssizemove)`,
   fullscreen, maximized, mdi_client, edges).
3. Suspend: `hooks::is_suspended()` / ScrollLockState -> pass everything;
   VK_SCROLL -> `app::post(tray::update)`; `enable()` clears suspension.
4. `enable()`: `shortcuts::enable(win::app_window(), &c)`,
   `zone_ui::reload(&c)`, `win::overlay::configure(c.mv.frame, c.mv.use_cursor != 0)`,
   mouse hook + TIMER_REHOOK when `keep_mousehook`.
   `disable()`: `shortcuts::disable(app)`, `pin::destroy_all()`,
   `zone_ui::shutdown()`, `menus::close_menus()`, `overlay::cursor_hide()`,
   kill TIMER_GRAB / TIMER_REHOOK, `Finish { cancel: true, .. }`.
5. Key proc: `menus::close_menus()` on hotkey down; Esc: `if menus::close_menus() { return true }`;
   Ctrl tracking -> `worker::CTRL` + `zones::on_ctrl(prevpt)`;
   Shift down/up -> `zones::on_shift(c, down, prevpt)` (true -> resend Move, only for a Move drag
   that already moved, past the drag threshold and not locked);
   last step `unikey::on_key(&ev, s.alt != 0, c)`.
6. Mouse proc: wheel events -> `wheel::on_wheel` (lookup the slot first;
   apply `WheelOut`: lock -> `Cmd::Lock`, acted -> no click forwarding,
   blockaltup); move events -> `overlay::cursor_follow`,
   `worker::LAST_PT.store(pt.pack())`, `RateGate::pass(ev.time, c.mv.rez_timer, rate)`;
   combos per S3 spec, `Cmd::MaxCombo { pt }`, zones toggle `zones::toggle(c)` (Move drags only,
   C ActionToggleSnapToZoneMode; resend Move unless locked or before the drag threshold).
7. Drag start: `zones::on_drag_start(c, pt, s.shift)` before `Cmd::Start`;
   `feedback::cursor_shape(..)` -> `overlay::cursor_show`.
   Drag end: flush `Move(prevpt)` if `rate.pending()`, then
   `Finish { cancel: false, shift }`, `overlay::cursor_hide()`;
   `unhook_mouse`: `zones::set_active(false)`.
8. LongClickMove (GRAB timer) and REHOOK per S6 spec 3.10 / 3.11, in hooks
   (`hooks::on_message` handles the timers); the long-click probe runs on the
   worker with `worker::run` (`win::input::nc_hit_test`, `gate::allowed`) and
   comes back with `app::post`.

## 8. Call sites S4 must add (worker.rs)

**Done (wave 1c).** The zone hooks are in place, so S5 never edits `worker.rs`:
Move frame calls `zone_move::drag_zone` after edge snapping and `zone_move::outer`
(also again after `restore_for_move`), restore flag `SNAPPED | SNZONE`; `restore_old_win`
skips while `zones::active()`; `end` calls `zone_ui::hide_preview_unless_forced()`;
`aero_move_snap` runs its restore branch when `c.aero || c.zones.enabled()` (C `UseZones&1`);
`drag_zone` is only asked for resizable non-MDI sessions and gets the speed meter's `fast`. hooks.rs: `LAST_PT` stored at drag start,
`overlay::cursor_hide()` before the gate's WindowFromPoint, DragThreshold uses
`is_any_snapped_for(h, c.smart_aero)`. `src/targets.rs` was removed (gate.rs has it all).

Already done by S3 (keep them): `Worker::start(hwnd, pt, action, conf, info)`
takes the StartInfo (only `resizable` is used so far); `Session::locked` set by
`Cmd::Lock` and `max_combo`, checked first in `mouse_move`; `Cmd::MaxCombo`
(`max_combo`, `maximize_at(pt, combo)`); Ctrl cursor trap (clamp to the clip
rect, `clip_cursor_once` 1 px inside `monitor_at(zones::ctrl_pt()).full`,
released in `finish`) and the all-directions resize y-lock with Ctrl.
Still S4's: `Cmd::Lock` hides the hollow frame (C LockMovement); a Ctrl press
during a drag cancels AutoRemaximize (C RestrictToCurentMonitor clears
origin.maximized); MDI clip rect.

1. Use `info: StartInfo` (resizable, ssizemove for `notify_size_move(.., post_msg = !ssizemove, ..)`, edges, mdi).
2. `Finish { cancel, shift }` (hollow mode).
3. Move frame: after edge snapping, `zone_move::drag_zone(&conf, hwnd, pt)` ->
   `zone_move::outer(..)`, restore flag `SNAPPED | SNZONE` (S5 spec 3.5);
   `restore_old_win` skips when `zones::active()`; `clear_restore_on_resize`
   mask gains `SNZONE`; `finish`: `zone_ui::hide_preview_unless_forced()`.
4. FancyZones restore data in `restore_flag` / `restore_data` /
   `clear_restore_data` when `zones::fancy_zone() != 0` (S5 spec 3.11, props
   `FzRestoreSize`, `FzZones`).
5. Ctrl cursor trap reads `worker::CTRL` (S3 spec 3.11).
6. Keep every helper of section 4 (signatures fixed); `place` may gain MDI /
   SSizeMove handling inside.

## 9. Overlaps resolved

* One action parser (`action.rs`); one `strtoi` / `hex_tokens` (`config.rs`);
  one `Dir`; one gate (`gate.rs`, replaces S3 `gate.rs` plan, S4
  `targets::Names/is_fullscreen/resizable`, S6 `actions::gate`).
* Own windows: refused by class prefix, not by pid (Test Windows must stay draggable).
* Suspend lives in hooks (S3); no `suspend.rs`. ScrollLockState is in `InputConf`.
* Wheel action slots live in `ButtonActions` (S3); `WheelConf` holds only wheel parameters.
* NStacked/PStacked clicks and the wheel cycling share S1's ActionAltTab;
  window enumerations and `alt_tab_able` are S2b's (`winlist`).
* Roll, Lower, Maximize wheel forms: S2a `actions::run` with `ctx.delta`.
  Mute and Transparency (click and wheel): S1.
* Pins (TopmostIndicator, PinColor, PinRate): S2a. MenuAccelMap /
  NumberMenuItems: S2b.
* LongClickMove, GRAB and REHOOK timers: S3.
* `-af` / `-ap`: S7a parses and posts `WM_AS_ACTION`; S6 handles it (not WM_HOTKEY).
* Test Windows and the zone layout editor windows: S7b (UI thread); S5
  provides the zone data and the tray items, which call `ui::request`.
* SnapToCorner: math in `corner.rs`, execution in `worker::snap_corner(a, &ctx)`
  (S3, done; `dispatch` routes SideSnap / ExtendSnap / ExtendTNEdge /
  MoveTNEdge there, not to `actions::run`). S3's double-right-click only
  dispatches SideSnap / ExtendSnap.
* Session-bound worker commands (Lock, MaxCombo) are Cmd variants; all other
  one-shot work uses `worker::run`.
* Ini reading: `config::Ini` / `win::ini_section` / `win::ini_set` (S5, S6,
  S7 do not add their own).

## 10. Temporary behaviour kept by F

* (removed by S3) `hooks::legacy()`: every action now reaches `dispatch`, so
  a click bound to a not-yet-ported action (dni `MMB=Menu`, `LMBR=SideSnap`)
  is swallowed and does nothing until its group lands. The template keeps
  `MMB=Nothing` until S2b.
* `actions::run` keeps the pre-port bodies of those six actions. S2a
  replaces them with the C-accurate ones.
* (removed by S4) `MoveConfig` now loads the dni defaults (`MoveConfig::load`).

## 11. Wave-2 checklist

Checked against the code before wave 2: every item of section 4 exists with the signature above,
every group config struct is loaded by `Config::from_ini`, every `win/*.rs` file exists and is
declared in `win/mod.rs`, and every call site below is wired to the stub, so each group builds and
tests its own files alone. Fixed in this step: `zone_move::drag_zone` gained `fast` and is only asked
for resizable non-MDI sessions; `ZoneConf::enabled()` replaces the `zones::active()` proxy in
`aero_move_snap`; the Shift nudge and the extra-button zone toggle in hooks.rs only act on a Move drag
that follows the cursor; the tray menu shows the zone items; `embed-resource = "3"` (3.0.12) is a
build-dependency (unused until `build.rs` exists).

Every group: edit only your files (section 1); keep the section-4 signatures; drop `STUB(..)` and the
module `#![allow(dead_code, unused_variables)]` once real; `unsafe` only in your `win/*.rs` with a
`SAFETY:` comment per non-trivial block; pure logic in your forbid-unsafe modules with unit tests;
append your ini keys (dni defaults) to `AltSnap.ini` and keep `template_parses_to_defaults` green;
anything outside your files goes in your result as a request. Spec paths are relative to the specs
folder; where a spec's "integration edits" table contradicts this contract, the contract wins.
Before you finish: `cargo build --release`, `cargo test --release`, `cargo clippy --release
--all-targets` with zero warnings (`--target-dir target\agent` if the exe is locked).

### S1 wheel

* Files: `src/wheel.rs`, `src/wheel_act.rs`, `src/wheel_math.rs`, `src/win/wheel.rs`, `src/win/audio.rs`.
* Fill: `WheelConf` + `load` (MinAlpha, AlphaDelta, AlphaDeltaShift, ZoomFrac, ZoomFracShift,
  [Blacklist] Scroll, IScroll); `wheel::on_wheel` (gate `gate::target(pt, c, i.hittest, true)` or
  `i.drag`, `gate::move_off`, Scroll/IScroll lists, per-action pass rules, notches in `acc`,
  `action::dispatch` with `Source::Wheel`, `delta`, `child` for HScroll); `wheel_act::run` (Mute,
  Volume, Transparency click + wheel, AltTab, NPStacked, NPStacked2, and the NStacked/NStacked2/
  PStacked/PStacked2 clicks as +-120, HScroll, Zoom, Zoom2); `wheel_math` pure fns + tests;
  `win/wheel.rs` wrappers; `win/audio.rs` COM (features Com and Media_Audio are enabled).
* Wired for you: `hooks::wheel` picks the slot (plain/B, T/TB with `hittest`, M/MB/R/RB with
  `drag: Some(hwnd)`), locks MV/RZ/CL combos itself, drops a stale hotkey, calls `on_wheel` only for
  a non-Nothing action and applies `block`, `lock` (Cmd::Lock), `acted` (no click replay),
  `blockaltup`; a drag-time wheel is always swallowed. `action::dispatch` routes your actions to
  `wheel_act::run` on the worker. Roll, Lower, Maximize wheel forms go to S2a (`ctx.delta`),
  NPLayout to S5.
* Uses (other groups' stubs until they land): `winlist::collect` / `alt_tab_able` (empty / false
  now; drop topmost windows yourself if you keep spec D3), `actions::really_set_foreground`,
  `worker::{place, restore_to_monitor_size, snap_targets, kick_back, clear_restore_on_resize,
  restore_data, set_restore_data}`, `geom::resize_snap_xy`.
* Spec S1-wheel.md: section 1 (not 1.2.7-1.2.9), 2.2, 2.4, 3.1-3.8, 3.10, 3.13-3.15, 4, 7, 9.
  Not 3.9, 3.11, 3.12 (S2a), not 6.2/6.4/6.5 (superseded by sections 3-5 here).

### S2a actions

* Files: `src/actions.rs`, `src/actgeom.rs`, `src/pin.rs`, `src/win/wnd.rs`, `src/win/process.rs`,
  `src/win/pinwin.rs`.
* Fill: `ActionsConf` + `load` (TopmostIndicator, PinColor via `config::hex_tokens`, PinRate,
  [Blacklist] Pause); `actions::run` (replace the six pre-port bodies; every action of dispatch's
  last arm, plus the wheel forms of Roll, Lower, Maximize when `ctx.delta != 0`); `actions::center`;
  keep `really_set_foreground` as is (S1, S2b, hooks use it); `pin::{create, destroy_for,
  destroy_all, on_message}` and the `AltSnapRs-Pin` class in `win/pinwin.rs`; `win/process.rs`
  (Kill/Pause/Resume/RevealExe, raw-dylib ntdll); `actgeom` pure + tests.
* Wired for you: `action::dispatch` -> `actions::run` on the worker (Restore, Minimize, Maximize,
  Center, Center2, AlwaysOnTop, Close, Lower, Focus, Borderless, Kill, Pause, Resume, RevealExe,
  MaximizeHV, MinAllOther, MoveOnOff, Step, Roll); hooks dispatch the double-click defaults (Roll
  fl 0 with Shift, Minimize with Ctrl, Maximize) and use `really_set_foreground` for AutoFocus/Ctrl;
  `hooks::disable` -> `pin::destroy_all()`. SideSnap/ExtendSnap/ExtendTNEdge/MoveTNEdge are done
  (`worker::snap_corner`).
* Notes: AlwaysOnTop runs on the worker and creates the pin with `app::post(move || pin::create(h))`;
  pins read `hooks::conf()` (main thread); pin right-click -> `winlist::track_topmost(pt)`; one-shot
  moves use `worker::place`; `ctx.ignore_pt()` picks the window's monitor instead of the cursor's.
* Spec S2-actions-menu.md: 1.1, 1.2, 1.5, 1.6 (MoveOnOff), 2 (ActionsConf keys), 3.1, 3.5-3.14,
  3.16, 3.17, 3.22, 3.24, 4.1, 4.2, 4.4, 7, 9; S1-wheel.md 3.9, 3.11, 3.12 (wheel forms); S6 3.6.x as
  a cross-check. Not 3.2-3.4, 3.15, 3.23 (done by S3).

### S2b menus

* Files: `src/menus.rs`, `src/winlist.rs`, `src/unikey.rs`, `src/win/menu.rs`.
* Fill: `MenuConf` + `load` (ACMenuItems, MenuZoom, MaxMenuWidth, RCCloseMItem, NumberMenuItems,
  MenuAccelMap, MenuShowEmptyLabelWin, MenuShowOffscreenWin, UniKeyHoldMenu); `menus::{action_menu,
  ori_click, close_menus, menu_open, on_message}`; `winlist::{alt_tab_able, collect, track,
  track_topmost}` (ListKind semantics in section 4); `unikey::on_key`; `win/menu.rs` (owner-draw,
  feature Win32_UI_Controls is enabled).
* Wired for you: dispatch Menu / OriClick -> `app::post(menus::..)` (main); StackList, StackList2,
  AltTabList, AltTabFullList -> `winlist::track` (any thread: build with `worker::run`, show with
  `app::post`); hooks call `close_menus()` on hotkey down, in `init` and in `disable`, Esc is
  blocked when it closed a menu, Alt autorepeat is blocked while `menu_open()`; `unikey::on_key` is
  the last step of an unconsumed key-down and of an unhandled key-up; `app::on_message` ->
  `menus::on_message` (after hooks and shortcuts, before zone_ui and tray).
* Notes: return None from `on_message` when no AltSnap menu is open (the tray menu has the same
  owner) and for broadcasts; never TrackPopupMenu inside a hook callback; OriClick = set the cursor
  to `ctx.pt`, then `worker::send(Cmd::Click { button: ctx.button, pt: ctx.pt, tick: win::tick() })`.
* Spec S2-actions-menu.md: 1.3, 1.4, 1.7, 2 (menu keys), 3.18-3.21, 3.25, 4.3, 7, 9; S6 3.2.4.

### S5 zones

* Files: `src/zones.rs`, `src/zone_move.rs`, `src/zone_ui.rs`, `src/win/zones.rs`.
* Fill: `ZoneConf` + `load` + `enabled()`; hook side `on_drag_start` (ACTIVE =
  `(UseZones&9 == 9) ^ shift`), `on_shift` (true when the frame must be redone), `on_ctrl`, `toggle`
  (UseZones&1: flip ACTIVE, true); `rects`, `layout_rez`, `layout`; `zone_move::{drag_zone, outer,
  run}`; `zone_ui::{reload (layouts, preview, FANCY, layout number), shutdown, step_layout,
  set_layout, hide_preview_unless_forced, on_message (WM_AS_LAYOUT; WM_DISPLAYCHANGE and
  WM_SETTINGCHANGE return None), menu_items, on_menu}`; preview window `AltSnapRs-Zones` in
  `win/zones.rs` (TIMER_ZONES on the app window, or timers on your own window).
* Wired for you: hooks call `on_drag_start` before `Cmd::Start` (Move and Resize), `on_shift` on the
  first Shift press and on release (any time; the Move nudge only for a moving, unlocked Move drag),
  `on_ctrl` on real Ctrl down, `toggle` on an extra button during a Move drag (no combo action, not
  MB5, not MMMaximize&1), `set_active(false)` at unhook, `zone_ui::reload` in `enable`,
  `zone_ui::shutdown` in `disable`; the worker calls `drag_zone` each Move frame after edge snapping
  (resizable non-MDI only, with `fast`), applies `outer` (again after a restore), stores
  `SNAPPED | SNZONE`, skips RestoreOldWin while `active()`, keeps SNZONE data on resize, gates
  AeroMoveSnap with `c.aero || c.zones.enabled()`, calls `hide_preview_unless_forced()` at the end
  and reads FancyZones props when `fancy_zone() != 0`; dispatch MZone/XZone -> `zone_move::run`
  (worker), NLayout/PLayout/NPLayout -> `zone_ui::step_layout` (main); app -> `zone_ui::on_message`;
  tray -> `menu_items()` / `on_menu(100..=199)`.
* Notes: Test Windows and the layout save are S7b's (`ui::request(NewTestWindow(Some(vis)))`,
  `SaveLayout(n)`, `CloseTestWindows`); `-lN` arrives as WM_AS_LAYOUT; LayoutNumber is written from a
  short-lived thread with `win::ini_set`; MZone/XZone move with `worker::place`.
* Spec S5-zones.md: all of 1-3 and 7-9 except 3.10 (S7b); 4.1/4.2 for `win/zones.rs`; 3.4, 3.5,
  3.11 and 6.4 integration edits are done.

### S6 shortcuts

* Files: `src/shortcuts.rs`, `src/inputseq.rs`, `src/win/hk.rs`.
* Fill: `KbConf` + `load` (UsePtWindow, `ini.lines("KBShortcuts")` binding lines via
  `Action::parse` + `config::strtoi`, [Input] Shrt0..ShrtZ via `config::hex_tokens`);
  `shortcuts::{enable, disable, on_message}` (WM_HOTKEY; WM_AS_ACTION wp 1 pointed / 0 foreground,
  lp `Action::unpack`); `inputseq::play` (one SendInput batch, MAGIC-tagged, in `win/hk.rs`).
* Wired for you: `hooks::enable` -> `shortcuts::disable` (on reload) + `enable(app, &c)`;
  `hooks::disable` -> `disable(app)`; `app::on_message` -> `shortcuts::on_message` (second, after
  hooks); dispatch Shrt -> `inputseq::play` on the worker; S7a posts WM_AS_ACTION for `-af`/`-ap`.
* Notes: target = foreground or root under `win::message_pos()` (UsePtWindow / `-ap`), then
  `gate::allowed` (Kill, Pause, Resume, ASOnOff ungated), `Ctx` with `Source::Keyboard { pointed }`,
  shift/ctrl false, then `action::dispatch`. LongClickMove, REHOOK, pins and suspend from the S6
  spec are done by S3 or owned by S2a.
* Spec S6-kbshortcuts.md: 1.1-1.4, 2 (KBShortcuts, Shrt), 3.2.1-3.2.3, 3.3.1-3.3.3, 3.4 (as
  `gate::allowed`), 3.7, 4 (`hk.rs`), 7, 9. Not 3.3.4 (S7a), 3.6 (S2a), 3.8-3.11.

### S7a app shell

* Files: `build.rs`, `res/*`, `assets/tray-suspended.ico`, `src/lang.rs` (loader part only:
  `Lang::from_text`, `reload_from_ini` and private helpers; keep the API), `src/cmdline.rs`,
  `src/instance.rs`, `src/autostart.rs`, `src/tray.rs`, `src/main.rs`, `src/win/sys.rs`.
* Fill: `Lang::from_text`, `reload_from_ini`; `cmdline::parse`; `instance::forward` (WM_AS_* to the
  running instance; `-af`/`-ap` -> WM_AS_ACTION with `Action::parse(..).pack()`, `-lN` ->
  WM_AS_LAYOUT); `autostart::{read, write}`; the tray (three icons, themes, hidden state, localized
  menu, suspended = `hooks::is_suspended()`); start-up in `main.rs`; `win/sys.rs`; `build.rs` with
  embed-resource (already a build-dependency) and the files of `specs/S7-res`.
* Wired for you: app routes WM_AS_UPDATETRAY / ADDTRAY / HIDETRAY to the tray, WM_AS_RELOAD to
  `hooks::enable` + `lang::reload_from_ini` + `tray::reload`, everything else last to
  `tray::on_message`; WM_CLOSE / WM_DESTROY / WM_ENDSESSION quit; hooks post `tray::update` on
  VK_SCROLL and in `toggle_suspend`; `lang_en.rs` already equals `specs/S7-lang_en_us.rs`.
* Notes: keep the zone part of the tray menu (`zone_ui::menu_items`, ids 100..=199 ->
  `zone_ui::on_menu`) and the TaskbarCreated UIPI allowance; the tray uses ids 1..=99; settings and
  "edit ini" go through `ui::request`.
* Spec S7-gui-lang-tray.md: 0, 1.1-1.4, 1.12, 1.13, 2, 3.1-3.7, 3.9-3.11, 6.1 (lang, cmdline,
  instance, autostart, tray, build.rs rows), 7, 9. 3.4 and 3.12 are done (app.rs, config.rs).

### S7b settings GUI

* Files: `src/ui/*.rs` (copy `specs/S7-ids.rs` to `src/ui/ids.rs`), `src/win/ui.rs`.
* Fill: `ui::request` and the UI thread (started on the first request, ends with its last window),
  property sheet and the six pages, Advanced Action dialog, Identify finder (`AltSnapRs-Finder`,
  `win::input::nc_hit_test`), Test Windows (`AltSnap-Test`, draggable), `SaveLayout`,
  `NewTestWindow`, `CloseTestWindows`, `OpenIni` (`config::ensure_ini` + `win::shell_open`),
  `Elevate`.
* Wired for you: app -> `ui::request(OpenConfig(page 0..=5) / CloseConfig)`; S7a's tray and S5's zone
  menu call `ui::request`.
* Notes: never touch `hooks::*` or `Config` from the UI thread; write with `win::ini_set`, then post
  WM_AS_RELOAD to `win::app_window()`; labels from `lang::current()` / `generation()`; the dialog
  templates come from S7a's `res/altsnap.rc`, so they only load once both groups are merged.
* Spec S7-gui-lang-tray.md: 1.5-1.11, 3.8, 3.13-3.18, 4 (`win/ui.rs`), 5, 6.1 (ui rows), 7, 9.

## 12. Wave 2 integrated

**Landed** (each group's own files copied as reviewed): S1 wheel, S2a actions + pins, S2b menus +
window lists + UniKey, S5 zones, S6 shortcuts, S7a shell (`build.rs`, `res/`, tray, lang loader,
cmdline, instance, autostart, main), S7b settings GUI (`src/ui/*`, `win/ui.rs`). `AltSnap.ini` merged by
section with every group's keys (dni defaults) and `MMB=Menu`. Build, tests (144) and clippy
`--all-targets` are clean. No `STUB(` marker is left; every `dispatch` arm reaches a real handler
(wheel-only actions ignore click / key / menu sources on purpose, C parity).

**Shared edits applied:** `worker.rs` `Worker::end` keeps an alpha changed by a wheel Transparency
combo (S1); `worker.rs` `place` / `restore_window_to` are MDI-aware via `mdi_of` (S1, CONTRACT 8.6);
`hooks.rs` `init` closes our menus only after the gate accepts the click (S2b, bug 4); class
`AltSnapRs-Pick` added to section 6 (S7b).

**Conflicts resolved:** S1 and S2a both asked for the MDI `place` fix; S1's form was applied
(`restore_window_to` itself becomes MDI-aware, so it keeps its caller and needs no allow). Section 10's
"MMB=Nothing until S2b" no longer applies. Duplicates removed in favour of one copy: S7b's
`ui/langs.rs` -> `lang::{list, pick, auto_code, LangInfo}`; `win::ui::{is_elevated, shell_runas,
uac_enabled, ui_locale_name}` -> `win::sys::{is_elevated, shell_runas}`, `autostart::uac_enabled`,
`lang::auto_code`; `ui::sheet::strip_accel` -> `lang::strip_accel`; `ui::testwin::zone_key` ->
`zones::zone_key`; S5's window-enumerating `test_windows_open` -> `ui::test_windows_open` (atomic).
Stale item-level `allow(dead_code)` lines of S2b, S5, S7a and S7b were dropped.

**Not applied:** the README requests of S6 and S7a (README.md is not edited by the integrator).

**Remaining:** F's module-level `#![allow(dead_code)]` in `action.rs`, `app.rs`, `config.rs`,
`gate.rs`, `win/mod.rs` now cover only 15 unused contract items (`app::*_CLASS` names and
`TIMER_ZONES`, `Action::{RESIZE, new, name}` and `Ini::from_text` outside tests,
`win::is_fullscreen`, `KeyEvent.{flags, time}`, `MouseEvent.flags`); item allows remain in `geom.rs`
(restore flags), `worker::is_any_snapped`, and the generated `lang_en` / `ui::ids`. `hooks::disable`
returns early when the keyboard hook failed to install, leaving S6 hotkeys and pins in place (S3 edge
case). Nothing has been live-tested; each group's spec section 7.2 checklist is still open.

## 13. Bug hunt 2 fixes

Merged from groups ga, gb, gc, gd. Build, tests (148) and clippy `--all-targets` are clean. Live-tested after the merge (34 checks, plus the hung-target pin test below).

- B01: the pin is created hidden and shown by `SetWindowPos(SWP_SHOWWINDOW)`; `ShowWindow` is only used for `SW_HIDE`, so the main thread never waits on the pinned app.
- B02: the pin has no owner (no attached input queues); `pin::tick` restacks it right above its target and `WM_DESTROY` reads the target from `PINS`.
- B04: `Worker::start` no longer refuses a busy target; a busy hollow commit, maximize and `place()` are posted with `SWP_ASYNCWINDOWPOS` (`place_async`).
- B05: `restore_old_win` keeps the grab point of a rolled window (`rolled_offset`), C's ROLLED override.
- B06: `actions::really_set_foreground` returns early when the window does not answer (`wm::responds`), so the worker never blocks on a frozen window.
- B07: `gate::target_for(.., allow_hung)` and `gate::hung_ok(ac)`: posted / process-level actions work on hung windows; the action menu re-checks `is_hung` before other items.
- B08: `snap_corner` uses `mdi_of`, so an MDI document snaps inside its MDIClient against its siblings.
- B09: an empty `Hotkeys=` means no keyboard trigger; only a missing key defaults to A4 A5.
- B10: `create_app_window` calls `ImmDisableIME` for the main thread (raw-dylib imm32).
- B13: `menus::done` takes `PREV`; the tray menu is tracked as `Kind::Tray` via `menus::tray`, so a menu request while it is open closes it and runs next.
- B14: `on_key` hit-tests an XXButtons key only on its first press, not on autorepeat.
- B15: HScroll builds `MK_*` flags in the right order (Ctrl -> `MK_CONTROL`, Shift -> `MK_SHIFT`).
- B16: `unhook_mouse` keeps Ctrl/Shift state while the keys are physically down; `stop()` and `disable()` still clear it.
- B17: `win::hook_desktop_switch` (EVENT_SYSTEM_DESKTOPSWITCH) calls `hooks::on_desktop_switch`, which stops any drag on lock / UAC / Ctrl+Alt+Del.
- B18: StackList / AltTab list menus on an MDI document list its sibling documents and activate the pick inside its frame (`collect_in`).
- B19: an item chosen from a menu opened by a keyboard shortcut on the foreground window keeps the `Keyboard{pointed:false}` source (`menus::chosen`).
- B20: Apply keeps a stored nonzero Bool value such as `StickyResize=2` (`sheet::keep_on`).
- B21: switching TopmostIndicator off destroys the pins and leaves their windows topmost.
- B22: the `AltSnap.ini` template lists `Bottommost=*|RainmeterMeterWindow`.
- B24: action combos match names exactly; shortcut names are saved with their canonical spelling from `action::NAMES`.
- B25: an item chosen from a menu runs with delta 0 (as a click), even from a wheel-opened menu.
- B26: a list menu bound to a wheel slot builds as `Source::Mouse` (target's monitor, minimized windows included).
- B27: `ole32.dll` is delay-loaded (`/DELAYLOAD`, `delayimp`), so it loads on first use, not at start-up.
- B30: `lang::reload_from_ini` skips listing `Lang\*.ini` when the requested code is already current.
- `lang::BUILT_IN` (`assets/lang/*.ini`, UTF-8) is compiled in, because the auto update replaces only the exe; a `Lang\*.ini` file with the same code replaces its built-in one. A new `Sid` needs a translation in each of them (test `built_in_languages`).
- Pin follow-up (found live): a new pin waits up to `PENDING_MS` (10 s) for its owner to become topmost, because a busy owner applies the asynchronous change late; before, the pin removed itself and the window stayed topmost without an indicator. Live: main-thread latency stayed at 16 ms while the target was hung for 4 s; after it woke the window was topmost with its pin, and a second toggle removed both.

## 14. Live round 3 (volume, process actions, frozen windows)
Live-tested (all pass): Alt+wheel Volume down/up, staying muted while going down, unmute-only while going up, mute at the bottom (system volume and mute restored afterwards); Pause, Resume and Kill on a separate-process window.
- Found live: a frozen app's "Not Responding" window is a DWM `Ghost` owned by dwm.exe, above AltSnap's integrity level. Windows does not deliver input aimed at it to AltSnap's low-level hooks (a medium-integrity `PostMessage` to it fails with error 5), so Alt+click on a Ghost never reaches `hooks::mouse` (C has the same limit; only `uiAccess` would lift it). Keyboard shortcuts and `-af`/`-ap` arrive as `WM_HOTKEY` / `WM_AS_ACTION`, which UIPI does not filter, and `actions::ghost_target` maps the Ghost to the hung window: bind `[KBShortcuts] Kill` to end a frozen app. Before DWM ghosts it (about 5 s), the hung window itself still takes Alt+click Kill. Test note: UIPI also refuses injected input onto the Ghost (SendInput clicks and SetCursorPos never get there), so none of this can be checked by injection; with a physical mouse the hook is expected to miss it the same way (not verified). The keyboard route was checked in pieces: WindowFromPoint at the Ghost returns the Ghost, and every Win32 step of `signal()` succeeds on it from a medium-integrity process.
- `gate::allowed(.., allow_hung)` and `shortcuts::run`: keyboard and `-ap` actions use `hung_ok` like the mouse path (a Ghost also reads as hung to `IsHungAppWindow`), so Close / Minimize shortcuts work on a frozen foreground window.
- `gate::hung_ok` includes Volume and Mute (they never touch the window); the wheel path calls `target_for(.., hung_ok)`, so Alt+wheel volume works over a frozen window, as in C.
- `hooks::hook_mouse`: with KeepMouseHook=0 every hotkey press installs a fresh WH_MOUSE_LL hook, so a hook Windows removed silently (timed out) cannot leave mouse actions dead behind a stale handle.
- `hooks::on_desktop_switch` renews the WH_KEYBOARD_LL hook (new one in, then the old one out), the only recovery for a keyboard hook Windows removed silently, e.g. after sleep.
