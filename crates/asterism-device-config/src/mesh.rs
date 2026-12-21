//! The mesh listener: which MeshCore or Meshtastic channel a board with a
//! LoRa radio listens to, and the speech service that reads its messages out.
//!
//! | NVS key | Type | What |
//! |---|---|---|
//! | `mesh` | u8 | `mesh`: on (1) or off (default) |
//! | `mesh_net` | string | `mesh_network`: `meshcore` (default) or `meshtastic` |
//! | `mesh_chan` | string | `mesh_channel`: `Public`, a MeshCore `#name`, or a channel's name |
//! | `mesh_key` | string | `mesh_key`: a named channel's key. Secret |
//! | `mesh_radio` | string | `mesh_radio`: `MHz,kHz,SF,CR`; empty: [`Network::default_radio`] |
//! | `tts_key` | string | `tts_key`: the ElevenLabs API key. Secret |
//! | `tts_voice` | string | `tts_voice`: an ElevenLabs voice ID; empty: the default voice |
//!
//! An unusable setting keeps the listener off; the node runs without it.

use alloc::string::String;
use core::fmt;

use asterism_plugin_mesh_meshcore as meshcore;
use asterism_plugin_mesh_meshtastic as meshtastic;
use asterism_plugin_tts_elevenlabs::{Settings as Tts, SettingsError as TtsError};
use asterism_sx1262_rx::{BadSettings, Settings as Radio};

use crate::{key, Store};

/// Meshtastic's LoRa sync word, from its documentation.
const MESHTASTIC_SYNC: u8 = 0x2b;

/// Which mesh to listen to: the radio hears one at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Network {
    /// MeshCore.
    MeshCore,
    /// Meshtastic.
    Meshtastic,
}

impl Network {
    /// The setting's value; empty is MeshCore.
    pub fn parse(v: &str) -> Option<Network> {
        match v.trim() {
            "" | "meshcore" => Some(Network::MeshCore),
            "meshtastic" => Some(Network::Meshtastic),
            _ => None,
        }
    }

    /// Its own name.
    pub fn name(self) -> &'static str {
        match self {
            Network::MeshCore => "MeshCore",
            Network::Meshtastic => "Meshtastic",
        }
    }

    /// The usual radio settings in the USA and Canada: MeshCore's
    /// recommended preset; Meshtastic's LongFast on its default slot, 20.
    pub fn default_radio(self) -> &'static str {
        match self {
            Network::MeshCore => "910.525,62.5,7,5",
            Network::Meshtastic => "906.875,250,11,5",
        }
    }
}

/// The channel, on its network. `Debug` shows no key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Channel {
    /// On MeshCore.
    MeshCore(meshcore::Channel),
    /// On Meshtastic.
    Meshtastic(meshtastic::Channel),
}

impl Channel {
    fn from_settings(
        network: Network,
        name: &str,
        key: &str,
        radio: &Radio,
    ) -> Result<Channel, MeshProblem> {
        match network {
            Network::MeshCore => meshcore::Channel::from_settings(name, key)
                .map(Channel::MeshCore)
                .map_err(MeshProblem::MeshCore),
            Network::Meshtastic => {
                let (bw, sf, cr) = radio.modulation();
                meshtastic::Channel::from_settings(name, key, meshtastic::preset(bw, sf, cr))
                    .map(Channel::Meshtastic)
                    .map_err(MeshProblem::Meshtastic)
            }
        }
    }

    /// Its network.
    pub fn network(&self) -> Network {
        match self {
            Channel::MeshCore(_) => Network::MeshCore,
            Channel::Meshtastic(_) => Network::Meshtastic,
        }
    }

    /// The channel for a page anyone may read: a private one is not named.
    pub fn public_name(&self) -> String {
        let public = match self {
            Channel::MeshCore(c) if c.name() == meshcore::PUBLIC_NAME => {
                return "the public channel".into()
            }
            Channel::MeshCore(c) => c.name().starts_with('#').then(|| c.name()),
            Channel::Meshtastic(c) => c.is_public().then(|| c.name()),
        };
        public.unwrap_or("a private channel").into()
    }
}

/// Why the listener cannot run. Never holds a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeshProblem {
    /// Not a network this listens to.
    Network,
    /// A MeshCore channel or its key.
    MeshCore(meshcore::ChannelError),
    /// A Meshtastic channel or its key.
    Meshtastic(meshtastic::ChannelError),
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
            MeshProblem::Network => "mesh_network",
            MeshProblem::MeshCore(e) => {
                use meshcore::ChannelError::*;
                match e {
                    NoKey | BadKey | ZeroKey | KeyNotUsed => "mesh_key",
                    NoName | BadName => "mesh_channel",
                }
            }
            MeshProblem::Meshtastic(e) => {
                use meshtastic::ChannelError::*;
                match e {
                    NoKey | BadKey | KeyNotUsed => "mesh_key",
                    NoName | BadName | NoPreset => "mesh_channel",
                }
            }
            MeshProblem::RadioForm | MeshProblem::Radio(_) => "mesh_radio",
            MeshProblem::Tts(TtsError::BadVoice) => "tts_voice",
            MeshProblem::Tts(_) => "tts_key",
        }
    }
}

impl fmt::Display for MeshProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MeshProblem::Network => {
                f.write_str("the mesh network must be meshcore or meshtastic")
            }
            MeshProblem::MeshCore(e) => write!(f, "{e}"),
            MeshProblem::Meshtastic(e) => write!(f, "{e}"),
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
/// Empty is [`Network::default_radio`].
pub fn parse_radio(network: Network, v: &str) -> Result<Radio, MeshProblem> {
    let v = if v.trim().is_empty() {
        network.default_radio()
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
    let radio = Radio::new(
        scaled(mhz, 6).ok_or(MeshProblem::RadioForm)?,
        scaled(khz, 3).ok_or(MeshProblem::RadioForm)?,
        whole(sf)?,
        whole(cr)?,
    )
    .map_err(MeshProblem::Radio)?;
    Ok(match network {
        Network::MeshCore => radio,
        Network::Meshtastic => radio.with_sync_word(MESHTASTIC_SYNC),
    })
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
    network: Option<&str>,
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
    let network = Network::parse(network.unwrap_or("")).ok_or(MeshProblem::Network)?;
    let radio = parse_radio(network, radio.unwrap_or(""))?;
    Channel::from_settings(network, channel.unwrap_or(""), key, &radio)?;
    let tts = if tts_key_set { "0000000000000000" } else { "" };
    Tts::new(tts, voice.unwrap_or("")).map_err(MeshProblem::Tts)?;
    Ok(())
}

/// Checks one secret as it is entered: the key by the wider rule, since the
/// network may be changing too.
pub fn check_secret(name: &str, value: &str) -> Result<(), MeshProblem> {
    match name {
        "mesh_key" => meshtastic::Channel::from_settings("x", value, None)
            .map(|_| ())
            .map_err(MeshProblem::Meshtastic),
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
        let network = get(key::MESH_NETWORK)?;
        let (channel, secret, radio): (String, String, String) = (
            get(key::MESH_CHANNEL)?,
            get(key::MESH_KEY)?,
            get(key::MESH_RADIO)?,
        );
        let (tts_key, voice) = (get(key::TTS_KEY)?, get(key::TTS_VOICE)?);
        Ok((|| {
            let network = Network::parse(&network).ok_or(MeshProblem::Network)?;
            let radio = parse_radio(network, &radio)?;
            Ok(Some(MeshConfig {
                channel: Channel::from_settings(network, &channel, &secret, &radio)?,
                radio,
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
        assert_eq!(c.channel.public_name(), "#test");
        assert_eq!(c.channel.network(), Network::MeshCore);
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
        let mc = Network::MeshCore;
        let ok = |s| parse_radio(mc, s).unwrap();
        assert_eq!(ok(""), ok(mc.default_radio()));
        assert_eq!(ok(" 910.525 , 62.5, 7 ,5"), ok(mc.default_radio()));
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
            assert_eq!(parse_radio(mc, bad), Err(MeshProblem::RadioForm), "{bad}");
        }
        assert!(matches!(
            parse_radio(mc, "433,62.5,7,5"),
            Err(MeshProblem::Radio(_))
        ));
    }

    #[test]
    fn a_form_is_checked_without_its_secrets() {
        let c = |ch, k, r, t, v| check_visible(None, ch, k, r, t, v);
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

    #[test]
    fn meshtastic() {
        let base = [("mesh", "1"), ("mesh_net", "meshtastic"), ("tts_key", TTS)];
        let with = |more: &[(&'static str, &'static str)]| read(&[&base[..], more].concat());
        let c = with(&[("mesh_chan", "Public")]).unwrap().unwrap();
        assert_eq!(c.channel.public_name(), "LongFast");
        assert_eq!(c.radio.to_string(), "906.875 MHz, 250.00 kHz, SF11, CR 4/5");
        let c = with(&[
            ("mesh_chan", "club"),
            ("mesh_key", "izOH6cXN6mrJ5e26oRXNcg=="),
        ]);
        assert_eq!(
            c.unwrap().unwrap().channel.public_name(),
            "a private channel"
        );
        for (more, setting) in [
            (&[("mesh_chan", "club")][..], "mesh_key"),
            (&[("mesh_chan", "a name too long")], "mesh_channel"),
            (
                &[("mesh_chan", "Public"), ("mesh_radio", "906.875,125,9,5")],
                "mesh_channel",
            ),
            (
                &[("mesh_chan", "Public"), ("mesh_net", "lorawan")],
                "mesh_network",
            ),
        ] {
            assert_eq!(with(more).unwrap_err().setting(), setting);
        }
        let v = |net, ch| check_visible(Some(net), Some(ch), false, None, true, None);
        assert_eq!(v("meshtastic", "Public"), Ok(()));
        assert!(v("meshtastic", "#test").is_err() && v("meshcore", "#test").is_ok());
        assert!(check_secret("mesh_key", "AQ==").is_ok());
    }
}
