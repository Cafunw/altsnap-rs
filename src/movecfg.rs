//! Movement settings of S4 ([General] StickyResize, MoveTrans; [Advanced]
//! AutoRemaximize, AeroMaxSpeed, AeroSpeedTau, UseCursor, IgnoreMinMaxInfo;
//! [Performance] FullWin, TransWinOpacity, RefreshRate, MoveRate, ResizeRate,
//! RezTimer; [Input] FrameColor; [Blacklist] SSizeMove). Defaults are the
//! shipped AltSnap.dni values.
#![forbid(unsafe_code)]

use crate::blacklist::Blacklist;
use crate::config::{hex_tokens, Ini};
use crate::win::overlay::FrameStyle;
use std::time::Duration;

#[derive(Clone, Debug, Default)]
pub struct MoveConfig {
    /// StickyResize 0..=3: neighbours follow a resized edge (1/3 with Shift, 2 without).
    pub sticky: u8,
    /// MoveTrans: window alpha while dragged; 0 and 255 = off.
    pub move_trans: u8,
    pub auto_remax: bool,
    /// AeroMaxSpeed px per AeroSpeedTau; 65535 = no speed meter.
    pub aero_max_speed: u16,
    /// AeroSpeedTau in ms, >= 1.
    pub aero_speed_tau: u8,
    /// UseCursor 0..=4 (0: no cursor window). Read by the hook at drag start.
    pub use_cursor: u8,
    /// IgnoreMinMaxInfo & 3: bit 0 system minimum, bit 1 system maximum.
    pub ignore_mmi: u8,
    /// RezTimer after resolution (0, 1, 2 or 3). Read by the hook's RateGate.
    pub rez_timer: u8,
    /// RezTimer 2: the shortest average time between two frames, one display refresh; else 0.
    pub frame_time: Duration,
    /// MoveRate / ResizeRate, >= 1: send one Move per N mouse events (RezTimer 0 and 3).
    pub move_rate: u8,
    pub resize_rate: u8,
    /// RefreshRate (ms slept after each window move); 0 whenever RezTimer != 0.
    pub refresh_ms: u8,
    /// Hollow-frame mode (FullWin off): style and COLORREF. None = full-window drag.
    pub frame: Option<(FrameStyle, u32)>,
    /// SSizeMove list: no WM_ENTERSIZEMOVE/EXITSIZEMOVE/WM_SIZING (hook fills StartInfo).
    pub ssizemove: Blacklist,
}

impl MoveConfig {
    pub fn load(ini: &Ini) -> Self {
        Self::from_ini(ini, crate::win::wm::primary_refresh_hz, crate::win::wm::drag_full_windows)
    }

    /// `refresh_hz`: primary display rate (RezTimer 2/4); `drag_full`: the
    /// "show window contents while dragging" setting (FullWin 2).
    pub fn from_ini(ini: &Ini, refresh_hz: impl Fn() -> u32, drag_full: impl FnOnce() -> bool) -> Self {
        let rez_timer = match ini.byte("Performance", "RezTimer", 2) {
            4 => if refresh_hz() == 60 { 1 } else { 3 },
            v => v,
        };
        // C fell back to RezTimer 0 above 60 Hz: with a 125 Hz mouse a window then moved
        // only 62 and resized only 31 times a second.
        let frame_time = if rez_timer == 2 {
            Duration::from_secs(1) / match refresh_hz() { 0 | 1 => 60, hz => hz } // 0, 1: unknown
        } else {
            Duration::ZERO
        };
        let full_win = match ini.byte("Performance", "FullWin", 2) {
            0 => false,
            2 => drag_full(),
            _ => true,
        };
        let frame = (!full_win).then(|| {
            let style = match ini.byte("Performance", "TransWinOpacity", 0) {
                0 => FrameStyle::Outline,
                a => FrameStyle::Filled(a),
            };
            // R G B bytes; zeros kept, missing bytes 0.
            let rgb = hex_tokens(ini.str("Input", "FrameColor", "80 00 88"), 3);
            let color = rgb.iter().enumerate().fold(0u32, |c, (i, &b)| c | (b & 0xFF) << (8 * i));
            (style, color)
        });
        MoveConfig {
            sticky: ini.byte("General", "StickyResize", 0),
            move_trans: ini.byte("General", "MoveTrans", 255),
            auto_remax: ini.flag("Advanced", "AutoRemaximize", false),
            aero_max_speed: ini.num("Advanced", "AeroMaxSpeed", 65535).clamp(0, 65535) as u16,
            aero_speed_tau: ini.byte("Advanced", "AeroSpeedTau", 64).max(1),
            use_cursor: ini.byte("Advanced", "UseCursor", 1),
            ignore_mmi: ini.byte("Advanced", "IgnoreMinMaxInfo", 0) & 3,
            rez_timer,
            frame_time,
            move_rate: ini.byte("Performance", "MoveRate", 2).max(1),
            resize_rate: ini.byte("Performance", "ResizeRate", 4).max(1),
            refresh_ms: if rez_timer != 0 { 0 } else { ini.byte("Performance", "RefreshRate", 0) },
            frame,
            ssizemove: ini.list("Blacklist", "SSizeMove", "*|iTunes"),
        }
    }

    /// The speed meter runs (AeroMaxSpeed below 65535).
    pub fn speed_on(&self) -> bool {
        self.aero_max_speed < u16::MAX
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(text: &str, hz: u32, drag: bool) -> MoveConfig {
        MoveConfig::from_ini(&Ini::from_text(text), || hz, || drag)
    }

    #[test]
    fn dni_defaults() {
        let c = cfg("", 144, true);
        assert_eq!((c.sticky, c.move_trans, c.auto_remax, c.aero_max_speed, c.aero_speed_tau), (0, 255, false, 65535, 64));
        assert_eq!((c.use_cursor, c.ignore_mmi, c.rez_timer, c.move_rate, c.resize_rate, c.refresh_ms), (1, 0, 2, 2, 4, 0));
        assert!(c.frame.is_none() && !c.speed_on());
        assert!(c.ssizemove.matches("itunes.exe", "x", "iTunes"));
    }

    #[test]
    fn rez_timer_and_refresh() {
        let rez = |v: &str, hz| cfg(&format!("[Performance]\nRezTimer={v}\nRefreshRate=16\n"), hz, true);
        for (hz, ms) in [(60, 16), (170, 5), (0, 16), (1, 16)] {
            let c = rez("2", hz);
            assert_eq!((c.rez_timer, c.refresh_ms, c.frame_time.as_millis()), (2, 0, ms));
        }
        assert!(["0", "1", "3", "4"].iter().all(|v| rez(v, 144).frame_time.is_zero()));
        assert_eq!(rez("4", 60).rez_timer, 1);
        assert_eq!(rez("4", 144).rez_timer, 3);
        assert_eq!((rez("1", 144).rez_timer, rez("1", 144).refresh_ms), (1, 0));
        assert_eq!(rez("0", 60).refresh_ms, 16);
    }

    #[test]
    fn full_win_and_frame_color() {
        let fw = |v: &str, drag| cfg(&format!("[Performance]\nFullWin={v}\n"), 60, drag).frame;
        assert!(fw("1", false).is_none() && fw("7", false).is_none() && fw("2", true).is_none());
        assert_eq!(fw("0", true), Some((FrameStyle::Outline, 0x88_0080)));
        assert_eq!(fw("2", false), Some((FrameStyle::Outline, 0x88_0080)));
        let c = cfg("[Performance]\nFullWin=0\nTransWinOpacity=128\n[Input]\nFrameColor=FF\n", 60, true);
        assert_eq!(c.frame, Some((FrameStyle::Filled(128), 0xFF)));
    }

    #[test]
    fn clamps() {
        let c = cfg("[Advanced]\nAeroSpeedTau=0\nAeroMaxSpeed=70000\nIgnoreMinMaxInfo=7\n[Performance]\nMoveRate=0\nResizeRate=0\n", 60, true);
        assert_eq!((c.aero_speed_tau, c.aero_max_speed, c.ignore_mmi, c.move_rate, c.resize_rate), (1, 65535, 3, 1, 1));
        assert!(cfg("[Advanced]\nAeroMaxSpeed=100\n", 60, true).speed_on());
        assert_eq!(cfg("[Advanced]\nAeroMaxSpeed=-5\n", 60, true).aero_max_speed, 0);
    }
}
