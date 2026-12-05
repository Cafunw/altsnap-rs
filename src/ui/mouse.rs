//! Mouse page (config.c MousePageDialogProc): nine action combos edited in
//! five contexts (Primary, Alternate, Title bar, While moving, While resizing).
#![forbid(unsafe_code)]

use super::ids::*;
use super::sheet::{self, opt, Acts, Kind::*, Opt};
use crate::buttons::dni_default;
use crate::lang::{self, Sid};
use crate::win::ui::{Dlg, DlgMsg};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use windows_sys::Win32::UI::Controls::{PSN_APPLY, PSN_SETACTIVE};
use windows_sys::Win32::UI::WindowsAndMessaging::{BN_CLICKED, CBN_EDITCHANGE, CBN_SELCHANGE};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Row {
    Button,
    Wheel,
    /// MoveUp / ResizeUp: no While-moving / While-resizing slots.
    Up,
}

const ROWS: [(i32, &str, Row); 9] = [
    (IDC_LMB, "LMB", Row::Button),
    (IDC_MMB, "MMB", Row::Button),
    (IDC_RMB, "RMB", Row::Button),
    (IDC_MB4, "MB4", Row::Button),
    (IDC_MB5, "MB5", Row::Button),
    (IDC_SCROLL, "Scroll", Row::Wheel),
    (IDC_HSCROLL, "HScroll", Row::Wheel),
    (IDC_MOVEUP, "MoveUp", Row::Up),
    (IDC_RESIZEUP, "ResizeUp", Row::Up),
];
/// Key suffix of each context radio (IDC_MBA1..=IDC_WHILER).
const SUFFIX: [&str; 5] = ["", "B", "T", "M", "R"];

/// Move, Resize, Restore, then the common actions (`&MOUSE[3..]`).
const MOUSE: [(&str, Sid); 32] = [
    ("Move", Sid::InputActionMove),
    ("Resize", Sid::InputActionResize),
    ("Restore", Sid::InputActionRestore),
    ("Close", Sid::InputActionClose),
    ("Kill", Sid::InputActionKill),
    ("RevealExe", Sid::InputActionRevealExe),
    ("Minimize", Sid::InputActionMinimize),
    ("Maximize", Sid::InputActionMaximize),
    ("Lower", Sid::InputActionLower),
    ("Focus", Sid::InputActionFocus),
    ("NStacked", Sid::InputActionNStacked),
    ("PStacked", Sid::InputActionPStacked),
    ("StackList", Sid::InputActionStackList),
    ("StackList2", Sid::InputActionStackList2),
    ("AltTabList", Sid::InputActionAltTabList),
    ("AltTabFullList", Sid::InputActionAltTabFullList),
    ("Roll", Sid::InputActionRoll),
    ("AlwaysOnTop", Sid::InputActionAlwaysOnTop),
    ("Borderless", Sid::InputActionBorderless),
    ("Center", Sid::InputActionCenter),
    ("Center2", Sid::InputActionCenter2),
    ("MaximizeHV", Sid::InputActionMaximizeHV),
    ("SideSnap", Sid::InputActionSideSnap),
    ("ExtendSnap", Sid::InputActionExtendSnap),
    ("ExtendTNEdge", Sid::InputActionExtendTNEdge),
    ("MoveTNEdge", Sid::InputActionMoveTNEdge),
    ("NLayout", Sid::InputActionNLayout),
    ("PLayout", Sid::InputActionPLayout),
    ("MinAllOther", Sid::InputActionMinAllOther),
    ("Mute", Sid::InputActionMute),
    ("Menu", Sid::InputActionMenu),
    ("Nothing", Sid::InputActionNothing),
];
const SCROLL: [(&str, Sid); 13] = [
    ("AltTab", Sid::InputActionAltTab),
    ("Volume", Sid::InputActionVolume),
    ("Transparency", Sid::InputActionTransparency),
    ("Zoom", Sid::InputActionZoom),
    ("Zoom2", Sid::InputActionZoom2),
    ("Lower", Sid::InputActionLower),
    ("Roll", Sid::InputActionRoll),
    ("Maximize", Sid::InputActionMaximize),
    // Fix: C labelled these with the NStacked strings.
    ("NPStacked", Sid::InputActionNPStacked),
    ("NPStacked2", Sid::InputActionNPStacked2),
    ("HScroll", Sid::InputActionHScroll),
    ("NPLayout", Sid::InputActionNPLayout),
    ("Nothing", Sid::InputActionNothing),
];

const HOTCLICKS: [(i32, u32); 3] = [(IDC_MMB_HC, 0x04), (IDC_MB4_HC, 0x05), (IDC_MB5_HC, 0x06)];

const OPTS: [Opt; 3] = [
    opt(IDC_TTBACTIONSNA, Bit(0), "Input", "TTBActions", "0"),
    opt(IDC_TTBACTIONSWA, Bit(1), "Input", "TTBActions", "0"),
    opt(IDC_LONGCLICKMOVE, Bool, "Input", "LongClickMove", "0"),
];

const LABELS: [(i32, Sid); 24] = [
    (IDC_MOUSE_BOX, Sid::InputMouseBox),
    (IDC_MBA1, Sid::InputMouseBtAc1),
    (IDC_MBA2, Sid::InputMouseBtAc2),
    (IDC_INTTB, Sid::InputMouseINTTB),
    (IDC_WHILEM, Sid::InputMouseWhileM),
    (IDC_WHILER, Sid::InputMouseWhileR),
    (IDC_LMB_HEADER, Sid::InputMouseLMB),
    (IDC_MMB_HEADER, Sid::InputMouseMMB),
    (IDC_RMB_HEADER, Sid::InputMouseRMB),
    (IDC_MB4_HEADER, Sid::InputMouseMB4),
    (IDC_MB5_HEADER, Sid::InputMouseMB5),
    (IDC_SCROLL_HEADER, Sid::InputMouseScroll),
    (IDC_HSCROLL_HEADER, Sid::InputMouseHScroll),
    (IDC_MOVEUP_HEADER, Sid::InputMouseMoveUp),
    (IDC_RESIZEUP_HEADER, Sid::InputMouseResizeUp),
    (IDC_TTBACTIONS_BOX, Sid::InputMouseTTBActionBox),
    (IDC_TTBACTIONSNA, Sid::InputMouseTTBActionNA),
    (IDC_TTBACTIONSWA, Sid::InputMouseTTBActionWA),
    (IDC_HOTCLICKS_BOX, Sid::InputHotclicksBox),
    (IDC_HOTCLICKS_MORE, Sid::InputHotclicksMore),
    (IDC_MMB_HC, Sid::InputMouseMMBHC),
    (IDC_MB4_HC, Sid::InputMouseMB4HC),
    (IDC_MB5_HC, Sid::InputMouseMB5HC),
    (IDC_LONGCLICKMOVE, Sid::InputMouseLongClickMove),
];

thread_local! {
    static DIRTY: Cell<bool> = const { Cell::new(false) };
    static GEN: Cell<u32> = const { Cell::new(0) };
    static CTX: Cell<usize> = const { Cell::new(0) };
    /// Edits not applied yet, by ini key: survive context and tab switches
    /// (C refilled from the ini and lost them).
    static PENDING: RefCell<BTreeMap<String, String>> = const { RefCell::new(BTreeMap::new()) };
}

/// Ini key a row edits in context `ctx`; None for MoveUp / ResizeUp while moving / resizing.
fn slot_key(base: &str, row: Row, ctx: usize) -> Option<String> {
    (row != Row::Up || ctx < 3).then(|| format!("{base}{}", SUFFIX[ctx]))
}

fn list(row: Row, ctx: usize) -> &'static Acts {
    match row {
        Row::Button if ctx < 3 => &MOUSE,
        Row::Wheel => &SCROLL,
        _ => &MOUSE[3..],
    }
}

pub fn proc_(d: Dlg, m: DlgMsg) -> isize {
    match m {
        DlgMsg::Init => sheet::loading(|| {
            PENDING.with_borrow_mut(BTreeMap::clear);
            DIRTY.set(false);
            CTX.set(0);
            sheet::read_opts(d, &OPTS);
            d.check_radio(IDC_MBA1, IDC_WHILER, IDC_MBA1);
            let hc = super::get("Input", "Hotclicks").unwrap_or_default();
            for (id, vk) in HOTCLICKS {
                d.check(id, sheet::hex_has(&hc, vk));
            }
            enable_rules(d);
            relabel(d);
        }),
        DlgMsg::Command { id, code } => command(d, id, code),
        DlgMsg::Notify { code: PSN_SETACTIVE, .. } => sheet::loading(|| {
            enable_rules(d);
            if GEN.get() != lang::generation() {
                relabel(d);
            }
        }),
        DlgMsg::Notify { code: PSN_APPLY, .. } if DIRTY.replace(false) => apply(d),
        _ => {}
    }
    0
}

fn enable_rules(d: Dlg) {
    d.enable(IDC_MBA2, !super::get("Input", "ModKey").unwrap_or_default().trim().is_empty());
    d.enable(IDC_INTTB, d.checked(IDC_TTBACTIONSNA) || d.checked(IDC_TTBACTIONSWA));
}

fn relabel(d: Dlg) {
    sheet::label(d, &LABELS);
    fill(d);
    GEN.set(lang::generation());
}

/// The combos of the current context: pending edit, else ini, else dni default.
fn fill(d: Dlg) {
    let ctx = CTX.get();
    for (id, base, row) in ROWS {
        if let Some(k) = slot_key(base, row, ctx) {
            let v = PENDING.with_borrow(|p| p.get(&k).cloned()).or_else(|| super::get("Input", &k)).unwrap_or_else(|| dni_default(&k).to_string());
            sheet::fill_combo(d, id, list(row, ctx), &v);
        }
    }
    d.enable(IDC_MOVEUP, ctx < 3);
    d.enable(IDC_RESIZEUP, ctx < 3);
}

fn command(d: Dlg, id: i32, code: u32) {
    if (IDC_MBA1..=IDC_WHILER).contains(&id) {
        if code == BN_CLICKED && d.checked(id) {
            CTX.set((id - IDC_MBA1) as usize);
            sheet::loading(|| fill(d));
        }
        return; // choosing a context is not an edit
    }
    if code == CBN_SELCHANGE || code == CBN_EDITCHANGE {
        let ctx = CTX.get();
        if let Some(&(_, base, row)) = ROWS.iter().find(|r| r.0 == id) {
            if let Some(k) = slot_key(base, row, ctx).filter(|_| sheet::edited(d)) {
                let v = sheet::read_combo(d, id, list(row, ctx));
                PENDING.with_borrow_mut(|p| p.insert(k, v));
                DIRTY.set(true);
            }
            return;
        }
    }
    if code == BN_CLICKED {
        if id == IDC_TTBACTIONSNA || id == IDC_TTBACTIONSWA {
            d.enable(IDC_INTTB, d.checked(IDC_TTBACTIONSNA) || d.checked(IDC_TTBACTIONSWA));
        }
        if sheet::edited(d) {
            DIRTY.set(true);
        }
    }
}

fn apply(d: Dlg) {
    for (k, v) in PENDING.take() {
        super::write("Input", &k, Some(&v));
    }
    sheet::write_opts(d, &OPTS);
    let mut hc = super::get("Input", "Hotclicks").unwrap_or_default();
    for (id, vk) in HOTCLICKS {
        hc = sheet::hex_set(&hc, vk, d.checked(id));
    }
    super::write("Input", "Hotclicks", Some(&hc));
    super::reload();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_keys() {
        assert_eq!(slot_key("MB5", Row::Button, 4).as_deref(), Some("MB5R")); // C wrote MB5M
        assert_eq!(slot_key("LMB", Row::Button, 0).as_deref(), Some("LMB"));
        assert_eq!(slot_key("ScrollUp", Row::Wheel, 1).as_deref(), Some("ScrollUpB"));
        assert_eq!(slot_key("MoveUp", Row::Up, 3), None);
        assert_eq!(slot_key("MoveUp", Row::Up, 2).as_deref(), Some("MoveUpT"));
        assert_eq!(list(Row::Button, 3)[0].0, "Close");
        assert_eq!(list(Row::Button, 0)[0].0, "Move");
        assert_eq!(list(Row::Up, 0).last().map(|e| e.0), Some("Nothing"));
    }
}
