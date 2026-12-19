//! The reports against ASL3's own, captured from the reference VM posting to
//! a local receiver (`conformance/captures/asl3/asl3-statpost-1998.*`, made
//! by `reference/asl3/capture statpost`; see the README there).
//!
//! The capture's timeline is replayed into a [`Statpost`] for node 1998
//! with app_rpt's version and the counters ASL3 reported, and every report
//! must come out byte for byte as ASL3 sent it, at the same moment.

use asterism_plugin_statpost::{Counters, Link, LinkMode, PostKind, Statpost};

const CAPTURE: &str =
    include_str!("../../../conformance/captures/asl3/asl3-statpost-1998.requests.json");

/// One captured request: the receiver's time, method, target and body.
struct Captured {
    t: f64,
    method: String,
    target: String,
    body: String,
    headers: String,
}

/// The value of `"key": "..."` (or a number) in one JSON line. The fixture
/// holds no escaped quotes in these members.
fn member<'a>(line: &'a str, key: &str) -> &'a str {
    let k = format!("\"{key}\": ");
    let i = line
        .find(&k)
        .unwrap_or_else(|| panic!("no {key} in {line}"))
        + k.len();
    let rest = &line[i..];
    if let Some(r) = rest.strip_prefix('"') {
        &r[..r.find('"').unwrap()]
    } else if let Some(r) = rest.strip_prefix('[') {
        // headers: up to the closing "]]"
        &r[..r.find("]]").unwrap() + 1]
    } else {
        &rest[..rest.find([',', '}']).unwrap()]
    }
}

fn captured() -> Vec<Captured> {
    CAPTURE
        .lines()
        .filter(|l| l.starts_with('{'))
        .map(|l| Captured {
            t: member(l, "t").parse().unwrap(),
            method: member(l, "method").into(),
            target: member(l, "target").into(),
            body: member(l, "body").into(),
            headers: member(l, "headers").into(),
        })
        .collect()
}

fn param<'a>(target: &'a str, name: &str) -> &'a str {
    let q = target.split_once('?').unwrap().1;
    q.split('&')
        .find_map(|kv| kv.strip_prefix(name).and_then(|v| v.strip_prefix('=')))
        .unwrap_or_else(|| panic!("no {name} in {target}"))
}

fn counters(target: &str) -> Counters {
    let n = |k| param(target, k).parse::<u32>().unwrap();
    Counters {
        kerchunks: n("totalkerchunks"),
        keyups: n("totalkeyups"),
        tx_ms: u64::from(n("totaltxtime")) * 1000,
        timeouts: n("timeouts"),
        commands: n("totalexecdcommands"),
    }
}

#[test]
fn the_capture_is_what_this_crate_expects() {
    let c = captured();
    assert_eq!(c.len(), 9);
    for r in &c {
        assert_eq!(r.method, "GET");
        assert_eq!(r.body, "");
        assert!(
            r.target.starts_with("/uhandler?node=1998&time="),
            "{}",
            r.target
        );
        assert_eq!(
            r.headers,
            r#"["Host", "10.0.2.2:4680"], ["User-Agent", "asterisk-libcurl-agent/1.0"], ["Accept", "*/*"]"#
        );
    }
    let seq: Vec<&str> = c.iter().map(|r| param(&r.target, "seqno")).collect();
    assert_eq!(seq, ["1", "2", "3", "4", "5", "6", "7", "8", "9"]);
}

#[test]
fn reports_match_asl3_byte_for_byte() {
    let c = captured();
    let t0: u64 = param(&c[0].target, "time").parse().unwrap();
    let cfg = asterism_plugin_statpost::Config::new(
        "1998",
        "http://10.0.2.2:4680/uhandler",
        60,
        "3.10.9",
    )
    .unwrap();
    // The node clock starts at the first report; times below are seconds
    // on it, from the capture's markers and report times.
    let mut s = Statpost::new(cfg, 0);
    let ms = |secs: f64| (secs * 1000.0).round() as u64;
    let t1999 = [Link::new("1999", LinkMode::Transceive)];
    let r1999 = [Link::new("1999", LinkMode::Monitor)];
    let c1997 = [
        Link::new("1999", LinkMode::Monitor),
        Link::new("1997", LinkMode::Connecting),
    ];
    // (seconds, links): the node's links from that moment on.
    let timeline: [(f64, &[Link]); 6] = [
        (0.0, &[]),
        (131.8, &t1999), // *31999 answered
        (207.6, &[]),    // *11999
        (215.8, &r1999), // *21999 answered
        (281.8, &c1997), // *31997: never answered
        (296.5, &[]),    // *11997, *11999
    ];
    let mut got = Vec::new();
    let mut want = c.iter().peekable();
    // Step the clock in 100 ms ticks to the last report.
    let end = ms(342.0);
    let mut now = 0;
    while now <= end {
        let links = timeline
            .iter()
            .rev()
            .find(|(t, _)| ms(*t) <= now)
            .map_or(&[][..], |(_, l)| l);
        // The counters ASL3 reported next (they change between reports in
        // ways only ASL3's transmitter knows; see the crate docs).
        let next = want.peek().map(|r| counters(&r.target)).unwrap_or_default();
        let unix = t0 + now / 1000;
        while let Some(p) = s.poll(now, unix, links, &next) {
            assert_eq!(p.kind, PostKind::Link);
            let r = want.next().expect("more reports than ASL3 sent");
            assert_eq!(p.target(), r.target, "report {} at {now} ms", p.seqno);
            // ASL3 sent it within a second of the same moment.
            let asl3_ms = ((r.t - t0 as f64) * 1000.0) as i64;
            assert!(
                (asl3_ms - now as i64).abs() < 1000,
                "report {} at {now} ms, ASL3's at {asl3_ms} ms",
                p.seqno
            );
            got.push(p);
        }
        now += 100;
    }
    assert_eq!(got.len(), c.len(), "reports");
}
