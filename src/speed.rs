//! MoveRate / ResizeRate / RezTimer gating of mouse moves (hook side,
//! `RateGate`) and the AeroMaxSpeed meter (worker side, `SpeedMeter`).
#![forbid(unsafe_code)]

use crate::geom::Pt;
use std::time::{Duration, Instant};

/// Lives in the hooks' state (Copy). Decides whether a mouse move is sent to the worker.
#[derive(Clone, Copy, Debug, Default)]
pub struct RateGate {
    count: u8,
    last_time: u32,
    pending: bool,
}

impl RateGate {
    /// `time`: MouseEvent::time; `rez`: MoveConfig::rez_timer; `rate`: move_rate or resize_rate.
    /// RezTimer 1: only when the event time changed; 0: every `rate`-th event; 3: either.
    pub fn pass(&mut self, time: u32, rez: u8, rate: u8) -> bool {
        let send = if rez == 1 {
            let changed = time != self.last_time;
            self.last_time = time;
            changed
        } else {
            self.count = (self.count + 1) % rate.max(1);
            if self.count == 0 {
                true
            } else if rez == 3 && time != self.last_time {
                self.last_time = time;
                true
            } else {
                false
            }
        };
        self.pending = !send;
        send
    }
    /// A move was held back: the hook flushes `Move(prevpt)` before Finish.
    pub fn pending(&self) -> bool {
        self.pending
    }
}

/// Cursor speed over each AeroSpeedTau (C SPEED_TIMER), measured on the worker.
#[derive(Clone, Copy, Debug)]
pub struct SpeedMeter {
    tau: Duration,
    max: u16,
    old: Pt,
    speed: u32,
    rested: bool,
    next: Instant,
}

impl SpeedMeter {
    pub fn new(tau_ms: u8, max: u16, now: Instant, pt: Pt) -> Self {
        let tau = Duration::from_millis(u64::from(tau_ms.max(1)));
        SpeedMeter { tau, max, old: pt, speed: 0, rested: false, next: now + tau }
    }
    pub fn due(&self) -> Instant {
        self.next
    }
    /// One measurement at `cur`. True once when the cursor comes to rest
    /// during a drag: the frame is evaluated again so the snap happens.
    pub fn tick(&mut self, now: Instant, cur: Pt, moving: bool) -> bool {
        self.speed = if moving { (self.old.x - cur.x).unsigned_abs().max((self.old.y - cur.y).unsigned_abs()) } else { 0 };
        self.old = cur;
        let rerun = moving && self.speed == 0 && !self.rested;
        if rerun {
            self.rested = true;
        }
        if self.speed != 0 {
            self.rested = false;
        }
        self.next += self.tau;
        if self.next <= now {
            self.next = now + self.tau;
        }
        rerun
    }
    pub fn too_fast(&self) -> bool {
        self.speed > u32::from(self.max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_gate() {
        let mut g = RateGate::default();
        let r: Vec<bool> = (0..4).map(|_| g.pass(5, 0, 2)).collect();
        assert_eq!(r, [false, true, false, true]);
        g.pass(5, 0, 2);
        assert!(g.pending());
        let mut g = RateGate::default();
        assert!(g.pass(16, 1, 9) && !g.pass(16, 1, 9) && g.pass(31, 1, 9));
        let mut g = RateGate::default();
        // RezTimer 3: a new time stamp passes even between rate hits.
        assert!(g.pass(16, 3, 4) && !g.pass(16, 3, 4) && !g.pass(16, 3, 4) && g.pass(16, 3, 4));
        assert!(g.pass(31, 3, 4) && !g.pending());
        let mut g = RateGate::default();
        assert!(g.pass(1, 0, 0)); // rate 0 behaves as 1
    }

    #[test]
    fn speed_meter() {
        let t0 = Instant::now();
        let mut m = SpeedMeter::new(64, 100, t0, Pt { x: 0, y: 0 });
        assert!(!m.tick(t0, Pt { x: 150, y: -30 }, true));
        assert!(m.too_fast());
        assert!(m.tick(t0, Pt { x: 150, y: -30 }, true)); // came to rest: one re-run
        assert!(!m.tick(t0, Pt { x: 150, y: -30 }, true) && !m.too_fast());
        assert!(!m.tick(t0, Pt { x: 250, y: -30 }, true)); // exactly max is not too fast
        assert!(!m.too_fast());
        assert!(m.tick(t0, Pt { x: 250, y: -30 }, true)); // rest again after new movement
        assert!(!m.tick(t0, Pt { x: 900, y: 0 }, false) && !m.too_fast());
        assert!(m.due() > t0);
    }
}
