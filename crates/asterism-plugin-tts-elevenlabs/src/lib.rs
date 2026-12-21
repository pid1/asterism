//! # asterism-plugin-tts-elevenlabs
//!
//! Speech from [ElevenLabs](https://elevenlabs.io), without the I/O: builds
//! the HTTPS request for a sentence and turns the reply into the 8 kHz μ-law
//! the node plays. The request, defaults and clean-up follow asl-tts-ng,
//! the same author's tool for ASL3 nodes.
//!
//! ElevenLabs is a third party: it receives every sentence spoken, and the
//! owner's account pays per character. Nothing is sent unless the owner has
//! set an API key.
//!
//! The key goes in the `xi-api-key` header only. It is never in the URL, the
//! body, an error or `Debug` output.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use asterism_core::ulaw;

/// The default voice: "Bill", one of ElevenLabs' premade voices.
pub const DEFAULT_VOICE: &str = "pqHfZKP75CvOlQylNhV4";
/// The model: lowest delay, half a credit per character.
pub const MODEL: &str = "eleven_flash_v2_5";
/// Longest audio kept, in bytes (one is a sample): 30 s, the longest
/// announcement the node plays.
pub const MAX_AUDIO: usize = 30 * 8_000;
/// Fewer bytes than this (0.1 s) is no answer.
const MIN_AUDIO: usize = 800;

/// Samples quieter than this at the ends are silence.
const QUIET: i16 = 400;
const LEAD: usize = 120 * 8;
const TAIL: usize = 200 * 8;

/// The owner's ElevenLabs settings. `Debug` never shows the key.
#[derive(Clone, PartialEq, Eq)]
pub struct Settings {
    key: String,
    voice: String,
}

impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Settings")
            .field("voice", &self.voice)
            .finish_non_exhaustive()
    }
}

/// Why the settings cannot be used. Never holds a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsError {
    /// No API key.
    NoKey,
    /// The key has characters that cannot be in one.
    BadKey,
    /// The voice is not an ElevenLabs voice ID.
    BadVoice,
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SettingsError::NoKey => "no ElevenLabs API key",
            SettingsError::BadKey => {
                "the ElevenLabs API key must be 16 to 128 letters, digits, `_` or `-`"
            }
            SettingsError::BadVoice => "the ElevenLabs voice ID must be 8 to 64 letters and digits",
        })
    }
}

impl Settings {
    /// Checks the settings. An empty `voice` is [`DEFAULT_VOICE`].
    pub fn new(key: &str, voice: &str) -> Result<Settings, SettingsError> {
        let (key, voice) = (key.trim(), voice.trim());
        if key.is_empty() {
            return Err(SettingsError::NoKey);
        }
        let key_ok = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
        if !(16..=128).contains(&key.len()) || !key.bytes().all(key_ok) {
            return Err(SettingsError::BadKey);
        }
        let voice = if voice.is_empty() {
            DEFAULT_VOICE
        } else {
            voice
        };
        if !(8..=64).contains(&voice.len()) || !voice.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(SettingsError::BadVoice);
        }
        Ok(Settings {
            key: key.into(),
            voice: voice.into(),
        })
    }

    /// The value of the `xi-api-key` header. A secret: never log it.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Where to POST. Holds no secret.
    pub fn url(&self) -> String {
        let mut u = String::from("https://api.elevenlabs.io/v1/text-to-speech/");
        u.push_str(&self.voice);
        u.push_str("?output_format=ulaw_8000");
        u
    }
}

/// The JSON body that asks for `text`.
pub fn body(text: &str) -> String {
    let mut b = String::from("{\"text\":\"");
    for c in text.chars() {
        match c {
            '"' => b.push_str("\\\""),
            '\\' => b.push_str("\\\\"),
            c if c < ' ' => b.push(' '),
            c => b.push(c),
        }
    }
    b.push_str("\",\"model_id\":\"");
    b.push_str(MODEL);
    b.push_str(
        "\",\"voice_settings\":{\"stability\":0.5,\"similarity_boost\":0.75,\
         \"style\":0.0,\"speed\":1.0,\"use_speaker_boost\":true}}",
    );
    b
}

/// Why there is no speech.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeechError {
    /// ElevenLabs refused, with its status and its own code for the reason.
    Refused {
        /// HTTP status.
        status: u16,
        /// For example `quota_exceeded`; empty if it gave none.
        code: String,
    },
    /// The reply is not μ-law speech.
    NotAudio,
}

impl fmt::Display for SpeechError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SpeechError::Refused { status, code } => {
                write!(f, "ElevenLabs answered HTTP {status}")?;
                if !code.is_empty() {
                    write!(f, " {code}")?;
                }
                if code == "missing_permissions" {
                    f.write_str(" (give the API key the Text to Speech permission)")?;
                }
                Ok(())
            }
            SpeechError::NotAudio => f.write_str("ElevenLabs' reply was not speech"),
        }
    }
}

/// Turns the reply into μ-law samples, silence at the ends cut and at most
/// [`MAX_AUDIO`] long.
pub fn speech(status: u16, reply: Vec<u8>) -> Result<Vec<u8>, SpeechError> {
    if status != 200 {
        return Err(SpeechError::Refused {
            status,
            code: error_code(&reply),
        });
    }
    let first = reply.first().copied();
    if reply.len() < MIN_AUDIO || first == Some(b'{') && reply.get(1) == Some(&b'"') {
        return Err(SpeechError::NotAudio);
    }
    if reply.starts_with(b"RIFF") || reply.starts_with(b"ID3") {
        return Err(SpeechError::NotAudio); // not the raw μ-law asked for
    }
    let loud = |b: &u8| ulaw::decode(*b).unsigned_abs() > QUIET.unsigned_abs();
    let mut audio = reply;
    let (Some(a), Some(z)) = (audio.iter().position(loud), audio.iter().rposition(loud)) else {
        return Err(SpeechError::NotAudio); // silence
    };
    audio.truncate((z + 1 + TAIL).min(audio.len()));
    audio.drain(..a.saturating_sub(LEAD));
    audio.truncate(MAX_AUDIO);
    Ok(audio)
}

/// `detail.code` or `detail.status` of ElevenLabs' JSON error: a short word
/// of letters, digits and `_`, or nothing. The message is left out, because
/// it could quote the request.
fn error_code(reply: &[u8]) -> String {
    let Ok(s) = core::str::from_utf8(reply) else {
        return String::new();
    };
    for name in ["\"code\"", "\"status\""] {
        let Some((_, rest)) = s.split_once(name) else {
            continue;
        };
        let rest = rest
            .trim_start()
            .strip_prefix(':')
            .unwrap_or("")
            .trim_start();
        let word: String = rest
            .strip_prefix('"')
            .unwrap_or("")
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .take(40)
            .collect();
        if !word.is_empty() {
            return word;
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::string::ToString;
    use alloc::vec;

    const KEY: &str = "sk_00000000example0000";

    #[test]
    fn request() {
        let s = Settings::new(&format!(" {KEY} "), "").unwrap();
        assert_eq!(s.key(), KEY);
        assert_eq!(
            s.url(),
            "https://api.elevenlabs.io/v1/text-to-speech/pqHfZKP75CvOlQylNhV4?output_format=ulaw_8000"
        );
        assert_eq!(
            body("say \"hi\"\\\n73"),
            "{\"text\":\"say \\\"hi\\\"\\\\ 73\",\"model_id\":\"eleven_flash_v2_5\",\
             \"voice_settings\":{\"stability\":0.5,\"similarity_boost\":0.75,\"style\":0.0,\
             \"speed\":1.0,\"use_speaker_boost\":true}}"
        );
    }

    #[test]
    fn settings_are_checked_and_the_key_stays_hidden() {
        assert_eq!(Settings::new(" ", ""), Err(SettingsError::NoKey));
        assert_eq!(Settings::new("short", ""), Err(SettingsError::BadKey));
        assert_eq!(
            Settings::new("sk_00000000\r\nHost: evil", ""),
            Err(SettingsError::BadKey)
        );
        assert_eq!(
            Settings::new(KEY, "../../v1/user"),
            Err(SettingsError::BadVoice)
        );
        let shown = format!("{:?}", Settings::new(KEY, "").unwrap());
        assert!(!shown.contains("sk_"), "{shown}");
    }

    #[test]
    fn silence_is_cut_and_length_limited() {
        let quiet = ulaw::encode(0);
        let loud = ulaw::encode(8000);
        let mut r = vec![quiet; 8000];
        r.extend(vec![loud; 1000]);
        r.extend(vec![quiet; 8000]);
        let a = speech(200, r).unwrap();
        assert_eq!(a.len(), LEAD + 1000 + TAIL);
        assert_eq!(a[LEAD], loud);
        assert_eq!(speech(200, vec![loud; 400_000]).unwrap().len(), MAX_AUDIO);
        assert_eq!(speech(200, vec![quiet; 9000]), Err(SpeechError::NotAudio));
        assert_eq!(speech(200, vec![loud; 700]), Err(SpeechError::NotAudio));
        let mut wav = b"RIFF".to_vec();
        wav.extend(vec![loud; 9000]);
        assert_eq!(speech(200, wav), Err(SpeechError::NotAudio));
    }

    #[test]
    fn refusals_name_the_reason_and_nothing_else() {
        let r = br#"{"detail":{"status":"quota_exceeded","message":"You said: secret words"}}"#;
        let e = speech(401, r.to_vec()).unwrap_err().to_string();
        assert_eq!(e, "ElevenLabs answered HTTP 401 quota_exceeded");
        let r = br#"{"detail": {"code": "missing_permissions"}}"#;
        assert!(speech(401, r.to_vec())
            .unwrap_err()
            .to_string()
            .contains("Text to Speech permission"));
        assert_eq!(
            speech(500, b"<html>".to_vec()).unwrap_err().to_string(),
            "ElevenLabs answered HTTP 500"
        );
    }
}
