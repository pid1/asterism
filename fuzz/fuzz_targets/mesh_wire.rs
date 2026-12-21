//! Feeds arbitrary bytes to what the mesh listener does with a LoRa packet,
//! which anyone in radio range can send: both decoders, the clean-up of a
//! message's text, and the key parser. None of them may panic, and a spoken
//! sentence stays within its limit.

#![no_main]

use asterism_mesh_text::{key, sentence};
use asterism_plugin_mesh_meshcore as meshcore;
use asterism_plugin_mesh_meshtastic as meshtastic;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let c = meshcore::Channel::from_settings("Public", "").unwrap();
    let _ = meshcore::receive(data, &c);

    let c = meshtastic::Channel::from_settings("Public", "", Some("LongFast")).unwrap();
    let mut names = meshtastic::Names::new(Some("LongFast"));
    let _ = meshtastic::receive(data, &c, &mut names);
    // Past the one-byte channel hash, which the fuzzer need not guess.
    let mut raw = data.to_vec();
    if let Some(h) = raw.get_mut(13) {
        *h = 0x08;
    }
    let _ = meshtastic::receive(&raw, &c, &mut names);

    if let Ok(s) = core::str::from_utf8(data) {
        if let Some(said) = sentence(Some(s), s, 200) {
            assert!(said.chars().count() <= 200 + 24 + 32);
        }
        let _ = key::parse_key(s, &mut [0; 32]);
    }
});
