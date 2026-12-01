//! Builds and checks phrase banks (see the crate's `bank` module).
//!
//! ```text
//! cargo run -p asterism-plugin-announce --example phrasebank -- build <clip-dir> <bank.bin> [--allow-missing]
//! cargo run -p asterism-plugin-announce --example phrasebank -- synth <clip-dir>
//! cargo run -p asterism-plugin-announce --example phrasebank -- synth-bank <bank.bin>
//! cargo run -p asterism-plugin-announce --example phrasebank -- info <bank.bin>
//! ```
//!
//! `build` reads one clip per phrase in `phrases.txt`, named after the
//! phrase: `<name>.ulaw` (raw 8 kHz μ-law, as a text-to-speech service's
//! `ulaw_8000` output) or `<name>.wav` (μ-law or 16-bit PCM, mono, 8 kHz).
//! Leading and trailing silence is trimmed to 20 ms. A missing phrase is an
//! error unless `--allow-missing` (the node then uses tones and CW for any
//! announcement that needs it).
//!
//! `synth` writes a synthetic `<name>.ulaw` for every phrase: a tone whose
//! pitch depends on the phrase, not speech. Use it to try the tools and the
//! node without any voice audio.
//!
//! `synth-bank` writes a bank of those synthetic clips in one step (the test
//! bank for `flash-phrases` on a board).
//!
//! `info` checks a bank and lists its clips.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use asterism_core::ulaw;
use asterism_plugin_announce::phrase::{self, Phrase};
use asterism_plugin_announce::{bank, PhraseBank};

/// Samples quieter than this (linear) count as silence when trimming:
/// about -40 dBFS.
const TRIM_THRESHOLD: i16 = 330;
/// Silence kept at each end after trimming (20 ms).
const TRIM_KEEP: usize = 160;

fn usage() -> ExitCode {
    eprintln!(
        "usage: phrasebank build <clip-dir> <bank.bin> [--allow-missing]\n       phrasebank synth <clip-dir>\n       phrasebank synth-bank <bank.bin>\n       phrasebank info <bank.bin>"
    );
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["build", dir, out] => build(Path::new(dir), Path::new(out), false),
        ["build", dir, out, "--allow-missing"] => build(Path::new(dir), Path::new(out), true),
        ["synth", dir] => synth(Path::new(dir)),
        ["synth-bank", out] => synth_bank(Path::new(out)),
        ["info", bank] => info(Path::new(bank)),
        _ => return usage(),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("phrasebank: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Reads `<dir>/<name>.ulaw` or `<dir>/<name>.wav` as μ-law samples.
fn read_clip(dir: &Path, p: Phrase) -> Result<Option<(PathBuf, Vec<u8>)>, String> {
    let raw = dir.join(format!("{}.ulaw", p.name()));
    if raw.exists() {
        let b = std::fs::read(&raw).map_err(|e| format!("{}: {e}", raw.display()))?;
        return Ok(Some((raw, b)));
    }
    let wav = dir.join(format!("{}.wav", p.name()));
    if wav.exists() {
        let b = std::fs::read(&wav).map_err(|e| format!("{}: {e}", wav.display()))?;
        let u = wav_to_ulaw(&b).map_err(|e| format!("{}: {e}", wav.display()))?;
        return Ok(Some((wav, u)));
    }
    Ok(None)
}

/// μ-law samples from a mono 8 kHz WAV file (format 7 μ-law, or 16-bit PCM).
fn wav_to_ulaw(b: &[u8]) -> Result<Vec<u8>, String> {
    if b.len() < 12 || &b[..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return Err("not a WAV file".into());
    }
    let le16 = |at: usize| u16::from_le_bytes([b[at], b[at + 1]]);
    let le32 = |at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    let mut at = 12;
    let mut fmt = None;
    while at + 8 <= b.len() {
        let id = &b[at..at + 4];
        let len = le32(at + 4) as usize;
        let body = at + 8;
        let end = body
            .checked_add(len)
            .filter(|e| *e <= b.len())
            .ok_or("truncated chunk")?;
        if id == b"fmt " && len >= 16 {
            fmt = Some((le16(body), le16(body + 2), le32(body + 4), le16(body + 14)));
        } else if id == b"data" {
            let (format, channels, rate, bits) = fmt.ok_or("data before fmt")?;
            if channels != 1 || rate != 8_000 {
                return Err(format!(
                    "need mono 8000 Hz, got {channels} channel(s) at {rate} Hz"
                ));
            }
            let data = &b[body..end];
            return match (format, bits) {
                (7, 8) => Ok(data.to_vec()),
                (1, 16) => Ok(data
                    .chunks_exact(2)
                    .map(|s| ulaw::encode(i16::from_le_bytes([s[0], s[1]])))
                    .collect()),
                _ => Err(format!(
                    "need mu-law or 16-bit PCM, got format {format} with {bits} bits"
                )),
            };
        }
        at = end + (len & 1);
    }
    Err("no data chunk".into())
}

/// Trims leading and trailing silence, keeping [`TRIM_KEEP`] samples.
fn trim(clip: &[u8]) -> Vec<u8> {
    let loud = |b: &u8| ulaw::decode(*b).unsigned_abs() > TRIM_THRESHOLD as u16;
    let Some(first) = clip.iter().position(loud) else {
        return Vec::new();
    };
    let last = clip.iter().rposition(loud).unwrap_or(first);
    let start = first.saturating_sub(TRIM_KEEP);
    let end = (last + 1 + TRIM_KEEP).min(clip.len());
    clip[start..end].to_vec()
}

fn build(dir: &Path, out: &Path, allow_missing: bool) -> Result<(), String> {
    let mut clips = Vec::new();
    let mut missing = Vec::new();
    for p in phrase::ALL {
        match read_clip(dir, p)? {
            Some((path, raw)) => {
                let t = trim(&raw);
                if t.is_empty() {
                    return Err(format!("{}: only silence", path.display()));
                }
                println!(
                    "{:>3} {:<18} {:>6} bytes ({:.2} s) from {}",
                    p.id(),
                    p.name(),
                    t.len(),
                    t.len() as f64 / 8_000.0,
                    path.display()
                );
                clips.push((p.id(), t));
            }
            None => missing.push(p.name()),
        }
    }
    if !missing.is_empty() {
        let list = missing.join(", ");
        if !allow_missing {
            return Err(format!("no clip for: {list} (or pass --allow-missing)"));
        }
        println!("missing (tones and CW will be used where needed): {list}");
    }
    let refs: Vec<(u16, &[u8])> = clips.iter().map(|(i, c)| (*i, c.as_slice())).collect();
    let b = bank::build(&refs).map_err(|e| e.to_string())?;
    PhraseBank::parse(b.as_slice()).map_err(|e| format!("built bank does not verify: {e}"))?;
    std::fs::write(out, &b).map_err(|e| format!("{}: {e}", out.display()))?;
    println!(
        "wrote {} ({} clips, {} bytes, {:.1} KiB)",
        out.display(),
        clips.len(),
        b.len(),
        b.len() as f64 / 1024.0
    );
    Ok(())
}

fn synth(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for p in phrase::ALL {
        let path = dir.join(format!("{}.ulaw", p.name()));
        std::fs::write(&path, bank::synthetic_clip(p))
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    println!(
        "wrote {} synthetic clips (tones, not speech) to {}",
        phrase::ALL.len(),
        dir.display()
    );
    Ok(())
}

fn synth_bank(out: &Path) -> Result<(), String> {
    let b = bank::synthetic_bank();
    std::fs::write(out, &b).map_err(|e| format!("{}: {e}", out.display()))?;
    println!(
        "wrote {} ({} synthetic clips, tones not speech, {} bytes)",
        out.display(),
        phrase::ALL.len(),
        b.len()
    );
    Ok(())
}

fn info(path: &Path) -> Result<(), String> {
    let b = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let bank = PhraseBank::parse(b).map_err(|e| format!("{}: {e}", path.display()))?;
    println!(
        "{}: version {}, {} clips, {} bytes",
        path.display(),
        bank::VERSION,
        bank.len(),
        bank.byte_len()
    );
    for id in bank.ids() {
        let len = bank.clip(id).map_or(0, <[u8]>::len);
        let name = Phrase::from_id(id).map_or("(unknown id)", Phrase::name);
        println!(
            "{id:>3} {name:<18} {len:>6} bytes ({:.2} s)",
            len as f64 / 8_000.0
        );
    }
    let missing: Vec<&str> = phrase::ALL
        .iter()
        .filter(|p| bank.phrase(**p).is_none())
        .map(|p| p.name())
        .collect();
    if !missing.is_empty() {
        println!("missing: {}", missing.join(", "));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_to_20_ms_of_silence() {
        let mut clip = vec![ulaw::encode(0); 1_000];
        clip.extend(vec![ulaw::encode(5_000); 100]);
        clip.extend(vec![ulaw::encode(0); 1_000]);
        assert_eq!(trim(&clip).len(), 100 + 2 * TRIM_KEEP);
        assert!(trim(&[ulaw::encode(0); 50]).is_empty());
    }

    #[test]
    fn reads_wav() {
        let pcm: Vec<u8> = [1000i16, -1000]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        let mut w = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        w.extend(16u32.to_le_bytes());
        w.extend(1u16.to_le_bytes()); // PCM
        w.extend(1u16.to_le_bytes()); // mono
        w.extend(8_000u32.to_le_bytes());
        w.extend(16_000u32.to_le_bytes());
        w.extend(2u16.to_le_bytes());
        w.extend(16u16.to_le_bytes());
        w.extend(b"data");
        w.extend((pcm.len() as u32).to_le_bytes());
        w.extend(&pcm);
        assert_eq!(
            wav_to_ulaw(&w).unwrap(),
            vec![ulaw::encode(1000), ulaw::encode(-1000)]
        );
        assert!(wav_to_ulaw(b"not a wav").is_err());
    }
}
