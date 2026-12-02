//! Call-setup trace (issue #58): one log line for every call-setup frame
//! the board receives or sends (NEW, CALLTOKEN, AUTHREQ, AUTHREP, ACCEPT,
//! REJECT, INVAL), with the board's millisecond clock, so the board's side
//! of a failing call can be lined up with a client capture. Logs call
//! numbers, sequence numbers and the CALLTOKEN's length; never token,
//! challenge or MD5 values. Rate-limited per direction.
//!
//! The node thread (received frames) and the sender thread (sent frames)
//! only record a few fields; the line is formatted later by the logger on
//! the main task, off the audio path.

use std::net::SocketAddr;

use asterism_core::frame::IaxSubclass;
use asterism_core::ie;
use asterism_core::{Frame, FrameKind};

/// Setup frames traced per minute and direction at most; the rest are
/// counted.
const PER_MIN: u32 = 60;

/// One traced frame, or how many were not traced.
#[derive(Debug, Clone)]
pub enum SetupLine {
    /// A call-setup frame.
    Frame {
        /// Board clock, ms.
        at_ms: u64,
        /// "rx" or "tx".
        dir: &'static str,
        /// Which IAX frame.
        sub: IaxSubclass,
        /// The other end.
        peer: SocketAddr,
        /// Source call number.
        src_call: u16,
        /// Destination call number.
        dst_call: u16,
        /// Outbound sequence number.
        oseq: u8,
        /// Inbound sequence number.
        iseq: u8,
        /// For NEW and CALLTOKEN: the CALLTOKEN IE's length, `None` if
        /// absent. `None` outside those two.
        token: Option<Option<usize>>,
        /// R bit.
        retransmit: bool,
    },
    /// Frames not traced in the last minute in one direction.
    Suppressed {
        /// "rx" or "tx".
        dir: &'static str,
        /// How many.
        count: u32,
    },
}

impl SetupLine {
    /// The log line.
    pub fn render(&self) -> String {
        match self {
            SetupLine::Frame {
                at_ms,
                dir,
                sub,
                peer,
                src_call,
                dst_call,
                oseq,
                iseq,
                token,
                retransmit,
            } => {
                let token = match token {
                    Some(Some(n)) => format!(" token {n} bytes"),
                    Some(None) => " no token".to_string(),
                    None => String::new(),
                };
                format!(
                    "setup: {dir} {sub:?} {} {peer} src call {src_call} dst call {dst_call} oseq {oseq} iseq {iseq}{token} at {at_ms} ms{}",
                    if *dir == "rx" { "from" } else { "to" },
                    if *retransmit { " (retransmit)" } else { "" }
                )
            }
            SetupLine::Suppressed { dir, count } => format!(
                "setup: {count} {dir} setup frames not traced in the last minute (rate limit)"
            ),
        }
    }
}

/// Per-direction recorder.
#[derive(Default)]
pub struct SetupTrace {
    lines: Vec<SetupLine>,
    window_start_ms: u64,
    in_window: u32,
    suppressed: u32,
}

impl SetupTrace {
    /// Records `datagram` if it is a call-setup frame.
    pub fn note(&mut self, now_ms: u64, dir: &'static str, peer: SocketAddr, datagram: &[u8]) {
        // Mini frames (audio) are not full frames: cheap early return.
        if datagram.first().is_none_or(|b| b & 0x80 == 0) {
            return;
        }
        let Ok(Frame::Full(f)) = Frame::parse(datagram) else {
            return;
        };
        let FrameKind::Iax(sub) = f.kind else { return };
        if !matches!(
            sub,
            IaxSubclass::New
                | IaxSubclass::CallToken
                | IaxSubclass::AuthReq
                | IaxSubclass::AuthRep
                | IaxSubclass::Accept
                | IaxSubclass::Reject
                | IaxSubclass::Inval
        ) {
            return;
        }
        if now_ms.saturating_sub(self.window_start_ms) >= 60_000 {
            if self.suppressed > 0 {
                self.lines.push(SetupLine::Suppressed {
                    dir,
                    count: self.suppressed,
                });
            }
            self.window_start_ms = now_ms;
            self.in_window = 0;
            self.suppressed = 0;
        }
        if self.in_window >= PER_MIN {
            self.suppressed += 1;
            return;
        }
        self.in_window += 1;
        let token = match sub {
            IaxSubclass::New | IaxSubclass::CallToken => {
                Some(ie::find(f.payload, ie::id::CALLTOKEN).map(|t| t.data.len()))
            }
            _ => None,
        };
        self.lines.push(SetupLine::Frame {
            at_ms: now_ms,
            dir,
            sub,
            peer,
            src_call: f.src_call,
            dst_call: f.dst_call,
            oseq: f.oseqno,
            iseq: f.iseqno,
            token,
            retransmit: f.retransmit,
        });
    }

    /// The lines recorded since the last call (no allocation when there
    /// are none).
    pub fn take(&mut self) -> Vec<SetupLine> {
        std::mem::take(&mut self.lines)
    }
}
