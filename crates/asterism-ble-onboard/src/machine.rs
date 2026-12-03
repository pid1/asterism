//! The onboarding window and pairing state machine.
//!
//! Window (the maintainer's design, issue #12):
//!
//! - a board with no usable settings opens a window at boot that stays
//!   open until it is set up;
//! - a configured board opens one only after a long button press, for
//!   [`WINDOW_MS`];
//! - with `ble_boot_window` set, a configured board also opens one for
//!   [`WINDOW_MS`] after every power-on (for boards without a usable
//!   button);
//! - after an apply the board restarts and opens one for [`WINDOW_MS`], so
//!   the client can reconnect and read the Wi-Fi and registration results;
//! - outside a window Bluetooth is off ([`Action::StopBle`]).
//!
//! Pairing is LE Secure Connections without bonding, one connection:
//!
//! - [`Pairing::Passkey`] (a board with a display): the board shows a
//!   fresh 6-digit passkey for every pairing, the user types it into the
//!   client; only that authenticated link may write;
//! - [`Pairing::Button`] (no display): pairing is Just Works, which an
//!   attacker in radio range could also complete, so a link may write only
//!   once a physical press admitted it: a long press that opened the
//!   window, or a short press during it. One press admits one client; when
//!   it disconnects the next needs another press. On a board without a
//!   button, the power-on that opened the window counts as the press.
//!
//! After [`MAX_PAIRING_FAILURES`] failed pairings the window closes.
//!
//! The machine does no I/O and keeps no secrets in a printable form: it
//! returns [`Action`]s for the platform to carry out (start or stop
//! Bluetooth, show the passkey, write the plan to flash, restart).

use alloc::format;
use alloc::string::ToString;
use alloc::vec::Vec;
use core::fmt;

use crate::field::{BoardCaps, Field, Settings, FIELDS};
use crate::staging::{Plan, Staging};
use crate::validate::{Code, Problem};
use crate::wire::{
    self, field_ids, info_tag, parse_command, parse_setting, status_tag, Command, NodeFacts,
    Session, Tlv,
};
use crate::PROFILE_VERSION;

/// How long a window lasts, except on a board that is not provisioned.
pub const WINDOW_MS: u64 = 5 * 60 * 1000;
/// From a successful apply to the restart, so the client can read
/// "applied".
pub const RESTART_DELAY_MS: u64 = 2_000;
/// Failed pairings in one window before it closes.
pub const MAX_PAIRING_FAILURES: u32 = 5;

/// How this board pairs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pairing {
    /// It has a display: passkey entry.
    Passkey,
    /// No display: Just Works, gated by a button press.
    Button,
}

/// What the board offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// Pairing method.
    pub pairing: Pairing,
    /// It has a button the firmware reads.
    pub has_button: bool,
    /// Board-specific settings it takes.
    pub caps: BoardCaps,
}

/// What the platform knows at boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BootFacts {
    /// The stored configuration passed the firmware's check.
    pub provisioned: bool,
    /// `ble_boot_window` is set.
    pub boot_window: bool,
    /// The last restart followed an apply.
    pub after_apply: bool,
}

/// Why the window is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// No usable settings: open until set up.
    NotProvisioned,
    /// A long button press.
    LongPress,
    /// `ble_boot_window` after power-on.
    PowerOn,
    /// The restart after an apply.
    AfterApply,
}

/// A 6-digit passkey. `Debug` does not show it; only the display may.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Passkey(u32);

impl Passkey {
    /// From 32 random bits (reduced to 0 to 999999; the bias, under one
    /// part in 4000, does not matter for a one-use passkey).
    pub fn from_random(bits: u32) -> Passkey {
        Passkey(bits % 1_000_000)
    }

    /// The value to hand to the Bluetooth stack.
    pub fn value(self) -> u32 {
        self.0
    }

    /// The six digits, most significant first.
    pub fn digits(self) -> [u8; 6] {
        let mut out = [0u8; 6];
        let mut v = self.0;
        for d in out.iter_mut().rev() {
            *d = (v % 10) as u8;
            v /= 10;
        }
        out
    }
}

impl fmt::Debug for Passkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Passkey(******)")
    }
}

/// What the platform must do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Initialise Bluetooth and advertise.
    StartBle,
    /// Disconnect, stop and de-initialise Bluetooth, freeing its memory.
    StopBle,
    /// Advertise again (after a disconnect, while the window is open).
    Advertise,
    /// End this connection.
    Disconnect(u16),
    /// Show the passkey on the display (passkey boards only).
    ShowPasskey(Passkey),
    /// Take the passkey off the display.
    HidePasskey,
    /// Write the plan to flash, then call [`Onboarding::commit_done`].
    Commit(Plan),
    /// Status changed: notify the client if it subscribed.
    Notify,
    /// Restart the board (after an apply).
    Restart,
}

/// What a connection may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Not encrypted: nothing beyond Info.
    None,
    /// Encrypted but not allowed to change settings: Status shows the
    /// session state only.
    Limited,
    /// May write settings and read the full Status.
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Window {
    Closed,
    Open {
        reason: Reason,
        /// `None`: until set up.
        closes_at: Option<u64>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Admission {
    /// A press is needed.
    Waiting,
    /// The next client to pair is admitted.
    Armed,
    /// This connection is admitted.
    Admitted(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Conn {
    id: u16,
    encrypted: bool,
    authenticated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    /// Apply accepted and validated; the plan is written after
    /// [`RESTART_DELAY_MS`] (counted from the first tick), once Bluetooth
    /// is off.
    Accepted {
        commit_at: Option<u64>,
    },
    /// Bluetooth stopped, the plan being written.
    Committing,
}

/// The onboarding state of one board.
#[derive(Debug)]
pub struct Onboarding {
    policy: Policy,
    window: Window,
    admission: Admission,
    conn: Option<Conn>,
    staging: Staging,
    stored: Settings,
    phase: Phase,
    /// The plan of an accepted apply, until it is handed out to write.
    pending: Option<Plan>,
    error: Option<Problem>,
    passkey_shown: bool,
    pairing_failures: u32,
    provisioned: bool,
    actions: Vec<Action>,
}

impl Onboarding {
    /// A board with this policy, window closed.
    pub fn new(policy: Policy) -> Self {
        Onboarding {
            policy,
            window: Window::Closed,
            admission: Admission::Waiting,
            conn: None,
            staging: Staging::new(),
            stored: Settings::new(),
            phase: Phase::Idle,
            pending: None,
            error: None,
            passkey_shown: false,
            pairing_failures: 0,
            provisioned: false,
            actions: Vec::new(),
        }
    }

    /// The actions decided since the last call, in order.
    pub fn take_actions(&mut self) -> Vec<Action> {
        core::mem::take(&mut self.actions)
    }

    /// The stored configuration, read by the platform whenever a window
    /// opens: the base that staged settings are merged into.
    pub fn set_stored(&mut self, stored: Settings) {
        self.stored = stored;
    }

    /// Whether a window is open.
    pub fn is_open(&self) -> bool {
        matches!(self.window, Window::Open { .. })
    }

    /// Why the window is open.
    pub fn reason(&self) -> Option<Reason> {
        match self.window {
            Window::Open { reason, .. } => Some(reason),
            Window::Closed => None,
        }
    }

    /// Seconds until the window closes; `None` if it is closed or open
    /// until set up.
    pub fn seconds_left(&self, now: u64) -> Option<u64> {
        match self.window {
            Window::Open {
                closes_at: Some(t), ..
            } => Some(t.saturating_sub(now).div_ceil(1000)),
            _ => None,
        }
    }

    fn admission_needs_press(&self) -> Admission {
        if self.policy.has_button {
            Admission::Waiting
        } else {
            Admission::Armed
        }
    }

    fn open(&mut self, reason: Reason, closes_at: Option<u64>, admission: Admission) {
        let was_open = self.is_open();
        self.window = Window::Open { reason, closes_at };
        self.admission = admission;
        self.pairing_failures = 0;
        if !was_open {
            self.actions.push(Action::StartBle);
        }
    }

    fn close(&mut self) {
        if !self.is_open() {
            return;
        }
        self.window = Window::Closed;
        self.conn = None;
        self.staging.clear();
        self.error = None;
        self.admission = Admission::Waiting;
        self.hide_passkey();
        self.actions.push(Action::StopBle);
    }

    fn hide_passkey(&mut self) {
        if self.passkey_shown {
            self.passkey_shown = false;
            self.actions.push(Action::HidePasskey);
        }
    }

    /// At boot: opens a window if the board is not provisioned, if the
    /// last restart followed an apply, or if `ble_boot_window` is set.
    pub fn boot(&mut self, now: u64, facts: BootFacts) {
        self.provisioned = facts.provisioned;
        let after_press = self.admission_needs_press();
        if !facts.provisioned {
            self.open(Reason::NotProvisioned, None, after_press);
        } else if facts.after_apply {
            self.open(Reason::AfterApply, Some(now + WINDOW_MS), after_press);
        } else if facts.boot_window {
            self.open(Reason::PowerOn, Some(now + WINDOW_MS), after_press);
        }
    }

    /// A long press: opens a window (or restarts its clock) and admits the
    /// next client to pair.
    pub fn long_press(&mut self, now: u64) {
        let closes_at = match self.window {
            Window::Open {
                closes_at: None, ..
            } => None,
            _ => Some(now + WINDOW_MS),
        };
        let reason = match self.window {
            Window::Open {
                reason: Reason::NotProvisioned,
                ..
            } => Reason::NotProvisioned,
            _ => Reason::LongPress,
        };
        let admission = match self.conn {
            Some(c) if c.encrypted => Admission::Admitted(c.id),
            _ => Admission::Armed,
        };
        self.open(reason, closes_at, admission);
        self.actions.push(Action::Notify);
    }

    /// A long press, given whether the node is idle (no call, link or call
    /// setup up). A new window opens only on an idle node: Bluetooth's
    /// memory and radio time must not come out of a call. A press while a
    /// window is already open acts as usual (that window was opened on an
    /// idle node, and new calls are refused while it is open). Returns
    /// false, doing nothing, for a press that would open a window on a
    /// busy node.
    pub fn long_press_if_idle(&mut self, now: u64, node_idle: bool) -> bool {
        if !self.is_open() && !node_idle {
            return false;
        }
        self.long_press(now);
        true
    }

    /// A short press during a window: admits the client that is connected
    /// and paired, or else the next one to pair.
    pub fn short_press(&mut self, _now: u64) {
        if !self.is_open() || matches!(self.admission, Admission::Admitted(_)) {
            return;
        }
        self.admission = match self.conn {
            Some(c) if c.encrypted => Admission::Admitted(c.id),
            _ => Admission::Armed,
        };
        self.actions.push(Action::Notify);
    }

    /// Time passes: closes an expired window; after an accepted apply,
    /// stops Bluetooth and hands out the plan to write.
    pub fn tick(&mut self, now: u64) {
        if let Phase::Accepted { commit_at } = self.phase {
            match commit_at {
                None => {
                    self.phase = Phase::Accepted {
                        commit_at: Some(now + RESTART_DELAY_MS),
                    }
                }
                Some(t) if now >= t => {
                    self.phase = Phase::Committing;
                    self.conn = None;
                    self.hide_passkey();
                    // Bluetooth off first: its memory is free again before
                    // anything is written (internal RAM peak).
                    self.actions.push(Action::StopBle);
                    if let Some(plan) = self.pending.take() {
                        self.actions.push(Action::Commit(plan));
                    }
                }
                Some(_) => {}
            }
            return;
        }
        if self.phase != Phase::Idle {
            return;
        }
        if let Window::Open {
            closes_at: Some(t), ..
        } = self.window
        {
            if now >= t {
                self.close();
            }
        }
    }

    /// A client connected.
    pub fn connected(&mut self, conn: u16) {
        if !self.is_open() {
            self.actions.push(Action::Disconnect(conn));
            return;
        }
        // One connection at a time: a new one means the old one is gone,
        // even if its disconnect was never reported.
        if let Some(old) = self.conn {
            if self.admission == Admission::Admitted(old.id) {
                self.admission = Admission::Waiting;
            }
            self.hide_passkey();
        }
        self.conn = Some(Conn {
            id: conn,
            encrypted: false,
            authenticated: false,
        });
        self.staging.clear();
        // A failed write to flash is news for whoever connects next.
        if !matches!(&self.error, Some(e) if e.code == Code::StorageFailed) {
            self.error = None;
        }
    }

    /// The client disconnected. Anything staged is dropped.
    pub fn disconnected(&mut self, conn: u16) {
        if self.conn.map(|c| c.id) != Some(conn) {
            return;
        }
        self.conn = None;
        self.hide_passkey();
        if self.phase == Phase::Idle {
            self.staging.clear();
            self.error = None;
        }
        if self.admission == Admission::Admitted(conn) {
            self.admission = Admission::Waiting;
        }
        if self.is_open() && self.phase == Phase::Idle {
            self.actions.push(Action::Advertise);
        }
    }

    /// The stack asks for a passkey to display (passkey boards).
    pub fn passkey(&mut self, conn: u16, passkey: Passkey) {
        if self.conn.map(|c| c.id) == Some(conn) && self.policy.pairing == Pairing::Passkey {
            self.passkey_shown = true;
            self.actions.push(Action::ShowPasskey(passkey));
        }
    }

    /// Encryption came up (or pairing failed: `encrypted` false).
    pub fn security_changed(&mut self, conn: u16, encrypted: bool, authenticated: bool) {
        let Some(c) = self.conn.as_mut().filter(|c| c.id == conn) else {
            return;
        };
        c.encrypted = encrypted;
        c.authenticated = authenticated;
        self.hide_passkey();
        if !encrypted {
            self.pairing_failures += 1;
            if self.pairing_failures >= MAX_PAIRING_FAILURES {
                self.close();
            }
            return;
        }
        if self.admission == Admission::Armed {
            self.admission = Admission::Admitted(conn);
        }
        self.actions.push(Action::Notify);
    }

    /// What `conn` may do.
    pub fn access(&self, conn: u16) -> Access {
        let Some(c) = self.conn.filter(|c| c.id == conn) else {
            return Access::None;
        };
        if !c.encrypted {
            return Access::None;
        }
        let full = match self.policy.pairing {
            Pairing::Passkey => c.authenticated,
            Pairing::Button => self.admission == Admission::Admitted(conn),
        };
        if full {
            Access::Full
        } else {
            Access::Limited
        }
    }

    fn refuse(&mut self, p: Problem) -> u8 {
        let code = wire::att_error(p.code);
        self.error = Some(p);
        self.actions.push(Action::Notify);
        code
    }

    fn may_write(&mut self, conn: u16) -> Result<(), u8> {
        match self.access(conn) {
            Access::None => Err(INSUFFICIENT_AUTHENTICATION),
            Access::Limited => Err(self.refuse(Problem::general(
                Code::NotAdmitted,
                match self.policy.pairing {
                    Pairing::Button => "press the button on the board to allow this connection",
                    Pairing::Passkey => "pair with the passkey shown on the board",
                },
            ))),
            Access::Full if self.phase != Phase::Idle => Err(self.refuse(Problem::general(
                Code::Busy,
                "settings were applied; the board is restarting",
            ))),
            Access::Full => Ok(()),
        }
    }

    /// A Setting write. `Err` is the ATT error to return.
    pub fn write_setting(&mut self, conn: u16, data: &[u8]) -> Result<(), u8> {
        self.may_write(conn)?;
        let w = parse_setting(data).map_err(|p| self.refuse(p))?;
        self.staging
            .write(w, self.policy.caps)
            .map_err(|p| self.refuse(p))?;
        self.error = None;
        self.actions.push(Action::Notify);
        Ok(())
    }

    /// A Control write. `Err` is the ATT error to return.
    pub fn control(&mut self, conn: u16, data: &[u8]) -> Result<(), u8> {
        self.may_write(conn)?;
        match parse_command(data).map_err(|p| self.refuse(p))? {
            Command::Apply => {
                let plan = self
                    .staging
                    .plan(&self.stored)
                    .map_err(|p| self.refuse(p))?;
                self.error = None;
                self.phase = Phase::Accepted { commit_at: None };
                self.pending = Some(plan);
                self.actions.push(Action::Notify);
            }
            Command::Discard => {
                self.staging.clear();
                self.error = None;
                self.actions.push(Action::Notify);
            }
            Command::Close => {
                if self.provisioned {
                    self.close();
                } else {
                    self.actions.push(Action::Disconnect(conn));
                }
            }
        }
        Ok(())
    }

    /// The platform finished writing the plan (with Bluetooth off). On
    /// success the board restarts. On failure Bluetooth comes back for the
    /// rest of the window, with the error in Status for the client that
    /// reconnects (its staged settings are gone with its connection).
    pub fn commit_done(&mut self, now: u64, ok: bool) {
        if self.phase != Phase::Committing {
            return;
        }
        self.staging.clear();
        if ok {
            self.actions.push(Action::Restart);
            return;
        }
        self.phase = Phase::Idle;
        self.error = Some(Problem::general(
            Code::StorageFailed,
            "writing the settings to flash failed; nothing was applied; try again",
        ));
        self.admission = self.admission_needs_press();
        match self.window {
            Window::Open {
                closes_at: Some(t), ..
            } if now >= t => {
                // Out of time: the window ends here (Bluetooth is off).
                self.window = Window::Closed;
            }
            Window::Open { .. } => self.actions.push(Action::StartBle),
            Window::Closed => {}
        }
    }

    /// The Info characteristic.
    pub fn info(&self, firmware: &str, board: &str) -> Vec<u8> {
        let mut t = Tlv::new();
        t.put_u8(info_tag::PROFILE_VERSION, PROFILE_VERSION)
            .put(info_tag::FIRMWARE, firmware.as_bytes())
            .put(info_tag::BOARD, board.as_bytes())
            .put_u8(
                info_tag::PAIRING,
                match self.policy.pairing {
                    Pairing::Passkey => 1,
                    Pairing::Button => 2,
                },
            )
            .put_u8(info_tag::PROVISIONED, u8::from(self.provisioned))
            .put(
                info_tag::FIELDS,
                &field_ids(
                    FIELDS
                        .iter()
                        .copied()
                        .filter(|f| f.supported(self.policy.caps)),
                ),
            );
        t.into_bytes()
    }

    /// The Status characteristic as `conn` may see it.
    pub fn status(&self, conn: u16, now: u64, node: &NodeFacts) -> Vec<u8> {
        let access = self.access(conn);
        let mut t = Tlv::new();
        if access == Access::None {
            return t.into_bytes();
        }
        let session = match (access, self.phase) {
            (_, Phase::Accepted { .. }) => Session::Applied,
            (_, Phase::Committing) => Session::Applying,
            (Access::Full, Phase::Idle) => Session::Ready,
            _ => Session::WaitingForButton,
        };
        t.put_u8(status_tag::SESSION, session as u8);
        if let Some(p) = &self.error {
            let field = p
                .key
                .and_then(|k| FIELDS.iter().find(|f| f.name() == k))
                .map_or(0, |f| f.id());
            t.put(status_tag::ERROR, &[p.code as u8, field]);
            t.put(status_tag::ERROR_TEXT, p.message.as_bytes());
        }
        let window = match self.seconds_left(now) {
            Some(s) => s.min(0xfffe) as u16,
            None => 0xffff,
        };
        t.put_u16(status_tag::WINDOW, window);
        if access == Access::Full {
            t.put(status_tag::STAGED, &field_ids(self.staging.fields()));
            t.put(status_tag::CONFIGURED, &field_ids(self.stored.fields()));
            wire::put_node(&mut t, node);
        }
        t.into_bytes()
    }

    /// A one-line summary for the log: no values, no passkey.
    pub fn describe(&self) -> alloc::string::String {
        let window = match self.window {
            Window::Closed => "closed".to_string(),
            Window::Open {
                reason,
                closes_at: None,
            } => format!("open ({reason:?}, until set up)"),
            Window::Open { reason, .. } => format!("open ({reason:?})"),
        };
        format!(
            "window {window}, client {}, staged {:?}",
            match self.conn {
                None => "none",
                Some(c) if !c.encrypted => "connected",
                Some(_) => match self.access(self.conn.map_or(0, |c| c.id)) {
                    Access::Full => "paired, admitted",
                    _ => "paired, not admitted",
                },
            },
            self.staging
        )
    }

    /// The fields staged now (for tests and logs).
    pub fn staged(&self) -> Vec<Field> {
        self.staging.fields().collect()
    }
}

/// ATT error 0x05, Insufficient Authentication: makes a client pair.
pub const INSUFFICIENT_AUTHENTICATION: u8 = 0x05;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{records, Registration, Wifi};
    use alloc::vec;
    use core::net::Ipv4Addr;

    const PASSKEY_BOARD: Policy = Policy {
        pairing: Pairing::Passkey,
        has_button: true,
        caps: BoardCaps {
            gpio_settings: false,
        },
    };
    const BUTTON_BOARD: Policy = Policy {
        pairing: Pairing::Button,
        has_button: true,
        caps: BoardCaps {
            gpio_settings: false,
        },
    };
    const BUTTONLESS: Policy = Policy {
        pairing: Pairing::Button,
        has_button: false,
        caps: BoardCaps {
            gpio_settings: true,
        },
    };

    const NODE: NodeFacts = NodeFacts {
        wifi: Wifi::Joining,
        registration: Registration::Pending,
    };

    fn provisioned() -> BootFacts {
        BootFacts {
            provisioned: true,
            ..BootFacts::default()
        }
    }

    fn setting(field: Field, v: &str) -> Vec<u8> {
        let mut d = vec![field.id(), 0];
        d.extend_from_slice(v.as_bytes());
        d
    }

    fn session(m: &Onboarding, conn: u16) -> Option<u8> {
        let s = m.status(conn, 0, &NODE);
        records(&s)
            .find(|(t, _)| *t == status_tag::SESSION)
            .map(|(_, v)| v[0])
    }

    fn pair(m: &mut Onboarding, conn: u16, authenticated: bool) {
        m.connected(conn);
        m.security_changed(conn, true, authenticated);
    }

    fn fill_required(m: &mut Onboarding, conn: u16) {
        for (f, v) in [
            (Field::WifiSsid, "example-network"),
            (Field::WifiPass, "example-passphrase"),
            (Field::NodeNumber, "123456"),
        ] {
            m.write_setting(conn, &setting(f, v)).unwrap();
        }
    }

    #[test]
    fn configured_board_stays_dark_until_a_long_press() {
        let mut m = Onboarding::new(PASSKEY_BOARD);
        m.boot(0, provisioned());
        assert!(!m.is_open());
        assert!(m.take_actions().is_empty());
        m.long_press(1_000);
        assert_eq!(m.take_actions(), [Action::StartBle, Action::Notify]);
        assert_eq!(m.reason(), Some(Reason::LongPress));
        assert_eq!(m.seconds_left(1_000), Some(300));
        m.tick(1_000 + WINDOW_MS - 1);
        assert!(m.is_open());
        m.tick(1_000 + WINDOW_MS);
        assert!(!m.is_open());
        assert_eq!(m.take_actions(), [Action::StopBle]);
    }

    #[test]
    fn a_long_press_opens_a_window_only_on_an_idle_node() {
        let mut m = Onboarding::new(PASSKEY_BOARD);
        m.boot(0, provisioned());
        // During a call: refused, nothing starts.
        assert!(!m.long_press_if_idle(1_000, false));
        assert!(!m.is_open());
        assert!(m.take_actions().is_empty());
        // Idle: opens.
        assert!(m.long_press_if_idle(2_000, true));
        assert_eq!(m.take_actions(), [Action::StartBle, Action::Notify]);
        // A press in an open window still works whatever the node does
        // (here: restarts the window's clock and admits the next client).
        assert!(m.long_press_if_idle(3_000, false));
        assert_eq!(m.seconds_left(3_000), Some(300));
        // First-time setup is not a press at all: an unprovisioned board's
        // window is open from boot.
        let mut fresh = Onboarding::new(PASSKEY_BOARD);
        fresh.boot(0, BootFacts::default());
        assert!(fresh.is_open());
    }

    #[test]
    fn unprovisioned_board_advertises_until_set_up() {
        let mut m = Onboarding::new(PASSKEY_BOARD);
        m.boot(0, BootFacts::default());
        assert_eq!(m.take_actions(), [Action::StartBle]);
        assert_eq!(m.reason(), Some(Reason::NotProvisioned));
        m.tick(u64::MAX / 2);
        assert!(m.is_open());
        // A long press does not give it a deadline.
        m.long_press(10);
        assert_eq!(m.seconds_left(10), None);
        // Close from the client only disconnects it.
        pair(&mut m, 1, true);
        m.take_actions();
        m.control(1, &[3]).unwrap();
        assert_eq!(m.take_actions(), [Action::Disconnect(1)]);
        assert!(m.is_open());
    }

    #[test]
    fn boot_window_option_and_after_apply() {
        let mut m = Onboarding::new(BUTTONLESS);
        m.boot(
            5,
            BootFacts {
                provisioned: true,
                boot_window: true,
                after_apply: false,
            },
        );
        assert_eq!(m.reason(), Some(Reason::PowerOn));
        assert_eq!(m.seconds_left(5), Some(300));
        let mut m = Onboarding::new(BUTTONLESS);
        m.boot(
            0,
            BootFacts {
                provisioned: true,
                boot_window: false,
                after_apply: true,
            },
        );
        assert_eq!(m.reason(), Some(Reason::AfterApply));
    }

    #[test]
    fn passkey_board_end_to_end() {
        let mut m = Onboarding::new(PASSKEY_BOARD);
        m.boot(0, BootFacts::default());
        m.take_actions();
        m.connected(7);
        assert_eq!(m.access(7), Access::None);
        assert_eq!(
            m.write_setting(7, &setting(Field::WifiSsid, "x")),
            Err(INSUFFICIENT_AUTHENTICATION)
        );
        assert!(m.status(7, 0, &NODE).is_empty());
        m.passkey(7, Passkey::from_random(123_456));
        assert_eq!(
            m.take_actions(),
            [Action::ShowPasskey(Passkey::from_random(123_456))]
        );
        m.security_changed(7, true, true);
        assert_eq!(m.take_actions(), [Action::HidePasskey, Action::Notify]);
        assert_eq!(m.access(7), Access::Full);
        assert_eq!(session(&m, 7), Some(Session::Ready as u8));
        fill_required(&mut m, 7);
        assert_eq!(
            m.staged(),
            [Field::WifiSsid, Field::WifiPass, Field::NodeNumber]
        );
        m.take_actions();
        m.control(7, &[1]).unwrap();
        // Accepted: the client hears "applied" while Bluetooth is still up;
        // nothing is written yet.
        assert_eq!(m.take_actions(), [Action::Notify]);
        assert_eq!(session(&m, 7), Some(Session::Applied as u8));
        // Writes are refused from now on.
        assert_eq!(
            m.write_setting(7, &setting(Field::Callsign, "N0CALL")),
            Err(0x80 + Code::Busy as u8)
        );
        m.take_actions();
        m.tick(100);
        m.tick(100 + RESTART_DELAY_MS - 1);
        assert!(m.take_actions().is_empty());
        // Then Bluetooth goes off before the plan is handed out, so the
        // write never overlaps Bluetooth's memory.
        m.tick(100 + RESTART_DELAY_MS);
        let actions = m.take_actions();
        assert_eq!(actions[0], Action::StopBle);
        let Action::Commit(plan) = &actions[1] else {
            panic!("{actions:?}")
        };
        assert_eq!(plan.writes.len(), 4);
        assert_eq!(actions.len(), 2);
        m.commit_done(2_200, true);
        assert_eq!(m.take_actions(), [Action::Restart]);
    }

    #[test]
    fn a_failed_write_brings_bluetooth_back_with_the_error() {
        let mut m = Onboarding::new(PASSKEY_BOARD);
        m.boot(0, BootFacts::default());
        pair(&mut m, 1, true);
        fill_required(&mut m, 1);
        m.control(1, &[1]).unwrap();
        m.take_actions();
        m.tick(0);
        m.tick(RESTART_DELAY_MS);
        assert!(matches!(
            m.take_actions()[..],
            [Action::StopBle, Action::Commit(_)]
        ));
        // The link went down with Bluetooth.
        assert_eq!(m.access(1), Access::None);
        m.commit_done(RESTART_DELAY_MS, false);
        assert_eq!(m.take_actions(), [Action::StartBle]);
        assert!(m.is_open());
        pair(&mut m, 2, true);
        let s = m.status(2, 0, &NODE);
        let err: Vec<_> = records(&s)
            .filter(|(t, _)| *t == status_tag::ERROR)
            .map(|(_, v)| v[0])
            .collect();
        assert_eq!(err, [Code::StorageFailed as u8]);
        assert_eq!(session(&m, 2), Some(Session::Ready as u8));
        assert!(m.staged().is_empty());
    }

    #[test]
    fn an_unauthenticated_link_on_a_passkey_board_cannot_write() {
        let mut m = Onboarding::new(PASSKEY_BOARD);
        m.boot(0, BootFacts::default());
        pair(&mut m, 1, false);
        assert_eq!(m.access(1), Access::Limited);
        assert_eq!(
            m.write_setting(1, &setting(Field::WifiSsid, "x")),
            Err(0x80 + Code::NotAdmitted as u8)
        );
        assert!(m.staged().is_empty());
    }

    #[test]
    fn wrong_passkeys_close_the_window() {
        let mut m = Onboarding::new(PASSKEY_BOARD);
        m.boot(0, provisioned());
        m.long_press(0);
        m.connected(1);
        m.take_actions();
        for i in 0..MAX_PAIRING_FAILURES {
            assert!(m.is_open(), "attempt {i}");
            m.passkey(1, Passkey::from_random(i));
            m.security_changed(1, false, false);
        }
        assert!(!m.is_open());
        assert!(m
            .take_actions()
            .ends_with(&[Action::HidePasskey, Action::StopBle]));
    }

    #[test]
    fn button_board_needs_a_press_to_write() {
        let mut m = Onboarding::new(BUTTON_BOARD);
        m.boot(0, BootFacts::default());
        pair(&mut m, 3, false);
        assert_eq!(m.access(3), Access::Limited);
        assert_eq!(session(&m, 3), Some(Session::WaitingForButton as u8));
        assert_eq!(
            m.write_setting(3, &setting(Field::WifiSsid, "x")),
            Err(0x80 + Code::NotAdmitted as u8)
        );
        // Limited status has no node records.
        let s = m.status(3, 0, &NODE);
        assert!(records(&s).all(|(t, _)| t < 0x20));
        m.short_press(1);
        assert_eq!(m.access(3), Access::Full);
        fill_required(&mut m, 3);
        // A disconnect drops the staging and the admission.
        m.disconnected(3);
        assert!(m.staged().is_empty());
        assert!(m.take_actions().contains(&Action::Advertise));
        pair(&mut m, 4, false);
        assert_eq!(m.access(4), Access::Limited);
    }

    #[test]
    fn a_press_before_connecting_admits_only_the_next_client() {
        let mut m = Onboarding::new(BUTTON_BOARD);
        m.boot(0, provisioned());
        m.long_press(0);
        pair(&mut m, 1, false);
        assert_eq!(m.access(1), Access::Full);
        m.disconnected(1);
        pair(&mut m, 2, false);
        assert_eq!(m.access(2), Access::Limited);
        m.short_press(5);
        assert_eq!(m.access(2), Access::Full);
        // A second press does not move the admission.
        m.disconnected(2);
        m.short_press(6);
        pair(&mut m, 3, false);
        assert_eq!(m.access(3), Access::Full);
        m.short_press(7);
        assert_eq!(m.access(3), Access::Full);
    }

    #[test]
    fn a_new_connection_never_inherits_an_admission() {
        let mut m = Onboarding::new(BUTTON_BOARD);
        m.boot(0, provisioned());
        m.long_press(0);
        pair(&mut m, 1, false);
        assert_eq!(m.access(1), Access::Full);
        // No disconnect reported for 1.
        pair(&mut m, 2, false);
        assert_eq!(m.access(2), Access::Limited);
        assert_eq!(m.access(1), Access::None);
        m.short_press(1);
        assert_eq!(m.access(2), Access::Full);
    }

    #[test]
    fn a_press_outside_a_window_does_nothing() {
        let mut m = Onboarding::new(BUTTON_BOARD);
        m.boot(0, provisioned());
        m.short_press(0);
        assert!(!m.is_open());
        assert!(m.take_actions().is_empty());
    }

    #[test]
    fn buttonless_board_admits_the_first_client_after_power_on() {
        let mut m = Onboarding::new(BUTTONLESS);
        m.boot(0, BootFacts::default());
        pair(&mut m, 1, false);
        assert_eq!(m.access(1), Access::Full);
        m.disconnected(1);
        pair(&mut m, 2, false);
        assert_eq!(m.access(2), Access::Limited);
    }

    #[test]
    fn invalid_apply_writes_nothing_and_reports_the_field() {
        let mut m = Onboarding::new(PASSKEY_BOARD);
        m.boot(0, BootFacts::default());
        pair(&mut m, 1, true);
        m.write_setting(1, &setting(Field::WifiSsid, "example-network"))
            .unwrap();
        m.write_setting(1, &setting(Field::WifiPass, "short"))
            .unwrap();
        m.write_setting(1, &setting(Field::NodeNumber, "123456"))
            .unwrap();
        m.take_actions();
        assert_eq!(m.control(1, &[1]), Err(0x80 + Code::BadLength as u8));
        let actions = m.take_actions();
        assert!(!actions.iter().any(|a| matches!(a, Action::Commit(_))));
        let s = m.status(1, 0, &NODE);
        let err: Vec<_> = records(&s)
            .filter(|(t, _)| *t == status_tag::ERROR)
            .map(|(_, v)| v.to_vec())
            .collect();
        assert_eq!(err, [vec![Code::BadLength as u8, Field::WifiPass.id()]]);
        let text = records(&s)
            .find(|(t, _)| *t == status_tag::ERROR_TEXT)
            .unwrap()
            .1;
        assert_eq!(text, b"wifi_pass must be empty or 8 to 64 bytes");
        // Fix it and apply.
        m.write_setting(1, &setting(Field::WifiPass, "example-passphrase"))
            .unwrap();
        m.control(1, &[1]).unwrap();
    }

    #[test]
    fn a_dropped_connection_mid_setup_stages_nothing() {
        let mut m = Onboarding::new(PASSKEY_BOARD);
        m.boot(0, BootFacts::default());
        pair(&mut m, 1, true);
        m.write_setting(1, &setting(Field::WifiSsid, "example-network"))
            .unwrap();
        m.disconnected(1);
        pair(&mut m, 2, true);
        m.write_setting(2, &setting(Field::NodeNumber, "123456"))
            .unwrap();
        assert_eq!(m.staged(), [Field::NodeNumber]);
        assert_eq!(m.control(2, &[1]), Err(0x80 + Code::Missing as u8));
    }

    #[test]
    fn the_window_waits_for_a_running_apply() {
        let mut m = Onboarding::new(PASSKEY_BOARD);
        m.boot(0, provisioned());
        m.long_press(0);
        pair(&mut m, 1, true);
        m.set_stored({
            let mut s = Settings::new();
            s.set("wifi_ssid", "example-network");
            s.set("wifi_pass", "");
            s.set("node_number", "123456");
            s
        });
        m.write_setting(1, &setting(Field::Callsign, "N0CALL"))
            .unwrap();
        m.control(1, &[1]).unwrap();
        m.take_actions();
        m.tick(WINDOW_MS + 1);
        assert!(m.is_open());
        assert!(m.take_actions().is_empty());
        m.tick(WINDOW_MS + 1 + RESTART_DELAY_MS);
        assert!(matches!(
            m.take_actions()[..],
            [Action::StopBle, Action::Commit(_)]
        ));
        m.commit_done(WINDOW_MS + 2 + RESTART_DELAY_MS, true);
        assert_eq!(m.take_actions(), [Action::Restart]);
    }

    #[test]
    fn a_failed_write_after_the_window_ran_out_leaves_bluetooth_off() {
        let mut m = Onboarding::new(PASSKEY_BOARD);
        m.boot(0, provisioned());
        m.long_press(0);
        pair(&mut m, 1, true);
        m.write_setting(1, &setting(Field::Callsign, "N0CALL"))
            .unwrap();
        m.set_stored({
            let mut s = Settings::new();
            s.set("wifi_ssid", "example-network");
            s.set("wifi_pass", "");
            s.set("node_number", "123456");
            s
        });
        m.control(1, &[1]).unwrap();
        m.tick(WINDOW_MS);
        m.tick(WINDOW_MS + RESTART_DELAY_MS);
        m.take_actions();
        m.commit_done(WINDOW_MS + RESTART_DELAY_MS, false);
        assert!(m.take_actions().is_empty());
        assert!(!m.is_open());
    }

    #[test]
    fn close_and_discard() {
        let mut m = Onboarding::new(PASSKEY_BOARD);
        m.boot(0, provisioned());
        m.long_press(0);
        pair(&mut m, 1, true);
        m.write_setting(1, &setting(Field::Callsign, "N0CALL"))
            .unwrap();
        m.control(1, &[2]).unwrap();
        assert!(m.staged().is_empty());
        m.take_actions();
        m.control(1, &[3]).unwrap();
        assert!(!m.is_open());
        assert_eq!(m.take_actions(), [Action::StopBle]);
    }

    #[test]
    fn connections_outside_a_window_are_dropped() {
        let mut m = Onboarding::new(PASSKEY_BOARD);
        m.boot(0, provisioned());
        m.connected(9);
        assert_eq!(m.take_actions(), [Action::Disconnect(9)]);
        assert_eq!(m.access(9), Access::None);
    }

    #[test]
    fn info_lists_board_fields_and_status_carries_node_facts() {
        let mut m = Onboarding::new(BUTTONLESS);
        m.boot(0, BootFacts::default());
        let info = m.info("0.1.0", "generic ESP32-S3");
        let recs: Vec<(u8, &[u8])> = records(&info).collect();
        assert_eq!(recs[0], (info_tag::PROFILE_VERSION, &[1u8][..]));
        assert_eq!(recs[3], (info_tag::PAIRING, &[2u8][..]));
        assert_eq!(recs[4], (info_tag::PROVISIONED, &[0u8][..]));
        assert!(recs[5].1.contains(&Field::ButtonGpio.id()));
        let fixed = Onboarding::new(PASSKEY_BOARD).info("0.1.0", "E290");
        let fields = records(&fixed).last().unwrap().1;
        assert!(!fields.contains(&Field::ButtonGpio.id()));
        // Offered: stored as the web UI's salted record.
        assert!(fields.contains(&Field::WebAdminPassword.id()));

        pair(&mut m, 1, false);
        let node = NodeFacts {
            wifi: Wifi::Connected(Ipv4Addr::new(192, 0, 2, 10)),
            registration: Registration::Off,
        };
        let s = m.status(1, 0, &node);
        let tags: Vec<u8> = records(&s).map(|(t, _)| t).collect();
        assert_eq!(
            tags,
            [
                status_tag::SESSION,
                status_tag::WINDOW,
                status_tag::STAGED,
                status_tag::CONFIGURED,
                status_tag::WIFI,
                status_tag::WIFI_ADDRESS,
                status_tag::REGISTRATION
            ]
        );
    }

    #[test]
    fn passkeys_and_descriptions_stay_out_of_logs() {
        let p = Passkey::from_random(4_000_123_456);
        assert_eq!(p.value(), 123_456);
        assert_eq!(p.digits(), [1, 2, 3, 4, 5, 6]);
        assert_eq!(Passkey::from_random(7).digits(), [0, 0, 0, 0, 0, 7]);
        assert_eq!(format!("{p:?}"), "Passkey(******)");
        assert_eq!(
            format!("{:?}", Action::ShowPasskey(p)),
            "ShowPasskey(Passkey(******))"
        );
        let mut m = Onboarding::new(PASSKEY_BOARD);
        m.boot(0, BootFacts::default());
        pair(&mut m, 1, true);
        m.write_setting(1, &setting(Field::WifiPass, "example-passphrase"))
            .unwrap();
        let d = m.describe();
        assert!(!d.contains("example-passphrase"), "{d}");
        assert!(d.contains("wifi_pass"), "{d}");
        let dbg = format!("{m:?}");
        assert!(!dbg.contains("example-passphrase"), "{dbg}");
    }

    #[test]
    fn secrets_are_never_read_back_or_described() {
        let secrets = [
            (Field::WifiPass, "example-passphrase-secret"),
            (Field::NodePassword, "example-node-password-secret"),
            (Field::WebAdminPassword, "example-admin-password-secret"),
        ];
        let mut m = Onboarding::new(PASSKEY_BOARD);
        m.boot(0, BootFacts::default());
        pair(&mut m, 1, true);
        for (f, v) in secrets {
            m.write_setting(1, &setting(f, v)).unwrap();
            let status = m.status(1, 0, &NODE);
            let info = m.info("0.1.0", "E290");
            let text = format!("{} {m:?} {:?}", m.describe(), m.take_actions());
            for (_, secret) in secrets {
                let bytes = secret.as_bytes();
                for blob in [&status[..], &info[..], text.as_bytes()] {
                    assert!(
                        !blob.windows(bytes.len()).any(|w| w == bytes),
                        "{secret} leaked after writing {f:?}"
                    );
                }
            }
        }
    }
}
