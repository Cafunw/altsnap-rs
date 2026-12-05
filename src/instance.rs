//! Second instance: forward the command line to the running instance as
//! WM_AS_* messages; parameters of the elevated relaunch; process priority.
#![forbid(unsafe_code)]

use crate::action::Action;
use crate::app::{WM_AS_ACTION, WM_AS_ADDTRAY, WM_AS_CLOSECONFIG, WM_AS_HIDETRAY, WM_AS_LAYOUT, WM_AS_OPENCONFIG, WM_AS_RELOAD};
use crate::cmdline::CmdLine;
use crate::win::{self, Hwnd};
use windows_sys::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, REALTIME_PRIORITY_CLASS,
};

/// What `cmd` asks of the running instance, in posting order (C altsnap.c:487-515).
pub fn messages(cmd: &CmdLine) -> Vec<(u32, usize, isize)> {
    if let Some((pointed, name)) = &cmd.action {
        let a = Action::parse(name);
        // An unknown action does nothing (C posted it anyway as action 0).
        return if a.is_nothing() { Vec::new() } else { vec![(WM_AS_ACTION, usize::from(*pointed), a.pack())] };
    }
    if let Some(n) = cmd.layout {
        return vec![(WM_AS_LAYOUT, usize::from(n), 0)];
    }
    let mut v = Vec::with_capacity(4);
    if cmd.hide {
        v.push((WM_AS_CLOSECONFIG, 0, 0));
    }
    if cmd.config {
        v.push((WM_AS_OPENCONFIG, 0, 0));
    }
    if cmd.reload {
        v.push((WM_AS_RELOAD, 0, 0));
    }
    // No argument at all shows a hidden icon again (the only way back after "Hide tray").
    v.push((if cmd.hide { WM_AS_HIDETRAY } else { WM_AS_ADDTRAY }, 0, 0));
    v
}

/// Forward `cmd` to the running instance's app window `prev` (main, before exit).
pub fn forward(prev: Hwnd, cmd: &CmdLine) {
    // Without it the settings window of the running instance opens behind ours.
    win::sys::allow_set_foreground(win::window_pid(prev));
    for (m, wp, lp) in messages(cmd) {
        win::post(prev, m, wp, lp);
    }
}

/// Parameters of the elevated relaunch (C passed only `-h`).
pub fn relaunch_params(cmd: &CmdLine) -> String {
    let flags = [(cmd.hide, "-hide"), (cmd.config, "-config"), (cmd.multi, "-multi")];
    flags.iter().filter(|f| f.0).map(|f| f.1).collect::<Vec<_>>().join(" ")
}

/// `[Performance] ProcessPriority`: 1 realtime .. 6 idle, anything else leaves it.
pub fn priority_class(n: i32) -> Option<u32> {
    let t = [REALTIME_PRIORITY_CLASS, HIGH_PRIORITY_CLASS, ABOVE_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, IDLE_PRIORITY_CLASS];
    t.get(usize::try_from(n).ok()?.checked_sub(1)?).copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmdline::parse;

    fn m(s: &str) -> Vec<(u32, usize, isize)> {
        messages(&parse(s.split_whitespace().map(String::from)))
    }

    #[test]
    fn forwarding_order() {
        assert_eq!(m(""), [(WM_AS_ADDTRAY, 0, 0)]);
        assert_eq!(m("-h -c -r"), [(WM_AS_CLOSECONFIG, 0, 0), (WM_AS_OPENCONFIG, 0, 0), (WM_AS_RELOAD, 0, 0), (WM_AS_HIDETRAY, 0, 0)]);
        assert_eq!(m("-l3 -c"), [(WM_AS_LAYOUT, 2, 0)]);
        let a = Action::parse("Step_L_10");
        assert_eq!(m("-apStep_L_10 -l3"), [(WM_AS_ACTION, 1, a.pack())]);
        assert_eq!(Action::unpack(a.pack()), Some(a));
        assert!(m("-afNoSuchAction").is_empty());
    }

    #[test]
    fn relaunch_and_priority() {
        let p = |s: &str| relaunch_params(&parse(s.split_whitespace().map(String::from)));
        assert_eq!(p("-e -h -c"), "-hide -config");
        assert_eq!(p("-e"), "");
        assert_eq!(p("-m -e"), "-multi");
        assert_eq!(priority_class(3), Some(ABOVE_NORMAL_PRIORITY_CLASS));
        assert_eq!(priority_class(1), Some(REALTIME_PRIORITY_CLASS));
        assert_eq!(priority_class(6), Some(IDLE_PRIORITY_CLASS));
        assert_eq!((priority_class(0), priority_class(7), priority_class(-1)), (None, None, None));
    }
}
