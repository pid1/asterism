//! # asterism-plugin-announce: the sound of announcements
//!
//! The core's [`asterism_core::announce`] decides when an announcement plays
//! and who hears it; this crate turns it into 8 kHz μ-law, 20 ms at a time,
//! as an [`asterism_core::announce::Voice`]:
//!
//! - **Speech** from a [`PhraseBank`] (μ-law clips by [`Phrase`] id, see
//!   [`bank`] for the format), sequenced by [`sequence::phrases`]: "node 1 9
//!   9 8 connected", digit by digit.
//! - **Tones and CW** when there is no bank, or the bank lacks a clip the
//!   announcement needs: a rising, falling or triple-beep [`ToneShape`] and
//!   the node number in CW for a link change, the link list in CW for a
//!   status report. CW is 20 WPM at 800 Hz; tones and CW peak 12 dB below
//!   full scale ([`synth::LEVEL`]).
//!
//! Every platform gets audible feedback: a board with no phrase bank in
//! flash still beeps and sends CW. An announcement is either spoken
//! entirely or sent entirely as tones and CW, never a mix.
//!
//! The phrase bank Asterism ships is `voice/phrases.bin` (clips in
//! `voice/clips/`, provenance in `voice/NOTICE`): `phrases.txt` spoken by
//! the `en_US-ljspeech-high` voice (MIT, trained on the public-domain LJ
//! Speech dataset), rendered offline with Piper by `tools/generate_clips.py`
//! and packed by `cargo run -p asterism-plugin-announce --example phrasebank
//! -- build <dir> <out>`. [`bank::synthetic_bank`] builds a bank of
//! test tones (not speech) for tests and trials.
//!
//! `no_std` + `alloc`. Rendering allocates when an announcement starts
//! (its segment list, whose capacity is kept), never per frame.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

pub mod bank;
pub mod cw;
pub mod phrase;
pub(crate) mod render;
pub mod sequence;
pub mod synth;

use alloc::vec::Vec;

use asterism_core::announce::{Announcement, Voice};
use asterism_core::jitter::FRAME_SAMPLES;

pub use bank::{BankError, PhraseBank};
pub use phrase::Phrase;
pub use synth::ToneShape;

use render::{Player, Seg};
use sequence::Item;

/// Silence before an announcement, ms.
pub const LEAD_IN_MS: u32 = 60;
/// Silence after it, ms.
pub const TAIL_MS: u32 = 100;
/// Silence between two spoken phrases, ms.
pub const WORD_GAP_MS: u32 = 40;
/// Silence between a tone shape and the CW after it, ms.
pub const TONE_TO_CW_MS: u32 = 300;

/// The announcement [`Voice`]: speech from a phrase bank when it has every
/// clip an announcement needs, tones and CW otherwise.
#[derive(Debug)]
pub struct AnnounceVoice<B> {
    bank: Option<PhraseBank<B>>,
    items: Vec<Item>,
    player: Player,
    spoke: bool,
}

impl AnnounceVoice<&'static [u8]> {
    /// A voice with no phrase bank: tones and CW only.
    pub fn tones_and_cw() -> Self {
        AnnounceVoice::new(None)
    }
}

impl<B: AsRef<[u8]>> AnnounceVoice<B> {
    /// A voice that speaks from `bank` (or only uses tones and CW with
    /// `None`).
    pub fn new(bank: Option<PhraseBank<B>>) -> Self {
        AnnounceVoice {
            bank,
            items: Vec::new(),
            player: Player::default(),
            spoke: false,
        }
    }

    /// The phrase bank, if any.
    pub fn bank(&self) -> Option<&PhraseBank<B>> {
        self.bank.as_ref()
    }

    /// True if the last announcement started was spoken from the bank,
    /// false if it was tones and CW.
    pub fn spoke(&self) -> bool {
        self.spoke
    }

    /// Length of the announcement now loaded, in samples.
    pub fn len_samples(&self) -> usize {
        self.player.total_samples()
    }

    fn speak(&mut self) -> bool {
        let Some(bank) = &self.bank else {
            return false;
        };
        let has_all = self.items.iter().all(|i| match i {
            Item::Say(p) => bank.phrase(*p).is_some(),
            Item::Pause(_) => true,
        });
        if !has_all || self.items.is_empty() {
            return false;
        }
        let segs = self.player.segs_mut();
        synth::push_silence(segs, LEAD_IN_MS);
        let mut prev_word = false;
        for item in &self.items {
            match item {
                Item::Say(p) => {
                    if prev_word {
                        synth::push_silence(segs, WORD_GAP_MS);
                    }
                    if let Some(r) = bank.clip_range(p.id()) {
                        segs.push(Seg::Clip {
                            start: r.start,
                            len: r.len(),
                        });
                    }
                    prev_word = true;
                }
                Item::Pause(ms) => {
                    synth::push_silence(segs, u32::from(*ms));
                    prev_word = false;
                }
            }
        }
        synth::push_silence(segs, TAIL_MS);
        true
    }

    fn tones(&mut self, what: &Announcement) {
        let f = sequence::fallback(what);
        if f.shape.is_none() && f.cw.is_empty() {
            return;
        }
        let segs = self.player.segs_mut();
        synth::push_silence(segs, LEAD_IN_MS);
        if let Some(shape) = f.shape {
            synth::push_shape(segs, shape);
            if !f.cw.is_empty() {
                synth::push_silence(segs, TONE_TO_CW_MS);
            }
        }
        cw::push_cw(segs, &f.cw);
        synth::push_silence(segs, TAIL_MS);
    }
}

impl<B: AsRef<[u8]>> Voice for AnnounceVoice<B> {
    fn start(&mut self, what: &Announcement) {
        self.player.clear();
        self.items.clear();
        sequence::phrases(what, &mut self.items);
        self.spoke = self.speak();
        if !self.spoke {
            self.player.clear();
            self.tones(what);
        }
    }

    fn next_frame(&mut self, out: &mut [u8; FRAME_SAMPLES]) -> bool {
        let clips = self.bank.as_ref().map_or(&[][..], PhraseBank::bytes);
        self.player.fill(clips, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::boxed::Box;
    use alloc::vec;
    use asterism_core::LegRole;

    fn frames<B: AsRef<[u8]>>(v: &mut AnnounceVoice<B>, what: &Announcement) -> Vec<u8> {
        v.start(what);
        let mut out = Vec::new();
        let mut f = [0u8; FRAME_SAMPLES];
        while v.next_frame(&mut f) {
            out.extend_from_slice(&f);
        }
        out
    }

    fn connected() -> Announcement {
        Announcement::Connected {
            node: "1998".into(),
        }
    }

    fn silence(ms: u32) -> Vec<u8> {
        vec![asterism_core::ulaw::encode(0); synth::samples(ms) as usize]
    }

    #[test]
    fn speaks_from_a_bank_clip_for_clip() {
        let bank = PhraseBank::parse(bank::synthetic_bank()).unwrap();
        let mut v = AnnounceVoice::new(Some(bank));
        let got = frames(&mut v, &connected());
        assert!(v.spoke());
        let clip = |p| bank::synthetic_clip(p);
        let mut want = silence(LEAD_IN_MS);
        for (i, p) in [
            Phrase::Node,
            Phrase::One,
            Phrase::Nine,
            Phrase::Nine,
            Phrase::Eight,
            Phrase::Connected,
        ]
        .into_iter()
        .enumerate()
        {
            if i > 0 {
                want.extend(silence(WORD_GAP_MS));
            }
            want.extend(clip(p));
        }
        want.extend(silence(TAIL_MS));
        // Padded with silence to a whole frame.
        want.resize(want.len().div_ceil(FRAME_SAMPLES) * FRAME_SAMPLES, 0xFF);
        assert_eq!(got.len(), want.len());
        assert!(got == want, "clips are not played verbatim");
    }

    #[test]
    fn falls_back_without_a_bank() {
        let mut v = AnnounceVoice::tones_and_cw();
        let got = frames(&mut v, &connected());
        assert!(!v.spoke());
        // Lead-in, rising tones (350 ms), gap, CW "1998" (75 units), tail.
        let cw_units = 17 + 3 + 17 + 3 + 17 + 3 + 15;
        let want = synth::samples(LEAD_IN_MS + 350 + TONE_TO_CW_MS + TAIL_MS) + cw_units * cw::UNIT;
        assert_eq!(v.len_samples(), want as usize);
        assert_eq!(
            got.len(),
            (want as usize).div_ceil(FRAME_SAMPLES) * FRAME_SAMPLES
        );
        // The first note is 660 Hz, the second 880 Hz (rising).
        let pcm: Vec<i16> = got
            .iter()
            .map(|b| asterism_core::ulaw::decode(*b))
            .collect();
        let b = synth::tests::bursts(&pcm);
        let f0 = synth::tests::freq(&pcm[b[0].0..b[0].0 + b[0].1]);
        let f1 = synth::tests::freq(&pcm[b[1].0..b[1].0 + b[1].1]);
        assert!(
            (f0 - 660.0).abs() < 2.0 && (f1 - 880.0).abs() < 2.0,
            "{f0} {f1}"
        );
        // After μ-law, the CW is still 12 dB below full scale (within the
        // quantisation of G.711).
        let (s, len) = b[2];
        let r = synth::RAMP as usize;
        let db = synth::tests::level_db(&pcm[s + r..s + len - r]);
        assert!((db + 12.0).abs() < 0.3, "{db}");
    }

    #[test]
    fn falls_back_when_the_bank_lacks_a_clip() {
        // A bank without "eight".
        let clips: Vec<(u16, Vec<u8>)> = phrase::ALL
            .iter()
            .filter(|p| **p != Phrase::Eight)
            .map(|p| (p.id(), bank::synthetic_clip(*p)))
            .collect();
        let refs: Vec<(u16, &[u8])> = clips.iter().map(|(i, c)| (*i, c.as_slice())).collect();
        let bank = PhraseBank::parse(bank::build(&refs).unwrap()).unwrap();
        let mut v = AnnounceVoice::new(Some(bank));
        frames(&mut v, &connected());
        assert!(!v.spoke(), "1998 needs 'eight'");
        frames(
            &mut v,
            &Announcement::Connected {
                node: "1999".into(),
            },
        );
        assert!(v.spoke());
    }

    #[test]
    fn a_corrupt_bank_is_refused_so_the_voice_uses_tones() {
        let mut b = bank::synthetic_bank();
        let last = b.len() - 1;
        b[last] ^= 1;
        assert_eq!(PhraseBank::parse(b).err(), Some(BankError::BadChecksum));
    }

    #[test]
    fn status_in_cw_and_speech() {
        let st = Announcement::Status {
            node: "123456".into(),
            links: vec![(LegRole::Transceive, "1998".into())],
        };
        let mut v = AnnounceVoice::tones_and_cw();
        assert!(!frames(&mut v, &st).is_empty());
        let mut v = AnnounceVoice::new(Some(PhraseBank::parse(bank::synthetic_bank()).unwrap()));
        assert!(!frames(&mut v, &st).is_empty());
        assert!(v.spoke());
    }

    #[test]
    fn works_as_a_boxed_core_voice() {
        let mut v: Box<dyn Voice + Send> = Box::new(AnnounceVoice::tones_and_cw());
        v.start(&connected());
        let mut f = [0u8; FRAME_SAMPLES];
        assert!(v.next_frame(&mut f));
    }
}
