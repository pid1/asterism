//! # asterism-portmap: opt-in router port mapping, without the I/O
//!
//! Inbound links and internet clients reach a node on its IAX2 UDP port
//! (4569 by default), which a home router must forward. Many routers will
//! set that forward up on request. This crate asks them, in order:
//!
//! 1. **PCP** ([RFC 6887]), MAP opcode for UDP;
//! 2. **NAT-PMP** ([RFC 6886]), if PCP gets no answer or the gateway
//!    answers PCP with UNSUPP_VERSION;
//! 3. **UPnP IGD** (SSDP discovery, then SOAP `AddPortMapping` on
//!    `WANIPConnection:1`/`:2` or `WANPPPConnection:1`).
//!
//! It is sans-IO like `asterism-core`: datagrams, HTTP replies and the time
//! go in, datagrams and HTTP requests come out. `no_std`, no `alloc`, no
//! `unsafe`, no dependencies. [`PortMapper`] holds a 1280-byte output buffer
//! and two short URL paths: under 2 KiB in all, allocated nowhere else.
//!
//! ## Opt-in
//!
//! Port mapping changes the router's configuration, so it is **off by
//! default**. The on/off setting belongs to the caller (the firmware's
//! device settings): create and [`PortMapper::start`] a mapper only when
//! the user turned it on, and [`PortMapper::stop`] it when they turn it off.
//!
//! ## What it will and will not do
//!
//! - It maps exactly one thing: UDP [`Config::port`] (the node's IAX2
//!   port) on the router's outside to the same port on
//!   [`Config::lan_addr`] (the node itself). No API maps anything else.
//! - The external port must equal the internal one, because the
//!   AllStarLink registration advertises the node's own port. A router
//!   that assigns another port gets that mapping deleted at once, and the
//!   status says [`FailReason::PortTaken`]; so does UPnP error 718.
//! - Every mapping expires: the lease is [`DEFAULT_LEASE_SECS`] (2 h) unless
//!   the caller sets another within [`MIN_LEASE_SECS`]..=[`MAX_LEASE_SECS`],
//!   and the mapper renews at half the granted lifetime. A UPnP router that
//!   only allows permanent mappings (error 725) is reported as
//!   [`FailReason::PermanentLeaseOnly`]; the mapper never asks for lease 0.
//!   If the node dies without deleting, the router drops the mapping when
//!   the lease runs out.
//! - It talks only to [`Config::gateway`] (the default gateway), and to the
//!   SSDP multicast group for discovery. Answers from anyone else are
//!   ignored, and a UPnP `LOCATION` or `controlURL` must point at the
//!   gateway's own address over plain `http://`.
//!
//! ## Driving it
//!
//! ```no_run
//! # use asterism_portmap::{Config, PortMapper, Transmit};
//! # use core::net::Ipv4Addr;
//! # fn now() -> u64 { 0 }
//! # let random_nonce = [7u8; 12];
//! let cfg = Config::new(
//!     Ipv4Addr::new(192, 168, 1, 1),   // gateway, from DHCP
//!     Ipv4Addr::new(192, 168, 1, 20),  // the node's own address
//!     4569,                            // the node's IAX2 port
//!     random_nonce,                    // 12 bytes from the platform RNG
//! );
//! let mut pm = PortMapper::new(cfg).expect("valid config");
//! pm.start(now());
//! loop {
//!     while let Some(t) = pm.poll(now()) {
//!         match t {
//!             Transmit::Udp { to, data } => { /* send from the mapper's UDP socket */ }
//!             Transmit::Http { id, to, request } => {
//!                 /* connect, write, read to EOF, then
//!                    pm.handle_http(now(), id, Some(&mut reply[..n])) or None */
//!             }
//!         }
//!     }
//!     /* wait for a datagram on the mapper's socket (pm.handle_udp(now(), from, &buf))
//!        or until pm.next_timeout() */
//!     # break;
//! }
//! ```
//!
//! The mapper's UDP socket is its own (bound to the node's LAN address, any
//! port), not the IAX2 socket: PCP and NAT-PMP answers and SSDP answers
//! come back to it. Optionally, a second socket bound to port 5350 and
//! joined to 224.0.0.1 hears the gateway's unsolicited announcements
//! (restart, external address change); feed those to
//! [`PortMapper::handle_udp`] too. HTTP replies should be read into a
//! buffer of a few KiB (device descriptions run to 2–8 KiB; 16 KiB is
//! ample) with a socket timeout under [`Config::http_timeout_ms`].
//!
//! [`PortMapper::status`] gives a [`Status`] for status lines and the web
//! UI. With the default schedules a router that speaks none of the three
//! is reported as [`Status::NoRouterSupport`] after about 2.6 minutes
//! (PCP 21 s, NAT-PMP 127.75 s as RFC 6886 asks, SSDP 7 s); the mapper then
//! tries again every [`Config::retry_after_failure_ms`] (30 minutes).
//!
//! ## Modules
//!
//! - [`natpmp`], [`pcp`], [`upnp`]: each protocol's messages, usable alone.
//! - [`epoch`]: gateway restart detection from PCP and NAT-PMP epochs.
//!
//! Every parser takes arbitrary bytes without panicking (property-tested).
//!
//! [RFC 6886]: https://www.rfc-editor.org/rfc/rfc6886
//! [RFC 6887]: https://www.rfc-editor.org/rfc/rfc6887

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod buf;
pub mod epoch;
mod mapper;
pub mod natpmp;
pub mod pcp;
pub mod upnp;

pub use buf::{BufferTooSmall, FixedStr};
pub use mapper::{
    Config, ConfigError, FailReason, Mapping, PortMapper, Protocol, Retry, Status, Transmit,
    DEFAULT_LEASE_SECS, MAX_LEASE_SECS, MIN_LEASE_SECS, MIN_RENEW_MS, OUT_LEN,
};
