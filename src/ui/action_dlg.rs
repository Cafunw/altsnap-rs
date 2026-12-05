//! Advanced Action dialog (config.c AdvancedActionDlgProc): builds a
//! shortcut action name with parameters, e.g. `Step_L_10`, `Roll_U`.
#![forbid(unsafe_code)]

use super::ids::*;
use crate::lang::{self, strip_accel, Sid};
use crate::win::ui::{self as wui, Dlg, DlgMsg};
use crate::win;
use std::cell::RefCell;
use windows_sys::Win32::UI::WindowsAndMessaging::{CBN_EDITCHANGE, CBN_SELCHANGE, EN_UPDATE, IDCANCEL, IDOK};

/// Parameter-1 kinds: combo labels and the code letter of each item.
#[derive(Clone, Copy, PartialEq, Eq)]
enum P1 {
    None,
    Direction,
    UpDown,
    UpDownSetToggle,
}

impl P1 {
    fn codes(self) -> &'static str {
        match self {
            P1::None => "",
            P1::Direction => "0LURD",
            P1::UpDown => "0UD",
            P1::UpDownSetToggle => "0UDST",
        }
    }
    /// Labels after "---".
    fn labels(self) -> &'static [Sid] {
        match self {
            P1::None => &[],
            P1::Direction => &[Sid::WayLeft, Sid::WayUp, Sid::WayRight, Sid::WayDown],
            P1::UpDown => &[Sid::WayUp, Sid::WayDown],
            P1::UpDownSetToggle => &[Sid::WayUp, Sid::WayDown, Sid::KwdSetTo, Sid::KwdToggle],
        }
    }
}

/// (ini name, label, parameter 1, has a numeric parameter 2).
const SHORTCUT: [(&str, Sid, P1, bool); 33] = [
    ("Kill", Sid::InputActionKill, P1::None, false),
    ("Pause", Sid::InputActionPause, P1::None, false),
    ("Resume", Sid::InputActionResume, P1::None, false),
    ("RevealExe", Sid::InputActionRevealExe, P1::None, false),
    ("ASOnOff", Sid::InputActionASOnOff, P1::None, false),
    ("Close", Sid::InputActionClose, P1::None, false),
    ("Minimize", Sid::InputActionMinimize, P1::None, false),
    ("Maximize", Sid::InputActionMaximize, P1::None, false),
    ("Lower", Sid::InputActionLower, P1::None, false),
    ("Roll", Sid::InputActionRoll, P1::UpDown, false),
    ("Transparency", Sid::InputActionTransparency, P1::UpDownSetToggle, true),
    ("AlwaysOnTop", Sid::InputActionAlwaysOnTop, P1::None, false),
    ("Borderless", Sid::InputActionBorderless, P1::None, false),
    ("Center", Sid::InputActionCenter, P1::None, false),
    ("Center2", Sid::InputActionCenter2, P1::None, false),
    ("Mute", Sid::InputActionMute, P1::None, false),
    ("Menu", Sid::InputActionMenu, P1::None, false),
    ("NStacked", Sid::InputActionNStacked, P1::None, false),
    ("NStacked2", Sid::InputActionNStacked2, P1::None, false),
    ("PStacked", Sid::InputActionPStacked, P1::None, false),
    ("PStacked2", Sid::InputActionPStacked2, P1::None, false),
    ("StackList", Sid::InputActionStackList, P1::None, false),
    ("StackList2", Sid::InputActionStackList2, P1::None, false),
    ("AltTabList", Sid::InputActionAltTabList, P1::None, false),
    ("AltTabFullList", Sid::InputActionAltTabFullList, P1::None, false),
    ("ExtendTNEdge", Sid::InputActionExtendTNEdge, P1::Direction, false),
    ("MoveTNEdge", Sid::InputActionMoveTNEdge, P1::Direction, false),
    ("MZone", Sid::InputActionMZone, P1::Direction, false),
    ("XZone", Sid::InputActionXZone, P1::Direction, false),
    ("Step", Sid::InputActionStep, P1::Direction, true),
    ("Focus", Sid::InputActionFocus, P1::Direction, false),
    ("NLayout", Sid::InputActionNLayout, P1::None, false),
    ("PLayout", Sid::InputActionPLayout, P1::None, false),
];

thread_local! {
    static RESULT: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Modal over the Keyboard page; the composed action, None on Cancel.
pub fn run(owner: Dlg) -> Option<String> {
    RESULT.set(None);
    wui::dialog_box(IDD_ACTIONPARAM, owner.0, proc_);
    RESULT.take()
}

fn proc_(d: Dlg, m: DlgMsg) -> isize {
    match m {
        DlgMsg::Init => {
            let l = lang::current();
            for (_, sid, _, _) in SHORTCUT {
                d.cb_add(IDC_ACTIONP0, &strip_accel(l.tr(sid)));
            }
            d.set_title(l.tr(Sid::TtlAdvancedAction));
            d.set_text(IDC_ACTIONT, l.tr(Sid::TtlAction));
            // OK / Cancel in the OS language, as the sheet shows them.
            let sheet = Dlg(win::root(win::owner(d.0)));
            for id in [IDOK, IDCANCEL] {
                let t = sheet.text(id);
                if !t.is_empty() {
                    d.set_text(id, &t);
                }
            }
            1 // focus the first control
        }
        DlgMsg::Command { id: IDOK, .. } => {
            RESULT.set(Some(d.text(IDC_ACTIONTSTRING).chars().take(63).collect()));
            wui::end_dialog(d, IDOK as isize);
            1
        }
        DlgMsg::Command { id: IDCANCEL, .. } => {
            wui::end_dialog(d, IDCANCEL as isize);
            1
        }
        DlgMsg::Command { id, code } if matches!(code, CBN_SELCHANGE | CBN_EDITCHANGE | EN_UPDATE) && (IDC_ACTIONP0..=IDC_ACTIONP2).contains(&id) => {
            update(d, id);
            1
        }
        _ => 0,
    }
}

fn update(d: Dlg, id: i32) {
    // Base action: the selected entry, or typed text matched to a label, or the text itself.
    let sel = d.cb_sel(IDC_ACTIONP0);
    let idx = usize::try_from(sel).ok().or_else(|| usize::try_from(d.cb_find_exact(IDC_ACTIONP0, &d.text(IDC_ACTIONP0))).ok());
    let entry = idx.and_then(|i| SHORTCUT.get(i));
    let base = entry.map_or_else(|| d.text(IDC_ACTIONP0), |e| e.0.to_string());
    // Fix: no entry (typed unknown text) has no parameters (C read entry -1).
    let (p1, p2) = entry.map_or((P1::None, false), |e| (e.2, e.3));
    if id == IDC_ACTIONP0 {
        d.enable(IDC_ACTIONP1, p1 != P1::None);
        d.enable(IDC_ACTIONP2, p2);
        d.set_text(IDC_ACTIONP2, "");
        d.cb_reset(IDC_ACTIONP1);
        if p1 != P1::None {
            d.cb_add(IDC_ACTIONP1, "---");
            let l = lang::current();
            for &sid in p1.labels() {
                d.cb_add(IDC_ACTIONP1, l.tr(sid));
            }
        }
    }
    let code = match usize::try_from(d.cb_sel(IDC_ACTIONP1)) {
        _ if p1 == P1::None => "0".to_string(),
        Ok(i) => p1.codes().get(i..=i).unwrap_or("0").to_string(),
        Err(_) => d.text(IDC_ACTIONP1),
    };
    d.set_text(IDC_ACTIONTSTRING, &compose(&base, &code, &d.text(IDC_ACTIONP2)));
}

/// `base[_p1[_p2]]`: p1 is written when set (not "" or "0") or when p2 is.
fn compose(base: &str, p1: &str, p2: &str) -> String {
    let mut s = base.to_string();
    if (!p1.is_empty() && p1 != "0") || !p2.is_empty() {
        s.push('_');
        s.push_str(p1);
        if !p2.is_empty() {
            s.push('_');
            s.push_str(p2);
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composing() {
        assert_eq!(compose("Step", "L", "10"), "Step_L_10");
        assert_eq!(compose("Roll", "U", ""), "Roll_U");
        assert_eq!(compose("Step", "0", "10"), "Step_0_10");
        assert_eq!(compose("Kill", "0", ""), "Kill");
        assert_eq!(compose("Kill", "", ""), "Kill");
        assert_eq!(compose("Transparency", "S", "128"), "Transparency_S_128");
    }

    #[test]
    fn parameter_codes() {
        assert_eq!(P1::Direction.codes().len(), P1::Direction.labels().len() + 1);
        assert_eq!(P1::UpDown.codes().len(), P1::UpDown.labels().len() + 1);
        assert_eq!(P1::UpDownSetToggle.codes().len(), P1::UpDownSetToggle.labels().len() + 1);
    }
}
