//! Representative screens, shared by the golden tests and the
//! `render-scenes` example. Example data only: node 123456, private nodes
//! 1996 to 1999, callsign N0CALL, documentation addresses.

use asterism_plugin_display_status::{
    Leg, Mode, Passkey, Registration, State, Status, StatusDisplay,
};

/// One scene: a file name, a caption and what to render.
#[allow(dead_code)] // the golden tests do not use the caption
pub struct Scene {
    pub name: &'static str,
    pub caption: &'static str,
    pub status: Status,
    pub last_heard: Option<String>,
}

fn leg(name: &str, mode: Mode, rx_keyed: bool) -> Leg {
    Leg {
        name: name.into(),
        mode,
        rx_keyed,
        tx_keyed: false,
    }
}

fn online(registration: Registration, legs: Vec<Leg>) -> Status {
    Status {
        callsign: Some("N0CALL".into()),
        node_number: Some("123456".into()),
        state: State::Online {
            registration,
            address: "192.0.2.10".into(),
            web_ui: true,
            legs,
        },
    }
}

/// Runs `statuses` through a [`StatusDisplay`] the way the firmware does,
/// and returns the last one with the last-heard leg it tracked.
fn after(statuses: Vec<Status>) -> (Status, Option<String>) {
    let mut d = StatusDisplay::new();
    let mut last = None;
    for (i, s) in statuses.into_iter().enumerate() {
        d.update(i as u64 * 1_000, &s);
        last = Some(s);
    }
    (last.unwrap(), d.last_heard().map(str::to_string))
}

pub fn all() -> Vec<Scene> {
    // In name order, as Leg::from_snapshot gives them.
    let three = vec![
        leg("1998", Mode::Monitor, false),
        leg("1999", Mode::Transceive, false),
        leg("N0CALL-P", Mode::Transceive, true),
    ];
    let (three_keyed, heard) = after(vec![online(Registration::Registered, three)]);

    let eight = vec![
        leg("1996", Mode::Monitor, false),
        leg("1997", Mode::Transceive, false),
        leg("1998", Mode::Monitor, false),
        leg("1999", Mode::Transceive, false),
        leg("N0CALL-M", Mode::Monitor, false),
        leg("N0CALL-P", Mode::Transceive, true),
        leg("example-client", Mode::Transceive, false),
        leg("example-client-2", Mode::Monitor, false),
    ];
    let (overflow, overflow_heard) =
        after(vec![online(Registration::Registered, eight.clone()), {
            let mut legs = eight;
            for l in &mut legs {
                l.rx_keyed = false;
            }
            online(Registration::Registered, legs)
        }]);

    let long = Status {
        callsign: Some("N0CALL-EXAMPLE-LONG".into()),
        node_number: Some("123456".into()),
        state: State::Online {
            registration: Registration::Registered,
            address: "192.0.2.10".into(),
            web_ui: true,
            legs: vec![
                leg("1999", Mode::Transceive, false),
                leg(
                    "N0CALL-WITH-A-VERY-LONG-CLIENT-NAME",
                    Mode::Transceive,
                    true,
                ),
            ],
        },
    };
    let (long, long_heard) = after(vec![long]);

    vec![
        Scene {
            name: "idle-registered",
            caption: "Registered, no links",
            status: online(Registration::Registered, vec![]),
            last_heard: None,
        },
        Scene {
            name: "one-link",
            caption: "One node link, transceive",
            status: online(
                Registration::Registered,
                vec![leg("1999", Mode::Transceive, false)],
            ),
            last_heard: None,
        },
        Scene {
            name: "three-legs",
            caption: "A transceive link, a monitor link and a client; the client is talking",
            status: three_keyed,
            last_heard: heard,
        },
        Scene {
            name: "overflow",
            caption: "Eight legs: five shown, the rest counted",
            status: overflow,
            last_heard: overflow_heard,
        },
        Scene {
            name: "long-names",
            caption: "Names too long for their space end in an ellipsis",
            status: long,
            last_heard: long_heard,
        },
        Scene {
            name: "not-registered",
            caption: "On the network but not registered",
            status: online(Registration::NotRegistered, vec![]),
            last_heard: None,
        },
        Scene {
            name: "no-network",
            caption: "Wi-Fi up, registration server unreachable",
            status: online(Registration::NoNetwork, vec![]),
            last_heard: None,
        },
        Scene {
            name: "no-wifi",
            caption: "Wi-Fi lost",
            status: Status {
                callsign: Some("N0CALL".into()),
                node_number: Some("123456".into()),
                state: State::NoWifi,
            },
            last_heard: None,
        },
        Scene {
            name: "starting",
            caption: "Booting, joining Wi-Fi",
            status: Status {
                callsign: Some("N0CALL".into()),
                node_number: Some("123456".into()),
                state: State::Starting,
            },
            last_heard: None,
        },
        Scene {
            name: "not-provisioned",
            caption: "Settings missing or invalid (nothing provisioned yet)",
            status: Status {
                callsign: None,
                node_number: None,
                state: State::NotProvisioned,
            },
            last_heard: None,
        },
        Scene {
            name: "passkey",
            caption: "Bluetooth pairing: the passkey to type into the setup page or client",
            status: Status {
                callsign: Some("N0CALL".into()),
                node_number: Some("123456".into()),
                state: State::Passkey(Passkey::new(482_915)),
            },
            last_heard: None,
        },
        Scene {
            name: "bluetooth-setup",
            caption: "A Bluetooth setup window is open: the name to look for",
            status: Status {
                callsign: Some("N0CALL".into()),
                node_number: Some("123456".into()),
                state: State::Bluetooth {
                    name: "Asterism-1A2B".into(),
                },
            },
            last_heard: None,
        },
        Scene {
            name: "settings-saved",
            caption: "Settings sent over Bluetooth are saved; the board restarts",
            status: Status {
                callsign: Some("N0CALL".into()),
                node_number: Some("123456".into()),
                state: State::Saved,
            },
            last_heard: None,
        },
        Scene {
            name: "no-callsign",
            caption: "No callsign configured, long address",
            status: Status {
                callsign: None,
                node_number: Some("123456".into()),
                state: State::Online {
                    registration: Registration::NotRegistered,
                    address: "198.51.100.255".into(),
                    web_ui: true,
                    legs: vec![leg("1999", Mode::Monitor, false)],
                },
            },
            last_heard: None,
        },
    ]
}
