//! Announcements through the node: who hears them (asserted on the voice
//! frames each peer receives), waiting for every leg to unkey, and the
//! events that queue them.

use super::*;
use crate::announce::{AnnounceConfig, Announcement, Audience, Target, Voice};

/// Frames each announcement lasts in these tests.
const FRAMES: u32 = 10;

/// A voice that says each kind of announcement at its own level, so the
/// frames a peer hears show which announcement reached it.
struct Levels {
    level: i16,
    left: u32,
}

fn level_of(a: &Announcement) -> i16 {
    match a {
        Announcement::Connected { .. } => 1_000,
        Announcement::Disconnected { .. } => 2_000,
        Announcement::Failed { .. } => 3_000,
        Announcement::Status { .. } => 4_000,
        Announcement::Audio { .. } => unreachable!("played without the voice"),
    }
}

impl Voice for Levels {
    fn start(&mut self, what: &Announcement) {
        self.level = level_of(what);
        self.left = FRAMES;
    }
    fn next_frame(&mut self, out: &mut [u8; FRAME_SAMPLES]) -> bool {
        if self.left == 0 {
            return false;
        }
        self.left -= 1;
        out.fill(ulaw::encode(self.level));
        true
    }
}

fn with_announcer(n: &mut Node<TestAuth>, audience: Audience) {
    let cfg = AnnounceConfig {
        audience,
        ..AnnounceConfig::default()
    };
    n.set_announcer(cfg, alloc::boxed::Box::new(Levels { level: 0, left: 0 }));
}

/// Ticks every 20 ms from `from` for `ms`.
fn idle(n: &mut Node<TestAuth>, rec: &mut Rec, from: u64, ms: u64) {
    let mut t = from;
    while t < from + ms {
        n.tick(t, rec);
        t += 20;
    }
}

/// Voice frames to `to` at about `level`.
fn frames_at(rec: &Rec, from: usize, to: SocketAddr, level: i16) -> usize {
    heard(rec, from, to)
        .iter()
        .filter(|s| (**s - level).abs() < level / 10)
        .count()
}

fn dial(n: &mut Node<TestAuth>, c: &mut Client, rec: &mut Rec, t: u64, s: &str) {
    for (i, d) in s.chars().enumerate() {
        let f = c.full(FrameKind::DtmfEnd(d as u32), 100 + i as u32, &[]);
        n.handle_datagram(t + i as u64 * 200, c.addr, &f, rec);
    }
}

#[test]
fn local_mode_link_change_reaches_clients_and_never_the_link() {
    let mut n = link_node();
    with_announcer(&mut n, Audience::Local);
    let mut rec = Rec::default();
    let mut c = Client::new(addr(1, 4569), 1);
    connect(&mut n, &mut c, &mut rec, T0);
    let start = rec.0.len();
    let (_leg, far) = link_up(&mut n, &mut rec, T0, "1998", 98, LegRole::Transceive);
    idle(&mut n, &mut rec, T0 + 20, 3_000);
    assert_eq!(frames_at(&rec, start, c.addr, 1_000), FRAMES as usize);
    assert!(
        heard(&rec, start, far.peer.addr).is_empty(),
        "a linked node heard an announcement in local mode"
    );
    assert!(controls(&rec, start, far.peer.addr).is_empty());
    // The client's burst ends like any other: UNKEY.
    assert_eq!(controls(&rec, start, c.addr), vec![ControlSubclass::Unkey]);
    // TEXT telemetry to the link is unchanged.
    let t = texts(&sent_to(&rec, start, far.peer.addr));
    assert!(
        t.contains(&"T 1997 CONNECTED,1997,1998".to_string()),
        "{t:?}"
    );
    let s = n.announcer().unwrap().stats();
    assert_eq!((s.started, s.finished), (1, 1));
}

#[test]
fn supplied_speech_never_reaches_a_linked_node() {
    for audience in [Audience::Local, Audience::All] {
        let mut n = link_node();
        with_announcer(&mut n, audience);
        let mut rec = Rec::default();
        let mut c = Client::new(addr(1, 4569), 1);
        connect(&mut n, &mut c, &mut rec, T0);
        let (_a, fa) = link_up(&mut n, &mut rec, T0, "1998", 98, LegRole::Transceive);
        idle(&mut n, &mut rec, T0 + 20, 3_000);
        let start = rec.0.len();
        let ulaw = [crate::ulaw::encode(2_000); 800].into();
        n.announce(T0 + 3_100, Announcement::Audio { ulaw }, Target::Here);
        idle(&mut n, &mut rec, T0 + 3_100, 3_000);
        assert_eq!(frames_at(&rec, start, c.addr, 2_000), 5, "{audience:?}");
        assert!(heard(&rec, start, fa.peer.addr).is_empty(), "{audience:?}");
    }
}

#[test]
fn all_mode_link_change_reaches_every_transceive_leg() {
    let mut n = link_node();
    with_announcer(&mut n, Audience::All);
    let mut rec = Rec::default();
    let mut c = Client::new(addr(1, 4569), 1);
    connect(&mut n, &mut c, &mut rec, T0);
    let (_a, fa) = link_up(&mut n, &mut rec, T0, "1998", 98, LegRole::Transceive);
    let (_m, fm) = link_up(&mut n, &mut rec, T0, "1999", 99, LegRole::MonitorOnly);
    let start = rec.0.len();
    idle(&mut n, &mut rec, T0 + 20, 3_000);
    // Two "connected" announcements, each heard by the client and by the
    // transceive link; the monitor link (we send it nothing) hears none.
    assert_eq!(frames_at(&rec, start, c.addr, 1_000), 2 * FRAMES as usize);
    assert_eq!(
        frames_at(&rec, start, fa.peer.addr, 1_000),
        2 * FRAMES as usize
    );
    assert!(heard(&rec, start, fm.peer.addr).is_empty());
}

#[test]
fn status_goes_to_the_requester_only_in_local_mode() {
    let mut n = link_node();
    with_announcer(&mut n, Audience::Local);
    let mut rec = Rec::default();
    let mut c = Client::new(addr(1, 4569), 1);
    connect(&mut n, &mut c, &mut rec, T0);
    let mut other = Client::new(addr(2, 4569), 2);
    connect(&mut n, &mut other, &mut rec, T0);
    drain(&mut n);
    let start = rec.0.len();
    dial(&mut n, &mut c, &mut rec, T0 + 100, "*70");
    idle(&mut n, &mut rec, T0 + 600, 3_000);
    assert_eq!(frames_at(&rec, start, c.addr, 4_000), FRAMES as usize);
    assert!(heard(&rec, start, other.addr).is_empty());
    // The status event is still emitted.
    assert!(drain(&mut n)
        .iter()
        .any(|e| matches!(e, Event::Status { text, .. } if text.starts_with("node 1997: "))));
}

#[test]
fn waits_for_every_leg_to_unkey_and_stops_when_one_keys() {
    let mut n = link_node();
    n.auth.mode.set(1);
    with_announcer(&mut n, Audience::Local);
    let mut rec = Rec::default();
    let mut c = Client::new(addr(1, 4569), 1);
    connect(&mut n, &mut c, &mut rec, T0);
    let mut talker = Client::new(addr(2, 4569), 2);
    connect(&mut n, &mut talker, &mut rec, T0);
    let start = rec.0.len();
    // The talker keys up; a link comes up while it talks.
    talk(&mut n, &mut talker, &mut rec, T0 + 20, 20, 10, 6_000);
    let (_leg, _far) = link_up(&mut n, &mut rec, T0 + 220, "1998", 98, LegRole::Transceive);
    talk(&mut n, &mut talker, &mut rec, T0 + 240, 240, 50, 6_000);
    let stopped = T0 + 1_240;
    assert_eq!(frames_at(&rec, start, c.addr, 1_000), 0, "talked over");
    // Quiet for less than quiet_ms: still nothing.
    idle(&mut n, &mut rec, stopped, 900);
    assert_eq!(frames_at(&rec, start, c.addr, 1_000), 0, "did not wait");
    // Then it plays in full.
    let mid = rec.0.len();
    idle(&mut n, &mut rec, stopped + 900, 1_000);
    assert_eq!(frames_at(&rec, mid, c.addr, 1_000), FRAMES as usize);
    // A second link while quiet, and the talker keys up during it: the rest
    // is dropped.
    let (_l2, _f2) = link_up(
        &mut n,
        &mut rec,
        stopped + 1_900,
        "1999",
        99,
        LegRole::Transceive,
    );
    let mid = rec.0.len();
    let mut t = stopped + 1_900;
    while !n.announcer().unwrap().is_playing() {
        assert!(t < stopped + 4_000, "second announcement never started");
        n.tick(t, &mut rec);
        t += 20;
    }
    idle(&mut n, &mut rec, t, 40);
    t += 40;
    talk(&mut n, &mut talker, &mut rec, t, 3_060, 20, 6_000);
    idle(&mut n, &mut rec, t + 400, 3_000);
    let heard_ann = frames_at(&rec, mid, c.addr, 1_000);
    assert!(
        heard_ann > 0 && heard_ann < FRAMES as usize,
        "{heard_ann} frames"
    );
    assert_eq!(n.announcer().unwrap().stats().aborted, 1);
}

#[test]
fn failed_link_and_disconnect_are_announced() {
    let mut n = link_node();
    with_announcer(&mut n, Audience::Local);
    let mut rec = Rec::default();
    let mut c = Client::new(addr(1, 4569), 1);
    connect(&mut n, &mut c, &mut rec, T0);
    let start = rec.0.len();
    // A link that is rejected.
    let a = addr(98, 4569);
    let target = LinkTarget {
        node: "1998",
        addr: a,
    };
    let leg = n
        .connect(T0, target, LegRole::Transceive, &mut rec)
        .unwrap();
    let mut far = Far::new(a, 500);
    far.peer.dst = leg.0;
    far.peer.iseq = 1;
    let rej = ie::encode_to_vec(&[Ie::Cause("No authority found"), Ie::CauseCode(50)]).unwrap();
    far.send(&mut n, &mut rec, T0 + 5, iax(IaxSubclass::Reject), &rej);
    idle(&mut n, &mut rec, T0 + 20, 2_000);
    assert_eq!(frames_at(&rec, start, c.addr, 3_000), FRAMES as usize);
    // A link that comes up and is then hung up by the far end.
    let (_b, mut fb) = link_up(
        &mut n,
        &mut rec,
        T0 + 3_000,
        "1999",
        99,
        LegRole::Transceive,
    );
    idle(&mut n, &mut rec, T0 + 3_000, 2_000);
    fb.send(
        &mut n,
        &mut rec,
        T0 + 5_000,
        iax(IaxSubclass::Hangup),
        &[ie::id::CAUSECODE, 1, 0],
    );
    idle(&mut n, &mut rec, T0 + 5_000, 2_000);
    assert_eq!(frames_at(&rec, start, c.addr, 2_000), FRAMES as usize);
    assert!(heard(&rec, start, a).is_empty());
}

#[test]
fn unknown_node_command_is_announced_to_the_requester() {
    let mut n = link_node();
    with_announcer(&mut n, Audience::Local);
    let mut rec = Rec::default();
    let mut c = Client::new(addr(1, 4569), 1);
    connect(&mut n, &mut c, &mut rec, T0);
    let start = rec.0.len();
    dial(&mut n, &mut c, &mut rec, T0 + 100, "*3555555");
    idle(&mut n, &mut rec, T0 + 1_400, 2_000);
    assert_eq!(frames_at(&rec, start, c.addr, 3_000), FRAMES as usize);
}

#[test]
fn no_announcer_no_audio() {
    let mut n = link_node();
    let mut rec = Rec::default();
    let mut c = Client::new(addr(1, 4569), 1);
    connect(&mut n, &mut c, &mut rec, T0);
    let start = rec.0.len();
    let (_leg, _far) = link_up(&mut n, &mut rec, T0, "1998", 98, LegRole::Transceive);
    dial(&mut n, &mut c, &mut rec, T0 + 100, "*70");
    idle(&mut n, &mut rec, T0 + 600, 3_000);
    assert!(heard(&rec, start, c.addr).is_empty());
    assert!(n.announcer().is_none());
}

#[test]
fn a_local_leg_hears_link_changes() {
    let mut n = link_node();
    with_announcer(&mut n, Audience::Local);
    let mut rec = Rec::default();
    let local = n.add_local_leg().unwrap();
    let (_leg, _far) = link_up(&mut n, &mut rec, T0, "1998", 98, LegRole::Transceive);
    let mut got = 0;
    let mut t = T0 + 20;
    while t < T0 + 2_000 {
        n.tick(t, &mut rec);
        while let Some(f) = n.local_pull(local) {
            if (f[0] - 1_000).abs() < 100 {
                got += 1;
            }
        }
        t += 20;
    }
    assert_eq!(got, FRAMES);
}
