//! Walks arbitrary bytes as an IE payload (RFC 5456 section 8.6), decodes
//! every well-formed IE, and checks that each decoded IE re-encodes to the
//! same identifier and length and decodes back to itself.

#![no_main]

use asterism_core::ie::{self, Ie, IeIter, RawIe};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut walked = 0usize;
    let mut malformed = false;
    for raw in IeIter::new(data) {
        let Ok(raw) = raw else {
            malformed = true;
            break;
        };
        walked += 2 + raw.data.len();
        if let Ok(ie) = Ie::decode(raw) {
            let mut buf = [0u8; 257];
            let n = ie.encode(&mut buf).expect("decoded IE re-encodes");
            assert_eq!(n, ie.encoded_len());
            assert_eq!(buf[0], raw.id);
            let again = Ie::decode(RawIe {
                id: buf[0],
                data: &buf[2..n],
            });
            assert_eq!(again, Ok(ie));
        }
    }
    // The iterator either consumes the whole payload or says why it stopped.
    assert!(malformed || walked == data.len());
    assert_eq!(ie::validate(data).is_ok(), !malformed);
});
