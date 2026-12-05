//! S6: RegisterHotKey / UnregisterHotKey (main thread, thread-affine to the
//! app window) and the one-batch SendInput of input sequences (worker).
#![deny(unsafe_op_in_unsafe_fn)]

use super::{send_inputs, Hwnd, MAGIC};
use std::ptr::null_mut;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, MapVirtualKeyExW, RegisterHotKey, UnregisterHotKey, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC_EX,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

/// RegisterHotKey(app, id, MOD_* bits, vk). False when the combination is
/// taken (another program, Windows) or the modifiers are invalid.
pub fn register_hotkey(app: Hwnd, id: i32, mods: u32, vk: u32) -> bool {
    // SAFETY: no pointer arguments; user32 validates the window handle.
    unsafe { RegisterHotKey(app.raw(), id, mods, vk) != 0 }
}

pub fn unregister_hotkey(app: Hwnd, id: i32) {
    // SAFETY: no pointer arguments; an unknown id just fails.
    unsafe { UnregisterHotKey(app.raw(), id) };
}

/// `MapVirtualKeyExW(.., VSC_EX)` result -> (wScan, KEYEVENTF_EXTENDEDKEY).
/// 0xE1 (Pause, E1 1D 45) would read as RCtrl to scan-code readers: no scan code, like C.
fn scan(sc: u32) -> (u16, u32) {
    match sc >> 8 {
        0xE0 => ((sc & 0xFF) as u16, KEYEVENTF_EXTENDEDKEY),
        0xE1 => (0, 0),
        _ => ((sc & 0xFF) as u16, 0),
    }
}

/// Sends `(vk, up)` key events as ONE SendInput batch (real input cannot
/// interleave), tagged MAGIC so our own hooks skip them. Scan code and
/// extended flag come from the foreground window's keyboard layout, so
/// arrows, Ins/Del, Home/End, RCtrl/RAlt do not arrive as numpad keys in
/// apps that read scan codes.
pub fn send_keys(events: impl Iterator<Item = (u8, bool)>) {
    // SAFETY: no pointer arguments except the optional pid out-pointer, passed as null.
    let hkl = unsafe { GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), null_mut())) };
    let inputs: Vec<INPUT> = events
        .map(|(vk, up)| {
            // SAFETY: no pointer arguments; an unknown layout handle maps to 0.
            let (sc, ext) = scan(unsafe { MapVirtualKeyExW(u32::from(vk), MAPVK_VK_TO_VSC_EX, hkl) });
            let flags = ext | if up { KEYEVENTF_KEYUP } else { 0 };
            let ki = KEYBDINPUT { wVk: u16::from(vk), wScan: sc, dwFlags: flags, time: 0, dwExtraInfo: MAGIC };
            INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } }
        })
        .collect();
    if !inputs.is_empty() {
        send_inputs(&inputs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_codes() {
        assert_eq!(scan(0xE04B), (0x4B, KEYEVENTF_EXTENDEDKEY)); // VK_LEFT
        assert_eq!(scan(0x1E), (0x1E, 0)); // VK_A (US)
        assert_eq!(scan(0xE11D), (0, 0)); // VK_PAUSE
        assert_eq!(scan(0), (0, 0)); // unmapped VK, e.g. FF
    }
}
