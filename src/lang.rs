//! UI strings. English is built in (`lang_en.rs`, 227 strings from the C
//! languages.h and 5 of our own); a loaded language overrides it per string.
//! Five more are compiled in (`BUILT_IN`), so the single exe and its updates speak them.
//!
//! Language files: `assets\lang\*.ini` (compiled in) and `<exe dir>\Lang\*.ini` (UTF-16LE with BOM like C, UTF-8
//! accepted), `[Translation]` `Code`, `LangEnglish`, `Lang`, `Author`, then
//! `Key=Text`; `[ToolTips]` `Key=Tip`. Missing or empty keys stay English,
//! per key (tooltips too: C left all tooltips empty without `[ToolTips]`).
#![forbid(unsafe_code)]

pub use crate::lang_en::Sid;
use crate::lang_en::EN_US;
use crate::{config, win};
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, OnceLock, PoisonError, RwLock};

/// One language: per-string overrides of English (None = English text).
#[derive(Debug, Default)]
pub struct Lang {
    /// e.g. "tr-TR".
    pub code: String,
    texts: Vec<Option<Box<str>>>,
    tips: Vec<Option<Box<str>>>,
}

impl Lang {
    pub fn english() -> Self {
        Lang { code: EN_US[Sid::Code as usize].1.to_string(), texts: Vec::new(), tips: Vec::new() }
    }
    /// Parses the decoded text of a language file ([Translation], [ToolTips]).
    /// Keys are case-insensitive, the last one wins, unknown keys are ignored.
    pub fn from_text(text: &str) -> Self {
        let mut l = Lang::english();
        for (sec, k, v) in sections(text) {
            let tips = if sec.eq_ignore_ascii_case("Translation") {
                false
            } else if sec.eq_ignore_ascii_case("ToolTips") {
                true
            } else {
                continue;
            };
            if v.is_empty() {
                continue; // C: empty = English
            }
            let Some(i) = EN_US.iter().position(|e| e.0.eq_ignore_ascii_case(k)) else { continue };
            let list = if tips { &mut l.tips } else { &mut l.texts };
            if list.is_empty() {
                list.resize(EN_US.len(), None);
            }
            list[i] = Some(unescape(v).into());
        }
        l.code = l.tr(Sid::Code).to_string();
        l
    }
    /// None when the file cannot be read.
    pub fn load(path: &Path) -> Option<Self> {
        Some(Lang::from_text(&decode(&std::fs::read(path).ok()?)))
    }
    pub fn tr(&self, id: Sid) -> &str {
        self.texts.get(id as usize).and_then(|t| t.as_deref()).unwrap_or(EN_US[id as usize].1)
    }
    pub fn tip(&self, id: Sid) -> Option<&str> {
        self.tips.get(id as usize).and_then(|t| t.as_deref()).or(EN_US[id as usize].2)
    }
}

static CURRENT: RwLock<Option<Arc<Lang>>> = RwLock::new(None);
static ENGLISH: OnceLock<Arc<Lang>> = OnceLock::new();
static GENERATION: AtomicU32 = AtomicU32::new(0);

/// The language in use. Any thread.
pub fn current() -> Arc<Lang> {
    let cur = CURRENT.read().unwrap_or_else(PoisonError::into_inner).clone();
    cur.unwrap_or_else(|| Arc::clone(ENGLISH.get_or_init(|| Arc::new(Lang::english()))))
}

/// Any thread. Bumps `generation` so open windows relabel themselves.
pub fn set_current(l: Lang) {
    *CURRENT.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(l));
    GENERATION.fetch_add(1, Relaxed);
}

pub fn generation() -> u32 {
    GENERATION.load(Relaxed)
}

/// Text of `id` in the current language. No allocation for English.
pub fn tr(id: Sid) -> Cow<'static, str> {
    let l = current();
    match l.texts.get(id as usize).and_then(|t| t.as_deref()) {
        Some(t) => Cow::Owned(t.to_string()),
        None => Cow::Borrowed(EN_US[id as usize].1),
    }
}

// ------------------------------------------------------------ loader

/// Compiled-in language files, in the order of the settings window.
const BUILT_IN: [&str; 5] = [
    include_str!("../assets/lang/de-DE.ini"),
    include_str!("../assets/lang/fr-FR.ini"),
    include_str!("../assets/lang/it-IT.ini"),
    include_str!("../assets/lang/pl-PL.ini"),
    include_str!("../assets/lang/tr-TR.ini"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    English,
    BuiltIn(&'static str),
    File(PathBuf),
}

/// A language the user can pick: English first, then the compiled-in ones, then the files.
#[derive(Debug, Clone)]
pub struct LangInfo {
    pub code: String,
    /// `LangEnglish`, `Lang` (native name), `Author` (settings window, S7b).
    pub english: String,
    pub native: String,
    pub author: String,
    pub source: Source,
}

/// English, the compiled-in languages and every `<exe dir>\Lang\*.ini` with a
/// `[Translation] Code`, in file-name order; a file replaces the compiled-in
/// language with its code. Read once (a file added later needs a restart, C parity).
pub fn list() -> Arc<Vec<LangInfo>> {
    static LIST: OnceLock<Arc<Vec<LangInfo>>> = OnceLock::new();
    Arc::clone(LIST.get_or_init(|| {
        let en = |id: Sid| EN_US[id as usize].1.to_string();
        let mut v = vec![LangInfo { code: en(Sid::Code), english: en(Sid::LangEnglish), native: en(Sid::Lang), author: en(Sid::Author), source: Source::English }];
        v.extend(BUILT_IN.iter().filter_map(|t| info(t, Source::BuiltIn(t))));
        if let Some(dir) = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("Lang"))) {
            add_files(&mut v, list_dir(&dir));
        }
        Arc::new(v)
    }))
}

fn add_files(v: &mut Vec<LangInfo>, files: Vec<LangInfo>) {
    for f in files {
        match v.iter_mut().find(|l| matches!(l.source, Source::BuiltIn(_)) && l.code.eq_ignore_ascii_case(&f.code)) {
            Some(l) => *l = f,
            None => v.push(f),
        }
    }
}

fn list_dir(dir: &Path) -> Vec<LangInfo> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("ini")))
        .collect();
    files.sort();
    files.into_iter().filter_map(|p| info(&decode(&std::fs::read(&p).ok()?), Source::File(p))).collect()
}

fn info(text: &str, source: Source) -> Option<LangInfo> {
    let (mut code, mut english, mut native, mut author) = (String::new(), String::new(), String::new(), String::new());
    for (_, k, v) in sections(text).filter(|(s, _, _)| s.eq_ignore_ascii_case("Translation")) {
        let dst = match k.to_ascii_lowercase().as_str() {
            "code" => &mut code,
            "langenglish" => &mut english,
            "lang" => &mut native,
            "author" => &mut author,
            _ => continue,
        };
        *dst = v.to_string();
    }
    (!code.is_empty()).then_some(LangInfo { code, english, native, author, source })
}

/// Exact code (case-insensitive), else the same primary language ("pt-PT" ->
/// pt-BR), else 0 (English).
pub fn pick(code: &str, list: &[LangInfo]) -> usize {
    let primary = |c: &str| c.split('-').next().unwrap_or("").to_ascii_lowercase();
    list.iter()
        .position(|l| l.code.eq_ignore_ascii_case(code))
        .or_else(|| list.iter().position(|l| primary(&l.code) == primary(code)))
        .unwrap_or(0)
}

/// The user's UI language (C used the regional format, so a Turkish UI with
/// English number formats got English).
pub fn auto_code() -> String {
    win::sys::ui_locale_name()
}

/// Reads `[General] Language` (Auto, the default, = UI language) and loads
/// the matching language. Main thread (start-up, WM_AS_RELOAD) or the UI thread.
pub fn reload_from_ini() {
    let v = config::find_ini().and_then(|p| win::ini_get(&p, "General", "Language")).unwrap_or_default();
    let v = v.trim();
    let code = if v.is_empty() || v.eq_ignore_ascii_case("Auto") { auto_code() } else { v.to_string() };
    // Already loaded (pick prefers the exact code): skip the Lang\ scan, e.g. en-US at start-up (C languages.c:253).
    if code.eq_ignore_ascii_case(&current().code) {
        return;
    }
    let list = list();
    let info = &list[pick(&code, &list)];
    // Compare what was picked, not what was asked (a UI language nobody translated must not
    // reload English and relabel the settings window at every WM_AS_RELOAD).
    // shortcut: an edited file of the language in use is re-read only after a restart.
    if info.code.eq_ignore_ascii_case(&current().code) {
        return;
    }
    set_current(match &info.source {
        Source::English => Lang::english(),
        Source::BuiltIn(text) => Lang::from_text(text),
        Source::File(p) => Lang::load(p).unwrap_or_else(Lang::english),
    });
}

/// Bytes of a language file as text: UTF-16LE with BOM (git-autocrlf damage
/// repaired), UTF-8 with or without BOM.
pub fn decode(b: &[u8]) -> String {
    match b.strip_prefix(&[0xFF, 0xFE]) {
        Some(r) => {
            let w: Vec<u16> = repair_autocrlf(r).as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect();
            String::from_utf16_lossy(&w)
        }
        None => String::from_utf8_lossy(b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(b)).into_owned(),
    }
}

/// git core.autocrlf on a UTF-16 file inserts 0x0D before every 0x0A byte
/// (17 of the 19 Lang files of the AltSnap repo are in that state). In a clean
/// UTF-16LE file a line feed's 0x0A follows 0x00, so "every 0x0A byte follows
/// a 0x0D" marks the damage; drop those 0x0D bytes.
pub fn repair_autocrlf(b: &[u8]) -> Cow<'_, [u8]> {
    let n = b.iter().filter(|&&c| c == 0x0A).count();
    if n == 0 || b.windows(2).filter(|w| *w == [0x0D, 0x0A]).count() != n {
        return Cow::Borrowed(b);
    }
    let mut out = Vec::with_capacity(b.len() - n);
    for (i, &c) in b.iter().enumerate() {
        if !(c == 0x0D && b.get(i + 1) == Some(&0x0A)) {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// (section, key, value) of every `key=value` line, trimmed like
/// GetPrivateProfileSection. A line without '=' is ignored (C skipped the next line too).
pub fn sections(text: &str) -> impl Iterator<Item = (&str, &str, &str)> {
    let mut sec = "";
    text.lines().filter_map(move |line| {
        let l = line.trim();
        if l.is_empty() || l.starts_with(';') {
            return None;
        }
        if let Some(name) = l.strip_prefix('[').and_then(|r| r.split_once(']')) {
            sec = name.0.trim();
            return None;
        }
        let (k, v) = l.split_once('=')?;
        Some((sec, k.trim(), v.trim()))
    })
}

/// `\n` (two characters) is a line break; nothing else is an escape (C lstrcpy_resolve).
pub fn unescape(v: &str) -> String {
    v.replace("\\n", "\n")
}

/// A menu label as plain text (C lstrcpy_noaccel): drops every '&' and every
/// "(...)" group (to the first ')' or the end) with one space after it.
pub fn strip_accel(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '&' => {}
            '(' => {
                it.by_ref().find(|&c| c == ')');
                it.next_if_eq(&' ');
            }
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_table() {
        assert_eq!(EN_US.len(), 232);
        assert_eq!(tr(Sid::MenuExit), "E&xit");
        assert_eq!(Lang::english().tr(Sid::Code), "en-US");
        assert_eq!(EN_US[Sid::z as usize].0, "z");
        assert_eq!(EN_US[Sid::MenuExit as usize].0, "MenuExit");
        assert_eq!(EN_US.iter().filter(|e| e.2.is_some()).count(), 6);
        assert!(EN_US[Sid::GeneralAutostart as usize].2.is_some_and(|t| t.starts_with("HKCU")));
        for (i, a) in EN_US.iter().enumerate() {
            assert!(EN_US[..i].iter().all(|b| !b.0.eq_ignore_ascii_case(a.0)), "duplicate key {}", a.0);
        }
    }

    #[test]
    fn autocrlf_repair() {
        let r = |b: &[u8]| repair_autocrlf(b).into_owned();
        assert_eq!(r(&[0x41, 0, 0x0D, 0, 0x0D, 0x0A, 0, 0x42, 0]), [0x41, 0, 0x0D, 0, 0x0A, 0, 0x42, 0]); // damaged CRLF
        assert_eq!(r(&[0x41, 0, 0x0D, 0x0A, 0, 0x42, 0]), [0x41, 0, 0x0A, 0, 0x42, 0]); // damaged LF
        for clean in [&[0x41, 0, 0x0D, 0, 0x0A, 0, 0x42, 0][..], &[0x41, 0, 0x0A, 0], &[0x41, 0, 0x42, 0]] {
            assert!(matches!(repair_autocrlf(clean), Cow::Borrowed(_)));
        }
        // One damaged and one clean line feed: not the git signature, left alone.
        assert_eq!(r(&[0x41, 0, 0x0D, 0x0A, 0, 0x0A, 0]), [0x41, 0, 0x0D, 0x0A, 0, 0x0A, 0]);
    }

    #[test]
    fn decodings_agree() {
        let s = "Türkçe\r\nx";
        let utf16: Vec<u8> = [0xFF, 0xFE].into_iter().chain(s.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let bom8: Vec<u8> = [0xEF, 0xBB, 0xBF].into_iter().chain(s.bytes()).collect();
        assert_eq!(decode(&utf16), s);
        assert_eq!(decode(&bom8), s);
        assert_eq!(decode(s.as_bytes()), s);
    }

    #[test]
    fn parse_language_text() {
        let l = Lang::from_text(
            "; c\r\n[Translation]\r\nCode=tr-TR\r\nMenuExit=&Çıkış\r\nmenuexit=x\r\nGeneralAutoFocus=a\\nb\r\nMenuAbout=\r\nno equals\r\nMenuHideTray=h\r\nAboutDonate=old\r\n[ToolTips]\r\nGeneralAero=tip\r\n[Other]\r\nMenuEnable=no",
        );
        assert_eq!(l.code, "tr-TR");
        assert_eq!(l.tr(Sid::MenuExit), "x");
        assert_eq!(l.tr(Sid::GeneralAutoFocus), "a\nb");
        assert_eq!(l.tr(Sid::MenuAbout), "&About");
        assert_eq!(l.tr(Sid::MenuHideTray), "h"); // the line without '=' swallowed nothing
        assert_eq!(l.tr(Sid::MenuEnable), "&Enable");
        assert_eq!(l.tip(Sid::GeneralAero), Some("tip"));
        assert_eq!(l.tip(Sid::GeneralAutostart), EN_US[Sid::GeneralAutostart as usize].2);
        assert_eq!(Lang::from_text("MenuExit=x\n[Other]\nCode=xx").tr(Sid::MenuExit), "E&xit");
        assert_eq!(Lang::from_text("").code, "en-US");
        assert_eq!(unescape("a\\\\nb\\t"), "a\\\nb\\t");
    }

    #[test]
    fn accelerators_stripped() {
        for (s, want) in [("Mo&ve", "Move"), ("&Kill program", "Kill program"), ("設定(&S)", "設定"), ("Close (x) now", "Close now"), ("a(b", "a"), ("&&", "")] {
            assert_eq!(strip_accel(s), want, "{s}");
        }
    }

    #[test]
    fn pick_language() {
        let i = |code: &str| LangInfo { code: code.into(), english: String::new(), native: String::new(), author: String::new(), source: Source::English };
        let list = [i("en-US"), i("pt-BR"), i("tr-TR"), i("tr-TR")];
        assert_eq!(pick("tr-TR", &list), 2);
        assert_eq!(pick("TR-tr", &list), 2);
        assert_eq!(pick("pt-PT", &list), 1);
        assert_eq!(pick("en-GB", &list), 0);
        assert_eq!(pick("xx-YY", &list), 0);
        assert_eq!(pick("", &list), 0);
        let hdr = info("[Translation]\nCode=fr-FR\nLangEnglish=French\nLang=Français\nAuthor=A\n", Source::English).unwrap();
        assert_eq!((hdr.code.as_str(), hdr.english.as_str(), hdr.native.as_str(), hdr.author.as_str()), ("fr-FR", "French", "Français", "A"));
        assert!(info("[ToolTips]\nCode=fr-FR\n", Source::English).is_none());
    }

    #[test]
    fn built_in_languages() {
        let mut v: Vec<LangInfo> = BUILT_IN.iter().map(|t| info(t, Source::BuiltIn(t)).unwrap()).collect();
        assert_eq!(v.iter().map(|l| l.code.as_str()).collect::<Vec<_>>(), ["de-DE", "fr-FR", "it-IT", "pl-PL", "tr-TR"]);
        for (l, text) in v.iter().zip(BUILT_IN) {
            assert!(!l.english.is_empty() && !l.native.is_empty() && !l.author.is_empty(), "{}", l.code);
            let keys: Vec<&str> = sections(text).filter(|s| s.0 == "Translation").map(|s| s.1).collect();
            for (i, k) in keys.iter().enumerate() {
                assert!(EN_US.iter().any(|e| e.0 == *k) && !keys[..i].contains(k), "{}: unknown or double key {k}", l.code);
            }
            for (k, ..) in EN_US {
                // The UniKey lists (one letter) and the blacklist syntax are the same everywhere.
                assert!(k.len() == 1 || k == "BlacklistFormat" || keys.contains(&k), "{}: {k} is missing", l.code);
            }
            for (_, k, v) in sections(text).filter(|s| s.0 == "Translation" && s.1 != "MiscZoneTestWinHelp") {
                assert!(v.matches('&').count() <= 1, "{}: {k} has two accelerators", l.code);
            }
            // "Snap layout &" gets the layout number appended.
            assert!(Lang::from_text(text).tr(Sid::MenuSnapLayout).ends_with(" &"), "{}", l.code);
            assert_eq!(Lang::from_text(text).tips.iter().flatten().count(), 5, "{}", l.code);
        }
        // A file with the same code replaces the compiled-in one; another code is added.
        let file = |code: &str| info(&format!("[Translation]\nCode={code}\n"), Source::File("x.ini".into())).unwrap();
        add_files(&mut v, vec![file("TR-tr"), file("ja-JP")]);
        assert_eq!((v.len(), v[pick("tr-TR", &v)].source.clone()), (6, Source::File("x.ini".into())));
    }

    /// Every shipped language file (AltSnap's Lang folder next to the crate, or
    /// ALTSNAP_LANG_DIR) loads, has a code, and uses only known or known-obsolete keys.
    #[test]
    fn shipped_language_files() {
        // Keys of older AltSnap versions still in the shipped files (ignored when loading).
        const OBSOLETE: &str = "AboutDonate AdvancedBox AdvancedHookWindows AdvancedHookWindowsWarn AdvancedIni AdvancedNormRestore \
            AdvancedOpenIni AdvancedUpdateBeta AdvancedUpdateCheckNow AdvancedUpdateCheckOnStartup \
            BlacklistExplanation BlacklistFindWindowExplanation BlacklistSnaplist ConfigTabInput GeneralAutosave \
            GeneralElevateTip InputActionFocusB InputActionFocusL InputActionFocusR InputActionFocusT \
            InputActionMBZone InputActionMLZone InputActionMRZone InputActionMTNBEdge InputActionMTNLEdge \
            InputActionMTNREdge InputActionMTNTEdge InputActionMTZone InputActionSStepB InputActionSStepL \
            InputActionSStepR InputActionSStepT InputActionStepB InputActionStepL InputActionStepR \
            InputActionStepT InputActionXBZone InputActionXLZone InputActionXRZone InputActionXTNBEdge \
            InputActionXTNLEdge InputActionXTNREdge InputActionXTNTEdge InputActionXTZone InputAggressiveKill \
            InputAggressivePause InputHotkeystogglerzmvkey InputMouseLowerWithMMB InputMouseRollWithTBScroll \
            MenuUpdateAvailable TrayDisabled TrayEnabled UpdateBalloon UpdateDialog UpdateLatest";
        let dir = std::env::var_os("ALTSNAP_LANG_DIR").map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("Lang"), PathBuf::from);
        let files = list_dir(&dir);
        assert!(files.len() >= 19 || !dir.is_dir(), "{}", dir.display());
        for info in files {
            let Source::File(path) = info.source else { unreachable!() };
            let text = decode(&std::fs::read(&path).unwrap());
            let l = Lang::from_text(&text);
            assert_eq!(l.code, info.code, "{}", path.display());
            assert_ne!(l.tr(Sid::MenuExit), "", "{}", path.display());
            for (sec, k, _) in sections(&text) {
                let known = EN_US.iter().any(|e| e.0.eq_ignore_ascii_case(k)) || OBSOLETE.split_whitespace().any(|o| o.eq_ignore_ascii_case(k));
                assert!(known || !sec.eq_ignore_ascii_case("Translation"), "{}: unknown key {k}", path.display());
            }
        }
    }
}
