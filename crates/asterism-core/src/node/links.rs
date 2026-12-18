//! Outbound node links, disconnects and link telemetry (see the parent
//! module docs and `reference/asl3/FINDINGS.md`).

use alloc::string::String;
use alloc::vec::Vec;
use core::net::SocketAddr;

use super::{
    reject_ies, Auth, Event, Leg, LegId, LegKind, LegMode, LegRole, Node, CHALLENGE_LEN,
    Q850_NO_CIRCUIT,
};
use crate::bridge::{KeyState, TxState};
use crate::call::{Call, CallState, DownReason, Transmit};
use crate::frame::{ControlSubclass, FrameKind, FullFrame, IaxSubclass};
use crate::ie::{self, Ie};
use crate::jitter::JitterBuffer;
use crate::lookup::is_node_number;
use crate::{format, text};

/// Time allowed from the first NEW to ANSWER for a link we place.
pub const LINK_SETUP_TIMEOUT_MS: u64 = 30_000;
/// Delay between `!!DISCONNECT!!` and HANGUP (ASL3: about 400 ms).
pub const DISCONNECT_HANGUP_DELAY_MS: u64 = 400;
/// USERNAME of node links (ASL3's `[radio]` user).
pub const LINK_USERNAME: &str = "radio";
/// CALLTOKEN replies accepted per link before giving up.
const MAX_TOKEN_ROUNDS: u8 = 2;

/// Where to place a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkTarget<'a> {
    /// Target node number (CALLED NUMBER).
    pub node: &'a str,
    /// Its IAX2 address.
    pub addr: SocketAddr,
}

/// Why [`Node::connect`] did not start a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConnectError {
    /// The target is not a node number, or is this node.
    InvalidNode,
    /// A link to that node already exists (Up or being set up).
    AlreadyLinked(LegId),
    /// The bridge has no free leg.
    BridgeFull,
    /// This node has no node number configured (CALLING NUMBER).
    NoNodeNumber,
    /// New links are refused for maintenance ([`Node::set_refuse_new`]).
    Maintenance,
}

impl core::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ConnectError::InvalidNode => f.write_str("not a valid target node"),
            ConnectError::AlreadyLinked(l) => write!(f, "already linked ({l})"),
            ConnectError::BridgeFull => f.write_str("bridge full"),
            ConnectError::NoNodeNumber => f.write_str("this node has no node number"),
            ConnectError::Maintenance => {
                f.write_str("new links are refused during maintenance (update or onboarding)")
            }
        }
    }
}

/// Outbound-only state of a leg.
#[derive(Debug, Clone)]
pub(super) struct Outbound {
    /// Target node number.
    pub(super) node: String,
    /// Setup must reach ANSWER by this time.
    pub(super) deadline_ms: u64,
    token_rounds: u8,
    /// Placed for the startup link: a failure is not announced (it would be
    /// on every retry).
    startup: bool,
}

/// IEs of our NEW, in ASL3's wire order minus the IEs ASL3 does not need
/// (CODEC_PREFS, CALLINGPRES/TON/TNS, IE 57, LANGUAGE, ADSICPE, DATETIME).
/// FORMAT is always μ-law (the preference); CAPABILITY is `capability`
/// (μ-law plus any installed codecs, [`Node::capability`]).
fn link_new_ies(target: &str, me: &str, token: &[u8], capability: u32) -> Vec<u8> {
    let ulaw = format::ULAW;
    ie::encode_to_vec(&[
        Ie::Version(2),
        Ie::CalledNumber(target),
        Ie::CallingNumber(me),
        Ie::Username(LINK_USERNAME),
        Ie::Format(ulaw),
        Ie::Format2(u64::from(ulaw)),
        Ie::Capability(capability),
        Ie::Capability2(u64::from(capability)),
        Ie::CallToken(token),
    ])
    .unwrap_or_default()
}

impl<A: Auth> Node<A> {
    /// Places a node link to `target` (as `radio`, transceive or monitor).
    /// Returns the new leg; [`Event::LegUp`] follows on ANSWER, or
    /// [`Event::LegDown`] if setup fails.
    pub fn connect(
        &mut self,
        now_ms: u64,
        target: LinkTarget<'_>,
        mode: LegRole,
        out: &mut dyn Transmit,
    ) -> Result<LegId, ConnectError> {
        if !is_node_number(target.node) || target.node == self.config.node_number {
            return Err(ConnectError::InvalidNode);
        }
        if self.config.node_number.is_empty() {
            return Err(ConnectError::NoNodeNumber);
        }
        if self.refuse_new {
            return Err(ConnectError::Maintenance);
        }
        if let Some(l) = self.node_leg(target.node) {
            return Err(ConnectError::AlreadyLinked(LegId(l.call.local_call)));
        }
        let setting_up = self
            .legs
            .iter()
            .filter(|l| l.outbound.is_some() && !l.is_up() && !l.call.is_dead())
            .count();
        if self.up_count() + setting_up >= self.config.max_legs {
            return Err(ConnectError::BridgeFull);
        }
        let local = self.alloc_call_number();
        let mut call = Call::new_outbound(now_ms, local, target.addr);
        let ies = link_new_ies(
            target.node,
            &self.config.node_number,
            &[],
            self.capability(),
        );
        call.send_new(now_ms, &ies, out);
        let mut leg = Leg::new_inbound(
            call,
            &super::NewIes::default(),
            now_ms.saturating_add(LINK_SETUP_TIMEOUT_MS),
            self.config.jitter_target_ms,
        );
        leg.username = LINK_USERNAME.into();
        leg.called_number = target.node.into();
        // The remote node's number, as for inbound links (link lists use it).
        leg.calling_number = target.node.into();
        leg.kind = LegKind::Node;
        leg.role = mode;
        leg.mode = LegMode::outbound(mode);
        leg.challenge = [b'0'; CHALLENGE_LEN];
        leg.outbound = Some(Outbound {
            node: target.node.into(),
            deadline_ms: now_ms.saturating_add(LINK_SETUP_TIMEOUT_MS),
            token_rounds: 0,
            startup: false,
        });
        self.legs.push(leg);
        let id = LegId(local);
        self.emit(Event::LinkConnecting {
            leg: id,
            node: target.node.into(),
            peer: target.addr,
            role: mode,
        });
        Ok(id)
    }

    /// Disconnects a leg the way app_rpt does: `!!DISCONNECT!!` to it,
    /// `T <me> COMPLETE` to the node links, HANGUP about 400 ms later. A
    /// link still being set up is hung up at once. Returns false if there is
    /// no such leg (or it is already going away).
    pub fn disconnect(&mut self, now_ms: u64, leg: LegId, out: &mut dyn Transmit) -> bool {
        let Some(i) = self
            .legs
            .iter()
            .position(|l| l.call.local_call == leg.0 && !l.closing && !l.call.is_dead())
        else {
            return false;
        };
        let l = &mut self.legs[i];
        if !l.is_up() {
            if matches!(l.call.state, CallState::HangingUp) {
                return false;
            }
            l.closing = true;
            if l.call.remote_call != 0 {
                l.call
                    .send_final(now_ms, IaxSubclass::Hangup, &hangup_ies(), out);
            } else {
                l.call.kill(DownReason::Local);
            }
            self.reap(now_ms, out);
            return true;
        }
        l.closing = true;
        l.disconnect_at = Some(now_ms.saturating_add(DISCONNECT_HANGUP_DELAY_MS));
        l.call.send_reliable(
            now_ms,
            FrameKind::Text(0),
            &text::wire(text::DISCONNECT),
            out,
        );
        let complete = text::telemetry_complete(&self.config.node_number);
        // The dropped link gets COMPLETE too (link pcap 469-470).
        let l = &mut self.legs[i];
        if l.kind == LegKind::Node {
            l.call
                .send_reliable(now_ms, FrameKind::Text(0), &text::wire(&complete), out);
        }
        self.send_telemetry(now_ms, &complete, Some(leg.0), out);
        self.links_dirty = true;
        self.reap(now_ms, out);
        true
    }

    /// Disconnects every node link (`*76`). Returns how many.
    pub fn disconnect_all(&mut self, now_ms: u64, out: &mut dyn Transmit) -> usize {
        let ids: Vec<LegId> = self
            .legs
            .iter()
            .filter(|l| l.kind == LegKind::Node && !l.closing && !l.call.is_dead())
            .map(|l| LegId(l.call.local_call))
            .collect();
        ids.iter()
            .filter(|id| self.disconnect(now_ms, **id, out))
            .count()
    }

    /// The leg linked to node `node` (Up or being set up), if any.
    pub fn find_node_leg(&self, node: &str) -> Option<LegId> {
        self.node_leg(node).map(|l| LegId(l.call.local_call))
    }

    /// Changes the audio direction of a node link (`*2`/`*3` on an existing
    /// link): monitor stops our audio to it. Returns false if no such leg.
    pub fn set_link_role(&mut self, leg: LegId, role: LegRole) -> bool {
        let Some(l) = self
            .legs
            .iter_mut()
            .find(|l| l.call.local_call == leg.0 && l.kind == LegKind::Node)
        else {
            return false;
        };
        if l.role != role {
            l.role = role;
            l.mode = LegMode::outbound(role);
            self.links_dirty = true;
        }
        true
    }

    /// Marks a link just placed as the startup link's attempt.
    pub(super) fn mark_startup_leg(&mut self, leg: LegId) {
        if let Some(o) = self
            .legs
            .iter_mut()
            .find(|l| l.call.local_call == leg.0)
            .and_then(|l| l.outbound.as_mut())
        {
            o.startup = true;
        }
    }

    pub(super) fn node_leg(&self, node: &str) -> Option<&Leg> {
        self.legs.iter().find(|l| {
            l.kind == LegKind::Node
                && !l.closing
                && !l.call.is_dead()
                && l.call.state != CallState::HangingUp
                && l.calling_number == node
        })
    }

    /// An outbound leg still waiting for the peer's call number, matched by
    /// our call number and the peer address (ASL3 sends CALLTOKEN from
    /// source call 1, and the first ACK carries the real call number).
    pub(super) fn find_outgoing(&self, from: SocketAddr, f: &FullFrame<'_>) -> Option<usize> {
        self.legs.iter().position(|l| {
            l.outbound.is_some()
                && l.call.state == CallState::Outgoing
                && l.call.local_call == f.dst_call
                && l.call.peer == from
                && (l.call.remote_call == 0 || f.kind == FrameKind::Iax(IaxSubclass::CallToken))
        })
    }

    pub(super) fn on_link_calltoken(
        &mut self,
        now_ms: u64,
        i: usize,
        f: &FullFrame<'_>,
        out: &mut dyn Transmit,
    ) {
        let me = self.config.node_number.clone();
        let capability = self.capability();
        let leg = &mut self.legs[i];
        let (Some(o), CallState::Outgoing) = (leg.outbound.as_mut(), leg.call.state) else {
            return;
        };
        let token = ie::find(f.payload, ie::id::CALLTOKEN).map_or(&[][..], |r| r.data);
        o.token_rounds += 1;
        if token.is_empty() || o.token_rounds > MAX_TOKEN_ROUNDS {
            leg.call.kill(DownReason::Rejected { code: 0 });
            return;
        }
        let ies = link_new_ies(&o.node, &me, token, capability);
        leg.call.restart_for_token();
        leg.call.send_new(now_ms, &ies, out);
    }

    /// ACCEPT, AUTHREQ or ANSWER on a link we placed.
    pub(super) fn on_outbound_progress(
        &mut self,
        now_ms: u64,
        i: usize,
        f: &FullFrame<'_>,
        out: &mut dyn Transmit,
    ) {
        let leg = &mut self.legs[i];
        match (f.kind, leg.call.state) {
            (FrameKind::Iax(IaxSubclass::Accept), CallState::Outgoing) => {
                let fmt = ie::find(f.payload, ie::id::FORMAT)
                    .and_then(|r| <[u8; 4]>::try_from(r.data).ok())
                    .map(u32::from_be_bytes);
                // No FORMAT: μ-law, as before codecs were negotiated.
                if !self.set_leg_format(i, fmt.unwrap_or(format::ULAW)) {
                    let leg = &mut self.legs[i];
                    leg.call.down_reason = Some(DownReason::Rejected { code: 58 });
                    leg.call
                        .send_final(now_ms, IaxSubclass::Hangup, &hangup_ies(), out);
                    return;
                }
                self.legs[i].call.state = CallState::Accepted;
            }
            (FrameKind::Iax(IaxSubclass::AuthReq), CallState::Outgoing) => {
                // Node links have no secret ([radio] in ASL3's iax.conf).
                leg.call.down_reason = Some(DownReason::AuthRequested);
                let ies = ie::encode_to_vec(&[
                    Ie::Cause("No secret for node link"),
                    Ie::CauseCode(super::Q850_NOT_SUBSCRIBED),
                ])
                .unwrap_or_default();
                leg.call.send_final(now_ms, IaxSubclass::Hangup, &ies, out);
            }
            (
                FrameKind::Control(ControlSubclass::Answer),
                CallState::Accepted | CallState::Outgoing,
            ) => self.link_up(now_ms, i, out),
            _ => {}
        }
    }

    fn link_up(&mut self, now_ms: u64, i: usize, out: &mut dyn Transmit) {
        if self.up_count() >= self.config.max_legs {
            let leg = &mut self.legs[i];
            leg.call.down_reason = Some(DownReason::Local);
            leg.closing = true;
            leg.call.send_final(
                now_ms,
                IaxSubclass::Hangup,
                &reject_ies("Bridge full", Q850_NO_CIRCUIT),
                out,
            );
            return;
        }
        let me = self.config.node_number.clone();
        let leg = &mut self.legs[i];
        leg.call.state = CallState::Up;
        leg.was_up = true;
        leg.key = KeyState::default();
        leg.tx = TxState::default();
        leg.jitter = JitterBuffer::new(self.config.jitter_target_ms);
        let local = leg.call.local_call;
        let id = leg.link_id();
        leg.call
            .send_reliable(now_ms, FrameKind::Text(0), &text::wire(text::NEWKEY1), out);
        let e = Event::LegUp {
            leg: LegId(local),
            kind: LegKind::Node,
            role: leg.role,
            peer: leg.call.peer,
            username: leg.username.clone(),
            calling_number: leg.calling_number.clone(),
            calling_name: String::new(),
        };
        self.emit(e);
        // As the side that ran the connect command (link pcap 13-15):
        // COMPLETE, our link list, CONNECTED, to every node link we send to
        // (a monitor target gets none: link pcap 485-493).
        self.send_telemetry(now_ms, &text::telemetry_complete(&me), None, out);
        self.links_dirty = false;
        self.send_link_lists(now_ms, out);
        self.send_telemetry(now_ms, &text::telemetry_connected(&me, &id), None, out);
        self.announce_link(now_ms, super::announce::connected, &id);
    }

    /// Sends a telemetry TEXT to every Up node link we send audio to,
    /// except `except` (our call number).
    pub(super) fn send_telemetry(
        &mut self,
        now_ms: u64,
        s: &str,
        except: Option<u16>,
        out: &mut dyn Transmit,
    ) {
        if self.config.node_number.is_empty() {
            return;
        }
        let payload = text::wire(s);
        for l in self
            .legs
            .iter_mut()
            .filter(|l| l.gets_telemetry() && Some(l.call.local_call) != except)
        {
            l.call
                .send_reliable(now_ms, FrameKind::Text(0), &payload, out);
        }
    }

    /// Setup timeouts and delayed HANGUPs.
    pub(super) fn link_timers(&mut self, now_ms: u64, out: &mut dyn Transmit) {
        for l in &mut self.legs {
            if l.call.is_dead() {
                continue;
            }
            if let Some(t) = l.disconnect_at {
                if now_ms >= t {
                    l.disconnect_at = None;
                    l.call
                        .send_final(now_ms, IaxSubclass::Hangup, &hangup_ies(), out);
                }
            }
            let Some(o) = &l.outbound else { continue };
            let setting_up = matches!(l.call.state, CallState::Outgoing | CallState::Accepted);
            if setting_up && now_ms >= o.deadline_ms {
                l.call.down_reason = Some(DownReason::SetupTimeout);
                if l.call.remote_call != 0 {
                    l.call
                        .send_final(now_ms, IaxSubclass::Hangup, &hangup_ies(), out);
                } else {
                    l.call.kill(DownReason::SetupTimeout);
                }
            }
        }
    }

    /// One line for `*70`: `node 123456: T1998,R1999` or `node 123456: no
    /// links`.
    pub fn status_text(&self) -> String {
        let entries: Vec<String> = self
            .legs
            .iter()
            .filter(|l| l.is_listed())
            .map(|l| {
                let mut s = String::from(match l.role {
                    LegRole::Transceive => "T",
                    LegRole::MonitorOnly => "R",
                });
                s.push_str(&l.link_id());
                s
            })
            .collect();
        let me = &self.config.node_number;
        if entries.is_empty() {
            alloc::format!("node {me}: no links")
        } else {
            alloc::format!("node {me}: {}", entries.join(","))
        }
    }
}

impl Leg {
    pub(super) fn is_startup_attempt(&self) -> bool {
        self.outbound.as_ref().is_some_and(|o| o.startup)
    }
}

/// Link HANGUP: only CAUSECODE 0, as ASL3 sends (link pcap 473).
fn hangup_ies() -> Vec<u8> {
    ie::encode_to_vec(&[Ie::CauseCode(0)]).unwrap_or_default()
}
