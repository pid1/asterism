use super::*;
use alloc::format;
use alloc::string::ToString;
use alloc::vec;

fn cfg(interval: u32) -> Config {
    Config::new(
        "123456",
        "http://192.0.2.10:8080/uhandler",
        interval,
        "0.1.0",
    )
    .unwrap()
}

fn none() -> Counters {
    Counters::default()
}

#[test]
fn urls_are_checked() {
    let e = check_url(DEFAULT_URL).unwrap();
    assert_eq!(
        e,
        Endpoint {
            https: false,
            host: "stats.allstarlink.org",
            port: None,
            path: "/uhandler"
        }
    );
    assert_eq!(e.port_or_default(), 80);
    let e = check_url("HTTPS://example.org").unwrap();
    assert!(e.https);
    assert_eq!((e.path, e.port_or_default()), ("/", 443));
    let e = check_url("http://[2001:db8::1]:8080/x").unwrap();
    assert_eq!((e.host, e.port), ("[2001:db8::1]", Some(8080)));
    assert_eq!(
        check_url("http://10.0.2.2:4680/uhandler").unwrap().port,
        Some(4680)
    );
    for (bad, why) in [
        ("ftp://example.org/", ConfigError::Scheme),
        ("example.org/uhandler", ConfigError::Scheme),
        ("http:///uhandler", ConfigError::NoHost),
        ("http://:80/", ConfigError::NoHost),
        ("http://user:pw@example.org/", ConfigError::UserInfo),
        ("http://example.org/u?x=1", ConfigError::QueryOrFragment),
        ("http://example.org/u#x", ConfigError::QueryOrFragment),
        ("http://example.org/a b", ConfigError::BadCharacter),
        ("http://example.org/\u{e9}", ConfigError::BadCharacter),
        ("http://example.org:0/", ConfigError::Port),
        ("http://example.org:65536/", ConfigError::Port),
        ("http://example.org:+80/", ConfigError::Port),
        ("http://[::1]x/", ConfigError::Port),
    ] {
        assert_eq!(check_url(bad), Err(why), "{bad}");
    }
    let long = format!("http://example.org/{}", "a".repeat(MAX_URL_LEN));
    assert_eq!(check_url(&long), Err(ConfigError::TooLong));
}

#[test]
fn config_checks_and_clamps() {
    assert_eq!(cfg(5).interval_secs(), MIN_INTERVAL_SECS);
    assert_eq!(cfg(60).interval_secs(), 60);
    assert_eq!(cfg(100_000).interval_secs(), MAX_INTERVAL_SECS);
    assert_eq!(clamp_interval(0), 30);
    let url = "http://example.org/u";
    assert_eq!(
        Config::new("", url, 60, "1.0").unwrap_err(),
        ConfigError::NodeNumber
    );
    assert_eq!(
        Config::new("12a", url, 60, "1.0").unwrap_err(),
        ConfigError::NodeNumber
    );
    assert_eq!(
        Config::new("12345678901", url, 60, "1.0").unwrap_err(),
        ConfigError::NodeNumber
    );
    assert_eq!(
        Config::new("1", url, 60, "").unwrap_err(),
        ConfigError::Version
    );
    assert_eq!(
        Config::new("1", url, 60, "1.0-rc1").unwrap_err(),
        ConfigError::Version
    );
    assert_eq!(
        Config::new("1", "nope", 60, "1.0").unwrap_err(),
        ConfigError::Scheme
    );
    assert!(ConfigError::Port.to_string().contains("65535"));
}

#[test]
fn first_post_at_once_then_every_interval() {
    let mut s = Statpost::new(cfg(60), 5_000);
    let p = s.poll(5_000, 1_797_693_292, &[], &none()).unwrap();
    assert_eq!(p.kind, PostKind::Link);
    assert_eq!(
        p.url,
        "http://192.0.2.10:8080/uhandler?node=123456&time=1797693292&seqno=1&nodes=&apprptvers=0.1.0&apprptuptime=0&totalkerchunks=0&totalkeyups=0&totaltxtime=0&timeouts=0&totalexecdcommands=0&keyed=0&keytime=10"
    );
    assert_eq!(p.target(), &p.url["http://192.0.2.10:8080".len()..]);
    assert_eq!(s.poll(5_000, 1_797_693_292, &[], &none()), None);
    assert_eq!(s.poll(64_999, 0, &[], &none()), None);
    let p = s.poll(65_000, 1_797_693_352, &[], &none()).unwrap();
    assert!(p.url.contains("&seqno=2&"), "{}", p.url);
    assert!(p.url.ends_with("&apprptuptime=60&totalkerchunks=0&totalkeyups=0&totaltxtime=0&timeouts=0&totalexecdcommands=0&keyed=0&keytime=70"), "{}", p.url);
    assert_eq!(s.next_link_post_ms(), 125_000);
    // Late polls schedule from the poll, as app_rpt's timer does.
    let p = s.poll(130_000, 0, &[], &none()).unwrap();
    assert_eq!(p.seqno, 3);
    assert_eq!(s.next_link_post_ms(), 190_000);
}

#[test]
fn links_in_order_with_their_letters() {
    let mut s = Statpost::new(cfg(60), 0);
    s.poll(0, 0, &[], &none());
    let links = vec![
        Link::new("1999", LinkMode::Transceive),
        Link::new("2000", LinkMode::Monitor),
        Link::new("0", LinkMode::Transceive),
        Link::new("2001", LinkMode::LocalMonitor),
        Link::new("bad,id", LinkMode::Transceive),
        Link::new("1997", LinkMode::Connecting),
    ];
    // A new link: the post comes 200 ms later, not at once.
    assert_eq!(s.poll(10_000, 0, &links, &none()), None);
    assert_eq!(s.next_link_post_ms(), 10_200);
    let p = s.poll(10_200, 0, &links, &none()).unwrap();
    assert!(
        p.url.contains("&nodes=T1999,R2000,L2001,C1997&apprptvers="),
        "{}",
        p.url
    );
    assert_eq!(s.next_link_post_ms(), 70_200);
}

#[test]
fn only_new_or_changed_links_bring_the_post_forward() {
    let mut s = Statpost::new(cfg(60), 0);
    let c = [Link::new("1997", LinkMode::Connecting)];
    let t = [Link::new("1997", LinkMode::Transceive)];
    s.poll(0, 0, &c, &none());
    assert_eq!(s.next_link_post_ms(), 60_000);
    // Same links: nothing changes.
    assert_eq!(s.poll(1_000, 0, &c, &none()), None);
    assert_eq!(s.next_link_post_ms(), 60_000);
    // Connecting -> up counts as new.
    assert_eq!(s.poll(2_000, 0, &t, &none()), None);
    assert_eq!(s.next_link_post_ms(), 2_200);
    assert!(s.poll(2_200, 0, &t, &none()).is_some());
    // Gone: no early post.
    assert_eq!(s.poll(3_000, 0, &[], &none()), None);
    assert_eq!(s.next_link_post_ms(), 62_200);
    // A change right before a due post does not delay it.
    s.set_links(62_100, &c);
    assert_eq!(s.next_link_post_ms(), 62_200);
}

#[test]
fn key_posts() {
    let mut s = Statpost::new(cfg(60), 0);
    s.poll(0, 100, &[], &none());
    s.rx_keyed(3_000, true);
    s.rx_keyed(3_100, true); // no change: one post
    let p = s.poll(3_500, 103, &[], &none()).unwrap();
    assert_eq!(p.kind, PostKind::Key);
    assert_eq!(
        p.url,
        "http://192.0.2.10:8080/uhandler?node=123456&time=103&seqno=2&keyed=1&keytime=0"
    );
    assert_eq!(s.poll(3_500, 103, &[], &none()), None);
    s.rx_keyed(8_000, false);
    let p = s.poll(9_999, 109, &[], &none()).unwrap();
    assert!(p.url.ends_with("&seqno=3&keyed=0&keytime=1"), "{}", p.url);
    // The link post carries keyed and keytime too, and goes first.
    s.rx_keyed(59_000, true);
    let p = s.poll(60_000, 160, &[], &none()).unwrap();
    assert_eq!(p.kind, PostKind::Link);
    assert!(p.url.ends_with("&keyed=1&keytime=1"), "{}", p.url);
    let p = s.poll(60_000, 160, &[], &none()).unwrap();
    assert_eq!(p.kind, PostKind::Key);
    assert_eq!(p.seqno, 5);
}

#[test]
fn counters_in_the_link_post() {
    let mut s = Statpost::new(cfg(30), 0);
    let c = Counters {
        kerchunks: 0,
        keyups: 3,
        tx_ms: 12_999,
        timeouts: 1,
        commands: 4,
    };
    let p = s.poll(0, 0, &[], &c).unwrap();
    assert!(
        p.url.contains(
            "&totalkerchunks=0&totalkeyups=3&totaltxtime=12&timeouts=1&totalexecdcommands=4&"
        ),
        "{}",
        p.url
    );
    // `time` wraps as app_rpt's unsigned 32-bit value does.
    let p = s.poll(30_000, (1u64 << 32) + 5, &[], &c).unwrap();
    assert!(p.url.contains("&time=5&"), "{}", p.url);
}

#[test]
fn activity_counts_keyups_and_tx_time() {
    let mut a = Activity::new();
    assert!(!a.transmitting());
    a.keyed(1_000, 1, true);
    a.keyed(1_500, 2, true); // a second talker: same transmission
    assert!(a.transmitting());
    assert_eq!(a.counters(2_000).tx_ms, 1_000);
    a.keyed(3_000, 1, false);
    assert!(a.transmitting());
    a.leg_down(4_000, 2);
    assert!(!a.transmitting());
    a.keyed(4_000, 3, false); // unkey of a leg that never keyed
    let c = a.counters(10_000);
    assert_eq!((c.keyups, c.tx_ms), (1, 3_000));
    a.keyed(10_000, 3, true);
    a.keyed(10_000, 3, true);
    a.keyed(10_500, 3, false);
    a.command();
    a.command();
    a.timeout();
    let c = a.counters(20_000);
    assert_eq!(
        c,
        Counters {
            kerchunks: 0,
            keyups: 2,
            tx_ms: 3_500,
            timeouts: 1,
            commands: 2
        }
    );
}

#[test]
fn http_dates() {
    assert_eq!(
        parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
        Some(784_111_777)
    );
    assert_eq!(parse_http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
    assert_eq!(
        parse_http_date(" Sat, 19 Dec 2026 15:14:52 GMT "),
        Some(1_797_693_292)
    );
    assert_eq!(
        parse_http_date("Thu, 29 Feb 2024 12:00:00 GMT"),
        Some(1_709_208_000)
    );
    for bad in [
        "",
        "Sunday, 06-Nov-94 08:49:37 GMT",
        "Sun Nov  6 08:49:37 1994",
        "Sun, 06 Nov 1994 08:49:37 UTC",
        "Sun, 06 Foo 1994 08:49:37 GMT",
        "Sun, 06 Nov 1994 24:00:00 GMT",
        "Sun, 06 Nov 1969 08:49:37 GMT",
        "Sun, 06 Nov 1994 08:49 GMT",
        "Sun, 06 Nov 1994 08:49:37 GMT x",
    ] {
        assert_eq!(parse_http_date(bad), None, "{bad}");
    }
    let mut w = WallClock::new();
    assert_eq!(w.unix_secs(5), None);
    w.set(10_000, 1_000);
    assert!(w.is_set());
    assert_eq!(w.unix_secs(10_999), Some(1_000));
    assert_eq!(w.unix_secs(12_000), Some(1_002));
    assert_eq!(w.unix_secs(5_000), Some(1_000));
}

#[test]
fn newest_link_first_and_places_kept() {
    let mut s = Statpost::new(cfg(60), 0);
    s.poll(0, 0, &[], &none());
    let a = Link::new("1999", LinkMode::Transceive);
    let b = Link::new("1997", LinkMode::Connecting);
    let b_up = Link::new("1997", LinkMode::Transceive);
    let c = Link::new("2000", LinkMode::Monitor);
    s.set_links(1_000, core::slice::from_ref(&a));
    assert!(s
        .poll(1_200, 0, core::slice::from_ref(&a), &none())
        .is_some());
    // The snapshot lists 1999 first; 1997 is newer, so it goes in front.
    let p = s.poll(5_000, 0, &[a.clone(), b.clone()], &none());
    assert!(p.is_none());
    let p = s.poll(5_200, 0, &[a.clone(), b.clone()], &none()).unwrap();
    assert!(p.url.contains("&nodes=C1997,T1999&"), "{}", p.url);
    // 1997 comes up: keeps its place. 2000 is new: in front.
    s.set_links(6_000, &[c.clone(), a.clone(), b_up.clone()]);
    let p = s.poll(6_200, 0, &[c, a, b_up], &none()).unwrap();
    assert!(p.url.contains("&nodes=R2000,T1997,T1999&"), "{}", p.url);
}
