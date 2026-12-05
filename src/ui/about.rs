//! About page (config.c AboutPageDialogProc).
#![forbid(unsafe_code)]

use super::ids::*;
use super::sheet;
use crate::lang::{self, Sid};
use crate::win::ui::{Dlg, DlgMsg};
use std::cell::Cell;
use windows_sys::Win32::UI::Controls::PSN_SETACTIVE;

const LABELS: [(i32, Sid); 5] = [
    (IDC_ABOUT_BOX, Sid::AboutBox),
    (IDC_AUTHOR, Sid::AboutAuthor),
    (IDC_AUTHOR2, Sid::AboutAuthor2),
    (IDC_LICENSE, Sid::AboutLicense),
    (IDC_TRANSLATIONS_BOX, Sid::AboutTranslationCredit),
];

thread_local! {
    static GEN: Cell<u32> = const { Cell::new(0) };
}

pub fn proc_(d: Dlg, m: DlgMsg) -> isize {
    match m {
        DlgMsg::Init => {
            d.set_text(IDC_URL, "https://github.com/RamonUnch/AltSnap");
            let credits = crate::lang::list().iter().map(|l| format!("{}: {}", l.english, l.author)).collect::<Vec<_>>().join("\r\n");
            d.set_text(IDC_TRANSLATIONS, &credits);
            relabel(d);
        }
        DlgMsg::Notify { code: PSN_SETACTIVE, .. } if GEN.get() != lang::generation() => relabel(d),
        _ => {}
    }
    0
}

fn relabel(d: Dlg) {
    sheet::label(d, &LABELS);
    d.set_text(IDC_VERSION, &format!("{} {} (Rust port of AltSnap 1.68)", lang::tr(Sid::AboutVersion), env!("CARGO_PKG_VERSION")));
    GEN.set(lang::generation());
}
