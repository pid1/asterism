//! The startup link ([`Node::set_startup_link`]).

use super::*;
use crate::node::startup::{FIRST_ATTEMPT_MS, RETRY_MAX_MS, RETRY_MIN_MS, STABLE_MS};

const FAR: &str = "1998";

fn startup_node(role: LegRole) -> Node<TestAuth> {
    let mut n = link_node();
    let mut table = StaticLookup::new();
    table.insert(FAR, addr(98, 4569));
    table.insert("1999", addr(99, 4569));
    n.set_lookup(alloc::boxed::Box::new(table));
    assert!(n.set_startup_link(FAR, role));
    n
}

/// Ticks every 100 ms over `from..to`; the times a link was placed, with
/// its role.
fn run(n: &mut Node<TestAuth>, rec: &mut Rec, from: u64, to: u64) -> Vec<(u64, LegRole)> {
    let mut placed = Vec::new();
    for t in (from..to).step_by(100) {
        n.tick(t, rec);
        for e in drain(n) {
            if let Event::LinkConnecting { node, role, .. } = e {
                assert_eq!(node, FAR);
                placed.push((t, role));
            }
        }
    }
    placed
}

/// Answers the link being set up.
fn answer(n: &mut Node<TestAuth>, rec: &mut Rec, now: u64) -> Far {
    let leg = n.snapshot().connecting[0].0;
    let mut far = Far::new(addr(98, 4569), 9098);
    far.calltoken(n, rec, now, leg.0);
    far.answer(n, rec, now, leg.0);
    assert!(n.snapshot().legs.iter().any(|l| l.id == FAR));
    far
}

/// A node that started and linked; the time it is now.
fn linked(role: LegRole) -> (Node<TestAuth>, Rec, Far, u64) {
    let mut n = startup_node(role);
    let mut rec = Rec::default();
    let t = T0 + FIRST_ATTEMPT_MS;
    assert_eq!(run(&mut n, &mut rec, T0, t + 100), vec![(t, role)]);
    let far = answer(&mut n, &mut rec, t + 100);
    drain(&mut n);
    (n, rec, far, t + 200)
}

fn hang_up(n: &mut Node<TestAuth>, rec: &mut Rec, far: &mut Far, now: u64) {
    far.send(
        n,
        rec,
        now,
        iax(IaxSubclass::Hangup),
        &[ie::id::CAUSECODE, 1, 0],
    );
    assert!(n.find_node_leg(FAR).is_none());
    drain(n);
}

fn command(n: &mut Node<TestAuth>, rec: &mut Rec, now: u64, c: DtmfCommand) -> String {
    n.run_command(now, LegId(0), c, rec);
    drain(n)
        .into_iter()
        .find_map(|e| match e {
            Event::DtmfCommand { result: Ok(m), .. } => Some(m),
            _ => None,
        })
        .expect("refused")
}

#[test]
fn links_after_start_in_its_mode() {
    for role in [LegRole::MonitorOnly, LegRole::Transceive] {
        let (n, ..) = linked(role);
        let s = n.snapshot();
        assert_eq!(s.legs[0].role, role);
        assert_eq!(s.legs[0].mode.send, role == LegRole::Transceive);
        let st = s.startup_link.unwrap();
        assert_eq!((st.node.as_str(), st.role, st.stopped), (FAR, role, false));
    }
}

#[test]
fn a_lost_link_comes_back() {
    let (mut n, mut rec, mut far, t) = linked(LegRole::MonitorOnly);
    hang_up(&mut n, &mut rec, &mut far, t);
    let placed = run(&mut n, &mut rec, t, t + RETRY_MIN_MS + 1_000);
    assert_eq!(placed.len(), 1, "{placed:?}");
    assert!(placed[0].0 + 200 >= t + RETRY_MIN_MS, "{placed:?}");
    assert_eq!(placed[0].1, LegRole::MonitorOnly);
}

/// Nobody answers for two hours: the waits grow to the longest and stay
/// there, and no failure is announced each time.
#[test]
fn unanswered_attempts_back_off() {
    let mut n = startup_node(LegRole::MonitorOnly);
    let mut rec = Rec::default();
    let placed = run(&mut n, &mut rec, T0, T0 + 7_200_000);
    let gaps: Vec<u64> = placed.windows(2).map(|w| w[1].0 - w[0].0).collect();
    // Each gap is the setup timeout (or the call giving up) plus the wait.
    assert!(gaps[0] >= RETRY_MIN_MS, "{gaps:?}");
    assert!(gaps.windows(2).all(|w| w[1] >= w[0]), "{gaps:?}");
    let last = *gaps.last().unwrap();
    assert!(
        (RETRY_MAX_MS..=RETRY_MAX_MS + LINK_SETUP_TIMEOUT_MS + 1_000).contains(&last),
        "{gaps:?}"
    );
}

#[test]
fn a_stable_link_resets_the_wait() {
    let mut n = startup_node(LegRole::MonitorOnly);
    let mut rec = Rec::default();
    // An hour of failures, then run on to the next attempt and answer it.
    let mut t = T0 + 3_600_000;
    run(&mut n, &mut rec, T0, t);
    while n.snapshot().connecting.is_empty() {
        n.tick(t, &mut rec);
        t += 100;
    }
    let mut far = answer(&mut n, &mut rec, t);
    let leg = n.find_node_leg(FAR).unwrap();
    // The far end keeps the call alive by acknowledging our frames.
    let end = t + STABLE_MS + 1_000;
    while t < end {
        n.tick(t, &mut rec);
        far.ack_all(&mut n, &mut rec, t, leg);
        t += 100;
    }
    assert!(n.find_node_leg(FAR).is_some(), "the link stayed up");
    hang_up(&mut n, &mut rec, &mut far, t);
    let placed = run(&mut n, &mut rec, t, t + RETRY_MIN_MS + 1_000);
    assert_eq!(placed.len(), 1, "{placed:?}");
}

#[test]
fn disconnecting_stops_it_until_a_command_links_again() {
    for c in [
        DtmfCommand::Disconnect(FAR.into()),
        DtmfCommand::DisconnectAll,
    ] {
        let (mut n, mut rec, _far, t) = linked(LegRole::Transceive);
        command(&mut n, &mut rec, t, c);
        assert!(n.snapshot().startup_link.unwrap().stopped);
        assert!(run(&mut n, &mut rec, t, t + 1_000_000).is_empty());
        // Linked again by hand, listen-only: that is the mode it keeps.
        let t = t + 1_000_000;
        command(&mut n, &mut rec, t, DtmfCommand::Monitor(FAR.into()));
        let s = n.snapshot().startup_link.unwrap();
        assert_eq!((s.role, s.stopped), (LegRole::MonitorOnly, false));
        let mut far = answer(&mut n, &mut rec, t);
        hang_up(&mut n, &mut rec, &mut far, t + 100);
        let placed = run(&mut n, &mut rec, t + 100, t + RETRY_MIN_MS + 1_000);
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].1, LegRole::MonitorOnly);
    }
}

#[test]
fn disconnecting_between_attempts_stops_it_and_says_so() {
    let mut n = startup_node(LegRole::MonitorOnly);
    let mut rec = Rec::default();
    n.tick(T0, &mut rec);
    let said = command(&mut n, &mut rec, T0, DtmfCommand::Disconnect(FAR.into()));
    assert!(said.contains("stopped until the next restart"), "{said}");
    assert!(run(&mut n, &mut rec, T0, T0 + 600_000).is_empty());
    // A second time there is nothing left to stop.
    n.run_command(T0, LegId(0), DtmfCommand::Disconnect(FAR.into()), &mut rec);
    assert!(drain(&mut n)
        .iter()
        .any(|e| matches!(e, Event::DtmfCommand { result: Err(_), .. })));
}

#[test]
fn commands_for_other_nodes_leave_it_alone() {
    let (mut n, mut rec, _far, t) = linked(LegRole::MonitorOnly);
    command(&mut n, &mut rec, t, DtmfCommand::Transceive("1999".into()));
    command(&mut n, &mut rec, t, DtmfCommand::Disconnect("1999".into()));
    let s = n.snapshot().startup_link.unwrap();
    assert_eq!((s.role, s.stopped), (LegRole::MonitorOnly, false));
}

#[test]
fn it_waits_out_maintenance() {
    let mut n = startup_node(LegRole::MonitorOnly);
    let mut rec = Rec::default();
    n.set_refuse_new(true);
    assert!(run(&mut n, &mut rec, T0, T0 + 600_000).is_empty());
    n.set_refuse_new(false);
    assert_eq!(
        run(&mut n, &mut rec, T0 + 600_000, T0 + 600_200).len(),
        1,
        "at once"
    );
}

/// A lookup that never finds the node, or never answers.
struct Fixed(LookupResult);
impl NodeLookup for Fixed {
    fn lookup(&self, _node: &str) -> LookupResult {
        self.0
    }
}

#[test]
fn a_failed_lookup_is_reported_and_retried() {
    for (answer, why) in [
        (LookupResult::NotFound, "node not found"),
        (LookupResult::Pending, "node lookup timed out"),
    ] {
        let mut n = startup_node(LegRole::MonitorOnly);
        n.set_lookup(alloc::boxed::Box::new(Fixed(answer)));
        let mut rec = Rec::default();
        let mut waits = Vec::new();
        for t in (T0..T0 + 150_000).step_by(100) {
            n.tick(t, &mut rec);
            for e in drain(&mut n) {
                if let Event::StartupLinkFailed {
                    reason, retry_ms, ..
                } = e
                {
                    assert_eq!(reason, why);
                    waits.push(retry_ms);
                }
            }
        }
        assert_eq!(waits, vec![15_000, 30_000, 60_000, 120_000], "{why}");
        assert!(rec.0.is_empty(), "nothing sent");
    }
}

#[test]
fn unusable_node_numbers_are_refused() {
    let mut n = link_node();
    assert!(!n.set_startup_link("1997", LegRole::MonitorOnly), "itself");
    assert!(!n.set_startup_link("12x", LegRole::MonitorOnly));
    assert!(n.snapshot().startup_link.is_none());
}

/// An hour with no network stretches the waits; its return does not.
#[test]
fn it_links_soon_after_the_network_is_back() {
    let mut n = startup_node(LegRole::MonitorOnly);
    let mut rec = Rec::default();
    let t = T0 + 3_600_000;
    run(&mut n, &mut rec, T0, t);
    // Away from an attempt in progress.
    let mut t = t;
    while !n.snapshot().connecting.is_empty() {
        n.tick(t, &mut rec);
        t += 100;
    }
    drain(&mut n);
    n.network_back(t);
    let placed = run(&mut n, &mut rec, t, t + FIRST_ATTEMPT_MS + 200);
    assert_eq!(placed.len(), 1, "{placed:?}");

    // Stopped by a person, it stays stopped.
    command(&mut n, &mut rec, t + 6_000, DtmfCommand::DisconnectAll);
    n.network_back(t + 7_000);
    assert!(run(&mut n, &mut rec, t + 7_000, t + 600_000).is_empty());
}
