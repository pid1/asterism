//! A one-line text form of what the screen shows (a [`Status`] and the
//! last-heard leg), so a frame a device sent to its panel can be rendered
//! again on a host and the two compared by [`Framebuffer::checksum`].
//!
//! The device logs it next to each frame's checksum; `cargo run -p
//! asterism-plugin-display-status --example frame-checksum -- '<scene>'`
//! renders it and prints the checksum the device should have logged.
//!
//! Format, space-separated `key=value` fields (values contain no spaces):
//!
//! ```text
//! callsign=N0CALL node=123456 state=online reg=registered address=192.0.2.10 web=on legs=1998:T,1999:Rr heard=1999
//! ```
//!
//! `-` means none. `state` is `starting`, `not-provisioned`, `no-wifi`,
//! `bluetooth` (with `name=`, the advertised name), `saved` or `online`; `reg` is `registered`, `not-registered` or `no-network`; each
//! leg is `name:` then `T` (transceive) or `R` (monitor), then `r` if it is
//! talking and `t` if we are sending to it. `web` is `on` while the web UI
//! runs (the screen then shows its QR code); a line without it reads as
//! `off`.
//!
//! A pairing screen is written `state=passkey` without its digits, so it
//! cannot be rendered again from the line (and the device logs no
//! checksum for it: one would give the passkey away).
//!
//! [`Framebuffer::checksum`]: crate::Framebuffer::checksum

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::{Leg, Mode, Registration, State, Status};

fn opt(v: Option<&str>) -> &str {
    v.unwrap_or("-")
}

fn unopt(v: &str) -> Option<String> {
    (v != "-").then(|| v.to_string())
}

/// The scene as one line (see the module docs).
pub fn describe(status: &Status, last_heard: Option<&str>) -> String {
    let mut out = format!(
        "callsign={} node={}",
        opt(status.callsign.as_deref()),
        opt(status.node_number.as_deref())
    );
    match &status.state {
        State::Starting => out.push_str(" state=starting"),
        State::NotProvisioned => out.push_str(" state=not-provisioned"),
        State::NoWifi => out.push_str(" state=no-wifi"),
        State::Passkey(_) => out.push_str(" state=passkey"),
        State::Bluetooth { name } => out.push_str(&format!(" state=bluetooth name={name}")),
        State::Saved => out.push_str(" state=saved"),
        State::Online {
            registration,
            address,
            web_ui,
            legs,
        } => {
            let reg = match registration {
                Registration::Registered => "registered",
                Registration::NotRegistered => "not-registered",
                Registration::NoNetwork => "no-network",
            };
            let legs: Vec<String> = legs
                .iter()
                .map(|l| {
                    format!(
                        "{}:{}{}{}",
                        l.name,
                        match l.mode {
                            Mode::Transceive => "T",
                            Mode::Monitor => "R",
                        },
                        if l.rx_keyed { "r" } else { "" },
                        if l.tx_keyed { "t" } else { "" },
                    )
                })
                .collect();
            let legs = if legs.is_empty() {
                "-".to_string()
            } else {
                legs.join(",")
            };
            out.push_str(&format!(
                " state=online reg={reg} address={address} web={} legs={legs}",
                if *web_ui { "on" } else { "off" }
            ));
        }
    }
    out.push_str(&format!(" heard={}", opt(last_heard)));
    out
}

/// Parses [`describe`]'s output back into the status and last-heard leg.
pub fn parse(line: &str) -> Option<(Status, Option<String>)> {
    let field = |key: &str| {
        line.split_whitespace()
            .find_map(|f| f.strip_prefix(key)?.strip_prefix('='))
    };
    let state = match field("state")? {
        "starting" => State::Starting,
        "not-provisioned" => State::NotProvisioned,
        "no-wifi" => State::NoWifi,
        "saved" => State::Saved,
        "bluetooth" => State::Bluetooth {
            name: field("name")?.to_string(),
        },
        "online" => {
            let registration = match field("reg")? {
                "registered" => Registration::Registered,
                "not-registered" => Registration::NotRegistered,
                "no-network" => Registration::NoNetwork,
                _ => return None,
            };
            let mut legs = Vec::new();
            let list = field("legs")?;
            if list != "-" {
                for l in list.split(',') {
                    let (name, flags) = l.rsplit_once(':')?;
                    let mode = match flags.chars().next()? {
                        'T' => Mode::Transceive,
                        'R' => Mode::Monitor,
                        _ => return None,
                    };
                    legs.push(Leg {
                        name: name.to_string(),
                        mode,
                        rx_keyed: flags[1..].contains('r'),
                        tx_keyed: flags[1..].contains('t'),
                    });
                }
            }
            State::Online {
                registration,
                address: field("address")?.to_string(),
                web_ui: field("web") == Some("on"),
                legs,
            }
        }
        _ => return None,
    };
    Some((
        Status {
            callsign: unopt(field("callsign")?),
            node_number: unopt(field("node")?),
            state,
        },
        unopt(field("heard")?),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn round_trip() {
        let s = Status {
            callsign: Some("N0CALL".into()),
            node_number: Some("123456".into()),
            state: State::Online {
                registration: Registration::Registered,
                address: "192.0.2.10".into(),
                web_ui: true,
                legs: vec![
                    Leg {
                        name: "1998".into(),
                        mode: Mode::Transceive,
                        rx_keyed: false,
                        tx_keyed: true,
                    },
                    Leg {
                        name: "EXAMPLE-P".into(),
                        mode: Mode::Monitor,
                        rx_keyed: true,
                        tx_keyed: false,
                    },
                ],
            },
        };
        let line = describe(&s, Some("1998"));
        assert_eq!(
            line,
            "callsign=N0CALL node=123456 state=online reg=registered address=192.0.2.10 web=on legs=1998:Tt,EXAMPLE-P:Rr heard=1998"
        );
        assert_eq!(parse(&line), Some((s, Some("1998".into()))));
        for state in [
            State::Starting,
            State::NotProvisioned,
            State::NoWifi,
            State::Saved,
            State::Bluetooth {
                name: "Asterism-1A2B".into(),
            },
        ] {
            let s = Status {
                callsign: None,
                node_number: None,
                state,
            };
            let line = describe(&s, None);
            assert_eq!(parse(&line), Some((s, None)));
        }
        let idle = Status {
            callsign: None,
            node_number: Some("123456".into()),
            state: State::Online {
                registration: Registration::NoNetwork,
                address: "192.0.2.10".into(),
                web_ui: false,
                legs: vec![],
            },
        };
        assert_eq!(parse(&describe(&idle, None)), Some((idle, None)));
        let pairing = Status {
            callsign: None,
            node_number: None,
            state: State::Passkey(crate::Passkey::new(123_456)),
        };
        let line = describe(&pairing, None);
        assert_eq!(line, "callsign=- node=- state=passkey heard=-");
        assert_eq!(parse(&line), None);
        assert!(
            !alloc::format!("{pairing:?}").contains("123456"),
            "Debug must hide the passkey"
        );
        assert_eq!(parse("state=online"), None);
        assert_eq!(parse("nonsense"), None);
    }
}
