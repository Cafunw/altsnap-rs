//! Snap layouts / grids ([Zones] section), pure zone queries (zones.c), and
//! the state shared by the hook (writes) and the worker (reads).
#![forbid(unsafe_code)]

use crate::action::Dir;
use crate::config::{hex_tokens, strtoi, Config, Ini};
use crate::geom::{clamp, Pt, Rect};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

pub const MAX_LAYOUTS: usize = 10;
pub const MAX_ZONES: usize = 2048;

/// dni defaults of GridNx / GridNy (layouts 0..=2; the code default is 0).
const DEF_GRID: [(u16, u16); MAX_LAYOUTS] = [(3, 2), (4, 3), (2, 2), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0)];
/// Zone coordinates are kept in this range so no sum or size can overflow.
const COORD_MAX: i32 = 1 << 24;

/// [Zones] UseZones, ZSnapMode, InterZone, ShowZonesPrevw, ZonesPrevwOpacity,
/// ShowZonesOnChange, ZonesPrevwBGCol, ZonesPrevwBDCol, MaxLayouts,
/// LayoutNumber, GridNx*/GridNy*, FancyZone, Zone*/AZone*..IZone*.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZoneConf {
    /// Bits: 1 on, 2 grid mode, 4 span from the Shift point without Ctrl,
    /// 8 zones without Shift (Shift turns them off).
    pub use_zones: u8,
    /// 0 the zones under the cursor, 1 the nearest centre, other: never snaps.
    pub snap_mode: u8,
    /// Tolerance in px within which several zones are joined.
    pub inter_zone: i8,
    pub show_prevw: bool,
    /// 0 outlines only, 1..=254 translucent, 255 opaque.
    pub prevw_opacity: u8,
    /// Preview time on a layout change, x100 ms (0: off).
    pub show_on_change: u8,
    /// COLORREF of the preview fill and of the zone outlines.
    pub prevw_bg: u32,
    pub prevw_bd: u32,
    /// Layouts offered for cycling and in the tray (0..=10).
    pub max_layouts: u8,
    /// Active layout from the ini (0..=9).
    pub layout_number: u8,
    /// 0 off, 1 restore FancyZones-snapped windows (DPI scaled), 2 unscaled.
    pub fancy_zone: u8,
    /// (GridNx, GridNy) per layout (grid mode).
    pub grids: [(u16, u16); MAX_LAYOUTS],
    /// Zone<i> keys per layout; only read in custom mode (UseZones & 3 == 1).
    /// Shared with `Layouts`, so the zones are held once.
    pub custom: Arc<[Vec<Rect>; MAX_LAYOUTS]>,
}

impl Default for ZoneConf {
    /// dni defaults (no ini).
    fn default() -> Self {
        ZoneConf::load(&Ini::default())
    }
}

impl ZoneConf {
    pub fn load(ini: &Ini) -> Self {
        let num = |k: &str, d: i32| ini.num("Zones", k, d);
        // C readhotkeys: up to 3 hex bytes, red first; missing or empty key: the default.
        let color = |k: &str, d: &str| {
            let s = ini.get("Zones", k).filter(|s| !s.is_empty()).unwrap_or(d);
            hex_tokens(s, 3).iter().enumerate().fold(0, |c, (i, t)| c | (t & 0xFF) << (8 * i))
        };
        let grids = std::array::from_fn(|i| {
            let sfx = if i == 0 { String::new() } else { i.to_string() };
            let (dx, dy) = DEF_GRID[i];
            (num(&format!("GridNx{sfx}"), dx.into()) as u16, num(&format!("GridNy{sfx}"), dy.into()) as u16)
        });
        let use_zones = num("UseZones", 0) as u8;
        let custom = if use_zones & 3 == 1 { parse_zones(ini.lines("Zones")) } else { Default::default() };
        ZoneConf {
            use_zones,
            snap_mode: num("ZSnapMode", 1) as u8,
            inter_zone: num("InterZone", 32).clamp(-128, 127) as i8,
            show_prevw: num("ShowZonesPrevw", 1) as u8 != 0,
            prevw_opacity: num("ZonesPrevwOpacity", 128) as u8,
            show_on_change: num("ShowZonesOnChange", 12) as u8,
            prevw_bg: color("ZonesPrevwBGCol", "FF FF FF"),
            prevw_bd: color("ZonesPrevwBDCol", "00 00 00"),
            max_layouts: (num("MaxLayouts", 4) as u8).min(MAX_LAYOUTS as u8),
            layout_number: (num("LayoutNumber", 0) as u8).min(MAX_LAYOUTS as u8 - 1),
            fancy_zone: num("FancyZone", 0) as u8,
            grids,
            custom: Arc::new(custom),
        }
    }
    /// UseZones & 1. The worker's AeroMoveSnap gate reads it (C `!Aero && !(UseZones&1)`).
    pub fn enabled(&self) -> bool {
        self.use_zones & 1 != 0
    }
    /// UseZones & 2: layouts are grids of every monitor.
    pub fn grid_mode(&self) -> bool {
        self.use_zones & 2 != 0
    }
}

/// `Zone<i>` / `AZone<i>`..`IZone<i>` key: (layout, index). Case-insensitive,
/// the index written as C does (no sign, no leading zero).
fn zone_index(k: &str) -> Option<(usize, usize)> {
    let (lay, rest) = match k.as_bytes().first()?.to_ascii_uppercase() {
        c @ b'A'..=b'I' => (usize::from(c - b'@'), &k[1..]),
        _ => (0, k),
    };
    let num = rest.get(..4).filter(|z| z.eq_ignore_ascii_case("zone")).map(|_| &rest[4..])?;
    if num.is_empty() || !num.bytes().all(|c| c.is_ascii_digit()) || (num.len() > 1 && num.starts_with('0')) {
        return None;
    }
    Some((lay, num.parse().ok().filter(|&i| i < MAX_ZONES)?))
}

/// Ini key of zone `idx` of `layout` (hooks.h ZidxToZonestr).
pub fn zone_key(layout: usize, idx: usize) -> String {
    match layout {
        0 => format!("Zone{idx}"),
        l => format!("{}Zone{idx}", char::from(b'@' + l as u8)),
    }
}

/// Every layout's zones from the section lines: first occurrence of a key
/// wins, a layout ends at its first missing or malformed index (one pass).
fn parse_zones(lines: &[String]) -> [Vec<Rect>; MAX_LAYOUTS] {
    let mut slots: [Vec<Option<&str>>; MAX_LAYOUTS] = Default::default();
    for l in lines {
        let Some((k, v)) = l.split_once('=') else { continue };
        let Some((lay, idx)) = zone_index(k.trim()) else { continue };
        let s = &mut slots[lay];
        if s.len() <= idx {
            s.resize(idx + 1, None);
        }
        s[idx].get_or_insert(v.trim());
    }
    slots.map(|s| s.iter().map_while(|v| v.and_then(parse_zone)).collect())
}

/// `L,T,R,B,` (zones.c ReadRectFromini). Four non-empty fields read with C
/// strtoi; the trailing comma is optional (C silently ended the layout).
pub fn parse_zone(v: &str) -> Option<Rect> {
    let mut f = v.split(',');
    let mut n = [0i32; 4];
    for x in &mut n {
        let s = f.next().filter(|s| !s.is_empty())?;
        *x = strtoi(s).clamp(-COORD_MAX, COORD_MAX);
    }
    Some(Rect::new(n[0], n[1], n[2], n[3]))
}

// ------------------------------------------------------------ layouts

/// The zones of every layout in screen pixels: the custom ones, or grids cut
/// from the monitors' work areas. Immutable once published (`set_layouts`).
#[derive(Debug, Default)]
pub struct Layouts {
    pub rects: Arc<[Vec<Rect>; MAX_LAYOUTS]>,
    pub grid: bool,
    pub grids: [(u16, u16); MAX_LAYOUTS],
}

/// A grid layout exists (zones.c ReadGrids).
fn grid_ok(nx: u16, ny: u16) -> bool {
    nx != 0 && ny != 0 && usize::from(nx) * usize::from(ny) <= MAX_ZONES
}

impl Layouts {
    /// `mons`: work areas in EnumDisplayMonitors order (grid mode only).
    pub fn build(z: &ZoneConf, mons: &[Rect]) -> Self {
        let grid_mode = z.grid_mode();
        let rects = if grid_mode {
            Arc::new(std::array::from_fn(|i| {
                let (nx, ny) = z.grids[i];
                if grid_ok(nx, ny) { grid(mons, nx, ny) } else { Vec::new() }
            }))
        } else {
            Arc::clone(&z.custom)
        };
        Layouts { rects, grid: grid_mode, grids: z.grids }
    }
    /// Zones of layout `n` (empty when out of range).
    pub fn get(&self, n: usize) -> &[Rect] {
        self.rects.get(n).map_or(&[], Vec::as_slice)
    }
    /// GetLayoutRez: size of the bounding box of layout `n` (grid mode: the
    /// grid dimensions); None when it has no zones.
    pub fn rez(&self, n: usize) -> Option<(i32, i32)> {
        let n = n.min(MAX_LAYOUTS - 1);
        if self.grid {
            let (nx, ny) = self.grids[n];
            return grid_ok(nx, ny).then_some((nx.into(), ny.into()));
        }
        bounds(self.get(n)).map(|u| (u.w(), u.h()))
    }
}

/// Plain min/max box of all rects, empty ones included (UnionMultiRect).
fn bounds(rs: &[Rect]) -> Option<Rect> {
    let (f, rest) = rs.split_first()?;
    Some(rest.iter().fold(*f, |u, r| Rect::new(u.left.min(r.left), u.top.min(r.top), u.right.max(r.right), u.bottom.max(r.bottom))))
}

/// `nx` x `ny` cells per monitor, column-major, exact integer edges (GenerateGridZones).
pub fn grid(mons: &[Rect], nx: u16, ny: u16) -> Vec<Rect> {
    let (nx, ny) = (i64::from(nx), i64::from(ny));
    let at = |o: i32, k: i64, size: i32, n: i64| o + (k * i64::from(size) / n) as i32;
    let mut v = Vec::with_capacity(mons.len() * (nx * ny) as usize);
    for m in mons {
        for i in 0..nx {
            for j in 0..ny {
                v.push(Rect::new(at(m.left, i, m.w(), nx), at(m.top, j, m.h(), ny), at(m.left, i + 1, m.w(), nx), at(m.top, j + 1, m.h(), ny)));
            }
        }
    }
    v
}

/// GetBestLayoutFromMonitors (custom mode): after a display change, the first
/// layout whose size equals the union of the work areas, unless the current
/// one already fits or is empty. Grid mode: None (the grids are rebuilt).
pub fn best_layout(l: &Layouts, cur: u8, mons: &[Rect], max_layouts: u8) -> Option<u8> {
    if l.grid {
        return None;
    }
    let cur_rz = l.rez(cur.into())?;
    let u = bounds(mons)?;
    let mon_rz = (u.w(), u.h());
    if cur_rz == mon_rz {
        return None;
    }
    let i = (0..MAX_LAYOUTS).find(|&i| l.rez(i) == Some(mon_rz))? as u8;
    (i != cur && i < max_layouts).then_some(i)
}

/// Next / previous layout modulo `max` (None when `max` is 0: C divided by 0).
pub fn step_layout(cur: u8, max: u8, forward: bool) -> Option<u8> {
    let (cur, max) = (u16::from(cur), u16::from(max));
    (max != 0).then(|| ((if forward { cur + 1 } else { cur + max - 1 }) % max) as u8)
}

// ------------------------------------------------------------ zone queries

pub const fn inflate(r: Rect, d: i32) -> Rect {
    Rect::new(r.left - d, r.top - d, r.right + d, r.bottom + d)
}
const fn is_empty(r: &Rect) -> bool {
    r.right <= r.left || r.bottom <= r.top
}
/// Win32 UnionRect: empty rects are ignored.
pub fn union(a: Rect, b: Rect) -> Rect {
    if is_empty(&a) {
        b
    } else if is_empty(&b) {
        a
    } else {
        Rect::new(a.left.min(b.left), a.top.min(b.top), a.right.max(b.right), a.bottom.max(b.bottom))
    }
}
fn center(r: &Rect) -> Pt {
    let mid = |a: i32, b: i32| ((i64::from(a) + i64::from(b)) / 2) as i32;
    Pt { x: mid(r.left, r.right), y: mid(r.top, r.bottom) }
}
/// PtDist2: squared half-distance (arithmetic shift as C), in i64 (C overflowed).
fn dist2(p: Pt, q: Pt) -> i64 {
    let dx = (i64::from(p.x) - i64::from(q.x)) >> 1;
    let dy = (i64::from(p.y) - i64::from(q.y)) >> 1;
    dx * dx + dy * dy
}

/// GetZoneContainingPoint: union of the zones that contain `pt` (or
/// `anchor`) once grown by `iz` px. The zones themselves are never changed.
pub fn containing(zs: &[Rect], pt: Pt, iz: i8, anchor: Option<Pt>) -> Option<Rect> {
    let iz = i32::from(iz);
    let u = zs
        .iter()
        .filter(|z| {
            let zi = inflate(**z, iz);
            zi.contains(pt) || anchor.is_some_and(|a| zi.contains(a))
        })
        .fold(Rect::default(), |u, z| union(u, *z));
    (!is_empty(&u)).then_some(u)
}

/// GetZoneNearestFromPoint: the zone whose centre is nearest to `pt`, plus
/// every zone whose centre is within the `iz` tolerance of `pt` (or `anchor`).
pub fn nearest(zs: &[Rect], pt: Pt, iz: i8, anchor: Option<Pt>) -> Option<Rect> {
    let (k, best) = zs.iter().enumerate().fold(None, |m: Option<(usize, i64)>, (i, z)| {
        let d = dist2(pt, center(z));
        match m {
            Some((_, md)) if md <= d => m, // first of equal distances wins
            _ => Some((i, d)),
        }
    })?;
    let lim = best + 2 * i64::from(iz) * i64::from(iz);
    let u = zs
        .iter()
        .filter(|z| {
            let c = center(z);
            lim > dist2(pt, c) || anchor.is_some_and(|a| lim > dist2(a, c))
        })
        .fold(zs[k], |u, z| union(u, *z));
    (!is_empty(&u)).then_some(u)
}

/// GetZoneFromPoint by ZSnapMode.
pub fn pick(zs: &[Rect], mode: u8, pt: Pt, iz: i8, anchor: Option<Pt>) -> Option<Rect> {
    match mode {
        0 => containing(zs, pt, iz, anchor),
        1 => nearest(zs, pt, iz, anchor),
        _ => None,
    }
}

/// IsPtInCone: `p` lies in the 90-degree cone from `o` towards `dir`.
pub fn in_cone(p: Pt, o: Pt, dir: Dir) -> bool {
    let (dx, dy) = (i64::from(p.x) - i64::from(o.x), i64::from(p.y) - i64::from(o.y));
    match dir {
        Dir::Left => dx <= 0 && dy <= -dx && dy > dx,
        Dir::Up => dy <= 0 && dx <= -dy && dx > dy,
        Dir::Right => dx > 0 && dy <= dx && dy > -dx,
        Dir::Down => dy > 0 && dx <= dy && dx > -dy,
    }
}

/// GetNearestZoneFromPointInDirection (ZSnapMode 1 actions): the zone with
/// the nearest centre in the cone towards `dir`, not the window's own rect.
pub fn nearest_in_direction(zs: &[Rect], rc: &Rect, dir: Dir) -> Option<Rect> {
    let o = center(rc);
    zs.iter()
        .filter(|z| *z != rc && in_cone(center(z), o, dir))
        .fold(None, |m: Option<(i64, Rect)>, z| {
            let d = dist2(center(z), o);
            match m {
                Some((md, _)) if md <= d => m,
                _ => Some((d, *z)),
            }
        })
        .map(|(_, z)| z)
}

/// MoveWindowToTouchingZone (ZSnapMode 0 actions): a point |iz|+16 px
/// outside the middle of the window's edge, clamped into the work area.
pub fn probe_point(rc: &Rect, dir: Dir, iz: i8, work: &Rect) -> Pt {
    let off = i32::from(iz).abs() + 16;
    let c = center(rc);
    let p = match dir {
        Dir::Left => Pt { x: rc.left - off, y: c.y },
        Dir::Up => Pt { x: c.x, y: rc.top - off },
        Dir::Right => Pt { x: rc.right + off, y: c.y },
        Dir::Down => Pt { x: c.x, y: rc.bottom + off },
    };
    Pt { x: clamp(work.left, p.x, work.right - 1), y: clamp(work.top, p.y, work.bottom - 1) }
}

/// The 4 px outline strips of every zone, relative to `origin` (preview
/// paint and its outline-only window region).
pub fn outlines(zs: &[Rect], origin: Pt) -> Vec<Rect> {
    let mut v = Vec::with_capacity(zs.len() * 4);
    for z in zs {
        let (l, t, r, b) = (z.left - origin.x, z.top - origin.y, z.right - origin.x, z.bottom - origin.y);
        v.extend([Rect::new(l, t, r, t + 4), Rect::new(l, b - 4, r, b), Rect::new(l, t, l + 4, b), Rect::new(r - 4, t, r, b)]);
    }
    v
}

// ------------------------------------------------------------ shared state

static LAYOUTS: Mutex<Option<Arc<Layouts>>> = Mutex::new(None);
static LAYOUT: AtomicU8 = AtomicU8::new(0);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static SHIFT_PT: AtomicU64 = AtomicU64::new(0);
static CTRL_PT: AtomicU64 = AtomicU64::new(0);
/// Last cursor point of the drag that was not too fast (speed rule).
static SLOW_PT: AtomicU64 = AtomicU64::new(0);
static FANCY: AtomicU8 = AtomicU8::new(0);

/// The published layouts (None while zones are off). Any thread.
pub fn layouts() -> Option<Arc<Layouts>> {
    LAYOUTS.lock().unwrap_or_else(PoisonError::into_inner).clone()
}
/// Main thread: publishes new layouts; readers keep the old ones until done.
pub fn set_layouts(l: Option<Layouts>) {
    *LAYOUTS.lock().unwrap_or_else(PoisonError::into_inner) = l.map(Arc::new);
}
/// Active layout number 0..=9. Any thread.
pub fn layout() -> u8 {
    LAYOUT.load(Relaxed)
}
pub fn set_layout(n: u8) {
    LAYOUT.store(n.min(MAX_LAYOUTS as u8 - 1), Relaxed);
}
/// Zone snapping is on for the current drag. Any thread.
pub fn active() -> bool {
    ACTIVE.load(Relaxed)
}
pub fn set_active(on: bool) {
    ACTIVE.store(on, Relaxed);
}
/// Where Shift was pressed (UseZones&4 span anchor).
pub fn shift_pt() -> Pt {
    Pt::unpack(SHIFT_PT.load(Relaxed))
}
/// Where the real Ctrl was pressed (span anchor while Ctrl is held).
pub fn ctrl_pt() -> Pt {
    Pt::unpack(CTRL_PT.load(Relaxed))
}
/// FancyZone setting (0 off, 1 DPI-scaled, 2 raw), for the worker's restore data.
pub fn fancy_zone() -> u8 {
    FANCY.load(Relaxed)
}
pub fn set_fancy_zone(v: u8) {
    FANCY.store(v, Relaxed);
}
/// MoveSnapToZone speed rule: while the cursor is too fast, zones keep using
/// the last slow point. Worker.
pub fn slow_pt(pt: Pt, fast: bool) -> Pt {
    if fast {
        return Pt::unpack(SLOW_PT.load(Relaxed));
    }
    SLOW_PT.store(pt.pack(), Relaxed);
    pt
}

// Hook side (S3 calls these; all O(1), atomics only).

/// Move/Resize drag starts at `pt` (before worker Start). Zones are on with
/// Shift, or without it for UseZones&9 == 9. The anchors start at the click
/// point (C kept a stale or zero point).
pub fn on_drag_start(c: &Config, pt: Pt, shift: bool) {
    let z = &c.zones;
    ACTIVE.store(z.enabled() && ((z.use_zones & 9 == 9) ^ shift), Relaxed);
    SHIFT_PT.store(pt.pack(), Relaxed);
    CTRL_PT.store(pt.pack(), Relaxed);
    SLOW_PT.store(pt.pack(), Relaxed);
}
/// First Shift press (`down`) or Shift release during a drag, cursor at `pt`.
/// True: S3 re-sends Move(prevpt) so the frame updates at once.
pub fn on_shift(c: &Config, down: bool, pt: Pt) -> bool {
    let z = &c.zones;
    if !z.enabled() {
        return false;
    }
    ACTIVE.store((z.use_zones & 9 == 9) ^ down, Relaxed);
    if down {
        SHIFT_PT.store(pt.pack(), Relaxed);
    }
    true
}
/// Real Ctrl pressed at `pt`.
pub fn on_ctrl(pt: Pt) {
    CTRL_PT.store(pt.pack(), Relaxed);
}
/// Extra button during a Move drag (combo with no action): toggles zones
/// (C ActionToggleSnapToZoneMode). True when it did (S3 then re-sends Move(prevpt)).
pub fn toggle(c: &Config) -> bool {
    if !c.zones.enabled() {
        return false;
    }
    ACTIVE.fetch_xor(true, Relaxed);
    true
}

// Data for the tray menu and the layout editor (S7).

/// Zones of layout `i` (screen coordinates). Main / UI thread.
pub fn rects(i: usize) -> Vec<Rect> {
    layouts().map_or_else(Vec::new, |l| l.get(i).to_vec())
}
/// Size (w, h) of layout `i` (grid mode: columns, rows); None when it has no zones.
pub fn layout_rez(i: usize) -> Option<(i32, i32)> {
    layouts()?.rez(i)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(l: i32, t: i32, rr: i32, b: i32) -> Rect {
        Rect::new(l, t, rr, b)
    }
    fn p(x: i32, y: i32) -> Pt {
        Pt { x, y }
    }
    fn conf(text: &str) -> ZoneConf {
        ZoneConf::load(&Ini::from_text(&format!("[Zones]\n{text}")))
    }

    #[test]
    fn zone_values_and_keys() {
        assert_eq!(parse_zone("0,0,1280,1392,"), Some(r(0, 0, 1280, 1392)));
        assert_eq!(parse_zone("0,0,1280,1392"), Some(r(0, 0, 1280, 1392)));
        assert_eq!(parse_zone("1,,3,4,"), None);
        assert_eq!(parse_zone("1,2,3"), None);
        assert_eq!(parse_zone(""), None);
        assert_eq!(parse_zone(" -10, 0 , 5,5,"), Some(r(-10, 0, 5, 5)));
        assert_eq!(parse_zone("a,b,c,d,"), Some(r(0, 0, 0, 0)));
        assert_eq!(parse_zone("-99999999999,0,1,1"), Some(r(-COORD_MAX, 0, 1, 1)));
        assert_eq!((zone_key(0, 5), zone_key(1, 0), zone_key(9, 3)), ("Zone5".into(), "AZone0".into(), "IZone3".into()));
        assert_eq!(zone_index("Zone5"), Some((0, 5)));
        assert_eq!(zone_index("azone12"), Some((1, 12)));
        assert_eq!(zone_index("IZone0"), Some((9, 0)));
        assert_eq!(zone_index("JZone0"), None);
        assert_eq!(zone_index("Zone05"), None);
        assert_eq!(zone_index("Zone"), None);
        assert_eq!(zone_index("Zone2048"), None);
        assert_eq!(zone_index("Zones"), None);
        for (l, i) in [(0, 0), (3, 17), (9, 2047)] {
            assert_eq!(zone_index(&zone_key(l, i)), Some((l, i)));
        }
    }

    #[test]
    fn defaults_and_ranges() {
        let d = ZoneConf::default();
        assert_eq!((d.use_zones, d.snap_mode, d.inter_zone, d.show_prevw), (0, 1, 32, true));
        assert_eq!((d.prevw_opacity, d.show_on_change, d.prevw_bg, d.prevw_bd), (128, 12, 0x00FF_FFFF, 0));
        assert_eq!((d.max_layouts, d.layout_number, d.fancy_zone), (4, 0, 0));
        assert_eq!(d.grids[..4], [(3, 2), (4, 3), (2, 2), (0, 0)]);
        assert!(!d.enabled() && !d.grid_mode());
        let c = conf("UseZones=265\nInterZone=200\nMaxLayouts=15\nLayoutNumber=12\nGridNx=-1\nGridNy3=5\nShowZonesPrevw=256");
        assert_eq!((c.use_zones, c.inter_zone, c.max_layouts, c.layout_number), (9, 127, 10, 9));
        assert_eq!((c.grids[0], c.grids[3], c.show_prevw), ((65535, 2), (0, 5), false));
        assert_eq!(conf("UseZones=\nInterZone=-300").use_zones, 0);
        assert_eq!(conf("InterZone=-300").inter_zone, -128);
        let col = |v: &str| conf(&format!("ZonesPrevwBGCol={v}")).prevw_bg;
        assert_eq!((col("FF FF FF"), col("80 00 80"), col("ff,00,7f"), col("FF"), col("")), (0xFF_FFFF, 0x80_0080, 0x7F_00FF, 0xFF, 0xFF_FFFF));
        // The shipped template says the same as the built-in defaults.
        assert_eq!(ZoneConf::load(&Ini::from_text(crate::config::TEMPLATE)), d);
    }

    #[test]
    fn zone_lists() {
        let c = conf("UseZones=1\nzone0=0,0,10,10,\nZone1=10,0,20,10,\nZone3=1,1,2,2,\nZone0=5,5,6,6,\nAZone0=1,2,3,4\nBZone1=1,2,3,4,");
        assert_eq!(c.custom[0], [r(0, 0, 10, 10), r(10, 0, 20, 10)]); // gap ends it, first duplicate wins
        assert_eq!(c.custom[1], [r(1, 2, 3, 4)]);
        assert!(c.custom[2].is_empty()); // no BZone0
        let many: String = (0..2049).map(|i| format!("Zone{i}={i},0,{},10,\n", i + 1)).collect();
        assert_eq!(conf(&format!("UseZones=1\n{many}")).custom[0].len(), MAX_ZONES);
        assert!(conf(&format!("UseZones=3\n{many}")).custom[0].is_empty()); // grid mode ignores them
        assert!(conf(&many).custom[0].is_empty()); // off: not even read
    }

    #[test]
    fn grids() {
        let g = grid(&[r(0, 0, 2560, 1392)], 3, 2);
        assert_eq!(g, [r(0, 0, 853, 696), r(0, 696, 853, 1392), r(853, 0, 1706, 696), r(853, 696, 1706, 1392), r(1706, 0, 2560, 696), r(1706, 696, 2560, 1392)]);
        let two = grid(&[r(0, 0, 100, 100), r(-50, 10, 0, 60)], 2, 2);
        assert_eq!((two.len(), two[4], two[7]), (8, r(-50, 10, -25, 35), r(-25, 35, 0, 60)));
        assert!(!grid_ok(0, 2) && !grid_ok(64, 33) && grid_ok(64, 32));
        let mut c = conf("UseZones=3\nGridNx3=64\nGridNy3=33");
        let l = Layouts::build(&c, &[r(0, 0, 300, 200)]);
        assert_eq!((l.get(0).len(), l.get(1).len(), l.get(3).len()), (6, 12, 0));
        assert_eq!((l.rez(0), l.rez(1), l.rez(3), l.rez(42)), (Some((3, 2)), Some((4, 3)), None, None));
        c.use_zones = 1;
        assert!(Layouts::build(&c, &[r(0, 0, 300, 200)]).get(0).is_empty());
    }

    #[test]
    fn best_layout_after_display_change() {
        let c = conf("UseZones=1\nZone0=0,0,1280,1392,\nZone1=1280,0,2560,1392,\nAZone0=0,0,1920,1040,\nCZone0=0,0,3840,1040,");
        let l = Layouts::build(&c, &[]);
        assert_eq!(l.rez(0), Some((2560, 1392)));
        let full_hd = [r(0, 0, 1920, 1040)];
        assert_eq!(best_layout(&l, 0, &full_hd, 4), Some(1));
        assert_eq!(best_layout(&l, 1, &full_hd, 4), None); // already fits
        assert_eq!(best_layout(&l, 2, &full_hd, 4), None); // empty current layout
        let dual = [r(0, 0, 1920, 1040), r(1920, 0, 3840, 1040)];
        assert_eq!(best_layout(&l, 0, &dual, 4), Some(3));
        assert_eq!(best_layout(&l, 0, &dual, 3), None); // beyond MaxLayouts
        assert_eq!(best_layout(&l, 0, &[r(0, 0, 800, 600)], 4), None);
        let g = Layouts::build(&conf("UseZones=3"), &full_hd);
        assert_eq!(best_layout(&g, 0, &dual, 4), None);
    }

    #[test]
    fn layout_steps() {
        assert_eq!(step_layout(0, 0, true), None);
        assert_eq!((step_layout(3, 4, true), step_layout(0, 4, false), step_layout(7, 4, false), step_layout(9, 4, true)), (Some(0), Some(3), Some(2), Some(2)));
        assert_eq!((step_layout(0, 1, true), step_layout(0, 1, false), step_layout(255, 10, true)), (Some(0), Some(0), Some(6)));
    }

    #[test]
    fn pointed_zones() {
        let zs = [r(0, 0, 100, 100), r(100, 0, 200, 100), r(0, 100, 200, 200), r(50, 50, 50, 60)];
        assert_eq!(containing(&zs, p(10, 10), 0, None), Some(zs[0]));
        assert_eq!(containing(&zs, p(90, 10), 32, None), Some(r(0, 0, 200, 100)));
        assert_eq!(containing(&zs, p(90, 10), 0, None), Some(zs[0]));
        assert_eq!(containing(&zs, p(100, 10), -10, None), None); // gap between shrunk zones
        assert_eq!(containing(&zs, p(10, 10), 0, Some(p(150, 50))), Some(r(0, 0, 200, 100)));
        assert_eq!(containing(&zs, p(199, 199), 0, None), Some(zs[2]));
        assert_eq!(containing(&zs, p(200, 50), 0, None), None); // right edge exclusive
        assert_eq!(containing(&zs, p(209, 50), 10, None), Some(zs[1]));
        assert_eq!(containing(&zs[3..], p(50, 55), 5, None), None); // only an empty zone
        assert_eq!(containing(&[], p(0, 0), 32, None), None);
        assert_eq!(pick(&zs, 2, p(10, 10), 0, None), None);
        assert_eq!(pick(&zs, 0, p(10, 10), 0, None), Some(zs[0]));
    }

    #[test]
    fn nearest_zones() {
        let zs = [r(0, 0, 100, 100), r(100, 0, 200, 100), r(-100, 0, 0, 100)];
        assert_eq!(nearest(&zs, p(60, 50), 0, None), Some(zs[0]));
        assert_eq!(nearest(&zs, p(100, 50), 0, None), Some(zs[0])); // tie: first wins, no ties added
        assert_eq!(nearest(&zs, p(100, 50), 1, None), Some(r(0, 0, 200, 100)));
        // best = 15^2 (half of 30), limit + 2*32^2 = 2273 > 35^2 (half of 70) = 1225
        assert_eq!(nearest(&zs, p(80, 50), 32, None), Some(r(0, 0, 200, 100)));
        assert_eq!(nearest(&zs, p(60, 50), 0, Some(p(150, 50))), Some(r(0, 0, 200, 100)));
        assert_eq!(nearest(&zs, p(-3, 50), 0, None), Some(zs[2]));
        assert_eq!(dist2(p(-3, 0), p(0, 0)), 4); // floor shift: -3 >> 1 == -2
        assert_eq!(dist2(p(-COORD_MAX, 0), p(COORD_MAX, 0)), 1 << 48); // C's 32-bit long overflowed
        assert_eq!(nearest(&[], p(0, 0), 32, None), None);
        assert_eq!(pick(&zs, 1, p(60, 50), 0, None), Some(zs[0]));
    }

    #[test]
    fn cones_and_directions() {
        use Dir::*;
        let o = p(0, 0);
        let all = |q| [Left, Up, Right, Down].map(|d| in_cone(q, o, d));
        assert_eq!(all(p(0, 0)), [false; 4]);
        assert_eq!(all(p(-5, -5)), [false; 4]);
        assert_eq!(all(p(5, -5)), [false, true, false, false]);
        assert_eq!(all(p(5, 5)), [false, false, true, true]);
        assert_eq!(all(p(-5, 5)), [true, false, false, false]);
        assert_eq!(all(p(-9, 1)), [true, false, false, false]);
        assert_eq!(all(p(1, -9)), [false, true, false, false]);
        assert_eq!(all(p(9, 1)), [false, false, true, false]);
        assert_eq!(all(p(1, 9)), [false, false, false, true]);
        let zs = [r(0, 0, 100, 100), r(100, 0, 200, 100), r(200, 0, 300, 100), r(100, 100, 200, 200)];
        assert_eq!(nearest_in_direction(&zs, &zs[0], Right), Some(zs[1]));
        assert_eq!(nearest_in_direction(&zs, &zs[1], Left), Some(zs[0]));
        assert_eq!(nearest_in_direction(&zs, &zs[1], Down), Some(zs[3]));
        assert_eq!(nearest_in_direction(&zs, &zs[2], Right), None);
        assert_eq!(nearest_in_direction(&zs, &r(10, 10, 90, 90), Right), Some(zs[1])); // own zone has the same centre
    }

    #[test]
    fn probes() {
        let work = r(0, 0, 1000, 800);
        let rc = r(100, 100, 300, 301);
        assert_eq!(probe_point(&rc, Dir::Left, 32, &work), p(52, 200));
        assert_eq!(probe_point(&rc, Dir::Up, -128, &work), p(200, 0)); // offset 144, clamped
        assert_eq!(probe_point(&r(900, 700, 1000, 800), Dir::Right, 0, &work), p(999, 750));
        assert_eq!(probe_point(&r(900, 700, 1000, 800), Dir::Down, 0, &work), p(950, 799));
    }

    #[test]
    fn rect_helpers() {
        assert_eq!(outlines(&[r(10, 20, 110, 220)], p(10, 10)), [r(0, 10, 100, 14), r(0, 206, 100, 210), r(0, 10, 4, 210), r(96, 10, 100, 210)]);
        assert!(outlines(&[], p(0, 0)).is_empty());
        assert_eq!(union(Rect::default(), r(1, 2, 3, 4)), r(1, 2, 3, 4));
        assert_eq!(union(r(1, 2, 3, 4), r(5, 5, 5, 9)), r(1, 2, 3, 4));
        assert_eq!(union(r(0, 0, 1, 1), r(5, 5, 6, 6)), r(0, 0, 6, 6));
        assert_eq!(inflate(r(0, 0, 10, 10), -2), r(2, 2, 8, 8));
        assert_eq!(center(&r(-3, -3, 0, 0)), p(-1, -1)); // C truncation toward 0
    }

    #[test]
    fn hook_state() {
        let mut c = Config::default();
        on_drag_start(&c, p(1, 2), true);
        assert!(!active()); // zones off: Shift does nothing
        assert!(!on_shift(&c, true, p(3, 3)) && !toggle(&c));
        c.zones.use_zones = 1;
        on_drag_start(&c, p(5, 6), false);
        assert!(!active() && shift_pt() == p(5, 6) && ctrl_pt() == p(5, 6) && slow_pt(p(9, 9), true) == p(5, 6));
        assert!(on_shift(&c, true, p(7, 8)) && active() && shift_pt() == p(7, 8));
        assert!(on_shift(&c, false, p(0, 0)) && !active() && shift_pt() == p(7, 8));
        assert!(toggle(&c) && active() && toggle(&c) && !active());
        c.zones.use_zones = 9;
        on_drag_start(&c, p(0, 0), false);
        assert!(active());
        assert!(on_shift(&c, true, p(0, 0)) && !active());
        on_ctrl(p(-4, 4));
        assert_eq!(ctrl_pt(), p(-4, 4));
        assert_eq!((slow_pt(p(1, 1), false), slow_pt(p(2, 2), true)), (p(1, 1), p(1, 1)));
        set_active(false);
    }
}
