//! Parses arbitrary bytes as an IAX2 datagram, walks every IE, and checks
//! that a canonical re-encoding parses back to the same frame.

#![no_main]

use asterism_core::ie::Ie;
use asterism_core::Frame;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(frame) = Frame::parse(data) else {
        return;
    };
    match frame {
        Frame::Full(f) => {
            for raw in f.ies() {
                let Ok(raw) = raw else { break };
                if let Ok(ie) = Ie::decode(raw) {
                    let mut buf = [0u8; 257];
                    let n = ie.encode(&mut buf).expect("decoded IE re-encodes");
                    assert_eq!(n, ie.encoded_len());
                }
            }
            let enc = Frame::Full(f)
                .to_vec()
                .expect("parsed full frame re-encodes");
            assert_eq!(Frame::parse(&enc), Ok(Frame::Full(f)));
        }
        Frame::Mini(m) => {
            let enc = Frame::Mini(m)
                .to_vec()
                .expect("parsed mini frame re-encodes");
            assert_eq!(enc, data);
        }
        Frame::Unsupported(_) => {}
    }
});
