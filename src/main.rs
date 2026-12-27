//! AltSnap in Rust: move and resize windows with Alt + drag.
#![windows_subsystem = "windows"]

mod action; // F
mod actgeom; // S2a
mod actions; // S2a
mod app; // F
mod autostart; // S7a
mod blacklist; // F
mod buttons; // S3
mod cmdline; // S7a
mod config; // F
mod corner; // S3
mod feedback; // S4
mod gate; // F
mod geom; // F
mod hooks; // S3
mod inputseq; // S6
mod instance; // S7a
mod lang; // F API, S7a loader
#[allow(dead_code)]
mod lang_en; // generated
mod mdi; // S4
mod menus; // S2b
mod movecfg; // S4
mod movetrans; // S4
mod pin; // S2a
mod shortcuts; // S6
mod smart; // S4
mod speed; // S4
mod sticky; // S4
mod tray; // S7a
mod ui; // S7b
mod unikey; // S2b
mod update;
mod wheel; // S1
mod wheel_act; // S1
mod wheel_math; // S1
mod win; // F (+ group submodules)
mod winlist; // S2b
mod worker; // S4
mod zone_move; // S5
mod zone_ui; // S5
mod zones; // S5

/// Start-up order (C altsnap.c tWinMain, with the port's fixes: the
/// single-instance mutex comes after the elevated relaunch, `-q` without a
/// running instance starts normally, `-c` opens the settings even when hidden).
fn main() {
    win::set_dpi_aware(); // also in the manifest; this call then fails harmlessly
    let cmd = cmdline::parse(std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned())); // args() would panic on bad UTF-16
    if cmd.help {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK};
        win::sys::message_box(win::Hwnd::NULL, cmdline::HELP, "AltSnap Usage", MB_OK | MB_ICONINFORMATION);
        return;
    }
    // Settings read before Config exists (not in Config, CONTRACT.md 5). The ini is not created here.
    let ini = config::find_ini();
    let num = |sec: &str, key: &str, def: i32| ini.as_deref().and_then(|p| win::ini_get(p, sec, key)).map_or(def, |v| config::strtoi(&v));
    let multi = cmd.multi || num("Advanced", "MultipleInstances", 0) != 0;
    if !multi {
        let prev = win::find_app_window();
        if !prev.is_null() {
            if !cmd.quiet {
                instance::forward(prev, &cmd);
            }
            return;
        }
    }
    if (cmd.elevate || num("Advanced", "AlwaysElevate", 0) != 0) && !win::sys::is_elevated() {
        // Declined UAC: go on unelevated (C parity).
        if win::sys::shell_runas(win::Hwnd::NULL, &instance::relaunch_params(&cmd)).is_ok() {
            return;
        }
    }
    // Race guard for two simultaneous starts (Run key + scheduled task at logon).
    if !multi && !win::single_instance() {
        return;
    }
    if let Some(class) = instance::priority_class(num("Performance", "ProcessPriority", 3)) {
        win::sys::set_priority_class(class);
    }
    lang::reload_from_ini();
    worker::spawn();
    // The window exists before the hooks: hotkeys and timers need it.
    let Some(h) = win::create_app_window() else { return };
    app::init(h);
    hooks::enable();
    win::hook_desktop_switch(); // a drag's button release is lost on the lock / UAC desktop
    // -hide is ignored when the keyboard hook failed: the icon is the only way to see it.
    if cmd.hide && hooks::is_enabled() {
        tray::set_hidden(true);
    }
    tray::init(h);
    update::init(h);
    if cmd.config {
        win::post(h, app::WM_AS_OPENCONFIG, 0, 0);
    }
    win::trim_working_set();
    win::message_loop();
    tray::remove(h);
    hooks::disable();
    update::relaunch(cmd.multi);
}
