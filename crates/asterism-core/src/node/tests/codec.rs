//! Plugin codecs through the node: installing, negotiation (μ-law first),
//! and audio both ways on a leg that uses one.

use super::*;
use crate::codec::{Codec, CodecSession};

/// A stand-in codec claiming format 0x20 with ADPCM's frame size: each
/// byte is the high byte of the first of two samples, decoded to both.
struct HighBytes;

struct HighBytesSession;

impl Codec for HighBytes {
    fn format(&self) -> u32 {
        format::ADPCM
    }
    fn frame_bytes(&self) -> usize {
        80
    }
    fn session(&self) -> alloc::boxed::Box<dyn CodecSession> {
        alloc::boxed::Box::new(HighBytesSession)
    }
}

impl CodecSession for HighBytesSession {
    fn encode(&mut self, pcm: &Pcm, out: &mut [u8]) -> usize {
        for (o, pair) in out.iter_mut().zip(pcm.chunks_exact(2)) {
            *o = (pair[0] >> 8) as u8;
        }
        80
    }
    fn decode(&mut self, payload: &[u8], pcm: &mut Pcm) -> usize {
        for (b, pair) in payload.iter().zip(pcm.chunks_exact_mut(2)) {
            let s = i16::from(*b as i8) << 8;
            pair[0] = s;
            pair[1] = s;
        }
        payload.len() * 2
    }
}

/// A codec with a chosen format and frame size, for the install checks.
struct Fake(u32, usize);

impl Codec for Fake {
    fn format(&self) -> u32 {
        self.0
    }
    fn frame_bytes(&self) -> usize {
        self.1
    }
    fn session(&self) -> alloc::boxed::Box<dyn CodecSession> {
        alloc::boxed::Box::new(HighBytesSession)
    }
}

fn with_codec(mut n: Node<TestAuth>) -> Node<TestAuth> {
    assert!(n.add_codec(alloc::boxed::Box::new(HighBytes)));
    n
}

/// Token, then a NEW with `capability` and `fmt`; returns what the node
/// sent back.
fn offer<'r>(
    n: &mut Node<TestAuth>,
    c: &mut Client,
    rec: &'r mut Rec,
    capability: u32,
    fmt: u32,
) -> Vec<FullFrame<'r>> {
    let t = get_token(n, c, rec, T0);
    let p = ie::encode_to_vec(&[
        Ie::Version(2),
        Ie::CalledNumber("123456"),
        Ie::Username(c.username),
        Ie::Format(fmt),
        Ie::Capability(capability),
        Ie::CallToken(&t),
    ])
    .unwrap();
    let start = rec.0.len();
    c.oseq = 0;
    c.iseq = 0;
    c.dst = 0;
    let d = c.full(iax(IaxSubclass::New), 3, &p);
    n.handle_datagram(T0, c.addr, &d, rec);
    c.take(rec, start)
}

fn accepted_format(fs: &[FullFrame<'_>]) -> Option<u32> {
    let a = fs.iter().find(|f| f.kind == iax(IaxSubclass::Accept))?;
    let v = ie::find(a.payload, ie::id::FORMAT)?.data;
    Some(u32::from_be_bytes(v.try_into().ok()?))
}

#[test]
fn add_codec_checks_the_format() {
    let mut n = node(TestAuth::default());
    assert_eq!(n.capability(), format::ULAW);
    for (f, bytes) in [
        (format::ULAW, 160),               // built in
        (format::ADPCM | format::GSM, 80), // not one bit
        (format::G722, 80),                // 16 kHz
        (format::JPEG, 80),                // not audio
        (format::ADPCM, 0),
        (format::ADPCM, crate::codec::MAX_FRAME_BYTES + 1),
    ] {
        assert!(
            !n.add_codec(alloc::boxed::Box::new(Fake(f, bytes))),
            "{f:#x}"
        );
    }
    assert!(n.add_codec(alloc::boxed::Box::new(HighBytes)));
    assert!(!n.add_codec(alloc::boxed::Box::new(HighBytes)), "duplicate");
    assert!(n.add_codec(alloc::boxed::Box::new(Fake(format::GSM, 33))));
    assert_eq!(n.capability(), format::ULAW | format::ADPCM | format::GSM);
}

#[test]
fn ulaw_is_preferred_even_when_the_caller_prefers_the_plugin() {
    let mut n = with_codec(node(TestAuth::default()));
    n.auth.mode.set(1);
    let mut rec = Rec::default();
    let mut c = Client::new(addr(1, 4569), 0x61);
    let fs = offer(
        &mut n,
        &mut c,
        &mut rec,
        format::ULAW | format::ADPCM,
        format::ADPCM,
    );
    assert_eq!(accepted_format(&fs), Some(format::ULAW));
}

#[test]
fn adpcm_only_caller_needs_the_plugin() {
    // Without it: REJECT, cause 58.
    let mut n = node(TestAuth::default());
    n.auth.mode.set(1);
    let mut rec = Rec::default();
    let mut c = Client::new(addr(1, 4569), 0x62);
    let fs = offer(&mut n, &mut c, &mut rec, format::ADPCM, format::ADPCM);
    assert_eq!(kinds(&fs), vec![iax(IaxSubclass::Reject)]);
    assert_eq!(
        ie::find(fs[0].payload, ie::id::CAUSECODE).unwrap().data,
        &[Q850_BEARER_UNAVAILABLE]
    );
    // With it: ACCEPT with FORMAT and FORMAT2 0x20.
    let mut n = with_codec(node(TestAuth::default()));
    n.auth.mode.set(1);
    let mut c = Client::new(addr(1, 4569), 0x62);
    let fs = offer(
        &mut n,
        &mut c,
        &mut rec,
        format::ADPCM | format::GSM,
        format::ADPCM,
    );
    assert_eq!(accepted_format(&fs), Some(format::ADPCM));
    let a = fs
        .iter()
        .find(|f| f.kind == iax(IaxSubclass::Accept))
        .unwrap();
    assert!(new_ies_of(a).contains(&Ie::Format2(u64::from(format::ADPCM))));
    // GSM alone still has nothing to match.
    let mut g = Client::new(addr(2, 4569), 0x63);
    let fs = offer(&mut n, &mut g, &mut rec, format::GSM, format::GSM);
    assert_eq!(kinds(&fs), vec![iax(IaxSubclass::Reject)]);
}

/// Sends 20 ms frames of `payload` as `fmt` from `c`: one full, then minis.
#[allow(clippy::too_many_arguments)]
fn send_voice(
    n: &mut Node<TestAuth>,
    c: &mut Client,
    rec: &mut Rec,
    start_ms: u64,
    ts0: u32,
    frames: u32,
    fmt: u32,
    payload: &[u8],
) {
    for i in 0..frames {
        let ts = ts0 + i * 20;
        let now = start_ms + u64::from(i) * 20;
        let d = if i == 0 {
            c.full(FrameKind::Voice(fmt), ts, payload)
        } else {
            Frame::Mini(MiniFrame {
                src_call: c.src,
                timestamp: ts as u16,
                payload,
            })
            .to_vec()
            .unwrap()
        };
        n.handle_datagram(now, c.addr, &d, rec);
        n.tick(now, rec);
    }
}

/// Voice payloads (full and mini) sent to `to`, with the full frames' format.
fn voice_to(rec: &Rec, from: usize, to: SocketAddr) -> Vec<(Option<u32>, Vec<u8>)> {
    rec.0[from..]
        .iter()
        .filter(|(a, _)| *a == to)
        .filter_map(|(_, d)| match Frame::parse(d) {
            Ok(Frame::Full(f)) if !f.retransmit => match f.kind {
                FrameKind::Voice(v) => Some((Some(v), f.payload.to_vec())),
                _ => None,
            },
            Ok(Frame::Mini(m)) => Some((None, m.payload.to_vec())),
            _ => None,
        })
        .collect()
}

#[test]
fn audio_both_ways_on_a_plugin_codec_leg() {
    let mut n = with_codec(node(TestAuth::default()));
    n.auth.mode.set(1);
    let mut rec = Rec::default();
    let mut a = Client::new(addr(1, 4569), 0x71); // ADPCM only
    let fs = offer(&mut n, &mut a, &mut rec, format::ADPCM, format::ADPCM);
    assert_eq!(accepted_format(&fs), Some(format::ADPCM));
    let mut u = Client::new(addr(2, 4569), 0x72); // μ-law
    connect(&mut n, &mut u, &mut rec, T0);
    n.tick(T0, &mut rec);
    drain(&mut n);

    // A talks: 0x10 decodes to 4096; U hears μ-law of about that.
    let start = rec.0.len();
    send_voice(
        &mut n,
        &mut a,
        &mut rec,
        T0 + 20,
        100,
        20,
        format::ADPCM,
        &[0x10; 80],
    );
    let heard_u = heard(&rec, start, u.addr);
    assert!(
        heard_u
            .iter()
            .rev()
            .take(5)
            .all(|s| (s - 4096).abs() <= 4096 / 16 + 8),
        "{heard_u:?}"
    );
    // A hears nothing of itself.
    assert!(voice_to(&rec, start, a.addr).is_empty());
    n.tick(T0 + 1_000, &mut rec);

    // U talks at 8000: A gets full VOICE frames in format 0x20 and 80-byte
    // payloads whose bytes are the high byte of about 8000.
    let start = rec.0.len();
    talk(&mut n, &mut u, &mut rec, T0 + 2_000, 2_000, 20, 8000);
    let got = voice_to(&rec, start, a.addr);
    assert!(!got.is_empty());
    assert!(got.iter().all(|(_, p)| p.len() == 80));
    let fulls: Vec<u32> = got.iter().filter_map(|(f, _)| *f).collect();
    assert_eq!(fulls, vec![format::ADPCM]);
    let level = ulaw::decode(ulaw::encode(8000));
    let last = &got.last().unwrap().1;
    assert!(last.iter().all(|b| *b == (level >> 8) as u8), "{last:?}");
}

#[test]
fn voice_in_another_format_is_not_mixed() {
    let mut n = with_codec(node(TestAuth::default()));
    n.auth.mode.set(1);
    let mut rec = Rec::default();
    let mut a = Client::new(addr(1, 4569), 0x73);
    offer(&mut n, &mut a, &mut rec, format::ADPCM, format::ADPCM);
    let mut u = Client::new(addr(2, 4569), 0x74);
    connect(&mut n, &mut u, &mut rec, T0);
    n.tick(T0, &mut rec);
    // μ-law VOICE on the ADPCM leg: ACKed, not bridged (and the minis that
    // follow have no full frame to anchor them).
    let start = rec.0.len();
    let p = [ulaw::encode(8000); FRAME_SAMPLES];
    send_voice(&mut n, &mut a, &mut rec, T0 + 20, 100, 10, format::ULAW, &p);
    assert!(heard(&rec, start, u.addr).is_empty());
}

#[test]
fn outbound_link_offers_the_plugin_and_follows_accept() {
    let mut n = with_codec(link_node());
    let mut rec = Rec::default();
    let far_addr = addr(98, 4569);
    let target = LinkTarget {
        node: "1998",
        addr: far_addr,
    };
    let leg = n
        .connect(T0, target, LegRole::Transceive, &mut rec)
        .unwrap();
    let fs = sent_to(&rec, 0, far_addr);
    let ies = new_ies_of(&fs[0]);
    assert!(ies.contains(&Ie::Format(format::ULAW)));
    assert!(ies.contains(&Ie::Capability(format::ULAW | format::ADPCM)));
    assert!(ies.contains(&Ie::Capability2(u64::from(format::ULAW | format::ADPCM))));
    // The far end (limited to ADPCM) accepts with FORMAT 0x20.
    let mut far = Far::new(far_addr, 13114);
    far.calltoken(&mut n, &mut rec, T0 + 1, leg.0);
    far.peer.dst = leg.0;
    far.peer.oseq = 0;
    far.peer.iseq = 1;
    let ack = far.peer.full(iax(IaxSubclass::Ack), 3, &[]);
    n.handle_datagram(T0 + 2, far_addr, &ack, &mut rec);
    let acc = ie::encode_to_vec(&[Ie::Format(format::ADPCM)]).unwrap();
    far.send(&mut n, &mut rec, T0 + 2, iax(IaxSubclass::Accept), &acc);
    far.send(&mut n, &mut rec, T0 + 2, ctl(ControlSubclass::Answer), &[]);
    assert!(drain(&mut n)
        .iter()
        .any(|e| matches!(e, Event::LegUp { leg: l, .. } if *l == leg)));
    // A μ-law client talks; the link gets format 0x20.
    n.auth.mode.set(1);
    let mut u = Client::new(addr(2, 4569), 0x75);
    connect(&mut n, &mut u, &mut rec, T0 + 3);
    let start = rec.0.len();
    talk(&mut n, &mut u, &mut rec, T0 + 20, 100, 10, 4000);
    let got = voice_to(&rec, start, far_addr);
    assert_eq!(
        got.iter().filter_map(|(f, _)| *f).collect::<Vec<_>>(),
        vec![format::ADPCM]
    );
    assert!(got.iter().all(|(_, p)| p.len() == 80));
}

#[test]
fn outbound_link_hangs_up_on_a_format_it_lacks() {
    for (install, fmt) in [(false, format::ADPCM), (true, format::GSM)] {
        let mut n = link_node();
        if install {
            n = with_codec(n);
        }
        let mut rec = Rec::default();
        let far_addr = addr(98, 4569);
        let leg = n
            .connect(
                T0,
                LinkTarget {
                    node: "1998",
                    addr: far_addr,
                },
                LegRole::Transceive,
                &mut rec,
            )
            .unwrap();
        let mut far = Far::new(far_addr, 13114);
        far.calltoken(&mut n, &mut rec, T0 + 1, leg.0);
        far.peer.dst = leg.0;
        far.peer.oseq = 0;
        far.peer.iseq = 1;
        let start = rec.0.len();
        let acc = ie::encode_to_vec(&[Ie::Format(fmt)]).unwrap();
        far.send(&mut n, &mut rec, T0 + 2, iax(IaxSubclass::Accept), &acc);
        assert!(
            kinds(&sent_to(&rec, start, far_addr)).contains(&iax(IaxSubclass::Hangup)),
            "{fmt:#x}"
        );
    }
}
