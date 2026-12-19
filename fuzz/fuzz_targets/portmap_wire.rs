//! Feeds arbitrary bytes to the router-reply parsers in `asterism-portmap`:
//! a PCP or NAT-PMP datagram, an SSDP reply, an HTTP reply with a UPnP
//! device description, and a SOAP answer. None of them may panic.

#![no_main]

use asterism_portmap::{natpmp, pcp, upnp};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = natpmp::parse_response(data);
    let _ = pcp::parse_response(data);
    let _ = upnp::parse_ssdp_response(data);
    let _ = upnp::find_wan_service(data);
    if let Ok(s) = core::str::from_utf8(data) {
        let _ = upnp::parse_http_url(s);
    }
    let mut buf = data.to_vec();
    let _ = upnp::parse_http_response(&mut buf);
});
