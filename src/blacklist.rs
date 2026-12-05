//! AltSnap blacklists: comma-separated `exe:title|class` items (each part
//! optional, `*` = anything, `*x` = ends with x, `x*` = starts with x).
//! A first item of `*|*` turns the list into a whitelist.
#![forbid(unsafe_code)]

#[derive(Debug, Default, Clone)]
struct Item {
    exe: Option<String>,
    title: Option<String>,
    class: Option<String>,
}

#[derive(Debug, Default, Clone)]
pub struct Blacklist {
    items: Vec<Item>,
}

/// lstrcmp_star: None matches anything; a leading or trailing `*` is a wildcard.
fn star_match(s: &str, pat: Option<&str>) -> bool {
    match pat {
        None => true,
        Some(p) => match (p.strip_prefix('*'), p.strip_suffix('*')) {
            (Some(suffix), _) => s.ends_with(suffix),
            (None, Some(prefix)) => s.starts_with(prefix),
            (None, None) => s == p,
        },
    }
}

fn any(s: &str) -> Option<String> {
    (s != "*").then(|| s.to_string())
}

impl Blacklist {
    pub fn parse(txt: &str) -> Self {
        let items = txt
            .split(',')
            .map(|s| s.trim_start_matches(' '))
            .filter(|s| !s.is_empty())
            .map(|s| {
                let colon = s.find(':');
                let bar = s.find('|');
                let (exe, title, class) = match (colon, bar) {
                    // A ':' after the '|' belongs to the class: title|class.
                    (Some(c), Some(b)) if b < c => (None, &s[..b], Some(&s[b + 1..])),
                    (Some(c), Some(b)) => (Some(&s[..c]), &s[c + 1..b], Some(&s[b + 1..])),
                    (None, Some(b)) => (None, &s[..b], Some(&s[b + 1..])),
                    // `exe:title` without class and bare `exe` both name the exe only,
                    // as in the C parser.
                    (_, None) => (Some(s), "*", None),
                };
                Item { exe: exe.and_then(any), title: any(title), class: class.and_then(any) }
            })
            .collect();
        Blacklist { items }
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Whether matching needs the exe name (OpenProcess is the costly part).
    pub fn needs_exe(&self) -> bool {
        self.items.iter().any(|it| it.exe.is_some())
    }

    /// blacklisted_from_names
    pub fn matches(&self, exe: &str, title: &str, class: &str) -> bool {
        let Some(first) = self.items.first() else { return false };
        let whitelist = first.exe.is_none() && first.title.is_none() && first.class.is_none();
        let hit = self.items[usize::from(whitelist)..].iter().any(|it| {
            star_match(class, it.class.as_deref())
                && star_match(title, it.title.as_deref())
                && it.exe.as_deref().is_none_or(|e| e.eq_ignore_ascii_case(exe))
        });
        hit != whitelist
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        let bl = Blacklist::parse("Program Manager|Progman,|WorkerW, *|Shell_TrayWnd*,yui.exe:Yui|YuiWnd,mstsc.exe");
        assert!(bl.matches("explorer.exe", "Program Manager", "Progman"));
        assert!(!bl.matches("explorer.exe", "Other", "Progman"));
        // Empty title pattern means the title must be empty.
        assert!(bl.matches("explorer.exe", "", "WorkerW"));
        assert!(!bl.matches("explorer.exe", "x", "WorkerW"));
        // Trailing star: prefix match on class.
        assert!(bl.matches("a.exe", "t", "Shell_TrayWnd2"));
        assert!(bl.matches("YUI.EXE", "Yui", "YuiWnd"));
        assert!(!bl.matches("other.exe", "Yui", "YuiWnd"));
        assert!(bl.matches("MSTSC.exe", "anything", "anyclass"));
        assert!(!bl.matches("notepad.exe", "x", "Notepad"));
    }

    #[test]
    fn leading_star_is_suffix_match() {
        let bl = Blacklist::parse("*|*Frame");
        assert!(bl.matches("a.exe", "t", "MainFrame"));
    }

    #[test]
    fn whitelist_mode() {
        let wl = Blacklist::parse("*|*,notepad.exe");
        assert!(!wl.matches("notepad.exe", "t", "c"));
        assert!(wl.matches("calc.exe", "t", "c"));
    }

    #[test]
    fn colon_inside_class() {
        let bl = Blacklist::parse("Title|Cls:Name");
        assert!(bl.matches("x.exe", "Title", "Cls:Name"));
        assert!(Blacklist::parse("").is_empty());
        assert!(!Blacklist::parse("").matches("a", "b", "c"));
    }
}
