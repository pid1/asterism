//! The GSM 06.10 test sequences from ETSI (EN 300 961 / GSM 06.10, files
//! `Seq01` to `Seq05` with `.inp`, `.cod` and `.out`), when a copy is
//! provided. ETSI publishes them with the standard; they are not
//! redistributed here. To run:
//!
//! ```text
//! GSM0610_SEQUENCES=/path/to/the/unpacked/sequences \
//!   cargo test -p asterism-plugin-codec-gsm --test etsi_sequences -- --nocapture
//! ```
//!
//! For each sequence, from the reset state: `.inp` (160 samples a frame)
//! must encode to `.cod` (76 parameter words a frame), and `.cod` must
//! decode to `.out`. Words are 16-bit; the byte order is detected (every
//! `.cod` word must be a valid parameter). Samples are 13-bit; files that
//! hold them right-justified are scaled to the codec's left-justified form.
//! Without the variable the test only says it did not run.

use std::path::{Path, PathBuf};

use asterism_plugin_codec_gsm::{Decoder, Encoder, Params, FRAME_SAMPLES};

fn find(dir: &Path, stem: &str, ext: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case(stem))
                && p.extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.eq_ignore_ascii_case(ext))
        })
}

fn words(bytes: &[u8], big: bool) -> Vec<i16> {
    bytes
        .chunks_exact(2)
        .map(|b| {
            if big {
                i16::from_be_bytes([b[0], b[1]])
            } else {
                i16::from_le_bytes([b[0], b[1]])
            }
        })
        .collect()
}

/// The byte order in which every word of a `.cod` file is a valid
/// parameter (0 to 127).
fn cod_order(bytes: &[u8]) -> bool {
    let ok = |big| words(bytes, big).iter().all(|w| (0..=127).contains(w));
    match (ok(false), ok(true)) {
        (true, _) => false,
        (false, true) => true,
        _ => panic!("not a GSM 06.10 .cod file in either byte order"),
    }
}

/// Samples as the codec takes them (left-justified 13-bit).
fn left_justified(s: Vec<i16>) -> (Vec<i16>, bool) {
    if s.iter().all(|v| v & 7 == 0) {
        (s, false)
    } else {
        (s.into_iter().map(|v| v << 3).collect(), true)
    }
}

#[test]
fn etsi_test_sequences() {
    let Some(dir) = std::env::var_os("GSM0610_SEQUENCES").map(PathBuf::from) else {
        eprintln!("GSM0610_SEQUENCES not set: the ETSI test sequences were not run");
        return;
    };
    let mut ran = 0;
    for n in 1..=9 {
        let stem = format!("Seq{n:02}");
        let Some(cod) = find(&dir, &stem, "cod") else {
            continue;
        };
        let cod_bytes = std::fs::read(&cod).unwrap();
        let big = cod_order(&cod_bytes);
        let cod = words(&cod_bytes, big);
        assert_eq!(cod.len() % 76, 0, "{stem}.cod: not whole frames");
        let frames = cod.len() / 76;

        if let Some(inp) = find(&dir, &stem, "inp") {
            let (inp, _) = left_justified(words(&std::fs::read(inp).unwrap(), big));
            assert_eq!(inp.len(), frames * FRAME_SAMPLES, "{stem}.inp length");
            let mut e = Encoder::new();
            for (i, (x, want)) in inp
                .chunks_exact(FRAME_SAMPLES)
                .zip(cod.chunks_exact(76))
                .enumerate()
            {
                let got = e.encode_params(x.try_into().unwrap()).to_words();
                assert_eq!(got[..], want[..], "{stem}: encoder differs at frame {i}");
            }
            eprintln!("{stem}: encoder matches {frames} frames");
            ran += 1;
        }
        if let Some(out) = find(&dir, &stem, "out") {
            let (want, right) = left_justified(words(&std::fs::read(out).unwrap(), big));
            assert_eq!(want.len(), frames * FRAME_SAMPLES, "{stem}.out length");
            let mut d = Decoder::new();
            for (i, (c, want)) in cod
                .chunks_exact(76)
                .zip(want.chunks_exact(FRAME_SAMPLES))
                .enumerate()
            {
                let mut pcm = [0i16; FRAME_SAMPLES];
                d.decode_params(&Params::from_words(c.try_into().unwrap()), &mut pcm);
                assert_eq!(
                    pcm[..],
                    want[..],
                    "{stem}: decoder differs at frame {i} (right-justified file: {right})"
                );
            }
            eprintln!("{stem}: decoder matches {frames} frames");
            ran += 1;
        }
    }
    assert!(ran > 0, "no SeqNN.cod in {}", dir.display());
}
