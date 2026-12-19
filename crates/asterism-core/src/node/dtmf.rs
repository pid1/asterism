//! DTMF command collector: app_rpt's default `ilink` command set.
//!
//! | Digits | Command (ASL3 sample rpt.conf) |
//! |---|---|
//! | `*1<node>` | disconnect a link (ilink,1) |
//! | `*2<node>` | connect monitor-only (ilink,2) |
//! | `*3<node>` | connect transceive (ilink,3) |
//! | `*70` | link status (ilink,5): [`Event::Status`], and an announcement when an announcer is set |
//! | `*76` | disconnect all links (ilink,6) |
//!
//! A command starts with `*`. `#` cancels it, as does a pause of
//! [`DIGIT_TIMEOUT_MS`] between digits. A node number ends after 6 digits,
//! or after a pause of [`NODE_PAUSE_MS`] once it has at least 4. Digits
//! are never forwarded to other legs. Only legs with `may_command` run
//! commands. Local legs (a radio port's decoded receive audio, through
//! [`Node::local_dtmf`]) never may until the platform allows it.

use alloc::format;
use alloc::string::String;

use super::{Auth, Event, LegId, LegKind, LegRole, Node};
use crate::call::Transmit;
use crate::lookup::LookupResult;

/// Longest pause between two digits of one command.
pub const DIGIT_TIMEOUT_MS: u64 = 3_000;
/// Pause that ends a node number of 4 or 5 digits.
pub const NODE_PAUSE_MS: u64 = 1_500;
/// Digits of a node number that end it at once.
const NODE_MAX_DIGITS: usize = 6;
const NODE_MIN_DIGITS: usize = 4;
/// How long a command waits for an asynchronous node lookup.
const LOOKUP_WAIT_MS: u64 = 5_000;

/// A recognised DTMF command.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DtmfCommand {
    /// `*1<node>`.
    Disconnect(String),
    /// `*2<node>`.
    Monitor(String),
    /// `*3<node>`.
    Transceive(String),
    /// `*70`.
    Status,
    /// `*76`.
    DisconnectAll,
}

impl DtmfCommand {
    /// The digits that select this command.
    pub fn digits(&self) -> String {
        match self {
            DtmfCommand::Disconnect(n) => format!("*1{n}"),
            DtmfCommand::Monitor(n) => format!("*2{n}"),
            DtmfCommand::Transceive(n) => format!("*3{n}"),
            DtmfCommand::Status => "*70".into(),
            DtmfCommand::DisconnectAll => "*76".into(),
        }
    }
}

/// Per-leg digit buffer.
#[derive(Debug, Clone, Default)]
pub(super) struct Collector {
    buf: String,
    last_ms: u64,
}

/// What a digit or a timeout produced.
pub(super) type Outcome = Option<(String, Result<DtmfCommand, String>)>;

impl Collector {
    fn take(&mut self, r: Result<DtmfCommand, String>) -> Outcome {
        let digits = core::mem::take(&mut self.buf);
        Some((digits, r))
    }

    fn node_digits(&self) -> Option<&str> {
        let b = self.buf.as_bytes();
        (b.len() >= 2 && matches!(b[1], b'1' | b'2' | b'3')).then(|| &self.buf[2..])
    }

    fn node_command(&mut self) -> Outcome {
        let node: String = self.buf[2..].into();
        let cmd = match self.buf.as_bytes()[1] {
            b'1' => DtmfCommand::Disconnect(node),
            b'2' => DtmfCommand::Monitor(node),
            _ => DtmfCommand::Transceive(node),
        };
        self.take(Ok(cmd))
    }

    /// Feeds one digit.
    pub(super) fn feed(&mut self, now_ms: u64, d: char) -> Outcome {
        let d = d.to_ascii_uppercase();
        if d == '#' {
            return if self.buf.is_empty() {
                None
            } else {
                self.take(Err("cancelled".into()))
            };
        }
        if d == '*' {
            // A star always starts a new command (an unfinished one is
            // dropped).
            self.buf.clear();
            self.buf.push('*');
            self.last_ms = now_ms;
            return None;
        }
        if self.buf.is_empty() {
            return None;
        }
        self.buf.push(d);
        self.last_ms = now_ms;
        let len = self.buf.len();
        if len == 2 {
            return match d {
                '1' | '2' | '3' | '7' => None,
                _ => self.take(Err("unknown command".into())),
            };
        }
        if self.buf.starts_with("*7") {
            return match d {
                '0' => self.take(Ok(DtmfCommand::Status)),
                '6' => self.take(Ok(DtmfCommand::DisconnectAll)),
                _ => self.take(Err("unknown command".into())),
            };
        }
        if !d.is_ascii_digit() {
            return self.take(Err("node numbers are digits".into()));
        }
        if self.node_digits().map_or(0, str::len) >= NODE_MAX_DIGITS {
            return self.node_command();
        }
        None
    }

    /// Ends a command on a pause.
    pub(super) fn poll(&mut self, now_ms: u64) -> Outcome {
        if self.buf.is_empty() {
            return None;
        }
        let idle = now_ms.saturating_sub(self.last_ms);
        let n = self.node_digits().map_or(0, str::len);
        if n >= NODE_MIN_DIGITS && idle >= NODE_PAUSE_MS {
            return self.node_command();
        }
        if idle >= DIGIT_TIMEOUT_MS {
            return self.take(Err("timeout".into()));
        }
        None
    }
}

/// A link command waiting for an asynchronous lookup.
#[derive(Debug, Clone)]
pub(super) struct PendingCommand {
    leg: LegId,
    cmd: DtmfCommand,
    deadline_ms: u64,
}

impl<A: Auth> Node<A> {
    pub(super) fn on_dtmf(&mut self, now_ms: u64, i: usize, digit: char, out: &mut dyn Transmit) {
        let leg = &mut self.legs[i];
        if !leg.may_command {
            return;
        }
        let id = LegId(leg.call.local_call);
        if let Some((digits, r)) = leg.dtmf.feed(now_ms, digit) {
            self.finish_dtmf(now_ms, id, digits, r, out);
        }
    }

    /// A DTMF digit from a local leg (a radio port decoding its receive
    /// audio): emits [`Event::Dtmf`] and, only if the leg may command (off
    /// unless [`Node::set_may_command`] allowed it), feeds the same command
    /// collector IAX2 DTMF goes to. False if there is no such local leg.
    pub fn local_dtmf(
        &mut self,
        now_ms: u64,
        leg: LegId,
        digit: char,
        out: &mut dyn Transmit,
    ) -> bool {
        let Some(l) = self.locals.iter_mut().find(|l| l.id == leg) else {
            return false;
        };
        let outcome = if l.may_command {
            l.dtmf.feed(now_ms, digit)
        } else {
            None
        };
        self.emit(Event::Dtmf { leg, digit });
        if let Some((digits, r)) = outcome {
            self.finish_dtmf(now_ms, leg, digits, r, out);
        }
        true
    }

    pub(super) fn dtmf_timers(&mut self, now_ms: u64, out: &mut dyn Transmit) {
        let mut done = alloc::vec::Vec::new();
        for l in self.legs.iter_mut().filter(|l| l.is_up() && l.may_command) {
            if let Some(o) = l.dtmf.poll(now_ms) {
                done.push((LegId(l.call.local_call), o));
            }
        }
        for l in self.locals.iter_mut().filter(|l| l.may_command) {
            if let Some(o) = l.dtmf.poll(now_ms) {
                done.push((l.id, o));
            }
        }
        for (leg, (digits, r)) in done {
            self.finish_dtmf(now_ms, leg, digits, r, out);
        }
        let pending = core::mem::take(&mut self.pending_cmds);
        for p in pending {
            if now_ms >= p.deadline_ms {
                if let DtmfCommand::Monitor(n) | DtmfCommand::Transceive(n) = &p.cmd {
                    self.announce_failed_command(now_ms, p.leg, n);
                }
                self.emit(Event::DtmfCommand {
                    leg: p.leg,
                    digits: p.cmd.digits(),
                    result: Err("node lookup timed out".into()),
                });
            } else {
                self.run_command_until(now_ms, p.leg, p.cmd, Some(p.deadline_ms), out);
            }
        }
    }

    fn finish_dtmf(
        &mut self,
        now_ms: u64,
        leg: LegId,
        digits: String,
        r: Result<DtmfCommand, String>,
        out: &mut dyn Transmit,
    ) {
        match r {
            Ok(cmd) => self.run_command_until(now_ms, leg, cmd, None, out),
            Err(e) => self.emit(Event::DtmfCommand {
                leg,
                digits,
                result: Err(e),
            }),
        }
    }

    /// Runs a command as if `leg` had sent its digits (whatever its
    /// `may_command`). The outcome is reported as [`Event::DtmfCommand`];
    /// a lookup that is still pending is retried on each tick for up to 5 s.
    pub fn run_command(
        &mut self,
        now_ms: u64,
        leg: LegId,
        cmd: DtmfCommand,
        out: &mut dyn Transmit,
    ) {
        self.run_command_until(now_ms, leg, cmd, None, out);
    }

    fn run_command_until(
        &mut self,
        now_ms: u64,
        leg: LegId,
        cmd: DtmfCommand,
        deadline_ms: Option<u64>,
        out: &mut dyn Transmit,
    ) {
        let digits = cmd.digits();
        // Once per command, not on each retry of its lookup.
        let stopped = deadline_ms.is_none() && self.startup_command(now_ms, &cmd);
        let result = match &cmd {
            DtmfCommand::Status => {
                self.announce_status(now_ms, leg);
                let text = self.status_text();
                self.emit(Event::Status {
                    leg,
                    text: text.clone(),
                });
                Some(Ok(text))
            }
            DtmfCommand::DisconnectAll => {
                let n = self.disconnect_all(now_ms, out);
                Some(Ok(format!("disconnected {n} link(s)")))
            }
            DtmfCommand::Disconnect(node) => Some(match self.find_node_leg(node) {
                Some(l) if self.disconnect(now_ms, l, out) => Ok(format!("disconnecting {node}")),
                _ if stopped => Ok(format!(
                    "{node} is not linked; startup link stopped until the next restart"
                )),
                _ => Err(format!("{node} is not linked")),
            }),
            DtmfCommand::Monitor(node) | DtmfCommand::Transceive(node) => {
                let role = if matches!(cmd, DtmfCommand::Monitor(_)) {
                    LegRole::MonitorOnly
                } else {
                    LegRole::Transceive
                };
                self.link_command(now_ms, leg, node, role, &cmd, deadline_ms, out)
            }
        };
        if let Some(result) = result {
            self.emit(Event::DtmfCommand {
                leg,
                digits,
                result,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn link_command(
        &mut self,
        now_ms: u64,
        leg: LegId,
        node: &str,
        role: LegRole,
        cmd: &DtmfCommand,
        deadline_ms: Option<u64>,
        out: &mut dyn Transmit,
    ) -> Option<Result<String, String>> {
        if node == self.config.node_number {
            return Some(Err("cannot link to this node".into()));
        }
        if let Some(existing) = self.find_node_leg(node) {
            let same = self
                .legs
                .iter()
                .find(|l| l.call.local_call == existing.0)
                .is_some_and(|l| l.role == role && l.kind == LegKind::Node);
            if same {
                return Some(Err(format!("{node} is already linked")));
            }
            self.set_link_role(existing, role);
            return Some(Ok(format!("{node} changed to {role:?}")));
        }
        match self.lookup.lookup(node) {
            LookupResult::Found(addr) => {
                let target = super::LinkTarget { node, addr };
                Some(match self.connect(now_ms, target, role, out) {
                    Ok(l) => Ok(format!("connecting {node} at {addr} ({l})")),
                    Err(e) => {
                        self.announce_failed_command(now_ms, leg, node);
                        Err(format!("{e}"))
                    }
                })
            }
            LookupResult::NotFound => {
                self.announce_failed_command(now_ms, leg, node);
                Some(Err(format!("node {node} not found")))
            }
            LookupResult::Pending => {
                self.pending_cmds.push(PendingCommand {
                    leg,
                    cmd: cmd.clone(),
                    deadline_ms: deadline_ms.unwrap_or(now_ms + LOOKUP_WAIT_MS),
                });
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_all(c: &mut Collector, t: u64, s: &str) -> Outcome {
        let mut last = None;
        for (i, d) in s.chars().enumerate() {
            if let Some(o) = c.feed(t + i as u64 * 100, d) {
                last = Some(o);
            }
        }
        last
    }

    #[test]
    fn commands() {
        let mut c = Collector::default();
        assert_eq!(
            feed_all(&mut c, 0, "*3123456"),
            Some((
                "*3123456".into(),
                Ok(DtmfCommand::Transceive("123456".into()))
            ))
        );
        assert_eq!(
            feed_all(&mut c, 0, "*70"),
            Some(("*70".into(), Ok(DtmfCommand::Status)))
        );
        assert_eq!(
            feed_all(&mut c, 0, "*76"),
            Some(("*76".into(), Ok(DtmfCommand::DisconnectAll)))
        );
        // Digits before a star are ignored.
        assert_eq!(feed_all(&mut c, 0, "12"), None);
        // 4 digits then a 1.5 s pause.
        assert_eq!(feed_all(&mut c, 0, "*21998"), None);
        assert_eq!(c.poll(500 + NODE_PAUSE_MS - 1), None);
        assert_eq!(
            c.poll(500 + NODE_PAUSE_MS),
            Some(("*21998".into(), Ok(DtmfCommand::Monitor("1998".into()))))
        );
    }

    #[test]
    fn cancel_and_timeouts() {
        let mut c = Collector::default();
        assert_eq!(
            feed_all(&mut c, 0, "*31#"),
            Some(("*31".into(), Err("cancelled".into())))
        );
        assert_eq!(c.feed(0, '#'), None, "# with nothing pending is ignored");
        assert_eq!(feed_all(&mut c, 0, "*312"), None);
        // Fewer than 4 digits: no pause rule, only the 3 s timeout.
        assert_eq!(c.poll(300 + NODE_PAUSE_MS), None);
        assert_eq!(
            c.poll(300 + DIGIT_TIMEOUT_MS),
            Some(("*312".into(), Err("timeout".into())))
        );
        assert_eq!(
            feed_all(&mut c, 0, "*9"),
            Some(("*9".into(), Err("unknown command".into())))
        );
        assert_eq!(
            feed_all(&mut c, 0, "*71"),
            Some(("*71".into(), Err("unknown command".into())))
        );
        assert_eq!(
            feed_all(&mut c, 0, "*3A"),
            Some(("*3A".into(), Err("node numbers are digits".into())))
        );
        // A new star restarts.
        assert_eq!(
            feed_all(&mut c, 0, "*3*1199812"),
            Some((
                "*1199812".into(),
                Ok(DtmfCommand::Disconnect("199812".into()))
            ))
        );
    }
}
