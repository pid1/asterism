//! # asterism-plugin-statpost
//!
//! AllStarLink *statpost*, without the I/O: the node status reports app_rpt
//! sends to the AllStarLink stats service (the public node pages), built
//! from the node's state exactly as ASL3 builds them, and the schedule they
//! go out on. The platform does the HTTP GET and owns the clocks.
//!
//! Off unless the owner turns it on: nothing here runs, and nothing is
//! posted anywhere, until a platform builds a [`Statpost`] from a setting
//! the owner set.
//!
//! ## The request
//!
//! Taken from app_rpt (`statpost()`, `do_link_post()` and `do_key_post()` in
//! `apps/app_rpt.c`, app_rpt 3.10.9 and 3.11.0) and checked against ASL3
//! posting to a local receiver (`conformance/captures/asl3/
//! asl3-statpost-1998.requests.jsonl`). A plain HTTP GET, no body, of
//!
//! ```text
//! <statpost_url>?node=<node>&time=<unix time>&seqno=<n><pairs>
//! ```
//!
//! where `<pairs>` is, for the periodic *link post*,
//!
//! ```text
//! &nodes=<links>&apprptvers=<x.y.z>&apprptuptime=<s>&totalkerchunks=<n>&totalkeyups=<n>
//! &totaltxtime=<s>&timeouts=<n>&totalexecdcommands=<n>&keyed=<0|1>&keytime=<s>
//! ```
//!
//! (one line on the wire), and for a *key post* (the local receiver keyed
//! or unkeyed) only `&keyed=<0|1>&keytime=<s>`. `<links>` is the node's own
//! links, comma-separated, each a mode letter and the node number: `T`
//! transceive, `R` monitor, `L` local monitor, `C` still connecting (an
//! empty string with no links). Nothing is percent-encoded, as in app_rpt.
//! `seqno` counts every report from 1; `time` is the Unix time in seconds;
//! `apprptuptime` and `keytime` are seconds since the start and since the
//! receiver last keyed or unkeyed (app_rpt starts that clock 10 s before
//! the node starts: [`KEYTIME_START_SECS`]). [`Counters`] has the totals.
//!
//! ## Schedule
//!
//! A link post at start, then every interval ([`DEFAULT_INTERVAL_SECS`],
//! clamped to [`MIN_INTERVAL_SECS`] ..= [`MAX_INTERVAL_SECS`] as app_rpt
//! clamps `statpost_time`), and [`LINK_CHANGE_DELAY_MS`] after a link is
//! added or comes up (app_rpt's `__kickshort`). A link going away does not
//! bring the next post forward, as in app_rpt. A key post goes out on the
//! next poll after each change of the receiver's keyed state.
//!
//! [`Statpost::poll`] returns the posts due; the platform sends them. ASL3
//! (from app_rpt 3.11.0) sends nothing for a node that is not registered,
//! and Asterism's platforms do the same: they drop a post while the node is
//! unregistered (its `seqno` is still used up, as in app_rpt).
//!
//! The URL is checked by [`check_url`]: `http://` or `https://`, a host, no
//! user info, query or fragment. Statpost carries no secret: the URL, the
//! node number and the counters are public on the stats pages.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::fmt::Write as _;

/// ASL3's `statpost_url` (the shipped rpt.conf's commented-out sample): the
/// default when the owner turns statpost on without giving a URL.
pub const DEFAULT_URL: &str = "http://stats.allstarlink.org/uhandler";
/// Seconds between link posts unless set (app_rpt's `statpost_time`
/// default).
pub const DEFAULT_INTERVAL_SECS: u32 = 60;
/// Shortest interval: app_rpt clamps `statpost_time` to 30 ..= 600 s.
pub const MIN_INTERVAL_SECS: u32 = 30;
/// Longest interval.
pub const MAX_INTERVAL_SECS: u32 = 600;
/// Delay of the link post after a link is added or comes up (app_rpt's
/// `LINKPOSTSHORTTIME`).
pub const LINK_CHANGE_DELAY_MS: u64 = 200;
/// `keytime` before the receiver first keys counts from this many seconds
/// before the start (app_rpt sets `lastkeyedtime` to the start time minus
/// `RPT_LOCKOUT_SECS`).
pub const KEYTIME_START_SECS: u64 = 10;
/// Longest URL accepted by [`check_url`].
pub const MAX_URL_LEN: usize = 200;
/// Longest node number accepted, in digits.
pub const MAX_NODE_DIGITS: usize = 10;

/// The interval actually used for `secs`: clamped to
/// [`MIN_INTERVAL_SECS`] ..= [`MAX_INTERVAL_SECS`], as app_rpt does.
pub fn clamp_interval(secs: u32) -> u32 {
    secs.clamp(MIN_INTERVAL_SECS, MAX_INTERVAL_SECS)
}

/// A `statpost_interval` setting as written (decimal seconds, spaces
/// around allowed): its value if it is a whole number from
/// [`MIN_INTERVAL_SECS`] to [`MAX_INTERVAL_SECS`]. Settings outside that
/// range are refused rather than clamped, so the owner sees the limit.
pub fn parse_interval(v: &str) -> Option<u32> {
    let v = v.trim();
    if v.is_empty() || v.len() > 4 || !v.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    v.parse::<u32>()
        .ok()
        .filter(|n| (MIN_INTERVAL_SECS..=MAX_INTERVAL_SECS).contains(n))
}

/// Why a URL or the settings cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    /// Not `http://` or `https://`.
    Scheme,
    /// No host after the scheme.
    NoHost,
    /// User info (`user@`) in the URL.
    UserInfo,
    /// A `?` or `#` (statpost adds its own query).
    QueryOrFragment,
    /// Spaces, control or non-ASCII characters.
    BadCharacter,
    /// Longer than [`MAX_URL_LEN`].
    TooLong,
    /// The port is not a number from 1 to 65535.
    Port,
    /// The node number is empty, too long or not all digits.
    NodeNumber,
    /// The software version is empty or not digits and dots.
    Version,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ConfigError::Scheme => "statpost URL must start with http:// or https://",
            ConfigError::NoHost => "statpost URL has no host",
            ConfigError::UserInfo => "statpost URL must not contain user@",
            ConfigError::QueryOrFragment => "statpost URL must not contain ? or #",
            ConfigError::BadCharacter => "statpost URL has spaces, control or non-ASCII characters",
            ConfigError::TooLong => "statpost URL is longer than 200 characters",
            ConfigError::Port => "statpost URL port must be 1 to 65535",
            ConfigError::NodeNumber => "node number must be 1 to 10 digits",
            ConfigError::Version => "software version must be digits and dots",
        })
    }
}

/// The parts of a checked statpost URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint<'a> {
    /// `https://`.
    pub https: bool,
    /// Host name or address (IPv6 in brackets as written).
    pub host: &'a str,
    /// The port if the URL gives one.
    pub port: Option<u16>,
    /// The path, `/` when the URL has none.
    pub path: &'a str,
}

impl Endpoint<'_> {
    /// The port to connect to: the URL's, else 80 or 443.
    pub fn port_or_default(&self) -> u16 {
        self.port.unwrap_or(if self.https { 443 } else { 80 })
    }
}

/// Checks a statpost URL and splits it.
pub fn check_url(url: &str) -> Result<Endpoint<'_>, ConfigError> {
    if url.len() > MAX_URL_LEN {
        return Err(ConfigError::TooLong);
    }
    if url
        .bytes()
        .any(|b| !b.is_ascii() || b.is_ascii_control() || b == b' ')
    {
        return Err(ConfigError::BadCharacter);
    }
    if url.contains('?') || url.contains('#') {
        return Err(ConfigError::QueryOrFragment);
    }
    let lower_starts = |p: &str| url.len() >= p.len() && url[..p.len()].eq_ignore_ascii_case(p);
    let (https, rest) = if lower_starts("https://") {
        (true, &url[8..])
    } else if lower_starts("http://") {
        (false, &url[7..])
    } else {
        return Err(ConfigError::Scheme);
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.contains('@') {
        return Err(ConfigError::UserInfo);
    }
    // Split host and port; an IPv6 literal is in brackets.
    let (host, port) = if let Some(end) = authority.strip_prefix('[').and(authority.find(']')) {
        let host = &authority[..=end];
        match &authority[end + 1..] {
            "" => (host, None),
            p => (host, Some(p.strip_prefix(':').ok_or(ConfigError::Port)?)),
        }
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        }
    };
    if host.is_empty() || host == "[]" {
        return Err(ConfigError::NoHost);
    }
    let port = match port {
        None => None,
        Some(p) => match p.parse::<u16>() {
            Ok(n) if n != 0 && p.bytes().all(|b| b.is_ascii_digit()) => Some(n),
            _ => return Err(ConfigError::Port),
        },
    };
    Ok(Endpoint {
        https,
        host,
        port,
        path,
    })
}

/// How a link is reported, by its letter in `nodes=`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkMode {
    /// `T`: transceive.
    Transceive,
    /// `R`: monitor only.
    Monitor,
    /// `L`: local monitor.
    LocalMonitor,
    /// `C`: still connecting.
    Connecting,
}

impl LinkMode {
    /// The letter app_rpt uses.
    pub fn letter(self) -> char {
        match self {
            LinkMode::Transceive => 'T',
            LinkMode::Monitor => 'R',
            LinkMode::LocalMonitor => 'L',
            LinkMode::Connecting => 'C',
        }
    }
}

/// One of the node's own links.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// The other node's number (or name).
    pub node: String,
    /// How it is linked.
    pub mode: LinkMode,
}

impl Link {
    /// A link.
    pub fn new(node: impl Into<String>, mode: LinkMode) -> Self {
        Link {
            node: node.into(),
            mode,
        }
    }

    /// Reported at all: app_rpt skips names starting with `0` (not real
    /// links); names that are not plain letters and digits are skipped too,
    /// as nothing in a post is encoded.
    fn reported(&self) -> bool {
        !self.node.is_empty()
            && !self.node.starts_with('0')
            && self.node.bytes().all(|b| b.is_ascii_alphanumeric())
    }
}

/// The node's links in a core status snapshot, as statpost reports them:
/// node legs that are up (`T` or `R` by their role), in the snapshot's
/// order, then outbound links still connecting (`C`). IAX clients are not
/// links (app_rpt does not report them either).
pub fn links(s: &asterism_core::StatusSnapshot) -> Vec<Link> {
    use asterism_core::{LegKind, LegRole};
    let mut out: Vec<Link> = s
        .legs
        .iter()
        .filter(|l| l.kind == Some(LegKind::Node))
        .map(|l| {
            Link::new(
                l.id.clone(),
                match l.role {
                    LegRole::Transceive => LinkMode::Transceive,
                    LegRole::MonitorOnly => LinkMode::Monitor,
                },
            )
        })
        .collect();
    out.extend(
        s.connecting
            .iter()
            .map(|(_, n)| Link::new(n.clone(), LinkMode::Connecting)),
    );
    out
}

/// Running totals in a link post.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counters {
    /// `totalkerchunks`. app_rpt declares it but never counts it, so it is
    /// always 0 from ASL3 too.
    pub kerchunks: u32,
    /// `totalkeyups`: times the node started transmitting.
    pub keyups: u32,
    /// Milliseconds spent transmitting (`totaltxtime` is this in whole
    /// seconds).
    pub tx_ms: u64,
    /// `timeouts`: transmit timeouts (the timeout timer).
    pub timeouts: u32,
    /// `totalexecdcommands`: commands (DTMF functions) run.
    pub commands: u32,
}

/// Counts keyups, transmit time and commands from a node's events, for
/// [`Counters`].
///
/// app_rpt counts its transmitter: a radioless hub "transmits" whenever
/// audio goes out through it (link audio, playback). Asterism's equivalent
/// is the bridge carrying audio: from the first leg keying while none was
/// to the last one unkeying. Platforms feed [`Activity::keyed`] from the
/// core's `Keyed` events, [`Activity::leg_down`] from `LegDown`, and
/// [`Activity::command`] for each command run.
#[derive(Debug, Clone, Default)]
pub struct Activity {
    talking: Vec<u32>,
    since_ms: Option<u64>,
    counters: Counters,
}

impl Activity {
    /// Nothing counted yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Leg `leg` keyed (`true`) or unkeyed.
    pub fn keyed(&mut self, now_ms: u64, leg: u32, keyed: bool) {
        if keyed {
            if !self.talking.contains(&leg) {
                self.talking.push(leg);
            }
            if self.since_ms.is_none() {
                self.since_ms = Some(now_ms);
                self.counters.keyups = self.counters.keyups.saturating_add(1);
            }
        } else {
            self.talking.retain(|&l| l != leg);
            self.settle(now_ms);
        }
    }

    /// Counts what an event of the node core says: `Keyed` (keyups and
    /// transmit time), `LegDown` (an unkey) and a `DtmfCommand` that was
    /// carried out (a command run).
    pub fn on_event(&mut self, now_ms: u64, e: &asterism_core::Event) {
        use asterism_core::Event;
        match e {
            Event::Keyed { leg, keyed } => self.keyed(now_ms, u32::from(leg.0), *keyed),
            Event::LegDown { leg, .. } => self.leg_down(now_ms, u32::from(leg.0)),
            Event::DtmfCommand { result: Ok(_), .. } => self.command(),
            _ => {}
        }
    }

    /// Leg `leg` is gone (counts as unkeyed).
    pub fn leg_down(&mut self, now_ms: u64, leg: u32) {
        self.keyed(now_ms, leg, false);
    }

    /// A command was run.
    pub fn command(&mut self) {
        self.counters.commands = self.counters.commands.saturating_add(1);
    }

    /// A transmit timeout.
    pub fn timeout(&mut self) {
        self.counters.timeouts = self.counters.timeouts.saturating_add(1);
    }

    /// True while some leg talks.
    pub fn transmitting(&self) -> bool {
        self.since_ms.is_some()
    }

    fn settle(&mut self, now_ms: u64) {
        if self.talking.is_empty() {
            if let Some(t) = self.since_ms.take() {
                self.counters.tx_ms = self.counters.tx_ms.saturating_add(now_ms.saturating_sub(t));
            }
        }
    }

    /// The totals at `now_ms` (transmit time includes the current
    /// transmission, as app_rpt's does).
    pub fn counters(&self, now_ms: u64) -> Counters {
        let mut c = self.counters;
        if let Some(t) = self.since_ms {
            c.tx_ms = c.tx_ms.saturating_add(now_ms.saturating_sub(t));
        }
        c
    }
}

/// What a platform sets up statpost with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    node: String,
    url: String,
    interval_secs: u32,
    version: String,
}

impl Config {
    /// Checks the settings. `version` goes in `apprptvers` (Asterism sends
    /// its own version there, digits and dots like app_rpt's); `interval_secs`
    /// is clamped ([`clamp_interval`]).
    pub fn new(
        node: impl Into<String>,
        url: impl Into<String>,
        interval_secs: u32,
        version: impl Into<String>,
    ) -> Result<Self, ConfigError> {
        let node = node.into();
        if node.is_empty()
            || node.len() > MAX_NODE_DIGITS
            || !node.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(ConfigError::NodeNumber);
        }
        let url = url.into();
        check_url(&url)?;
        let version = version.into();
        if version.is_empty()
            || version.len() > 16
            || !version.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        {
            return Err(ConfigError::Version);
        }
        Ok(Config {
            node,
            url,
            interval_secs: clamp_interval(interval_secs),
            version,
        })
    }

    /// The node number.
    pub fn node(&self) -> &str {
        &self.node
    }

    /// The statpost URL (without the query).
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Its parts.
    pub fn endpoint(&self) -> Endpoint<'_> {
        // Checked in `new`.
        check_url(&self.url).unwrap_or(Endpoint {
            https: false,
            host: "",
            port: None,
            path: "/",
        })
    }

    /// Seconds between link posts.
    pub fn interval_secs(&self) -> u32 {
        self.interval_secs
    }

    /// `apprptvers`.
    pub fn version(&self) -> &str {
        &self.version
    }
}

/// Which report a [`Post`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostKind {
    /// Links, totals and keyed state (periodic, and after link changes).
    Link,
    /// Keyed state only (after the receiver keyed or unkeyed).
    Key,
}

/// One report to send: an HTTP GET of `url`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Post {
    /// Link or key post.
    pub kind: PostKind,
    /// Its `seqno`.
    pub seqno: u32,
    /// The whole URL with the query. Holds no secret.
    pub url: String,
}

impl Post {
    /// The request target: path and query.
    pub fn target(&self) -> &str {
        let rest = self
            .url
            .split_once("://")
            .map_or(self.url.as_str(), |(_, r)| r);
        rest.find('/').map_or("/", |i| &rest[i..])
    }
}

/// The statpost schedule and state for one node. Sans-IO: the platform
/// passes `now_ms` from a monotonic clock and `unix_secs` from a wall clock.
#[derive(Debug, Clone)]
pub struct Statpost {
    cfg: Config,
    start_ms: u64,
    seqno: u32,
    next_link_ms: u64,
    keyed: bool,
    /// When the receiver last keyed or unkeyed; `None`: never, so
    /// [`KEYTIME_START_SECS`] before the start.
    key_change_ms: Option<u64>,
    key_post_due: bool,
    links: Vec<Link>,
}

impl Statpost {
    /// Starts the schedule at `now_ms`: the first link post is due at once.
    pub fn new(cfg: Config, now_ms: u64) -> Self {
        Statpost {
            cfg,
            start_ms: now_ms,
            seqno: 0,
            next_link_ms: now_ms,
            keyed: false,
            key_change_ms: None,
            key_post_due: false,
            links: Vec::new(),
        }
    }

    /// The settings.
    pub fn config(&self) -> &Config {
        &self.cfg
    }

    /// Reports built so far (the last `seqno`).
    pub fn seqno(&self) -> u32 {
        self.seqno
    }

    /// When the next link post is due.
    pub fn next_link_post_ms(&self) -> u64 {
        self.next_link_ms
    }

    /// The local receiver keyed (`true`) or unkeyed: a key post goes out on
    /// the next poll. Radioless nodes never call this.
    pub fn rx_keyed(&mut self, now_ms: u64, keyed: bool) {
        if keyed != self.keyed {
            self.keyed = keyed;
            self.key_change_ms = Some(now_ms);
            self.key_post_due = true;
        }
    }

    /// The node's links now. A link that is new, or whose mode changed (for
    /// example from connecting to up), brings the next link post forward to
    /// [`LINK_CHANGE_DELAY_MS`] from now; one going away does not.
    ///
    /// Reports list the links newest first, as app_rpt's link list (new
    /// links go to its front): a link keeps its place while it stays, even
    /// when its mode changes, and links seen for the first time go in front
    /// (several new at once in the order given).
    pub fn set_links(&mut self, now_ms: u64, links: &[Link]) {
        let added = links.iter().any(|l| !self.links.contains(l));
        if added {
            self.next_link_ms = self
                .next_link_ms
                .min(now_ms.saturating_add(LINK_CHANGE_DELAY_MS));
        }
        let mut order: Vec<Link> = links
            .iter()
            .filter(|l| !self.links.iter().any(|o| o.node == l.node))
            .cloned()
            .collect();
        for old in &self.links {
            if let Some(l) = links.iter().find(|l| l.node == old.node) {
                order.push(l.clone());
            }
        }
        self.links = order;
    }

    fn keytime_secs(&self, now_ms: u64) -> u64 {
        match self.key_change_ms {
            Some(t) => now_ms.saturating_sub(t) / 1000,
            None => now_ms.saturating_sub(self.start_ms) / 1000 + KEYTIME_START_SECS,
        }
    }

    fn begin(&mut self, kind: PostKind, unix_secs: u64) -> Post {
        self.seqno = self.seqno.wrapping_add(1);
        let mut url = String::with_capacity(self.cfg.url.len() + 256);
        url.push_str(&self.cfg.url);
        // `time` is an unsigned 32-bit number in app_rpt.
        let _ = write!(
            url,
            "?node={}&time={}&seqno={}",
            self.cfg.node, unix_secs as u32, self.seqno
        );
        Post {
            kind,
            seqno: self.seqno,
            url,
        }
    }

    /// The next post due at `now_ms`, if any: the link post first, then a
    /// key post (the order of app_rpt's timer pass). Call until `None`.
    /// `links` is the node's links now (passed to [`Statpost::set_links`]);
    /// `counters` its totals.
    pub fn poll(
        &mut self,
        now_ms: u64,
        unix_secs: u64,
        links: &[Link],
        counters: &Counters,
    ) -> Option<Post> {
        self.set_links(now_ms, links);
        if now_ms >= self.next_link_ms {
            self.next_link_ms = now_ms.saturating_add(u64::from(self.cfg.interval_secs) * 1000);
            let mut p = self.begin(PostKind::Link, unix_secs);
            p.url.push_str("&nodes=");
            let mut first = true;
            for l in self.links.iter().filter(|l| l.reported()) {
                if !first {
                    p.url.push(',');
                }
                first = false;
                p.url.push(l.mode.letter());
                p.url.push_str(&l.node);
            }
            let _ = write!(
                p.url,
                "&apprptvers={}&apprptuptime={}&totalkerchunks={}&totalkeyups={}&totaltxtime={}&timeouts={}&totalexecdcommands={}&keyed={}&keytime={}",
                self.cfg.version,
                now_ms.saturating_sub(self.start_ms) / 1000,
                counters.kerchunks,
                counters.keyups,
                counters.tx_ms / 1000,
                counters.timeouts,
                counters.commands,
                u8::from(self.keyed),
                self.keytime_secs(now_ms),
            );
            return Some(p);
        }
        if self.key_post_due {
            self.key_post_due = false;
            let mut p = self.begin(PostKind::Key, unix_secs);
            let _ = write!(
                p.url,
                "&keyed={}&keytime={}",
                u8::from(self.keyed),
                self.keytime_secs(now_ms)
            );
            return Some(p);
        }
        None
    }
}

/// Seconds since 1970-01-01 for a civil date (UTC).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    // Howard Hinnant's algorithm.
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Reads an HTTP `Date` header in the preferred format (RFC 9110 5.6.7,
/// `Sun, 06 Nov 1994 08:49:37 GMT`) as Unix seconds. Firmware has no other
/// wall clock: it takes the time from the registration server's replies.
pub fn parse_http_date(s: &str) -> Option<u64> {
    let s = s.trim();
    let (_, rest) = s.split_once(", ")?;
    let mut it = rest.split(' ');
    let day: u32 = it.next()?.parse().ok()?;
    let mon = it.next()?;
    let year: i64 = it.next()?.parse().ok()?;
    let time = it.next()?;
    if it.next()? != "GMT" || it.next().is_some() {
        return None;
    }
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let m = MONTHS.iter().position(|&x| x == mon)? as u32 + 1;
    let mut t = time.split(':');
    let h: u64 = t.next()?.parse().ok()?;
    let mi: u64 = t.next()?.parse().ok()?;
    let se: u64 = t.next()?.parse().ok()?;
    if t.next().is_some() || !(1970..=9999).contains(&year) || !(1..=31).contains(&day) {
        return None;
    }
    if h > 23 || mi > 59 || se > 60 {
        return None;
    }
    let days = days_from_civil(year, m, day);
    u64::try_from(days)
        .ok()
        .map(|d| d * 86_400 + h * 3600 + mi * 60 + se)
}

/// A wall clock set from an outside time (an HTTP `Date`), carried forward
/// by the monotonic clock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WallClock {
    at: Option<(u64, u64)>,
}

impl WallClock {
    /// Not set.
    pub const fn new() -> Self {
        WallClock { at: None }
    }

    /// At monotonic `now_ms` the time was `unix_secs`.
    pub fn set(&mut self, now_ms: u64, unix_secs: u64) {
        self.at = Some((now_ms, unix_secs));
    }

    /// True once set.
    pub fn is_set(&self) -> bool {
        self.at.is_some()
    }

    /// The Unix time at `now_ms`, if set.
    pub fn unix_secs(&self, now_ms: u64) -> Option<u64> {
        self.at
            .map(|(m, u)| u.saturating_add(now_ms.saturating_sub(m) / 1000))
    }
}

#[cfg(test)]
mod tests;
