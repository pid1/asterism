//! A fake onboarding peripheral for testing clients without a board or a
//! radio: the real state machine, driven by lines on stdin, one answer
//! line on stdout per command. Used by the Python reference client's tests
//! (`firmware/tools/ble_onboard.py --fake`) and the setup page's test
//! harness (`firmware/tools/ble_fake_peripheral.py`).
//!
//! ```text
//! connect                  -> ok            (a client connects and pairs)
//! read info|status         -> ok <hex>
//! write setting|control <hex> -> ok | err <ATT error, hex>
//! press short|long         -> ok
//! disconnect               -> ok
//! stored                   -> ok <key names stored, comma-separated>
//! admin_record             -> ok <the stored admin password record> | ok none
//! ```
//!
//! `--button` makes it a board without a display (pairing by button
//! press); the default shows a passkey (taken as typed correctly). An
//! apply succeeds at once and the fake "restarts" into a configured board
//! with a 5-minute window, Wi-Fi joined and registered (documentation
//! addresses).

use std::io::{BufRead, Write as _};
use std::net::{IpAddr, Ipv4Addr};

use asterism_ble_onboard::machine::{Action, BootFacts, Onboarding, Passkey};
use asterism_ble_onboard::staging::Write;
use asterism_ble_onboard::wire::{NodeFacts, Registration, Wifi};
use asterism_ble_onboard::{BoardCaps, Pairing, Policy, Settings};

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

struct Fake {
    m: Onboarding,
    policy: Policy,
    stored: Settings,
    /// The web UI admin password's record, kept apart as on the board.
    admin_record: Option<String>,
    conn: u16,
    now: u64,
    node: NodeFacts,
}

impl Fake {
    fn boot(policy: Policy, stored: Settings, facts: BootFacts) -> Onboarding {
        let mut m = Onboarding::new(policy);
        m.set_stored(stored);
        m.boot(0, facts);
        m.take_actions();
        m
    }

    fn run_actions(&mut self) {
        // Until none are left: a commit queues the restart.
        loop {
            let actions = self.m.take_actions();
            if actions.is_empty() {
                return;
            }
            self.run(actions);
        }
    }

    fn run(&mut self, actions: Vec<Action>) {
        for a in actions {
            match a {
                Action::Commit(plan) => {
                    for w in &plan.writes {
                        let key = asterism_ble_onboard::field::KEYS
                            .iter()
                            .find(|k| k.nvs == w.key())
                            .map(|k| k.name)
                            .unwrap_or_default();
                        match w {
                            Write::Str(_, v) => self.stored.set(key, v.clone()),
                            Write::U16(_, v) => self.stored.set(key, v.to_string()),
                            Write::U8(_, v) => self.stored.set(key, v.to_string()),
                            Write::Remove(_) => self.stored.remove(key),
                            // As the board does: only the web UI's salted
                            // record is kept (a fixed salt here).
                            Write::AdminPassword(v) => {
                                self.admin_record = asterism_ble_onboard::staging::admin_record(
                                    v,
                                    [7; 16],
                                    &asterism_plugin_webui::password::SoftKdf,
                                )
                                .ok()
                            }
                        }
                    }
                    self.m.commit_done(self.now, true);
                }
                Action::Restart => {
                    self.m = Fake::boot(
                        self.policy,
                        self.stored.clone(),
                        BootFacts {
                            provisioned: true,
                            boot_window: false,
                            after_apply: true,
                        },
                    );
                    self.node = NodeFacts {
                        wifi: Wifi::Connected(Ipv4Addr::new(192, 0, 2, 10)),
                        registration: Registration::Registered {
                            address: IpAddr::V4(Ipv4Addr::new(198, 51, 100, 7)),
                            port: Some(4569),
                        },
                    };
                }
                _ => {}
            }
        }
    }

    fn command(&mut self, line: &str) -> String {
        // Time passes between commands (more than the delay before an
        // accepted apply is written), so the write and the restart after an
        // apply happen before the client's next command, as on a board,
        // where Bluetooth goes off for them.
        self.now += 2_100;
        self.m.tick(self.now);
        self.run_actions();
        let parts: Vec<&str> = line.split_whitespace().collect();
        let out = match parts.as_slice() {
            ["connect"] => {
                self.conn += 1;
                self.m.connected(self.conn);
                let auth = self.policy.pairing == Pairing::Passkey;
                if auth {
                    self.m.passkey(self.conn, Passkey::from_random(123_456));
                }
                self.m.security_changed(self.conn, true, auth);
                "ok".to_string()
            }
            ["disconnect"] => {
                self.m.disconnected(self.conn);
                "ok".to_string()
            }
            ["press", "short"] => {
                self.m.short_press(self.now);
                "ok".to_string()
            }
            ["press", "long"] => {
                self.m.long_press(self.now);
                "ok".to_string()
            }
            ["read", "info"] => format!("ok {}", hex(&self.m.info("0.1.0", "fake board"))),
            ["read", "status"] => format!(
                "ok {}",
                hex(&self.m.status(self.conn, self.now, &self.node))
            ),
            ["write", which, data] => match unhex(data) {
                None => "err 0e".to_string(),
                Some(d) => {
                    let r = match *which {
                        "setting" => self.m.write_setting(self.conn, &d),
                        "control" => self.m.control(self.conn, &d),
                        _ => Err(0x0e),
                    };
                    match r {
                        Ok(()) => "ok".to_string(),
                        Err(e) => format!("err {e:02x}"),
                    }
                }
            },
            ["stored"] => format!(
                "ok {}",
                self.stored
                    .iter()
                    .map(|(k, _)| k)
                    .chain(self.admin_record.as_ref().map(|_| "webui_admin"))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            ["admin_record"] => format!("ok {}", self.admin_record.as_deref().unwrap_or("none")),
            _ => "err 0e".to_string(),
        };
        self.run_actions();
        self.m.tick(self.now);
        self.run_actions();
        out
    }
}

fn main() {
    let button = std::env::args().any(|a| a == "--button");
    let policy = Policy {
        pairing: if button {
            Pairing::Button
        } else {
            Pairing::Passkey
        },
        has_button: true,
        caps: BoardCaps {
            gpio_settings: true,
        },
    };
    let mut fake = Fake {
        m: Fake::boot(policy, Settings::new(), BootFacts::default()),
        policy,
        stored: Settings::new(),
        admin_record: None,
        conn: 0,
        now: 0,
        node: NodeFacts {
            wifi: Wifi::NotConfigured,
            registration: Registration::Off,
        },
    };
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let _ = writeln!(stdout, "{}", fake.command(line.trim()));
        let _ = stdout.flush();
    }
}
