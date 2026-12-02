//! Morse code (CW) at 20 WPM, 800 Hz, 12 dB below full scale.
//!
//! Timing is the PARIS standard: one unit is 1 200 / WPM ms (60 ms at
//! 20 WPM); a dot is one unit, a dash three, the gap inside a character
//! one, between characters three and between words seven. Each element has
//! 5 ms ramps inside its length.

use alloc::vec::Vec;

use crate::render::Seg;
use crate::synth;

/// Words per minute.
pub const WPM: u32 = 20;
/// Tone frequency.
pub const FREQ_HZ: u32 = 800;
/// One unit in samples (480 at 20 WPM).
pub const UNIT: u32 = synth::SAMPLE_RATE * 1_200 / 1_000 / WPM;

/// Dots and dashes for `c` (letters, digits and `/`), or `None`.
pub fn morse(c: char) -> Option<&'static str> {
    Some(match c.to_ascii_uppercase() {
        'A' => ".-",
        'B' => "-...",
        'C' => "-.-.",
        'D' => "-..",
        'E' => ".",
        'F' => "..-.",
        'G' => "--.",
        'H' => "....",
        'I' => "..",
        'J' => ".---",
        'K' => "-.-",
        'L' => ".-..",
        'M' => "--",
        'N' => "-.",
        'O' => "---",
        'P' => ".--.",
        'Q' => "--.-",
        'R' => ".-.",
        'S' => "...",
        'T' => "-",
        'U' => "..-",
        'V' => "...-",
        'W' => ".--",
        'X' => "-..-",
        'Y' => "-.--",
        'Z' => "--..",
        '0' => "-----",
        '1' => ".----",
        '2' => "..---",
        '3' => "...--",
        '4' => "....-",
        '5' => ".....",
        '6' => "-....",
        '7' => "--...",
        '8' => "---..",
        '9' => "----.",
        '/' => "-..-.",
        _ => return None,
    })
}

/// Appends `text` as CW. Spaces separate words; characters without a Morse
/// code are skipped. No gap is added after the last element.
pub(crate) fn push_cw(segs: &mut Vec<Seg>, text: &str) {
    let step = synth::phase_step(FREQ_HZ);
    let mut first = true;
    for word in text.split(' ').filter(|w| !w.is_empty()) {
        let mut first_char = true;
        for code in word.chars().filter_map(morse) {
            if !first {
                synth::push_silence_samples(segs, if first_char { 7 } else { 3 } * UNIT);
            }
            first = false;
            first_char = false;
            for (i, e) in code.chars().enumerate() {
                if i > 0 {
                    synth::push_silence_samples(segs, UNIT);
                }
                let len = if e == '-' { 3 * UNIT } else { UNIT };
                segs.push(Seg::Tone { step, len });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::tests::{bursts, freq, level_db, pcm};
    use alloc::vec;

    #[test]
    fn unit_is_60_ms_at_20_wpm() {
        assert_eq!(UNIT, 480);
    }

    #[test]
    fn paris_is_50_units_with_its_word_gap() {
        // The standard word: 43 units of elements and gaps, plus the 7-unit
        // word gap before the next word.
        let mut segs = vec![];
        push_cw(&mut segs, "PARIS PARIS");
        let x = pcm(segs);
        assert_eq!(x.len() as u32, (43 + 7 + 43) * UNIT);
    }

    #[test]
    fn element_timing_frequency_and_level() {
        let mut segs = vec![];
        push_cw(&mut segs, "TE 5");
        let x = pcm(segs);
        let b = bursts(&x);
        // T (dash), E (dot), then 5: five dots.
        assert_eq!(b.len(), 7, "{b:?}");
        let u = UNIT as usize;
        // On-times within the 5 ms ramps' first and last samples.
        let near = |a: usize, b: usize| a.abs_diff(b) <= 4;
        assert!(near(b[0].1, 3 * u), "{b:?}");
        assert!(b[1..].iter().all(|(_, len)| near(*len, u)), "{b:?}");
        // Gaps: T to E is a letter gap, E to 5 a word gap, inside 5 one unit.
        let gap = |i: usize| b[i + 1].0 - (b[i].0 + b[i].1);
        assert!(near(gap(0), 3 * u), "{}", gap(0));
        assert!(near(gap(1), 7 * u), "{}", gap(1));
        assert!((2..6).all(|i| near(gap(i), u)));
        // 800 Hz.
        let (s, len) = b[0];
        assert!((freq(&x[s..s + len]) - 800.0).abs() < 1.0);
        // -12 dBFS, measured inside the dash (past its ramps).
        let r = synth::RAMP as usize;
        let db = level_db(&x[s + r..s + len - r]);
        assert!((db + 12.0).abs() < 0.1, "{db}");
    }

    #[test]
    fn every_digit_has_five_elements() {
        for d in '0'..='9' {
            assert_eq!(morse(d).unwrap().len(), 5);
        }
        assert_eq!(morse('#'), None);
    }
}
