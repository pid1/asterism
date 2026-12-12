//! The committed phrase bank (`voice/phrases.bin`): it checks out, holds
//! exactly the committed clips (so it was built from them), has a clip for
//! every phrase, fits the board's 256 KiB `phrases` partition, is never
//! louder than the tones and CW, and is what the voice speaks from.

use std::path::Path;

use asterism_core::announce::{Announcement, Voice};
use asterism_core::jitter::FRAME_SAMPLES;
use asterism_core::{ulaw, LegRole};
use asterism_plugin_announce::phrase::ALL;
use asterism_plugin_announce::{synth, AnnounceVoice, PhraseBank};

const BANK: &[u8] = include_bytes!("../voice/phrases.bin");
/// The board's `phrases` partition (firmware/partitions.csv).
const PARTITION: usize = 256 * 1024;

#[test]
fn bank_is_built_from_the_committed_clips() {
    let bank = PhraseBank::parse(BANK).expect("committed bank checks out");
    assert_eq!(bank.byte_len(), BANK.len());
    assert!(BANK.len() <= PARTITION, "{} bytes", BANK.len());
    assert_eq!(bank.len(), ALL.len());
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("voice/clips");
    for p in ALL {
        let file = std::fs::read(dir.join(format!("{}.ulaw", p.name()))).unwrap();
        assert_eq!(bank.phrase(p), Some(file.as_slice()), "{p:?}");
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), ALL.len());
}

#[test]
fn never_louder_than_the_tones_and_cw() {
    let bank = PhraseBank::parse(BANK).unwrap();
    // The generator scales every clip so its peak is at most synth::LEVEL
    // (-12 dBFS) before mu-law; allow one quantisation step at that level.
    for p in ALL {
        let peak = bank
            .phrase(p)
            .unwrap()
            .iter()
            .map(|b| i32::from(ulaw::decode(*b)).abs())
            .max()
            .unwrap();
        assert!(peak <= synth::LEVEL + 256, "{p:?} peaks at {peak}");
        assert!(peak > synth::LEVEL / 4, "{p:?} is nearly silent ({peak})");
    }
}

#[test]
fn the_voice_speaks_from_it() {
    let mut v = AnnounceVoice::new(Some(PhraseBank::parse(BANK).unwrap()));
    let status = Announcement::Status {
        node: "123456".into(),
        links: vec![(LegRole::Transceive, "1998".into())],
    };
    v.start(&status);
    assert!(v.spoke());
    let mut f = [0u8; FRAME_SAMPLES];
    let mut n = 0;
    while v.next_frame(&mut f) {
        n += 1;
    }
    assert!(n > 100, "{n} frames");
}
