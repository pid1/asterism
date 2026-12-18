//! One IAX2 call: sequence numbers, timestamps and the reliability layer
//! (RFC 5456 sections 7 and 8.1.1).
//!
//! # Sequence and acknowledgement rules
//!
//! Outbound: every full frame consumes an oseqno and is queued for
//! retransmission, except ACK, INVAL, VNAK, TXCNT and TXACC (RFC 5456
//! section 7: they "do not change the message count") and the stateless
//! CALLTOKEN reply, which is sent by the node outside any call. Queued frames
//! are retransmitted with the 'R' bit at 500 ms, doubling to at most 4 s; after
//! [`MAX_RETRANSMITS`] retransmissions the call dies. Retransmissions carry
//! the current iseqno.
//!
//! Inbound, every full frame's iseqno acknowledges each queued frame whose
//! oseqno is before it (modulo 256). That is the primary ACK match (ASL3 has
//! been seen ACKing with a different timestamp); an ACK additionally
//! acknowledges queued frames carrying its timestamp as a secondary path.
//! Inbound timestamps are never used for ordering. Then:
//!
//! | Frame | Seq check | iseqno += 1 | Reply |
//! |---|---|---|---|
//! | ACK | no | no | none |
//! | INVAL | no | no | none; call dies |
//! | VNAK | no | no | retransmit queued frames with oseqno >= its iseqno |
//! | TXCNT, TXACC | no | no | none (transfers unsupported) |
//! | PING | yes | yes | PONG (implicit ACK) echoing its timestamp |
//! | LAGRQ | yes | yes | LAGRP (implicit ACK) echoing its timestamp |
//! | unknown/unsupported IAX subclass | yes | yes | UNSUPPORT with IAX UNKNOWN (implicit ACK) |
//! | everything else (NEW, AUTHREP, HANGUP, REJECT, ACCEPT, PONG, LAGRP, control, voice, DTMF, text, video, ...) | yes | yes | ACK echoing its timestamp, then any other response |
//!
//! Sequence check: oseqno equal to our iseqno is accepted; one "behind"
//! (a duplicate) is re-ACKed and not processed; one "ahead" gets a VNAK and is
//! dropped.

use alloc::vec::Vec;
use core::net::SocketAddr;

use crate::format;
use crate::frame::{FrameKind, FullFrame, IaxSubclass, MiniFrame};

/// Sends datagrams. Implemented by the platform (a UDP socket) or by tests.
pub trait Transmit {
    /// Sends one datagram to `to`. Errors are the platform's to log; the
    /// reliability layer will retransmit anything that mattered.
    fn send(&mut self, to: SocketAddr, datagram: &[u8]);
}

/// Unacknowledged frames held per call; overflow ends the call.
pub const RETRANSMIT_QUEUE_CAP: usize = 16;
/// First retransmission delay.
pub const RETRANSMIT_INITIAL_MS: u64 = 500;
/// Largest retransmission delay.
pub const RETRANSMIT_MAX_MS: u64 = 4_000;
/// Retransmissions before giving up.
pub const MAX_RETRANSMITS: u8 = 5;
/// Interval between our PINGs on an Up call (ASL3: about 21 s).
pub const PING_INTERVAL_MS: u64 = 20_000;
/// Interval between our LAGRQs on an Up call (ASL3: 10 s).
pub const LAGRQ_INTERVAL_MS: u64 = 10_000;
/// A call with no datagram from the peer for this long dies.
pub const PEER_TIMEOUT_MS: u64 = 60_000;
/// Least time between two VNAKs we send on one call.
const VNAK_HOLDOFF_MS: u64 = 500;

/// Setup state of a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CallState {
    /// AUTHREQ sent, waiting for AUTHREP.
    AwaitingAuth,
    /// Waiting for the Auth plugin's asynchronous decision.
    AuthPendingExternal,
    /// ACCEPT and ANSWER sent: the call is a bridge leg.
    Up,
    /// We sent REJECT or HANGUP and wait for it to be acknowledged.
    HangingUp,
    /// Finished; the node removes it.
    Dead,
    /// Outbound: NEW sent, waiting for CALLTOKEN, ACCEPT or REJECT.
    Outgoing,
    /// Outbound: ACCEPT received, waiting for ANSWER.
    Accepted,
}

/// Why a call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DownReason {
    /// The peer sent HANGUP.
    PeerHangup,
    /// The peer sent INVAL.
    Inval,
    /// A frame was retransmitted [`MAX_RETRANSMITS`] times without an ACK.
    RetransmitTimeout,
    /// Nothing heard from the peer for [`PEER_TIMEOUT_MS`].
    PeerTimeout,
    /// More than [`RETRANSMIT_QUEUE_CAP`] frames were unacknowledged.
    QueueOverflow,
    /// We hung up or rejected the call.
    Local,
    /// Outbound: the peer sent REJECT (or HANGUP before ANSWER) with this
    /// Q.850 CAUSECODE (0 if absent).
    Rejected {
        /// Q.850 cause code.
        code: u8,
    },
    /// Outbound: the peer asked for authentication (AUTHREQ). Node links
    /// have no secret, so the link fails.
    AuthRequested,
    /// Outbound: not answered within the setup timeout.
    SetupTimeout,
}

impl core::fmt::Display for DownReason {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            DownReason::PeerHangup => "peer hung up",
            DownReason::Inval => "peer sent INVAL",
            DownReason::RetransmitTimeout => "retransmit timeout",
            DownReason::PeerTimeout => "peer silent for 60 s",
            DownReason::QueueOverflow => "retransmit queue overflow",
            DownReason::Local => "hung up locally",
            DownReason::Rejected { code } => return write!(f, "rejected by peer (cause {code})"),
            DownReason::AuthRequested => "peer asked for authentication",
            DownReason::SetupTimeout => "not answered in time",
        })
    }
}

#[derive(Debug, Clone)]
struct Unacked {
    bytes: Vec<u8>,
    oseqno: u8,
    ts: u32,
    next_ms: u64,
    interval_ms: u64,
    retries: u8,
    max_retries: u8,
}

/// Result of [`Call::receive`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rx {
    /// In-order frame that the caller must process (and ACK or answer).
    Deliver,
    /// Fully handled here (ACK, VNAK, duplicate, out of order, ...).
    Handled,
}

/// Index of `seq` relative to `base` in modulo-256 sequence space:
/// 0..=127 is "at or after", 128..=255 is "before".
fn seq_diff(seq: u8, base: u8) -> u8 {
    seq.wrapping_sub(base)
}

/// True for full frames that do not consume a sequence number.
pub fn is_unsequenced(kind: &FrameKind) -> bool {
    matches!(
        kind,
        FrameKind::Iax(
            IaxSubclass::Ack
                | IaxSubclass::Inval
                | IaxSubclass::Vnak
                | IaxSubclass::TxCnt
                | IaxSubclass::TxAcc
        )
    )
}

/// One IAX2 call. See the module docs for the rules it implements.
#[derive(Debug, Clone)]
pub struct Call {
    /// Our call number (source call in frames we send).
    pub local_call: u16,
    /// The peer's call number.
    pub remote_call: u16,
    /// The peer's address.
    pub peer: SocketAddr,
    /// Setup state.
    pub state: CallState,
    /// Why the call ended, once [`CallState::Dead`] or hanging up.
    pub down_reason: Option<DownReason>,
    /// Media format of the full VOICE frames we send (μ-law unless the
    /// node negotiated a plugin codec).
    pub voice_format: u32,
    created_ms: u64,
    oseqno: u8,
    iseqno: u8,
    last_full_ts: Option<u32>,
    queue: Vec<Unacked>,
    last_rx_ms: u64,
    last_ping_ms: u64,
    last_lagrq_ms: u64,
    last_vnak_ms: Option<u64>,
    /// Last reconstructed inbound voice timestamp (None before the first
    /// full voice frame).
    rx_voice_ts: Option<u32>,
    tx_voice_ts: Option<u32>,
    tx_in_burst: bool,
}

impl Call {
    /// A call created by an inbound NEW (whose oseqno 0 is already counted:
    /// our iseqno starts at 1).
    pub fn new_inbound(now_ms: u64, local_call: u16, remote_call: u16, peer: SocketAddr) -> Self {
        Call {
            local_call,
            remote_call,
            peer,
            state: CallState::AwaitingAuth,
            down_reason: None,
            voice_format: format::ULAW,
            created_ms: now_ms,
            oseqno: 0,
            iseqno: 1,
            last_full_ts: None,
            queue: Vec::new(),
            last_rx_ms: now_ms,
            last_ping_ms: now_ms,
            last_lagrq_ms: now_ms,
            last_vnak_ms: None,
            rx_voice_ts: None,
            tx_voice_ts: None,
            tx_in_burst: false,
        }
    }

    /// A call we place (outbound NEW). The peer's call number is learned
    /// from its first reply.
    pub fn new_outbound(now_ms: u64, local_call: u16, peer: SocketAddr) -> Self {
        let mut c = Call::new_inbound(now_ms, local_call, 0, peer);
        c.state = CallState::Outgoing;
        c.iseqno = 0;
        c
    }

    /// Sends NEW (to call 0) and keeps retransmitting it with back-off
    /// (0.5 s doubling to 4 s) without a retry limit: the caller bounds it
    /// with its own setup timeout.
    pub fn send_new(&mut self, now_ms: u64, payload: &[u8], out: &mut dyn Transmit) {
        let ts = self.next_full_ts(now_ms);
        self.send_reliable_ts_retries(
            now_ms,
            FrameKind::Iax(IaxSubclass::New),
            ts,
            payload,
            u8::MAX,
            out,
        );
    }

    /// After a CALLTOKEN reply: forget the first NEW and start the sequence
    /// space again (the re-sent NEW goes out with oseqno 0, same source call
    /// number; the call clock keeps running, as ASL3 does as a caller).
    pub fn restart_for_token(&mut self) {
        self.queue.clear();
        self.oseqno = 0;
        self.iseqno = 0;
        self.remote_call = 0;
    }

    /// Milliseconds since the call was created, as a 32-bit IAX2 timestamp.
    pub fn rel_ms(&self, now_ms: u64) -> u32 {
        now_ms.saturating_sub(self.created_ms) as u32
    }

    /// Unacknowledged frames held.
    pub fn queue_len(&self) -> usize {
        self.queue.len()
    }

    /// Next expected inbound sequence number.
    pub fn iseqno(&self) -> u8 {
        self.iseqno
    }

    /// Next outbound sequence number.
    pub fn oseqno(&self) -> u8 {
        self.oseqno
    }

    /// Marks the call dead (first reason wins).
    pub fn kill(&mut self, reason: DownReason) {
        if self.down_reason.is_none() {
            self.down_reason = Some(reason);
        }
        self.state = CallState::Dead;
    }

    /// True once dead.
    pub fn is_dead(&self) -> bool {
        self.state == CallState::Dead
    }

    fn next_full_ts(&mut self, now_ms: u64) -> u32 {
        let now = self.rel_ms(now_ms);
        let ts = match self.last_full_ts {
            Some(last) if now <= last => last.wrapping_add(1),
            _ => now,
        };
        self.last_full_ts = Some(ts);
        ts
    }

    /// Sends a reliable full frame with timestamp `ts` (or a fresh one).
    fn send_reliable_ts(
        &mut self,
        now_ms: u64,
        kind: FrameKind,
        ts: u32,
        payload: &[u8],
        out: &mut dyn Transmit,
    ) {
        self.send_reliable_ts_retries(now_ms, kind, ts, payload, MAX_RETRANSMITS, out);
    }

    fn send_reliable_ts_retries(
        &mut self,
        now_ms: u64,
        kind: FrameKind,
        ts: u32,
        payload: &[u8],
        max_retries: u8,
        out: &mut dyn Transmit,
    ) {
        if self.is_dead() {
            return;
        }
        if self.queue.len() >= RETRANSMIT_QUEUE_CAP {
            self.kill(DownReason::QueueOverflow);
            return;
        }
        let f = FullFrame {
            src_call: self.local_call,
            dst_call: self.remote_call,
            retransmit: false,
            timestamp: ts,
            oseqno: self.oseqno,
            iseqno: self.iseqno,
            kind,
            payload,
        };
        let Ok(bytes) = crate::Frame::Full(f).to_vec() else {
            return;
        };
        out.send(self.peer, &bytes);
        self.queue.push(Unacked {
            bytes,
            oseqno: self.oseqno,
            ts,
            next_ms: now_ms.saturating_add(RETRANSMIT_INITIAL_MS),
            interval_ms: RETRANSMIT_INITIAL_MS,
            retries: 0,
            max_retries,
        });
        self.oseqno = self.oseqno.wrapping_add(1);
    }

    /// Sends a reliable full frame with a fresh, strictly increasing
    /// timestamp.
    pub fn send_reliable(
        &mut self,
        now_ms: u64,
        kind: FrameKind,
        payload: &[u8],
        out: &mut dyn Transmit,
    ) {
        let ts = self.next_full_ts(now_ms);
        self.send_reliable_ts(now_ms, kind, ts, payload, out);
    }

    /// Sends a frame that does not consume a sequence number (ACK, VNAK).
    fn send_unsequenced(&self, sub: IaxSubclass, ts: u32, out: &mut dyn Transmit) {
        let f = FullFrame {
            src_call: self.local_call,
            dst_call: self.remote_call,
            retransmit: false,
            timestamp: ts,
            oseqno: self.oseqno,
            iseqno: self.iseqno,
            kind: FrameKind::Iax(sub),
            payload: &[],
        };
        if let Ok(bytes) = crate::Frame::Full(f).to_vec() {
            out.send(self.peer, &bytes);
        }
    }

    /// Sends an ACK echoing `ts`.
    pub fn send_ack(&self, ts: u32, out: &mut dyn Transmit) {
        self.send_unsequenced(IaxSubclass::Ack, ts, out);
    }

    /// Sends a VNAK, at most once per 500 ms.
    pub fn send_vnak(&mut self, now_ms: u64, out: &mut dyn Transmit) {
        if self
            .last_vnak_ms
            .is_some_and(|t| now_ms.saturating_sub(t) < VNAK_HOLDOFF_MS)
        {
            return;
        }
        self.last_vnak_ms = Some(now_ms);
        let ts = self.rel_ms(now_ms);
        self.send_unsequenced(IaxSubclass::Vnak, ts, out);
    }

    fn ack_through(&mut self, iseqno: u8) {
        // Acknowledge frames with oseqno before `iseqno`. Only frames we
        // actually have outstanding (at most 16 back) can match.
        self.queue.retain(|u| {
            let d = seq_diff(iseqno, u.oseqno);
            !(1..=128).contains(&d)
        });
    }

    /// RFC 5456 section 6.9.3: resend every queued frame with oseqno at or
    /// after the VNAK's iseqno.
    fn retransmit_from(&mut self, from_seq: u8, out: &mut dyn Transmit) {
        let iseqno = self.iseqno;
        for u in &mut self.queue {
            if seq_diff(u.oseqno, from_seq) < 128 {
                refresh_for_retransmit(&mut u.bytes, iseqno);
                out.send(self.peer, &u.bytes);
            }
        }
    }

    /// Processes the reliability part of an inbound full frame addressed to
    /// this call. See the module table.
    pub fn receive(&mut self, now_ms: u64, f: &FullFrame<'_>, out: &mut dyn Transmit) -> Rx {
        self.last_rx_ms = now_ms;
        self.ack_through(f.iseqno);
        match f.kind {
            FrameKind::Iax(IaxSubclass::Ack) => {
                self.queue.retain(|u| u.ts != f.timestamp);
                return Rx::Handled;
            }
            FrameKind::Iax(IaxSubclass::Inval) => {
                self.kill(DownReason::Inval);
                return Rx::Handled;
            }
            FrameKind::Iax(IaxSubclass::Vnak) => {
                self.retransmit_from(f.iseqno, out);
                return Rx::Handled;
            }
            FrameKind::Iax(IaxSubclass::TxCnt | IaxSubclass::TxAcc) => return Rx::Handled,
            _ => {}
        }
        let d = seq_diff(f.oseqno, self.iseqno);
        if d == 0 {
            self.iseqno = self.iseqno.wrapping_add(1);
            Rx::Deliver
        } else if d >= 128 {
            // Duplicate of something already processed: re-ACK only.
            self.send_ack(f.timestamp, out);
            Rx::Handled
        } else {
            self.send_vnak(now_ms, out);
            Rx::Handled
        }
    }

    /// Notes a datagram (e.g. a mini frame) from the peer for liveness.
    pub fn touch(&mut self, now_ms: u64) {
        self.last_rx_ms = now_ms;
    }

    /// Runs retransmit, ping and liveness timers.
    pub fn tick(&mut self, now_ms: u64, out: &mut dyn Transmit) {
        if self.is_dead() {
            return;
        }
        if now_ms.saturating_sub(self.last_rx_ms) >= PEER_TIMEOUT_MS {
            self.kill(DownReason::PeerTimeout);
            return;
        }
        let peer = self.peer;
        let iseqno = self.iseqno;
        let mut give_up = false;
        for u in &mut self.queue {
            if now_ms < u.next_ms {
                continue;
            }
            if u.retries >= u.max_retries {
                give_up = true;
                break;
            }
            refresh_for_retransmit(&mut u.bytes, iseqno);
            out.send(peer, &u.bytes);
            u.retries += 1;
            u.interval_ms = (u.interval_ms * 2).min(RETRANSMIT_MAX_MS);
            u.next_ms = now_ms.saturating_add(u.interval_ms);
        }
        if give_up {
            self.kill(DownReason::RetransmitTimeout);
            return;
        }
        if self.state == CallState::HangingUp && self.queue.is_empty() {
            self.kill(DownReason::Local);
            return;
        }
        if self.state == CallState::Up {
            if now_ms.saturating_sub(self.last_lagrq_ms) >= LAGRQ_INTERVAL_MS {
                self.last_lagrq_ms = now_ms;
                self.send_reliable(now_ms, FrameKind::Iax(IaxSubclass::LagRq), &[], out);
            }
            if now_ms.saturating_sub(self.last_ping_ms) >= PING_INTERVAL_MS {
                self.last_ping_ms = now_ms;
                self.send_reliable(now_ms, FrameKind::Iax(IaxSubclass::Ping), &[], out);
            }
        }
    }

    /// Replies to PING with PONG, or LAGRQ with LAGRP, echoing `ts`.
    pub fn send_echo_reply(
        &mut self,
        now_ms: u64,
        sub: IaxSubclass,
        ts: u32,
        out: &mut dyn Transmit,
    ) {
        self.send_reliable_ts(now_ms, FrameKind::Iax(sub), ts, &[], out);
    }

    /// Sends REJECT or HANGUP (with IEs) and waits for its ACK.
    pub fn send_final(
        &mut self,
        now_ms: u64,
        sub: IaxSubclass,
        ies: &[u8],
        out: &mut dyn Transmit,
    ) {
        self.send_reliable(now_ms, FrameKind::Iax(sub), ies, out);
        if !self.is_dead() {
            self.state = CallState::HangingUp;
            self.down_reason.get_or_insert(DownReason::Local);
        }
    }

    // ---- Voice ----

    /// Sends one 20 ms frame (in [`Call::voice_format`]) of an outbound burst. `frame_ms` is the
    /// bridge's frame clock (absolute ms); the timestamp is derived from it
    /// and never goes backwards. The first frame of a burst, and any frame
    /// whose timestamp changes the upper 16 bits, goes as a full VOICE frame;
    /// the rest as mini frames.
    pub fn send_voice(
        &mut self,
        now_ms: u64,
        frame_ms: u64,
        payload: &[u8],
        out: &mut dyn Transmit,
    ) {
        let rel = self.rel_ms(frame_ms);
        let ts = match self.tx_voice_ts {
            Some(last) if self.tx_in_burst => last.wrapping_add(20),
            Some(last) => rel.max(last.wrapping_add(20)),
            None => rel,
        };
        let full =
            !self.tx_in_burst || self.tx_voice_ts.map_or(true, |last| last >> 16 != ts >> 16);
        self.tx_voice_ts = Some(ts);
        self.tx_in_burst = true;
        if full {
            if self.last_full_ts.map_or(true, |l| ts > l) {
                self.last_full_ts = Some(ts);
            }
            self.send_reliable_ts(
                now_ms,
                FrameKind::Voice(self.voice_format),
                ts,
                payload,
                out,
            );
        } else {
            let m = MiniFrame {
                src_call: self.local_call,
                timestamp: ts as u16,
                payload,
            };
            if let Ok(bytes) = crate::Frame::Mini(m).to_vec() {
                out.send(self.peer, &bytes);
            }
        }
    }

    /// Ends the current outbound voice burst: the next frame is sent full.
    pub fn end_voice_burst(&mut self) {
        self.tx_in_burst = false;
    }

    /// Records a full voice frame's timestamp (for mini-frame reconstruction).
    pub fn note_full_voice(&mut self, ts: u32) {
        self.rx_voice_ts = Some(ts);
    }

    /// Reconstructs a mini frame's 32-bit timestamp from its low 16 bits,
    /// or `None` if no full voice frame has been seen yet.
    pub fn mini_timestamp(&mut self, low: u16) -> Option<u32> {
        let last = self.rx_voice_ts?;
        let ts = reconstruct_ts(last, low);
        if ts.wrapping_sub(last) < 0x8000_0000 {
            self.rx_voice_ts = Some(ts);
        }
        Some(ts)
    }
}

/// Picks the 32-bit timestamp with low 16 bits `low` that is closest to
/// `last` (so a mini frame just after a 16-bit wrap gets the next high half,
/// and a late one from just before it keeps the previous high half).
pub fn reconstruct_ts(last: u32, low: u16) -> u32 {
    let candidate = (last & 0xffff_0000) | u32::from(low);
    let diff = candidate.wrapping_sub(last) as i32;
    if diff < -0x8000 {
        candidate.wrapping_add(0x1_0000)
    } else if diff >= 0x8000 {
        candidate.wrapping_sub(0x1_0000)
    } else {
        candidate
    }
}

/// Sets the 'R' bit and refreshes the iseqno of a stored full frame.
fn refresh_for_retransmit(bytes: &mut [u8], iseqno: u8) {
    if let Some(b) = bytes.get_mut(2) {
        *b |= 0x80;
    }
    if let Some(b) = bytes.get_mut(9) {
        *b = iseqno;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::frame::{ControlSubclass, Frame};
    use alloc::vec;
    use core::net::{IpAddr, Ipv4Addr};

    #[derive(Default)]
    pub(crate) struct Rec(pub Vec<(SocketAddr, Vec<u8>)>);
    impl Transmit for Rec {
        fn send(&mut self, to: SocketAddr, d: &[u8]) {
            self.0.push((to, d.to_vec()));
        }
    }
    impl Rec {
        pub(crate) fn fulls(&self) -> Vec<FullFrame<'_>> {
            self.0
                .iter()
                .filter_map(|(_, d)| match Frame::parse(d) {
                    Ok(Frame::Full(f)) => Some(f),
                    _ => None,
                })
                .collect()
        }
    }

    fn peer() -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 9)), 4569)
    }

    fn frame(kind: FrameKind, ts: u32, oseqno: u8, iseqno: u8) -> FullFrame<'static> {
        FullFrame {
            src_call: 77,
            dst_call: 5,
            retransmit: false,
            timestamp: ts,
            oseqno,
            iseqno,
            kind,
            payload: &[],
        }
    }

    fn up_call() -> Call {
        let mut c = Call::new_inbound(1_000, 5, 77, peer());
        c.state = CallState::Up;
        c
    }

    #[test]
    fn in_order_duplicate_and_out_of_order() {
        let mut c = up_call();
        let mut out = Rec::default();
        let ctl = FrameKind::Control(ControlSubclass::Key);
        assert_eq!(
            c.receive(1_010, &frame(ctl, 10, 1, 0), &mut out),
            Rx::Deliver
        );
        assert_eq!(c.iseqno(), 2);
        assert!(out.0.is_empty());
        // Duplicate: re-ACK echoing its timestamp, not delivered.
        assert_eq!(
            c.receive(1_020, &frame(ctl, 10, 1, 0), &mut out),
            Rx::Handled
        );
        let f = out.fulls();
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].kind, FrameKind::Iax(IaxSubclass::Ack));
        assert_eq!((f[0].timestamp, f[0].iseqno), (10, 2));
        // Ahead: VNAK, dropped, iseqno unchanged.
        assert_eq!(
            c.receive(1_030, &frame(ctl, 30, 4, 0), &mut out),
            Rx::Handled
        );
        let f = out.fulls();
        assert_eq!(f[1].kind, FrameKind::Iax(IaxSubclass::Vnak));
        assert_eq!(f[1].iseqno, 2);
        assert_eq!(c.iseqno(), 2);
        // ACK does not consume a sequence number.
        let ack = frame(FrameKind::Iax(IaxSubclass::Ack), 5, 2, 0);
        assert_eq!(c.receive(1_040, &ack, &mut out), Rx::Handled);
        assert_eq!(c.iseqno(), 2);
    }

    #[test]
    fn sequence_wraps() {
        let mut c = up_call();
        let mut out = Rec::default();
        c.iseqno = 255;
        let ctl = FrameKind::Control(ControlSubclass::Unkey);
        assert_eq!(
            c.receive(1_010, &frame(ctl, 1, 255, 0), &mut out),
            Rx::Deliver
        );
        assert_eq!(c.iseqno(), 0);
        assert_eq!(
            c.receive(1_010, &frame(ctl, 2, 0, 0), &mut out),
            Rx::Deliver
        );
        assert_eq!(
            c.receive(1_010, &frame(ctl, 1, 255, 0), &mut out),
            Rx::Handled
        );
        assert_eq!(out.fulls()[0].kind, FrameKind::Iax(IaxSubclass::Ack));
    }

    #[test]
    fn ack_by_iseqno_and_by_timestamp() {
        let mut c = up_call();
        let mut out = Rec::default();
        for i in 0..4 {
            c.send_reliable(1_000 + i, FrameKind::Iax(IaxSubclass::Ping), &[], &mut out);
        }
        assert_eq!(c.queue_len(), 4);
        let tss: Vec<u32> = out.fulls().iter().map(|f| f.timestamp).collect();
        assert_eq!(tss, vec![0, 1, 2, 3]);
        // A frame with iseqno 2 acknowledges oseqno 0 and 1.
        let ctl = FrameKind::Control(ControlSubclass::Answer);
        c.receive(1_010, &frame(ctl, 1, 1, 2), &mut out);
        assert_eq!(c.queue_len(), 2);
        // An ACK whose iseqno acknowledges nothing new still matches by
        // timestamp (oseqno 3 has timestamp 3).
        let ack = frame(FrameKind::Iax(IaxSubclass::Ack), 3, 2, 2);
        c.receive(1_020, &ack, &mut out);
        assert_eq!(c.queue_len(), 1);
        // A stale iseqno (before everything) acknowledges nothing.
        c.receive(
            1_030,
            &frame(FrameKind::Iax(IaxSubclass::Ack), 999, 2, 0),
            &mut out,
        );
        assert_eq!(c.queue_len(), 1);
    }

    #[test]
    fn retransmit_schedule_and_give_up() {
        let mut c = up_call();
        let mut out = Rec::default();
        c.last_ping_ms = u64::MAX / 2; // keep pings out of the way
        c.last_lagrq_ms = u64::MAX / 2;
        c.send_reliable(
            1_000,
            FrameKind::Control(ControlSubclass::Key),
            &[],
            &mut out,
        );
        let first = out.0[0].1.clone();
        let mut sent_at = Vec::new();
        for t in (1_000..20_000).step_by(10) {
            let before = out.0.len();
            c.touch(t);
            c.tick(t, &mut out);
            if out.0.len() > before {
                sent_at.push(t - 1_000);
                let d = &out.0.last().unwrap().1;
                assert_eq!(d[2] & 0x80, 0x80, "R bit set");
                assert_eq!(d[3..], first[3..]);
            }
            if c.is_dead() {
                assert_eq!(c.down_reason, Some(DownReason::RetransmitTimeout));
                assert_eq!(t - 1_000, 15_500);
                break;
            }
        }
        assert_eq!(sent_at, vec![500, 1_500, 3_500, 7_500, 11_500]);
        assert!(c.is_dead());
    }

    #[test]
    fn vnak_retransmits_everything_queued() {
        let mut c = up_call();
        let mut out = Rec::default();
        for i in 0..3 {
            c.send_reliable(1_000 + i, FrameKind::Text(0), b"x", &mut out);
        }
        out.0.clear();
        c.receive(
            1_010,
            &frame(FrameKind::Iax(IaxSubclass::Vnak), 9, 1, 1),
            &mut out,
        );
        // oseqno 0 was acknowledged by iseqno 1; 1 and 2 are resent.
        let f = out.fulls();
        assert_eq!(f.len(), 2);
        assert!(f.iter().all(|f| f.retransmit));
        assert_eq!((f[0].oseqno, f[1].oseqno), (1, 2));
    }

    #[test]
    fn queue_overflow_kills() {
        let mut c = up_call();
        let mut out = Rec::default();
        for i in 0..RETRANSMIT_QUEUE_CAP as u64 + 1 {
            c.send_reliable(1_000 + i, FrameKind::Text(0), b"x", &mut out);
        }
        assert!(c.is_dead());
        assert_eq!(c.down_reason, Some(DownReason::QueueOverflow));
        assert_eq!(c.queue_len(), RETRANSMIT_QUEUE_CAP);
    }

    #[test]
    fn inval_kills_and_liveness() {
        let mut c = up_call();
        let mut out = Rec::default();
        c.receive(
            1_010,
            &frame(FrameKind::Iax(IaxSubclass::Inval), 1, 0, 0),
            &mut out,
        );
        assert_eq!(c.down_reason, Some(DownReason::Inval));
        let mut c = up_call();
        c.tick(1_000 + PEER_TIMEOUT_MS - 1, &mut out);
        assert!(!c.is_dead());
        c.tick(1_000 + PEER_TIMEOUT_MS, &mut out);
        assert_eq!(c.down_reason, Some(DownReason::PeerTimeout));
    }

    #[test]
    fn lagrq_every_10s_and_ping_every_20s_when_up() {
        let mut c = up_call();
        let mut out = Rec::default();
        let mut sent = Vec::new();
        for t in (1_000..=41_000).step_by(20) {
            let before = out.0.len();
            c.touch(t);
            c.tick(t, &mut out);
            for (_, d) in &out.0[before..] {
                if let Ok(Frame::Full(f)) = Frame::parse(d) {
                    if !f.retransmit {
                        sent.push((t - 1_000, f.kind));
                        // Peer acknowledges at once.
                        c.ack_through(f.oseqno.wrapping_add(1));
                    }
                }
            }
        }
        let lag = FrameKind::Iax(IaxSubclass::LagRq);
        let ping = FrameKind::Iax(IaxSubclass::Ping);
        assert_eq!(
            sent,
            vec![
                (10_000, lag),
                (20_000, lag),
                (20_000, ping),
                (30_000, lag),
                (40_000, lag),
                (40_000, ping)
            ]
        );
    }

    #[test]
    fn mini_timestamp_wrap() {
        assert_eq!(reconstruct_ts(0x0000_fff0, 0x0004), 0x0001_0004);
        assert_eq!(reconstruct_ts(0x0001_0004, 0xfff0), 0x0000_fff0);
        assert_eq!(reconstruct_ts(0x0001_0004, 0x0018), 0x0001_0018);
        assert_eq!(reconstruct_ts(0xffff_fff0, 0x0004), 0x0000_0004);
        assert_eq!(reconstruct_ts(0, 0xfff0), 0xffff_fff0);

        let mut c = up_call();
        assert_eq!(c.mini_timestamp(10), None);
        c.note_full_voice(0x0002_ffd8);
        assert_eq!(c.mini_timestamp(0xffec), Some(0x0002_ffec));
        assert_eq!(c.mini_timestamp(0x0000), Some(0x0003_0000));
        assert_eq!(c.mini_timestamp(0x0014), Some(0x0003_0014));
        // A late frame from before the wrap.
        assert_eq!(c.mini_timestamp(0xfff0), Some(0x0002_fff0));
        assert_eq!(c.mini_timestamp(0x0028), Some(0x0003_0028));
    }

    #[test]
    fn outbound_voice_full_then_mini_and_full_on_high_bits_change() {
        let mut c = Call::new_inbound(0, 5, 77, peer());
        c.state = CallState::Up;
        let mut out = Rec::default();
        let payload = [0xffu8; 160];
        // Start a burst just below a 16-bit boundary.
        let start = 0xffd8u64; // 65496
        for i in 0..4u64 {
            let t = start + i * 20;
            c.send_voice(t, t, &payload, &mut out);
        }
        let kinds: Vec<(bool, u32)> = out
            .0
            .iter()
            .map(|(_, d)| match Frame::parse(d).unwrap() {
                Frame::Full(f) => (true, f.timestamp),
                Frame::Mini(m) => (false, u32::from(m.timestamp)),
                _ => panic!(),
            })
            .collect();
        assert_eq!(
            kinds,
            vec![
                (true, 0xffd8),
                (false, 0xffec),
                (true, 0x1_0000),
                (false, 0x0014)
            ]
        );
        // A new burst starts with a full frame and never goes backwards.
        c.end_voice_burst();
        out.0.clear();
        c.send_voice(10, 10, &payload, &mut out);
        let Ok(Frame::Full(f)) = Frame::parse(&out.0[0].1) else {
            panic!()
        };
        assert_eq!(f.timestamp, 0x1_0028);
        assert_eq!(f.kind, FrameKind::Voice(format::ULAW));
    }
}
