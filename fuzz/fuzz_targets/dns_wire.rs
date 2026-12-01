//! Feeds arbitrary bytes to the DNS TXT reply decoder in
//! `asterism-plugin-lookup-asl-dns::wire` as the reply to a query for the
//! example node 123456. The query ID is taken from the input, so most inputs
//! get past the ID check. The decoder must never panic.

#![no_main]

use asterism_plugin_lookup_asl_dns::{record_name, wire, DOMAIN};
use libfuzzer_sys::fuzz_target;

const NODE: &str = "123456";

fuzz_target!(|data: &[u8]| {
    let id = match data {
        [a, b, ..] => u16::from_be_bytes([*a, *b]),
        _ => 0,
    };
    let name = record_name(NODE, DOMAIN).expect("example record name is valid");
    let _ = wire::parse_txt_response(id, &name, data);
    let _ = wire::node_from_response(NODE, DOMAIN, id, data);
});
