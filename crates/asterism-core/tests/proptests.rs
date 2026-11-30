//! Property tests: round-trips and no-panic parsing on arbitrary input.

use asterism_core::frame::{FrameType, FULL_HEADER_LEN, MAX_CALL_NUMBER, MINI_HEADER_LEN};
use asterism_core::ie::{self, DateTime, Ie, IeBuilder, IeIter, RawIe};
use asterism_core::{auth, token, ulaw};
use asterism_core::{Frame, FrameKind, FullFrame, MiniFrame, Unsupported};
use core::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use proptest::prelude::*;

/// Subclass values the 8-bit field can carry: 0..0x80, 2^7..=2^31, or the
/// raw octets 0xa0..=0xff.
fn subclass() -> impl Strategy<Value = u32> {
    prop_oneof![
        0u32..0x80,
        (7u32..32).prop_map(|e| 1u32 << e),
        0xa0u32..=0xff
    ]
}

fn frame_type_byte() -> impl Strategy<Value = u8> {
    any::<u8>().prop_filter("video is unsupported", |t| *t != 0x03)
}

prop_compose! {
    fn full_frame()(
        src_call in 0..=MAX_CALL_NUMBER,
        dst_call in 0..=MAX_CALL_NUMBER,
        retransmit in any::<bool>(),
        timestamp in any::<u32>(),
        oseqno in any::<u8>(),
        iseqno in any::<u8>(),
        ft in frame_type_byte(),
        sc in subclass(),
        payload in proptest::collection::vec(any::<u8>(), 0..400),
    ) -> (u16, u16, bool, u32, u8, u8, FrameKind, Vec<u8>) {
        (src_call, dst_call, retransmit, timestamp, oseqno, iseqno,
         FrameKind::from_parts(FrameType::from_u8(ft), sc), payload)
    }
}

fn text() -> impl Strategy<Value = String> {
    // Up to 63 chars of up to 4 bytes each stays within 255 octets.
    proptest::collection::vec(any::<char>(), 0..63).prop_map(|v| v.into_iter().collect())
}

#[derive(Debug, Clone)]
enum OwnedIe {
    Text(u8, String),
    U32(u8, u32),
    U16(u8, u16),
    U8(u8, u8),
    DateTime(u32),
    Bytes(u8, Vec<u8>),
}

impl OwnedIe {
    fn as_ie(&self) -> Ie<'_> {
        match self {
            OwnedIe::Text(id, s) => match *id {
                ie::id::CALLED_NUMBER => Ie::CalledNumber(s),
                ie::id::CALLING_NUMBER => Ie::CallingNumber(s),
                ie::id::CALLING_NAME => Ie::CallingName(s),
                ie::id::CALLED_CONTEXT => Ie::CalledContext(s),
                ie::id::USERNAME => Ie::Username(s),
                ie::id::PASSWORD => Ie::Password(s),
                ie::id::CHALLENGE => Ie::Challenge(s),
                ie::id::MD5_RESULT => Ie::Md5Result(s),
                _ => Ie::Cause(s),
            },
            OwnedIe::U32(id, v) => {
                if *id == ie::id::CAPABILITY {
                    Ie::Capability(*v)
                } else {
                    Ie::Format(*v)
                }
            }
            OwnedIe::U16(id, v) => match *id {
                ie::id::VERSION => Ie::Version(*v),
                ie::id::AUTHMETHODS => Ie::AuthMethods(*v),
                ie::id::REFRESH => Ie::Refresh(*v),
                _ => Ie::CallNo(*v),
            },
            OwnedIe::U8(id, v) => {
                if *id == ie::id::IAX_UNKNOWN {
                    Ie::IaxUnknown(*v)
                } else {
                    Ie::CauseCode(*v)
                }
            }
            OwnedIe::DateTime(v) => Ie::DateTime(DateTime(*v)),
            OwnedIe::Bytes(id, b) => {
                if *id == ie::id::CALLTOKEN {
                    Ie::CallToken(b)
                } else {
                    Ie::Other(RawIe { id: *id, data: b })
                }
            }
        }
    }
}

const KNOWN: [u8; 21] = [
    0x01, 0x02, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0b, 0x0e, 0x0f, 0x10, 0x13, 0x15, 0x16, 0x17,
    0x1f, 0x2a, 0x36, 0x37, 0x38,
];

fn owned_ie() -> impl Strategy<Value = OwnedIe> {
    let bytes = proptest::collection::vec(any::<u8>(), 0..=255);
    prop_oneof![
        (
            prop::sample::select(vec![0x01u8, 0x02, 0x04, 0x05, 0x06, 0x07, 0x0f, 0x10, 0x16]),
            text()
        )
            .prop_map(|(id, s)| OwnedIe::Text(id, s)),
        (prop::sample::select(vec![0x08u8, 0x09]), any::<u32>())
            .prop_map(|(id, v)| OwnedIe::U32(id, v)),
        (
            prop::sample::select(vec![0x0bu8, 0x0e, 0x13, 0x15]),
            any::<u16>()
        )
            .prop_map(|(id, v)| OwnedIe::U16(id, v)),
        (prop::sample::select(vec![0x17u8, 0x2a]), any::<u8>())
            .prop_map(|(id, v)| OwnedIe::U8(id, v)),
        any::<u32>().prop_map(OwnedIe::DateTime),
        bytes
            .clone()
            .prop_map(|b| OwnedIe::Bytes(ie::id::CALLTOKEN, b)),
        (
            any::<u8>().prop_filter("unknown id", |i| !KNOWN.contains(i)),
            bytes
        )
            .prop_map(|(id, b)| OwnedIe::Bytes(id, b)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2048))]

    #[test]
    fn parse_never_panics(data in proptest::collection::vec(any::<u8>(), 0..1500)) {
        if let Ok(frame) = Frame::parse(&data) {
            match frame {
                Frame::Full(f) => {
                    prop_assert_eq!(f.payload.len() + FULL_HEADER_LEN, data.len());
                    for ie in f.ies().typed() { let _ = ie; }
                    // Canonical re-encoding parses back to the same frame.
                    let enc = Frame::Full(f).to_vec().unwrap();
                    prop_assert_eq!(Frame::parse(&enc).unwrap(), Frame::Full(f));
                }
                Frame::Mini(m) => {
                    prop_assert_eq!(m.payload.len() + MINI_HEADER_LEN, data.len());
                    prop_assert_eq!(Frame::Mini(m).to_vec().unwrap(), data);
                }
                Frame::Unsupported(_) => {}
            }
        }
    }

    #[test]
    fn ie_iter_never_panics(data in proptest::collection::vec(any::<u8>(), 0..600)) {
        let mut consumed = 0usize;
        let mut errors = 0;
        for r in IeIter::new(&data) {
            match r {
                Ok(raw) => {
                    consumed += 2 + raw.data.len();
                    let _ = Ie::decode(raw);
                }
                Err(_) => errors += 1,
            }
        }
        prop_assert!(errors <= 1);
        prop_assert!(consumed <= data.len());
        prop_assert_eq!(errors == 0, consumed == data.len());
    }

    #[test]
    fn full_frame_round_trip(
        (src_call, dst_call, retransmit, timestamp, oseqno, iseqno, kind, payload)
            in full_frame()
    ) {
        let f = FullFrame { src_call, dst_call, retransmit, timestamp, oseqno, iseqno, kind, payload: &payload };
        let mut buf = vec![0u8; f.encoded_len()];
        let n = Frame::Full(f).encode(&mut buf).unwrap();
        prop_assert_eq!(n, buf.len());
        prop_assert_eq!(Frame::parse(&buf).unwrap(), Frame::Full(f));
        prop_assert_eq!(Frame::Full(f).to_vec().unwrap(), buf);
    }

    #[test]
    fn mini_frame_round_trip(
        src_call in 1..=MAX_CALL_NUMBER,
        timestamp in any::<u16>(),
        payload in proptest::collection::vec(any::<u8>(), 0..400),
    ) {
        let m = MiniFrame { src_call, timestamp, payload: &payload };
        let v = Frame::Mini(m).to_vec().unwrap();
        prop_assert_eq!(Frame::parse(&v).unwrap(), Frame::Mini(m));
    }

    #[test]
    fn video_is_always_unsupported(
        rest in proptest::collection::vec(any::<u8>(), 8..64), sub in 0u8..0xa0,
    ) {
        let mut d = vec![0x80, 0x01, 0x00, 0x02];
        d.extend_from_slice(&rest);
        d[10] = 0x03;
        d[11] = sub;
        prop_assert!(matches!(Frame::parse(&d), Ok(Frame::Unsupported(Unsupported::Video(_)))));
    }

    #[test]
    fn ies_round_trip(list in proptest::collection::vec(owned_ie(), 0..8)) {
        let ies: Vec<Ie> = list.iter().map(OwnedIe::as_ie).collect();
        let v = ie::encode_to_vec(&ies).unwrap();
        let back: Vec<Ie> = IeIter::new(&v).typed().collect::<Result<_, _>>().unwrap();
        prop_assert_eq!(&back, &ies);

        let mut buf = vec![0u8; v.len()];
        let mut b = IeBuilder::new(&mut buf);
        for i in &ies { b.push(i).unwrap(); }
        prop_assert_eq!(b.finish(), v.len());
        prop_assert_eq!(buf, v);
    }

    #[test]
    fn ulaw_round_trip(s in any::<i16>()) {
        let c = ulaw::encode(s);
        prop_assert_eq!(ulaw::encode(ulaw::decode(c)), if c == 0x7f { 0xff } else { c });
    }

    #[test]
    fn token_round_trip(
        key in any::<[u8; 32]>(), ip in any::<[u8; 16]>(), v4 in any::<bool>(),
        port in any::<u16>(), now in any::<u64>(), age in 0u64..100, garbage in proptest::collection::vec(any::<u8>(), 0..80),
    ) {
        let addr = if v4 {
            IpAddr::V4(Ipv4Addr::new(ip[0], ip[1], ip[2], ip[3]))
        } else {
            IpAddr::V6(Ipv6Addr::from(ip))
        };
        let peer = SocketAddr::new(addr, port);
        let key = token::TokenKey::new(key);
        let t = token::issue(&key, peer, now);
        let later = now.saturating_add(age);
        prop_assert!(token::verify(&key, peer, later, 100, t.as_bytes()));
        // Random bytes essentially never verify, and never panic.
        prop_assert!(!token::verify(&key, peer, later, u64::MAX, &garbage) || garbage == t.as_bytes());
    }

    #[test]
    fn md5_round_trip(c in proptest::collection::vec(any::<u8>(), 0..64), s in proptest::collection::vec(any::<u8>(), 0..64), junk in proptest::collection::vec(any::<u8>(), 0..40)) {
        let r = auth::md5_response(&c, &s);
        prop_assert!(auth::verify_md5(&c, &s, r.as_bytes()));
        let _ = auth::verify_md5(&c, &s, &junk);
    }
}
