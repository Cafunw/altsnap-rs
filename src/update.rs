//! Auto update from this repository's GitHub releases. A short-lived thread
//! asks for the latest release soon after start-up and then every few hours; a
//! newer `AltSnap.exe` is downloaded, checked against the SHA-256 GitHub lists
//! for it and put in place of the running exe (Windows allows renaming that
//! one). AltSnap restarts into it once the user is idle, or at once after
//! "Check for updates". `[General] AutoUpdate=0` turns the automatic part off.
#![forbid(unsafe_code)]

use crate::app::{self, TIMER_UPDATE};
use crate::lang::{self, Sid};
use crate::ui::{self, Req};
use crate::win::{self, net, Hwnd};
use crate::{config, hooks, tray};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use windows_sys::Win32::UI::WindowsAndMessaging::WM_TIMER;

const REPO: &str = "Cafunw/altsnap-rs";
const ASSET: &str = "AltSnap.exe";

const MINUTE: u32 = 60_000;
/// First check: the network is rarely up right at logon.
const FIRST: u32 = MINUTE;
const PERIOD: u32 = 6 * 60 * MINUTE;
/// After a failed check (offline...).
const RETRY: u32 = 15 * MINUTE;
/// How often an installed update looks for a good moment to restart.
const POLL: u32 = MINUTE / 2;
/// No input for this long: a restart goes unnoticed (and no drag is running).
const IDLE: u32 = MINUTE;

/// A check is running.
static BUSY: AtomicBool = AtomicBool::new(false);
/// The new exe is in place, only the restart is missing.
static READY: AtomicBool = AtomicBool::new(false);
/// `relaunch` starts the new exe when the message loop has ended.
static RESTART: AtomicBool = AtomicBool::new(false);

type Version = (u32, u32, u32);

enum Outcome {
    /// Nothing newer, or automatic updates are off.
    Current,
    Installed,
}

/// Main thread, once the app window exists. Development builds only check by hand.
pub fn init(h: Hwnd) {
    if !cfg!(debug_assertions) {
        win::set_timer(h, TIMER_UPDATE, FIRST);
    }
}

/// `[General] AutoUpdate`, on when missing.
pub fn auto_on() -> bool {
    config::find_ini().and_then(|p| win::ini_get(&p, "General", "AutoUpdate")).is_none_or(|v| config::strtoi(&v) != 0)
}

/// TIMER_UPDATE. Main thread.
pub fn on_message(h: Hwnd, msg: u32, wp: usize, _lp: isize) -> Option<isize> {
    if msg != WM_TIMER || wp != TIMER_UPDATE {
        return None;
    }
    if !READY.load(Relaxed) {
        win::set_timer(h, TIMER_UPDATE, PERIOD); // `done` shortens it after a failure
        check(false);
    } else if win::idle_ms() >= IDLE && !ui::busy() && hooks::is_enabled() {
        // A disabled AltSnap waits: the new process would start enabled.
        restart();
    }
    Some(0)
}

/// "Check for updates" (`manual`: the result is shown) or the timer. Main thread.
pub fn check(manual: bool) {
    if manual && READY.load(Relaxed) {
        return restart();
    }
    if BUSY.swap(true, Relaxed) {
        return;
    }
    let job = move || {
        let r = run(manual);
        BUSY.store(false, Relaxed);
        app::post(move || done(manual, r));
        win::trim_working_set();
    };
    if std::thread::Builder::new().name("altsnap-update".into()).spawn(job).is_err() {
        BUSY.store(false, Relaxed);
    }
}

/// Main thread, after a check.
fn done(manual: bool, r: Result<Outcome, String>) {
    let next = match r {
        Ok(Outcome::Current) => PERIOD,
        Ok(Outcome::Installed) => {
            READY.store(true, Relaxed);
            POLL
        }
        Err(_) => RETRY,
    };
    if manual || !cfg!(debug_assertions) {
        win::set_timer(win::app_window(), TIMER_UPDATE, next);
    }
    if manual {
        let (text, restart) = match r {
            Ok(Outcome::Current) => (format!("{} ({})", lang::tr(Sid::UpdateCurrent), env!("CARGO_PKG_VERSION")), false),
            Ok(Outcome::Installed) => (lang::tr(Sid::UpdateInstalled).into_owned(), true),
            Err(e) => (format!("{}\n{e}", lang::tr(Sid::UpdateFailed)), false),
        };
        ui::request(Req::UpdateResult { text, restart });
    }
}

/// Ends the message loop; `relaunch` then starts the new exe. Main thread.
pub fn restart() {
    RESTART.store(true, Relaxed);
    win::quit();
}

/// The last thing `main` does: starts the updated exe if `restart` asked for it.
pub fn relaunch(multi: bool) {
    let (true, Ok(exe)) = (RESTART.load(Relaxed), std::env::current_exe()) else { return };
    win::release_instance(); // else the new process finds this one and leaves
    let start = || {
        let mut c = Command::new(&exe);
        if tray::is_hidden() {
            c.arg("-hide");
        }
        if multi {
            c.arg("-multi");
        }
        c.spawn().is_ok()
    };
    // The new exe does not start (blocked by an antivirus...): back to the old one.
    if !start() && std::fs::rename(with_suffix(&exe, ".old"), &exe).is_ok() {
        start();
    }
}

// ------------------------------------------------------------ the update thread

fn run(manual: bool) -> Result<Outcome, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // The version before this one, kept until this one has proved to run.
    let _ = std::fs::remove_file(with_suffix(&exe, ".old"));
    if !manual && !auto_on() {
        return Ok(Outcome::Current);
    }
    let json = net::get("api.github.com", &format!("/repos/{REPO}/releases/latest"), 1 << 20)?;
    let rel = parse_release(&String::from_utf8_lossy(&json)).ok_or("unexpected answer from GitHub")?;
    if Some(rel.version) <= parse_version(env!("CARGO_PKG_VERSION")) {
        return Ok(Outcome::Current);
    }
    // A release tagged higher than the version inside its exe must not update forever.
    if std::fs::read(&exe).ok().and_then(|d| net::sha256(&d)) == Some(rel.sha256) {
        return Ok(Outcome::Current);
    }
    // The address is built here, not taken from the answer.
    let data = net::get("github.com", &format!("/{REPO}/releases/download/{}/{ASSET}", rel.tag), 64 << 20)?;
    if net::sha256(&data) != Some(rel.sha256) {
        return Err("the downloaded file does not match its checksum".into());
    }
    install(&exe, &data).map_err(|e| format!("{}: {e}", exe.display()))?;
    Ok(Outcome::Installed)
}

fn with_suffix(exe: &Path, suffix: &str) -> PathBuf {
    let mut s = exe.as_os_str().to_owned();
    s.push(suffix);
    s.into()
}

/// Swaps `data` in as `exe`; the running one becomes `<exe>.old`. On an error
/// `exe` is what it was.
fn install(exe: &Path, data: &[u8]) -> std::io::Result<()> {
    let (new, old) = (with_suffix(exe, ".new"), with_suffix(exe, ".old"));
    let swap = || {
        std::fs::write(&new, data)?;
        std::fs::rename(exe, &old)?;
        std::fs::rename(&new, exe).inspect_err(|_| {
            let _ = std::fs::rename(&old, exe);
        })
    };
    swap().inspect_err(|_| {
        let _ = std::fs::remove_file(&new);
    })
}

// ------------------------------------------------------------ the release answer

#[derive(Debug, PartialEq, Eq)]
struct Release {
    tag: String,
    version: Version,
    sha256: [u8; 32],
}

/// `v1.2.3` or `1.2.3`, nothing else (the tag becomes part of a URL).
fn parse_version(tag: &str) -> Option<Version> {
    let mut parts = tag.strip_prefix('v').unwrap_or(tag).split('.');
    let mut num = || parts.next().filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))?.parse().ok();
    let v = (num()?, num()?, num()?);
    parts.next().is_none().then_some(v)
}

/// None without an `AltSnap.exe` asset that has a SHA-256 digest.
fn parse_release(json: &str) -> Option<Release> {
    let root = Json::parse(json)?;
    let tag = root.get("tag_name")?.str()?.to_string();
    let Json::Arr(assets) = root.get("assets")? else { return None };
    let asset = assets.iter().find(|a| a.get("name").and_then(Json::str) == Some(ASSET))?;
    let hex = asset.get("digest")?.str()?.strip_prefix("sha256:")?.as_bytes();
    if hex.len() != 64 {
        return None;
    }
    let mut sha256 = [0u8; 32];
    for (d, h) in sha256.iter_mut().zip(hex.chunks(2)) {
        *d = (char::from(h[0]).to_digit(16)? * 16 + char::from(h[1]).to_digit(16)?) as u8;
    }
    Some(Release { version: parse_version(&tag)?, tag, sha256 })
}

/// Just enough JSON for the release answer: numbers, booleans and null are `Other`.
#[derive(Debug)]
enum Json {
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
    Other,
}

impl Json {
    fn parse(text: &str) -> Option<Json> {
        let mut p = Parser { s: text, depth: 0 };
        let v = p.value()?;
        p.s.trim_start().is_empty().then_some(v)
    }
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(o) => o.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    fn str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }
}

struct Parser<'a> {
    s: &'a str,
    depth: u32,
}

impl Parser<'_> {
    fn eat(&mut self, c: char) -> bool {
        self.s = self.s.trim_start();
        let rest = self.s.strip_prefix(c);
        self.s = rest.unwrap_or(self.s);
        rest.is_some()
    }

    fn value(&mut self) -> Option<Json> {
        self.depth += 1;
        if self.depth > 32 {
            return None; // the recursion must not run out of stack
        }
        let v = if self.eat('{') {
            let item = |p: &mut Self| {
                let k = p.eat('"').then(|| p.string())??;
                p.eat(':').then(|| p.value())?.map(|v| (k, v))
            };
            Json::Obj(self.list('}', item)?)
        } else if self.eat('[') {
            Json::Arr(self.list(']', Self::value)?)
        } else if self.eat('"') {
            Json::Str(self.string()?)
        } else {
            let n = self.s.find(|c: char| !(c.is_ascii_alphanumeric() || "+-.".contains(c))).unwrap_or(self.s.len());
            if n == 0 {
                return None;
            }
            self.s = &self.s[n..];
            Json::Other
        };
        self.depth -= 1;
        Some(v)
    }

    /// Comma-separated items up to `end`.
    fn list<T>(&mut self, end: char, item: impl Fn(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        let mut v = Vec::new();
        if self.eat(end) {
            return Some(v);
        }
        loop {
            v.push(item(self)?);
            if self.eat(end) {
                return Some(v);
            }
            if !self.eat(',') {
                return None;
            }
        }
    }

    /// The rest of a string, after its opening quote.
    fn string(&mut self) -> Option<String> {
        let mut out = String::new();
        loop {
            let i = self.s.find(['"', '\\'])?;
            out.push_str(&self.s[..i]);
            let quote = self.s[i..].starts_with('"');
            self.s = &self.s[i + 1..];
            if quote {
                return Some(out);
            }
            let c = self.s.chars().next()?;
            self.s = &self.s[c.len_utf8()..];
            out.push(match c {
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                'b' => '\u{8}',
                'f' => '\u{c}',
                'u' => {
                    let hex = self.s.get(..4)?;
                    self.s = &self.s[4..];
                    // Half of a surrogate pair: only the release notes have those, and nobody reads them here.
                    char::from_u32(u32::from_str_radix(hex, 16).ok()?).unwrap_or(char::REPLACEMENT_CHARACTER)
                }
                c => c,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse_version("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("0.10.0"), Some((0, 10, 0)));
        assert!(parse_version("v0.10.0") > parse_version("0.9.9"));
        for bad in ["", "v", "1.2", "1.2.3.4", "1.2.3-rc1", "1..3", "v1.2.+3", "../1.2.3", "1.2.99999999999"] {
            assert_eq!(parse_version(bad), None, "{bad}");
        }
        assert!(parse_version(env!("CARGO_PKG_VERSION")).is_some());
    }

    #[test]
    fn release_answer() {
        let hex = "0a".repeat(32);
        let json = |name: &str, digest: &str| {
            format!(
                r#" {{"id": 1, "draft":false, "author":{{"login":"x","n":[]}},
                "body":"\"tag_name\":\"v9.9.9\" \ud83d\ude00 \u0131 \\ \n", "tag_name":"v0.2.0",
                "assets":[{{"name":"notes.txt","digest":null}},{{"name":"{name}","size":-1.5e3,"digest":{digest}}}]}}
                "#
            )
        };
        let r = parse_release(&json("AltSnap.exe", &format!("\"sha256:{hex}\""))).unwrap();
        assert_eq!(r, Release { tag: "v0.2.0".into(), version: (0, 2, 0), sha256: [10; 32] });
        assert_eq!(parse_release(&json("Other.exe", &format!("\"sha256:{hex}\""))), None);
        for digest in ["null", "\"\"", "\"sha256:0a\"", "\"md5:00\"", &format!("\"sha256:{}\"", "zz".repeat(32))] {
            assert_eq!(parse_release(&json("AltSnap.exe", digest)), None, "{digest}");
        }
    }

    #[test]
    fn broken_json() {
        for bad in ["", "{", "[1,", r#"{"a""#, r#"{"a":1} x"#, r#""\u12"#, r#""\"#, "[1 2]", r#""\uzzzz""#, r#""\u12ı4""#] {
            assert!(Json::parse(bad).is_none(), "{bad}");
        }
        assert!(Json::parse(&"[".repeat(100_000)).is_none());
        assert!(matches!(Json::parse(r#"["\u0131\/"]"#), Some(Json::Arr(v)) if v[0].str() == Some("ı/")));
    }

    #[test]
    fn install_swaps_and_rolls_back() {
        let dir = std::env::temp_dir().join(format!("altsnap-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("AltSnap.exe");
        let read = |s: &str| std::fs::read(with_suffix(&exe, s)).ok();
        std::fs::write(&exe, b"one").unwrap();
        install(&exe, b"two").unwrap();
        assert_eq!((read(""), read(".old"), read(".new")), (Some(b"two".to_vec()), Some(b"one".to_vec()), None));
        install(&exe, b"three").unwrap(); // a leftover .old is replaced
        assert_eq!((read(""), read(".old")), (Some(b"three".to_vec()), Some(b"two".to_vec())));
        // .old cannot be replaced: nothing changes.
        std::fs::remove_file(with_suffix(&exe, ".old")).unwrap();
        std::fs::create_dir(with_suffix(&exe, ".old")).unwrap();
        assert!(install(&exe, b"four").is_err());
        assert_eq!((read(""), read(".new")), (Some(b"three".to_vec()), None));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
