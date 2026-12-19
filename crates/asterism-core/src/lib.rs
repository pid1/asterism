//! # asterism-core: IAX2 node logic
//!
//! Sans-IO building blocks for an AllStarLink-compatible IAX2 node: no sockets,
//! no clocks, no `std`. Datagrams, peer addresses and the current time are
//! passed in by the caller.
//!
//! Primary source: [RFC 5456] (IAX: Inter-Asterisk eXchange Version 2) and the
//! IANA "Inter-Asterisk eXchange (IAX) Parameters" registry ([RFC 5457]).
//! Call tokens (IAX subclass `CALLTOKEN` 0x28 and IE `CALLTOKEN` 0x36) are not in
//! RFC 5456; their values come from the IANA registry and their message flow
//! from the Asterisk "IAX2 Security" document (documentation, not code).
//!
//! Modules:
//! - [`frame`]: full and mini frames (RFC 5456 section 8.1), frame types (8.2),
//!   control subclasses (8.3) and IAX subclasses (8.4).
//! - [`ie`]: information elements (RFC 5456 section 8.6).
//! - [`format`]: media format bitmask values (RFC 5456 section 8.7).
//! - [`ulaw`]: G.711 μ-law sample conversion.
//! - [`codec`]: the [`codec::Codec`] trait for voice codec plugins besides
//!   μ-law, and how the node negotiates them.
//! - [`token`]: stateless call tokens.
//! - [`auth`]: MD5 challenge/response (RFC 5456 sections 8.6.14, 8.6.15).
//! - [`call`]: one call's sequence numbers, timestamps and reliability layer.
//! - [`jitter`]: per-leg playout buffer.
//! - [`bridge`]: the mini conference bridge (mixing, soft limiter, key state).
//! - [`node`]: the node: admission (call tokens, rate limits, [`Auth`]),
//!   calls, outbound node links, DTMF commands, bridge, events and status.
//! - [`lookup`]: node number to address ([`NodeLookup`], [`StaticLookup`]).
//! - [`text`]: link-list and telemetry TEXT strings (from ASL3 captures).
//! - [`announce`]: audio announcements: queue, targeting and timing (the
//!   sound comes from a [`announce::Voice`] plugin).
//! - [`radio`]: the [`radio::AudioPort`] trait a radio interface implements
//!   (receive frames in, transmit frames and PTT out); the port logic
//!   (squelch, DTMF, timeout timer, station ID) is the `asterism-radio`
//!   crate.
//!
//! The parser is meant for untrusted input from the internet: it never panics,
//! never indexes out of bounds and never allocates based on input.
//!
//! [RFC 5456]: https://www.rfc-editor.org/rfc/rfc5456
//! [RFC 5457]: https://www.iana.org/assignments/iax-parameters

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

pub mod announce;
pub mod auth;
pub mod bridge;
pub mod call;
pub mod codec;
mod error;
pub mod format;
pub mod frame;
pub mod ie;
pub mod jitter;
pub mod lookup;
pub mod node;
pub mod radio;
pub mod text;
pub mod token;
pub mod ulaw;

pub use call::{DownReason, Transmit};
pub use error::EncodeError;
pub use frame::{Frame, FrameKind, FullFrame, MiniFrame, ParseError, Unsupported};
pub use lookup::{LookupResult, NodeLookup, StaticLookup};
pub use node::{
    Auth, AuthChain, AuthDecision, AuthTicket, ConnectError, DenyAll, DtmfCommand, Event,
    InboundCall, LegId, LegKind, LegMode, LegRole, LinkTarget, Node, NodeConfig, Secret,
    StatusSnapshot,
};

/// Lowercase hex digits shared by the encoders in this crate.
pub(crate) const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";

/// Writes `bytes` as lowercase hex into `out`, which must be exactly twice as long.
pub(crate) fn hex_encode_into(bytes: &[u8], out: &mut [u8]) {
    for (b, pair) in bytes.iter().zip(out.chunks_exact_mut(2)) {
        // Indices are `b >> 4` and `b & 0x0f`, both < 16.
        pair[0] = HEX_LOWER[usize::from(b >> 4)];
        pair[1] = HEX_LOWER[usize::from(b & 0x0f)];
    }
}
