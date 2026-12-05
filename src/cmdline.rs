//! Command line: `-hide -quiet -multi -config -elevate -reload -lN -afACTION
//! -apACTION -help`. Each argument is one token (`-x`, `--x` or `/x`, any
//! word after the dash starting with that letter), so flags combine in any
//! order (C searched substrings: `-afX` only worked last).
#![forbid(unsafe_code)]

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CmdLine {
    pub help: bool,
    pub hide: bool,
    pub quiet: bool,
    pub multi: bool,
    pub config: bool,
    pub elevate: bool,
    pub reload: bool,
    /// `-lN`: layout 0..=9.
    pub layout: Option<u8>,
    /// `-af` / `-ap` (pointed = true): action string as in [KBShortcuts]
    /// (`action::Action::parse`, posted as WM_AS_ACTION with `Action::pack`).
    pub action: Option<(bool, String)>,
}

/// Shown by `-help` (C text, "Relaod" typo fixed).
pub const HELP: &str = "AltSnap command line options:\n\n\
--help\tShow this help!\n\
-h\tHide the tray icon\n\
-q\tQuiet mode\n\
-m\tMultiple instances allowed\n\
-c\tOpen Config dialog\n\
-e\tElevate AltSnap\n\
-r\tReload AltSnap settings\n\
-lX\tSelect Snap Layout number X\n\
-afX\tExecute action X for the foreground window\n\
-apX\tExecute action X for the pointed window\n";

/// The arguments after the program name.
pub fn parse(args: impl Iterator<Item = String>) -> CmdLine {
    let mut c = CmdLine::default();
    for a in args {
        // Only dashed / slashed words are flags (a bare "config" is not).
        let Some(t) = a.strip_prefix(['-', '/']) else { continue };
        let t = t.trim_start_matches(['-', '/']);
        let b = t.as_bytes();
        let Some(&first) = b.first() else { continue };
        if t == "?" || t.eq_ignore_ascii_case("help") {
            c.help = true;
        } else if b.len() > 2 && (t.starts_with("af") || t.starts_with("ap")) {
            c.action = Some((b[1] == b'p', t[2..].to_string()));
        } else if first.eq_ignore_ascii_case(&b'l') && b.get(1).is_some_and(u8::is_ascii_digit) {
            let n = b[1..].iter().take(2).take_while(|d| d.is_ascii_digit()).fold(0u8, |n, d| n * 10 + (d - b'0'));
            c.layout = Some(n.saturating_sub(1).min(9));
        } else {
            match first.to_ascii_lowercase() {
                b'h' => c.hide = true,
                b'q' => c.quiet = true,
                b'm' => c.multi = true,
                b'c' => c.config = true,
                b'e' => c.elevate = true,
                b'r' => c.reload = true,
                _ => {}
            }
        }
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> CmdLine {
        parse(s.split_whitespace().map(String::from))
    }

    #[test]
    fn flags() {
        let c = p("-hide -c");
        assert!(c.hide && c.config && !c.multi);
        for m in ["--multi", "/m", "-m", "-M"] {
            assert!(p(m).multi, "{m}");
        }
        let c = p("-q -elevate -r");
        assert!(c.quiet && c.elevate && c.reload);
        assert!(p("/?").help && p("-help").help && p("--HELP").help && !p("-h").help);
        assert_eq!(p("-x -a config hide"), CmdLine::default()); // unknown, lone -a, bare words
    }

    #[test]
    fn actions_and_layouts() {
        let c = p("-afMaximize -h");
        assert_eq!(c.action, Some((false, "Maximize".to_string())));
        assert!(c.hide); // C would have taken "Maximize -h" as the action
        assert_eq!(p("-apClose_U").action, Some((true, "Close_U".to_string())));
        assert_eq!(p("-af").action, None);
        assert_eq!(p("-l3").layout, Some(2));
        assert_eq!(p("-l12").layout, Some(9));
        assert_eq!(p("-l123").layout, Some(9)); // two digits at most: 12
        assert_eq!(p("-l0").layout, Some(0));
        assert_eq!(p("-L1").layout, Some(0));
        assert!(p("-lx").layout.is_none() && !p("-lx").hide);
    }
}
