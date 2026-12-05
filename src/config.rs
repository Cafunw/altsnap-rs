//! Settings, read from the same AltSnap.ini as the original program
//! (portable file next to the exe, else %APPDATA%\AltSnap\AltSnap.ini).
//!
//! `Ini` reads each section once (GetPrivateProfileSectionW, like the C code)
//! and answers key lookups from memory. `Config` holds the keys shared by
//! several groups plus one struct per feature group, each loaded by its owner.
#![forbid(unsafe_code)]
#![allow(dead_code)] // contract API: later waves use parts of it (CONTRACT.md); drop once wave 2 lands

use crate::action::Action;
use crate::blacklist::Blacklist;
use crate::win;
use std::path::{Path, PathBuf};

/// C strtol(s, NULL, 10) as AltSnap reads ini numbers: leading blanks, a sign,
/// then digits; trailing text is ignored and no digits give 0.
pub fn strtoi(s: &str) -> i32 {
    let s = s.trim_start();
    let (neg, digits) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let n = digits.bytes().take_while(u8::is_ascii_digit).fold(0i32, |n, d| n.wrapping_mul(10).wrapping_add(i32::from(d - b'0')));
    if neg { n.wrapping_neg() } else { n }
}

/// Space separated hex virtual-key codes, e.g. "A4 A5". Zeros and bad tokens dropped.
pub fn parse_keys(s: &str) -> Vec<u8> {
    s.split_whitespace().filter_map(|k| u8::from_str_radix(k, 16).ok()).filter(|&k| k != 0).collect()
}

/// C `readhotkeys` + `lstrhex2u` (hooks.c:6461, nanolibc.h:735): a token is a
/// run of chars >= '0' read as hex (non-hex chars count as digit 0), any char
/// < '0' separates. Keeps zeros. At most `max` tokens. Used for Shrt
/// sequences, MenuAccelMap, PinColor, FrameColor and zone colours.
pub fn hex_tokens(s: &str, max: usize) -> Vec<u32> {
    let mut out = Vec::new();
    let mut it = s.chars().peekable();
    while it.peek().is_some() && out.len() < max {
        let mut v = 0u32;
        while let Some(&c) = it.peek().filter(|&&c| c >= '0') {
            v = (v << 4) | c.to_digit(16).unwrap_or(0);
            it.next();
        }
        out.push(v);
        while it.next_if(|&c| c < '0').is_some() {}
    }
    out
}

/// Sections `Ini::load` reads. A group needing another section adds it here
/// (shared-edit request to F).
pub const SECTIONS: [&str; 7] = ["General", "Advanced", "Input", "Blacklist", "Performance", "KBShortcuts", "Zones"];

/// An ini file held in memory: per section, the lines GetPrivateProfileSectionW
/// returns (`key=value` trimmed around `=`, comments and blanks dropped,
/// duplicates kept). Temporary: build, load the Config, drop.
#[derive(Debug, Default, Clone)]
pub struct Ini {
    sections: Vec<(String, Vec<String>)>,
}

impl Ini {
    /// One file read per section in `SECTIONS`. Missing file: empty Ini.
    pub fn load(path: &Path) -> Self {
        Ini { sections: SECTIONS.iter().map(|s| (s.to_string(), win::ini_section(path, s))).collect() }
    }

    /// Same rules as `load`, from text (tests, and groups that read other files).
    /// Only the first section with a given name counts, like the profile API.
    pub fn from_text(text: &str) -> Self {
        let mut ini = Ini::default();
        let mut cur: Option<usize> = None;
        for line in text.lines() {
            let l = line.trim();
            if let Some(name) = l.strip_prefix('[').and_then(|r| r.split(']').next()) {
                let name = name.trim();
                cur = if ini.sections.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)) {
                    None
                } else {
                    ini.sections.push((name.to_string(), Vec::new()));
                    Some(ini.sections.len() - 1)
                };
                continue;
            }
            if l.is_empty() || l.starts_with(';') {
                continue;
            }
            if let Some(i) = cur {
                let l = match l.split_once('=') {
                    Some((k, v)) => format!("{}={}", k.trim(), v.trim()),
                    None => l.to_string(),
                };
                ini.sections[i].1.push(l);
            }
        }
        ini
    }

    /// Raw lines of a section ([KBShortcuts], [Zones] need duplicates / all keys).
    pub fn lines(&self, sec: &str) -> &[String] {
        self.sections.iter().find(|(n, _)| n.eq_ignore_ascii_case(sec)).map_or(&[], |(_, l)| l.as_slice())
    }

    /// First line whose key matches, case-insensitive (C GetSectionOptionCStr).
    pub fn get(&self, sec: &str, key: &str) -> Option<&str> {
        self.lines(sec).iter().find_map(|l| {
            let (k, v) = l.split_once('=')?;
            k.trim().eq_ignore_ascii_case(key).then(|| v.trim())
        })
    }
    /// Missing key: `def`. Present but empty: "".
    pub fn str<'a>(&'a self, sec: &str, key: &str, def: &'a str) -> &'a str {
        self.get(sec, key).unwrap_or(def)
    }
    /// Missing: `def`; present: C strtoi (empty or text reads 0), like GetSectionOptionInt.
    pub fn num(&self, sec: &str, key: &str, def: i32) -> i32 {
        self.get(sec, key).map_or(def, strtoi)
    }
    /// `num`, but a value outside 0..=255 gives `def`.
    pub fn byte(&self, sec: &str, key: &str, def: u8) -> u8 {
        u8::try_from(self.num(sec, key, def.into())).unwrap_or(def)
    }
    pub fn flag(&self, sec: &str, key: &str, def: bool) -> bool {
        self.num(sec, key, def.into()) != 0
    }
    /// Hex key list; present but empty gives an empty list.
    pub fn keys(&self, sec: &str, key: &str, def: &str) -> Vec<u8> {
        parse_keys(self.str(sec, key, def))
    }
    pub fn list(&self, sec: &str, key: &str, def: &str) -> Blacklist {
        Blacklist::parse(self.str(sec, key, def))
    }
    pub fn action(&self, sec: &str, key: &str, def: &str) -> Action {
        Action::parse(self.str(sec, key, def))
    }
}

/// Core settings (keys used by more than one group, F-owned) and one struct
/// per feature group (owned and loaded by that group). Immutable once built,
/// shared as `Arc<Config>`; reloaded as a whole on enable.
#[derive(Debug, Clone)]
pub struct Config {
    // [Input]
    pub hotkeys: Vec<u8>,
    pub shiftkeys: Vec<u8>,
    /// Keys that cancel an armed hotkey (A-Z always do): Alt+Tab, Alt+Del...
    pub killkeys: Vec<u8>,
    pub end_send_key: u8,
    /// ModKey: selects the B action slots (may be empty).
    pub modkeys: Vec<u8>,
    // [General]
    pub auto_snap: u8,
    pub aero: bool,
    pub aero_h_offset: i32,
    pub aero_v_offset: i32,
    pub resize_center: u8,
    pub center_fraction: u8,
    pub sides_fraction: u8,
    /// Bits: 1 SmartAero, 2 snapped state from position only, 4 never keep restore data on Move.
    pub smart_aero: u8,
    pub auto_focus: bool,
    /// MDI children are targets of their own.
    pub mdi: bool,
    // [Advanced]
    pub aero_threshold: i32,
    pub aero_top_maximizes: u8,
    pub snap_threshold: i32,
    pub drag_threshold: u8,
    pub drag_out_threshold: i32,
    pub shift_snaps: bool,
    pub notify_win_event: bool,
    /// FullScreen=0 blacklists fullscreen windows (games, F11, video players).
    pub full_screen: bool,
    /// BLMaximized=1 leaves maximized windows alone.
    pub bl_maximized: bool,
    /// Every window counts as resizable (else WS_THICKFRAME / AResize).
    pub resize_all: bool,
    /// Gap kept between snapped windows, -128..=127 px.
    pub snap_gap: i32,
    // [Blacklist]
    pub processes: Blacklist,
    pub windows: Blacklist,
    pub snaplist: Blacklist,
    pub aresize: Blacklist,
    pub nresize: Blacklist,
    pub mdis: Blacklist,
    /// Lower keeps windows above these; excluded from window lists.
    pub bottommost: Blacklist,
    // Feature groups (see CONTRACT.md).
    pub input: crate::buttons::InputConf,
    pub mv: crate::movecfg::MoveConfig,
    pub wheel: crate::wheel::WheelConf,
    pub act: crate::actions::ActionsConf,
    pub menus: crate::menus::MenuConf,
    pub zones: crate::zones::ZoneConf,
    pub kb: crate::shortcuts::KbConf,
}

// Arc<Config> crosses threads: every group struct must stay Send + Sync.
const _: fn() = || {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<Config>();
};

// Defaults of the AltSnap.dni shipped with AltSnap 1.68.
pub const DEF_PROCESSES: &str = "StartMenuExperienceHost.exe,SearchApp.exe,mstsc.exe,msrdc.exe,osk.exe,Virtual PC.exe,LeagueClient.exe,LeagueClientUx.exe,LeagueClientUxRender.exe";
pub const DEF_WINDOWS: &str = "Program Manager|Progman,*|MultitaskingViewFrame,Volume Control|Tray Volume,*|TaskSwitcherWnd,*|TaskSwitcherOverlayWnd,|WorkerW,|Shell_TrayWnd,|BaseBar,|#32768,*|XamlExplorerHostIslandWindow,|MozillaDropShadowWindowClass,*|VistaSwitcher_SwitcherWnd,|TaskListThumbnailWnd,|NotifyIconOverflowWindow,*|Windows.UI.Core.CoreWindow,|NativeHWNDHost,*|Xaml_WindowedPopupClass,|Shell_SecondaryTrayWnd,*|SimpleWindowSwitcher_{BEA057BB-66C7-4758-A610-FAE6013E9F98},yui.exe:Yui|YuiWnd,*|TopLevelWindowForOverflowXamlIsland,*|WindowsDashboard";
pub const DEF_SNAPLIST: &str = "*|BaseWindow_RootWnd,*|SkinWnd,*|ChatSkinWnd,*|SpotifyMainWindow,*|USurface_*,*|Winamp*,*|M4W_MainWindow,*|SunAwtDialog";
pub const DEF_MDIS: &str = "*|PPTFrameClass,*|MMCMainFrame,*|classFoxitReader";
pub const DEF_ARESIZE: &str = "*|SunAwtDialog";
pub const DEF_BOTTOMMOST: &str = "*|RainmeterMeterWindow";

/// Template written when the user opens the settings and no ini exists yet.
pub const TEMPLATE: &str = include_str!("../AltSnap.ini");

/// Existing ini: portable one next to the exe first, then the per-user one.
pub fn find_ini() -> Option<PathBuf> {
    [portable_ini(), user_ini()].into_iter().flatten().find(|p| p.is_file())
}
fn portable_ini() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.with_file_name("AltSnap.ini"))
}
pub fn user_ini() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("AltSnap").join("AltSnap.ini"))
}

/// The ini to write to: the existing one, else the per-user one created from
/// the template as UTF-16LE with BOM and CRLF (the profile API reads anything
/// else as ANSI and would write non-ANSI text as '?'). File I/O: not on the hook thread.
pub fn ensure_ini() -> std::io::Result<PathBuf> {
    if let Some(p) = find_ini() {
        return Ok(p);
    }
    let p = user_ini().ok_or_else(|| std::io::Error::other("APPDATA is not set"))?;
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = TEMPLATE.replace("\r\n", "\n").replace('\n', "\r\n");
    let bytes: Vec<u8> = std::iter::once(0xFEFF).chain(text.encode_utf16()).flat_map(u16::to_le_bytes).collect();
    std::fs::write(&p, bytes)?;
    Ok(p)
}

impl Default for Config {
    /// Built-in (dni) defaults, as with no ini file.
    fn default() -> Self {
        Config::from_ini(&Ini::default())
    }
}

impl Config {
    pub fn load() -> Self {
        Config::from_ini(&find_ini().map(|p| Ini::load(&p)).unwrap_or_default())
    }

    pub fn from_ini(ini: &Ini) -> Self {
        // `Hotkeys=` (all boxes unchecked) means no keyboard trigger, like C readhotkeys.
        let hotkeys = ini.keys("Input", "Hotkeys", "A4 A5");
        let center_fraction = ini.byte("General", "CenterFraction", 24).min(100);

        Config {
            hotkeys,
            shiftkeys: ini.keys("Input", "Shiftkeys", "A0 A1"),
            killkeys: ini.keys("Input", "Killkeys", "09 2E"),
            end_send_key: ini.keys("Input", "EndSendKey", "FF").first().copied().unwrap_or(0),
            modkeys: ini.keys("Input", "ModKey", ""),
            auto_snap: ini.byte("General", "AutoSnap", 2).min(3),
            aero: ini.flag("General", "Aero", true),
            aero_h_offset: ini.num("General", "AeroHoffset", 50).clamp(0, 100),
            aero_v_offset: ini.num("General", "AeroVoffset", 50).clamp(0, 100),
            resize_center: ini.byte("General", "ResizeCenter", 1),
            center_fraction,
            // 255 = same as CenterFraction (written by the original settings dialog).
            sides_fraction: match ini.byte("General", "SidesFraction", 255) {
                255 => center_fraction,
                v => v.min(100),
            },
            smart_aero: ini.byte("General", "SmartAero", 1),
            auto_focus: ini.flag("General", "AutoFocus", false),
            mdi: ini.flag("General", "MDI", true),
            aero_threshold: ini.num("Advanced", "AeroThreshold", 5).clamp(0, 255),
            aero_top_maximizes: ini.byte("Advanced", "AeroTopMaximizes", 1),
            snap_threshold: ini.num("Advanced", "SnapThreshold", 20).clamp(0, 255),
            drag_threshold: ini.byte("Advanced", "DragThreshold", 1),
            drag_out_threshold: ini.num("Advanced", "DragOutThresholdPx", 20).clamp(0, 255),
            shift_snaps: ini.flag("Advanced", "ShiftSnaps", true),
            notify_win_event: ini.flag("Advanced", "NotifyWinEvent", true),
            full_screen: ini.flag("Advanced", "FullScreen", false),
            bl_maximized: ini.flag("Advanced", "BLMaximized", false),
            resize_all: ini.flag("Advanced", "ResizeAll", true),
            snap_gap: ini.num("Advanced", "SnapGap", 0).clamp(-128, 127),
            processes: ini.list("Blacklist", "Processes", DEF_PROCESSES),
            windows: ini.list("Blacklist", "Windows", DEF_WINDOWS),
            snaplist: ini.list("Blacklist", "Snaplist", DEF_SNAPLIST),
            aresize: ini.list("Blacklist", "AResize", DEF_ARESIZE),
            nresize: ini.list("Blacklist", "NResize", ""),
            mdis: ini.list("Blacklist", "MDIs", DEF_MDIS),
            bottommost: ini.list("Blacklist", "Bottommost", DEF_BOTTOMMOST),
            input: crate::buttons::InputConf::load(ini),
            mv: crate::movecfg::MoveConfig::load(ini),
            wheel: crate::wheel::WheelConf::load(ini),
            act: crate::actions::ActionsConf::load(ini),
            menus: crate::menus::MenuConf::load(ini),
            zones: crate::zones::ZoneConf::load(ini),
            kb: crate::shortcuts::KbConf::load(ini),
        }
    }

    pub fn is_hotkey(&self, vk: u8) -> bool {
        self.hotkeys.contains(&vk)
    }
    pub fn is_shiftkey(&self, vk: u8) -> bool {
        self.shiftkeys.contains(&vk)
    }
    pub fn is_modkey(&self, vk: u8) -> bool {
        self.modkeys.contains(&vk)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_lists() {
        assert_eq!(parse_keys("A4 A5"), vec![0xA4, 0xA5]);
        assert_eq!(parse_keys(" 5B zz 00 FF"), vec![0x5B, 0xFF]);
    }

    #[test]
    fn c_style_numbers() {
        assert_eq!(strtoi(""), 0);
        assert_eq!(strtoi("0 ; off"), 0);
        assert_eq!(strtoi("10px"), 10);
        assert_eq!(strtoi(" -1"), -1);
        assert_eq!(strtoi("+7"), 7);
        assert_eq!(strtoi("x5"), 0);
    }

    #[test]
    fn c_hex_tokens() {
        assert_eq!(hex_tokens("FF FF 00 54", 4), vec![0xFF, 0xFF, 0, 0x54]);
        assert_eq!(hex_tokens("FF.2 12.u A2.d", 100), vec![0xFF, 2, 0x12, 0, 0xA2, 0xD]);
        assert_eq!(hex_tokens("dn down", 10), vec![0xD0, 0xD000]);
        assert_eq!(hex_tokens(".1", 10), vec![0, 1]); // leading separator: a 0 token (C quirk)
        assert_eq!(hex_tokens("1 2 3", 2), vec![1, 2]);
        assert!(hex_tokens("", 4).is_empty());
    }

    const SAMPLE: &str = "; comment\n[General]\nAutoSnap = 3 \n\n;Aero=0\nAero=0\n[Input]\nLMB=Resize\nShiftkeys=\nHotkeys=5B\nnoequals\n[KBShortcuts]\nMaximize=883\nMaximize=884\n[General]\nAutoSnap=1\n";

    #[test]
    fn ini_lookup_rules() {
        let ini = Ini::from_text(SAMPLE);
        assert_eq!(ini.get("general", "autosnap"), Some("3"));
        assert_eq!(ini.num("General", "Aero", 1), 0);
        assert_eq!(ini.num("General", "Missing", 7), 7);
        assert_eq!(ini.str("Input", "Shiftkeys", "A0 A1"), "");
        assert!(ini.keys("Input", "Shiftkeys", "A0 A1").is_empty());
        assert_eq!(ini.lines("KBShortcuts"), ["Maximize=883", "Maximize=884"]);
        assert_eq!(ini.lines("Input").last().map(String::as_str), Some("noequals"));
        assert!(ini.lines("Zones").is_empty());
        assert_eq!(ini.byte("General", "AutoSnap", 2), 3);
        let c = Config::from_ini(&ini);
        assert_eq!((c.auto_snap, c.aero, c.hotkeys.clone()), (3, false, vec![0x5B]));
        assert!(c.shiftkeys.is_empty());
        assert_eq!(c.input.actions.normal(0, false), Action::RESIZE);
        assert!(Config::from_ini(&Ini::from_text("[Input]\nHotkeys=\n")).hotkeys.is_empty());
    }

    #[test]
    fn template_parses_to_defaults() {
        // The embedded template must not contradict the built-in defaults.
        assert!(TEMPLATE.contains("Hotkeys=A4 A5"));
        assert!(TEMPLATE.contains("LMB=Move"));
        assert!(TEMPLATE.contains("FullScreen=0"));
        assert!(TEMPLATE.contains("Killkeys=09 2E"));
        assert!(TEMPLATE.contains(DEF_WINDOWS));
        let (t, d) = (Config::from_ini(&Ini::from_text(TEMPLATE)), Config::default());
        assert_eq!((t.auto_snap, t.aero, t.full_screen, t.bl_maximized), (d.auto_snap, d.aero, d.full_screen, d.bl_maximized));
        assert_eq!((t.hotkeys, t.shiftkeys, t.killkeys, t.end_send_key), (d.hotkeys, d.shiftkeys, d.killkeys, d.end_send_key));
        assert_eq!((t.snap_threshold, t.drag_threshold, t.center_fraction), (d.snap_threshold, d.drag_threshold, d.center_fraction));
    }

    /// `Ini::from_text` must read a file exactly like GetPrivateProfileSectionW.
    #[test]
    fn from_text_matches_profile_api() {
        let text = format!("{SAMPLE}[Blacklist]\n  Windows = a|b , c|d  \nProcesses=\n[Zones]\nZone0=1,2,3,4,\n");
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("target").join(format!("ini-test-{}.ini", std::process::id()));
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        let bytes: Vec<u8> = std::iter::once(0xFEFF).chain(text.replace('\n', "\r\n").encode_utf16()).flat_map(u16::to_le_bytes).collect();
        std::fs::write(&path, bytes).unwrap();
        let (api, txt) = (Ini::load(&path), Ini::from_text(&text));
        let _ = std::fs::remove_file(&path);
        for s in SECTIONS {
            assert_eq!(api.lines(s), txt.lines(s), "section {s}");
        }
    }
}
