//! Input sequences: [Input] Shrt0..Shrt9, ShrtA..ShrtZ (`VK.op` hex pairs,
//! C readallinputSequences hooks.c:6651) and their playback (C
//! SendInputSequence hooks.c:2427, here one SendInput batch).
#![forbid(unsafe_code)]

use crate::config::{hex_tokens, Config, Ini};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyOp {
    Down,
    Up,
    Tap,
}
pub type Seq = Vec<(u8, KeyOp)>;

/// Number of sequences (Shrt0..ShrtZ).
pub const COUNT: usize = 36;

/// One `Shrt` value: hex tokens read pairwise as (vk, op); op 2 = Tap, other
/// non-zero = Down, 0 = Up (so `d` Down, `u` Up, `down` Up: C quirks kept).
/// An unpaired last token is dropped. Empty = no sequence.
pub fn parse(s: &str) -> Seq {
    // C buffer: 512 bytes, 508 tokens at most.
    let t = hex_tokens(s, 508);
    t.as_chunks::<2>()
        .0
        .iter()
        .map(|&[vk, op]| {
            let op = match op as u8 {
                2 => KeyOp::Tap,
                0 => KeyOp::Up,
                _ => KeyOp::Down,
            };
            (vk as u8, op)
        })
        .collect()
}

/// Ini key of sequence `i`: Shrt0..Shrt9, ShrtA..ShrtZ.
fn key(i: usize) -> String {
    let c = if i < 10 { b'0' + i as u8 } else { b'A' + (i - 10) as u8 };
    format!("Shrt{}", char::from(c))
}

/// The 36 sequences of [Input]; trailing undefined ones are not stored, so an
/// ini without any costs no allocation.
pub fn load(ini: &Ini) -> Vec<Seq> {
    let mut v: Vec<Seq> = (0..COUNT).map(|i| ini.get("Input", &key(i)).map(parse).unwrap_or_default()).collect();
    while v.last().is_some_and(Vec::is_empty) {
        v.pop();
    }
    v.shrink_to_fit();
    v
}

/// Key events of a sequence, in order: `(vk, up)`.
pub fn events(seq: &[(u8, KeyOp)]) -> impl Iterator<Item = (u8, bool)> + '_ {
    seq.iter().flat_map(|&(vk, op)| {
        let down = op != KeyOp::Up;
        let up = op != KeyOp::Down;
        down.then_some((vk, false)).into_iter().chain(up.then_some((vk, true)))
    })
}

/// Plays sequence `idx` (0..=35) if defined. Worker thread (via `action::dispatch`).
pub fn play(c: &Config, idx: u8) {
    if let Some(seq) = c.kb.shrt.get(usize::from(idx)).filter(|s| !s.is_empty()) {
        crate::win::hk::send_keys(events(seq));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use KeyOp::*;

    #[test]
    fn dni_examples() {
        assert_eq!(parse("B0.2"), [(0xB0, Tap)]);
        assert_eq!(parse("A2.d A2.u"), [(0xA2, Down), (0xA2, Up)]);
        assert_eq!(parse("FF.2 12.u A2.d 57.2 A2.u"), [(0xFF, Tap), (0x12, Up), (0xA2, Down), (0x57, Tap), (0xA2, Up)]);
        assert!(parse("").is_empty());
        assert_eq!(parse("10.d 11"), [(0x10, Down)]); // unpaired last token dropped
        assert!(parse("10").is_empty());
    }

    #[test]
    fn c_op_quirks() {
        let ops: Vec<KeyOp> = ["d", "u", "2", "D", "U", "up", "dn", "down", "1", "3"]
            .iter()
            .map(|o| parse(&format!("41.{o}"))[0].1)
            .collect();
        assert_eq!(ops, [Down, Up, Tap, Down, Up, Up, Down, Up, Down, Down]);
        assert_eq!(parse("1FF.2"), [(0xFF, Tap)]); // vk truncated to a byte like C
    }

    #[test]
    fn load_names_and_trim() {
        assert_eq!((key(0), key(9), key(10), key(35)), ("Shrt0".into(), "Shrt9".into(), "ShrtA".into(), "ShrtZ".into()));
        let v = load(&Ini::from_text("[Input]\nshrta=41.2\nShrt0=42.d\nShrtZ=\n"));
        assert_eq!(v.len(), 11);
        assert_eq!(v[0], [(0x42, Down)]);
        assert_eq!(v[10], [(0x41, Tap)]);
        assert!(v[1..10].iter().all(Vec::is_empty));
        assert!(load(&Ini::from_text("[Input]\nShrt5=\n")).is_empty());
        assert_eq!(load(&Ini::from_text("[Input]\nShrtZ=5B.2\n")).len(), 36);
    }

    #[test]
    fn events_order() {
        let e: Vec<_> = events(&[(0xFF, Tap), (0x12, Up), (0xA2, Down)]).collect();
        assert_eq!(e, [(0xFF, false), (0xFF, true), (0x12, true), (0xA2, false)]);
    }
}
