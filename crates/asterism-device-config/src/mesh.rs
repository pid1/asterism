//! The mesh listener: which MeshCore channel a board with a LoRa radio
//! listens to, and the speech service that reads its messages out.
//!
//! | NVS key | Type | What |
//! |---|---|---|
//! | `mesh` | u8 | `mesh`: on (1) or off (default) |
//! | `mesh_chan` | string | `mesh_channel`: `Public`, `#name`, or a private channel's name |
//! | `mesh_key` | string | `mesh_key`: a private channel's key. Secret |
//! | `mesh_radio` | string | `mesh_radio`: `MHz,kHz,SF,CR`; empty: [`DEFAULT_RADIO`] |
//! | `tts_key` | string | `tts_key`: the ElevenLabs API key. Secret |
//! | `tts_voice` | string | `tts_voice`: an ElevenLabs voice ID; empty: the default voice |
//!
//! An unusable setting keeps the listener off; the node runs without it.

use alloc::string::String;
use core::fmt;

use asterism_plugin_mesh_meshcore::{Channel, ChannelError};
use asterism_plugin_tts_elevenlabs::{Settings as Tts, SettingsError as TtsError};
use asterism_sx1262_rx::{BadSettings, Settings as Radio};

use crate::{key, Store};

/// MeshCore's recommended preset for the USA and Canada.
pub const DEFAULT_RADIO: &str = "910.525,62.5,7,5";

/// Why the listener cannot run. Never holds a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeshProblem {
    /// The channel or its key.
    Channel(ChannelError),
    /// Not four numbers.
    RadioForm,
    /// A radio value out of range.
    Radio(BadSettings),
    /// The speech service's settings.
    Tts(TtsError),
}

impl MeshProblem {
    /// The setting it is about.
    pub fn setting(self) -> &'static str {
        match self {
            MeshProblem::Channel(
                ChannelError::NoKey
                | ChannelError::BadKey
                | ChannelError::ZeroKey
                | ChannelError::KeyNotUsed,
            ) => "mesh_key",
            MeshProblem::Channel(_) => "mesh_channel",
            MeshProblem::RadioForm | MeshProblem::Radio(_) => "mesh_radio",
            MeshProblem::Tts(TtsError::BadVoice) => "tts_voice",
            MeshProblem::Tts(_) => "tts_key",
        }
    }
}

impl fmt::Display for MeshProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MeshProblem::Channel(e) => write!(f, "{e}"),
            MeshProblem::RadioForm => f.write_str(
                "the mesh radio settings must be MHz,kHz,spreading factor,coding rate, like 910.525,62.5,7,5",
            ),
            MeshProblem::Radio(e) => write!(f, "{e}"),
            MeshProblem::Tts(e) => write!(f, "{e}"),
        }
    }
}

/// A usable mesh listener. `Debug` shows no key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeshConfig {
    /// What to listen to.
    pub channel: Channel,
    /// How.
    pub radio: Radio,
    /// Who reads it out.
    pub tts: Tts,
}

/// `910.525,62.5,7,5`: MHz, kHz, spreading factor, coding rate (5 for 4/5).
/// Empty is [`DEFAULT_RADIO`].
pub fn parse_radio(v: &str) -> Result<Radio, MeshProblem> {
    let v = if v.trim().is_empty() {
        DEFAULT_RADIO
    } else {
        v
    };
    let mut parts = v.split(',').map(str::trim);
    let mut next = || parts.next().ok_or(MeshProblem::RadioForm);
    let (mhz, khz, sf, cr) = (next()?, next()?, next()?, next()?);
    if parts.next().is_some() {
        return Err(MeshProblem::RadioForm);
    }
    let whole = |s: &str| s.parse::<u8>().map_err(|_| MeshProblem::RadioForm);
    Radio::new(
        scaled(mhz, 6).ok_or(MeshProblem::RadioForm)?,
        scaled(khz, 3).ok_or(MeshProblem::RadioForm)?,
        whole(sf)?,
        whole(cr)?,
    )
    .map_err(MeshProblem::Radio)
}

/// A plain decimal number times 10^`digits`.
fn scaled(s: &str, digits: usize) -> Option<u32> {
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    let plain = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if int.is_empty() || !plain(int) || !plain(frac) || frac.len() > digits {
        return None;
    }
    let mut n: u32 = int.parse().ok()?;
    for i in 0..digits {
        let d = frac.as_bytes().get(i).map_or(0, |b| u32::from(b - b'0'));
        n = n.checked_mul(10)?.checked_add(d)?;
    }
    Some(n)
}

/// Checks what a settings form knows without the secrets' values: whether
/// each secret is set.
pub fn check_visible(
    channel: Option<&str>,
    channel_key_set: bool,
    radio: Option<&str>,
    tts_key_set: bool,
    voice: Option<&str>,
) -> Result<(), MeshProblem> {
    // Stand-ins with a valid form; the real ones are checked when entered
    // and again at start.
    let key = if channel_key_set {
        "00000000000000000000000000000001"
    } else {
        ""
    };
    Channel::from_settings(channel.unwrap_or(""), key).map_err(MeshProblem::Channel)?;
    parse_radio(radio.unwrap_or(""))?;
    let tts = if tts_key_set { "0000000000000000" } else { "" };
    Tts::new(tts, voice.unwrap_or("")).map_err(MeshProblem::Tts)?;
    Ok(())
}

/// Checks one secret as it is entered.
pub fn check_secret(name: &str, value: &str) -> Result<(), MeshProblem> {
    match name {
        "mesh_key" => Channel::from_settings("x", value)
            .map(|_| ())
            .map_err(MeshProblem::Channel),
        "tts_key" => Tts::new(value, "").map(|_| ()).map_err(MeshProblem::Tts),
        _ => Ok(()),
    }
}

impl MeshConfig {
    /// Reads and checks the settings; `None` when the listener is off. The
    /// outer `Err` is a store error.
    #[allow(clippy::type_complexity)]
    pub fn read<S: Store>(s: &S) -> Result<Result<Option<MeshConfig>, MeshProblem>, S::Error> {
        if s.get_u8(key::MESH)?.unwrap_or(0) == 0 {
            return Ok(Ok(None));
        }
        let get = |k| Ok(s.get_str(k)?.unwrap_or_default());
        let (channel, secret, radio): (String, String, String) = (
            get(key::MESH_CHANNEL)?,
            get(key::MESH_KEY)?,
            get(key::MESH_RADIO)?,
        );
        let (tts_key, voice) = (get(key::TTS_KEY)?, get(key::TTS_VOICE)?);
        Ok((|| {
            Ok(Some(MeshConfig {
                channel: Channel::from_settings(&channel, &secret).map_err(MeshProblem::Channel)?,
                radio: parse_radio(&radio)?,
                tts: Tts::new(&tts_key, &voice).map_err(MeshProblem::Tts)?,
            }))
        })())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
    use alloc::format;
    use alloc::string::ToString;

    struct Map(BTreeMap<&'static str, &'static str>);
    impl Store for Map {
        type Error = ();
        fn get_str(&self, key: &str) -> Result<Option<String>, ()> {
            Ok(self.0.get(key).map(|v| v.to_string()))
        }
        fn get_u8(&self, key: &str) -> Result<Option<u8>, ()> {
            Ok(self.0.get(key).and_then(|v| v.parse().ok()))
        }
    }

    const TTS: &str = "sk_00000000example0000";

    fn read(kv: &[(&'static str, &'static str)]) -> Result<Option<MeshConfig>, MeshProblem> {
        MeshConfig::read(&Map(kv.iter().copied().collect())).unwrap()
    }

    #[test]
    fn off_unless_turned_on() {
        assert_eq!(read(&[]), Ok(None));
        assert_eq!(read(&[("mesh_chan", "#x"), ("tts_key", TTS)]), Ok(None));
        assert_eq!(read(&[("mesh", "0"), ("mesh_chan", "bad\n")]), Ok(None));
    }

    #[test]
    fn a_whole_configuration() {
        let c = read(&[("mesh", "1"), ("mesh_chan", "#test"), ("tts_key", TTS)])
            .unwrap()
            .unwrap();
        assert_eq!(c.channel.name(), "#test");
        assert_eq!(c.radio.to_string(), "910.525 MHz, 62.50 kHz, SF7, CR 4/5");
        let shown = format!("{c:?}");
        assert!(!shown.contains("sk_"), "{shown}");
    }

    #[test]
    fn nothing_is_guessed() {
        let on = ("mesh", "1");
        for (kv, setting) in [
            (vec_of(&[on]), "mesh_channel"),
            (vec_of(&[on, ("mesh_chan", "club")]), "mesh_key"),
            (vec_of(&[on, ("mesh_chan", "#test")]), "tts_key"),
            (
                vec_of(&[
                    on,
                    ("mesh_chan", "#t"),
                    ("tts_key", TTS),
                    ("mesh_radio", "915"),
                ]),
                "mesh_radio",
            ),
            (
                vec_of(&[
                    on,
                    ("mesh_chan", "#t"),
                    ("tts_key", TTS),
                    ("tts_voice", "a/b"),
                ]),
                "tts_voice",
            ),
        ] {
            assert_eq!(read(&kv).unwrap_err().setting(), setting);
        }
    }

    fn vec_of(
        kv: &[(&'static str, &'static str)],
    ) -> alloc::vec::Vec<(&'static str, &'static str)> {
        kv.to_vec()
    }

    #[test]
    fn radio_settings() {
        let ok = |s| parse_radio(s).unwrap();
        assert_eq!(ok(""), ok(DEFAULT_RADIO));
        assert_eq!(ok(" 910.525 , 62.5, 7 ,5"), ok(DEFAULT_RADIO));
        assert_eq!(ok("869.618,62.5,8,8").freq_hz(), 869_618_000);
        assert_eq!(ok("915,250,11,5").freq_hz(), 915_000_000);
        for bad in [
            "910.525",
            "910.525,62.5,7",
            "910.525,62.5,7,5,1",
            "910.525,62.5,7,x",
            "9e8,62.5,7,5",
            "910.5250001,62.5,7,5",
            "-910,62.5,7,5",
            ".5,62.5,7,5",
            "99999999999,62.5,7,5",
        ] {
            assert_eq!(parse_radio(bad), Err(MeshProblem::RadioForm), "{bad}");
        }
        assert!(matches!(
            parse_radio("433,62.5,7,5"),
            Err(MeshProblem::Radio(_))
        ));
    }

    #[test]
    fn a_form_is_checked_without_its_secrets() {
        let c = check_visible;
        assert_eq!(c(Some("club"), true, None, true, None), Ok(()));
        assert_eq!(
            c(Some("club"), false, None, true, None)
                .unwrap_err()
                .setting(),
            "mesh_key"
        );
        assert_eq!(
            c(Some("#a"), true, None, true, None).unwrap_err().setting(),
            "mesh_key"
        );
        assert_eq!(
            c(Some("#a"), false, None, false, None)
                .unwrap_err()
                .setting(),
            "tts_key"
        );
        assert!(check_secret("mesh_key", "1234").is_err());
        assert!(check_secret("mesh_key", "izOH6cXN6mrJ5e26oRXNcg==").is_ok());
        assert!(check_secret("tts_key", TTS).is_ok());
    }
}
