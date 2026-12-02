//! `[announce]`: audio announcements (`*70` status, link changes).
//!
//! On by default when `asterism-host` is built with the `announce` feature
//! (the default): `asterism-plugin-announce` speaks from a phrase bank file
//! if `phrase_bank` names one that checks out, and uses tones and CW
//! otherwise. See docs/configuration.md.

use std::path::PathBuf;

use asterism_core::announce::{AnnounceConfig, Audience};
use asterism_core::{Auth, Node};
use serde::Deserialize;

/// Who hears announcements (`audience`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AudienceSetting {
    /// The commanding leg, and clients on this node for link changes
    /// (default). Linked nodes hear nothing.
    #[default]
    Local,
    /// Every transceive leg, node links included (as ASL3).
    All,
}

impl From<AudienceSetting> for Audience {
    fn from(a: AudienceSetting) -> Audience {
        match a {
            AudienceSetting::Local => Audience::Local,
            AudienceSetting::All => Audience::All,
        }
    }
}

/// `[announce]` settings.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AnnounceSettings {
    /// Announcements on (default true).
    #[serde(default = "crate::default_true")]
    pub enabled: bool,
    /// `"local"` (default) or `"all"`.
    #[serde(default)]
    pub audience: AudienceSetting,
    /// A phrase bank file (`phrasebank build`). Unset, missing or invalid:
    /// tones and CW.
    #[serde(default)]
    pub phrase_bank: Option<PathBuf>,
}

impl Default for AnnounceSettings {
    fn default() -> Self {
        AnnounceSettings {
            enabled: true,
            audience: AudienceSetting::Local,
            phrase_bank: None,
        }
    }
}

impl AnnounceSettings {
    /// The core's settings for these.
    pub fn core_config(&self) -> AnnounceConfig {
        AnnounceConfig {
            audience: self.audience.into(),
            ..AnnounceConfig::default()
        }
    }
}

/// Turns announcements on in `node` as `s` says. Never fails: a phrase bank
/// that cannot be read or does not check out is logged and replaced by
/// tones and CW.
#[cfg(feature = "announce")]
pub fn install<A: Auth>(node: &mut Node<A>, s: &AnnounceSettings, log: bool) {
    use asterism_plugin_announce::{AnnounceVoice, PhraseBank};
    if !s.enabled {
        if log {
            eprintln!("asterism-host: announcements off");
        }
        return;
    }
    let bank = s.phrase_bank.as_ref().and_then(|p| {
        let checked = std::fs::read(p)
            .map_err(|e| e.to_string())
            .and_then(|b| PhraseBank::parse(b).map_err(|e| e.to_string()));
        match checked {
            Ok(b) => Some(b),
            Err(e) => {
                if log {
                    eprintln!(
                        "asterism-host: phrase bank {}: {e}; using tones and CW",
                        p.display()
                    );
                }
                None
            }
        }
    });
    if log {
        let sound = match &bank {
            Some(b) => format!(
                "phrase bank with {} clips, tones and CW as fallback",
                b.len()
            ),
            None => "tones and CW (no phrase bank)".into(),
        };
        eprintln!(
            "asterism-host: announcements on, audience {}, {sound}",
            Audience::from(s.audience).as_str()
        );
    }
    node.set_announcer(s.core_config(), Box::new(AnnounceVoice::new(bank)));
}

/// Without the `announce` feature there is nothing to install.
#[cfg(not(feature = "announce"))]
pub fn install<A: Auth>(_node: &mut Node<A>, s: &AnnounceSettings, log: bool) {
    if s.enabled && log {
        eprintln!("asterism-host: announcements not built in (feature `announce` off)");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HostConfig;

    #[test]
    fn settings() {
        let cfg = HostConfig::from_toml("node = 1").unwrap();
        assert_eq!(cfg.announce, AnnounceSettings::default());
        assert!(cfg.announce.enabled);
        let cfg = HostConfig::from_toml(
            "node = 1\n[announce]\nenabled = false\naudience = \"all\"\nphrase_bank = \"x.bin\"",
        )
        .unwrap();
        assert!(!cfg.announce.enabled);
        assert_eq!(cfg.announce.core_config().audience, Audience::All);
        assert_eq!(cfg.announce.phrase_bank, Some(PathBuf::from("x.bin")));
        assert!(HostConfig::from_toml("node = 1\n[announce]\naudience = \"everyone\"").is_err());
        assert!(HostConfig::from_toml("node = 1\n[announce]\nvolume = 3").is_err());
    }
}
