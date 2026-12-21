//! Audio announcements: what to say, who hears it and when.
//!
//! The core decides *when* an announcement plays and *which legs* hear it;
//! the sound comes from a [`Voice`] the platform installs with
//! [`crate::Node::set_announcer`] (the `asterism-plugin-announce` crate:
//! phrase-bank speech with tones and CW as the fallback). With no voice
//! installed nothing is announced, and the TEXT telemetry ASL3 expects is
//! sent either way.
//!
//! What is announced:
//!
//! | Event | [`Announcement`] | [`Target`] |
//! |---|---|---|
//! | `*70` | [`Announcement::Status`] | the leg that sent it |
//! | A node link comes up (either direction) | [`Announcement::Connected`] | [`Target::Local`] |
//! | A node link goes down | [`Announcement::Disconnected`] | [`Target::Local`] |
//! | A link we placed fails to come up | [`Announcement::Failed`] | [`Target::Local`] |
//! | A link command cannot start (node not found, lookup timed out) | [`Announcement::Failed`] | the leg that sent it |
//! | The platform has speech to play (a mesh message) | [`Announcement::Audio`] | [`Target::Here`] |
//!
//! Who hears it depends on [`Audience`]: with [`Audience::Local`] (the
//! default) a command's result goes to the leg that sent the command and a
//! link change to the clients and local legs on this node, never to a
//! linked node; with [`Audience::All`] every transceive leg we send audio to
//! hears every announcement, as a traditional ASL3 node plays telemetry.
//! [`Target::Here`] ignores the setting: it never reaches a linked node, which
//! may be on the air.
//!
//! When: an announcement starts only after every leg has been unkeyed for
//! [`AnnounceConfig::quiet_ms`] and stops at once (the rest is dropped) if
//! anyone keys up while it plays, so it never talks over anyone. One that
//! has waited longer than [`AnnounceConfig::max_age_ms`] is dropped as
//! stale, at most [`AnnounceConfig::burst`] start per
//! [`AnnounceConfig::window_ms`], and the queue holds
//! [`AnnounceConfig::queue_cap`] (the oldest is dropped).
//!
//! Steady state allocates nothing per frame: the voice writes each 20 ms
//! μ-law frame into a buffer on the stack, and the target list is built
//! once when an announcement starts.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::jitter::FRAME_SAMPLES;
use crate::node::{LegId, LegRole};

/// Who hears announcements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Audience {
    /// A command's result to the leg that sent it; link changes to the
    /// clients and local legs on this node. Linked nodes hear nothing.
    #[default]
    Local,
    /// Every transceive leg we send audio to (node links included), as a
    /// traditional ASL3 node does.
    All,
}

impl Audience {
    /// Parses `"local"` or `"all"`.
    pub fn parse(s: &str) -> Option<Audience> {
        match s {
            "local" => Some(Audience::Local),
            "all" => Some(Audience::All),
            _ => None,
        }
    }

    /// `"local"` or `"all"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Audience::Local => "local",
            Audience::All => "all",
        }
    }
}

/// Announcement timing and targeting. [`AnnounceConfig::default`] gives the
/// documented defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnnounceConfig {
    /// Who hears announcements (default [`Audience::Local`]).
    pub audience: Audience,
    /// Every leg must have been unkeyed this long before an announcement
    /// starts (default 1 000 ms).
    pub quiet_ms: u64,
    /// An announcement not started this long after it was queued is dropped
    /// (default 15 000 ms).
    pub max_age_ms: u64,
    /// Announcements waiting at once; the oldest is dropped (default 4).
    pub queue_cap: usize,
    /// Announcements started per `window_ms` at most (default 10).
    pub burst: u32,
    /// Window for `burst` (default 60 000 ms).
    pub window_ms: u64,
    /// Longest announcement in 20 ms frames; the rest is cut (default 1 500,
    /// 30 s).
    pub max_frames: u32,
}

impl Default for AnnounceConfig {
    fn default() -> Self {
        AnnounceConfig {
            audience: Audience::Local,
            quiet_ms: 1_000,
            max_age_ms: 15_000,
            queue_cap: 4,
            burst: 10,
            window_ms: 60_000,
            max_frames: 1_500,
        }
    }
}

/// Something to say.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Announcement {
    /// `*70`: this node and its links.
    Status {
        /// This node's number.
        node: String,
        /// Listed legs, in link-list order: mode and identifier (a node
        /// number, or a client's name).
        links: Vec<(LegRole, String)>,
    },
    /// A node link came up.
    Connected {
        /// The other node.
        node: String,
    },
    /// A node link went down.
    Disconnected {
        /// The other node.
        node: String,
    },
    /// A link could not be made.
    Failed {
        /// The node we tried to link to.
        node: String,
    },
    /// Speech the platform supplies, 8 kHz μ-law. Played as it is: the
    /// [`Voice`] is not asked.
    Audio {
        /// The samples.
        ulaw: Arc<[u8]>,
    },
}

/// Turns an [`Announcement`] into 8 kHz μ-law audio, 20 ms at a time.
pub trait Voice {
    /// Starts rendering `what`, replacing anything still playing. May
    /// allocate (once per announcement).
    fn start(&mut self, what: &Announcement);

    /// Writes the next 160 μ-law samples into `out`. Returns false (and
    /// leaves `out` alone) once the announcement is over. Must not allocate.
    fn next_frame(&mut self, out: &mut [u8; FRAME_SAMPLES]) -> bool;
}

impl<T: Voice + ?Sized> Voice for Box<T> {
    fn start(&mut self, what: &Announcement) {
        (**self).start(what)
    }
    fn next_frame(&mut self, out: &mut [u8; FRAME_SAMPLES]) -> bool {
        (**self).next_frame(out)
    }
}

/// Who an announcement is meant for, before [`Audience`] is applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// The result of a command: the leg that sent it.
    Requester(LegId),
    /// A link change: the clients and local legs on this node.
    Local,
    /// The clients and local legs on this node, whatever [`Audience`] says:
    /// for words that came from somewhere else and must not go out on a
    /// linked node's transmitter.
    Here,
}

/// Announcement counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AnnounceStats {
    /// Announcements queued.
    pub queued: u64,
    /// Announcements started.
    pub started: u64,
    /// Announcements played to the end.
    pub finished: u64,
    /// Stopped because a leg keyed up.
    pub aborted: u64,
    /// Dropped after waiting longer than `max_age_ms`.
    pub stale: u64,
    /// Dropped by the `burst` limit.
    pub rate_limited: u64,
    /// Dropped because the queue was full.
    pub overflow: u64,
    /// Dropped because no leg was there to hear it.
    pub no_listener: u64,
    /// Frames sent (once per frame, whatever the number of legs).
    pub frames: u64,
}

#[derive(Debug, Clone)]
struct Queued {
    what: Announcement,
    target: Target,
    at_ms: u64,
}

/// The queue and player. [`crate::Node`] drives it from its bridge tick;
/// it is public so its rules can be tested on their own.
pub struct Announcer {
    config: AnnounceConfig,
    voice: Box<dyn Voice + Send>,
    queue: VecDeque<Queued>,
    /// Legs hearing the announcement now; empty when idle.
    targets: Vec<LegId>,
    playing: bool,
    /// The [`Announcement::Audio`] being played, and the next sample.
    audio: Option<(Arc<[u8]>, usize)>,
    frames: u32,
    /// Last time a leg was keyed or an announcement ended.
    last_busy_ms: Option<u64>,
    /// Token bucket for `burst` (1 token = `window_ms` units).
    bucket: u64,
    bucket_ms: Option<u64>,
    stats: AnnounceStats,
}

impl core::fmt::Debug for Announcer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Announcer")
            .field("config", &self.config)
            .field("queued", &self.queue.len())
            .field("playing", &self.playing)
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

impl Announcer {
    /// An idle announcer that speaks through `voice`.
    pub fn new(mut config: AnnounceConfig, voice: Box<dyn Voice + Send>) -> Self {
        config.queue_cap = config.queue_cap.max(1);
        config.window_ms = config.window_ms.max(1);
        Announcer {
            bucket: u64::from(config.burst).saturating_mul(config.window_ms),
            config,
            voice,
            queue: VecDeque::new(),
            targets: Vec::new(),
            playing: false,
            audio: None,
            frames: 0,
            last_busy_ms: None,
            bucket_ms: None,
            stats: AnnounceStats::default(),
        }
    }

    /// The settings in use.
    pub fn config(&self) -> &AnnounceConfig {
        &self.config
    }

    /// Counters.
    pub fn stats(&self) -> AnnounceStats {
        self.stats
    }

    /// True while an announcement is playing.
    pub fn is_playing(&self) -> bool {
        self.playing
    }

    /// Announcements waiting.
    pub fn queued(&self) -> usize {
        self.queue.len()
    }

    /// The legs hearing the announcement now (empty when idle).
    pub fn targets(&self) -> &[LegId] {
        if self.playing {
            &self.targets
        } else {
            &[]
        }
    }

    /// Queues an announcement. The oldest is dropped when the queue is full.
    pub fn enqueue(&mut self, now_ms: u64, what: Announcement, target: Target) {
        if self.queue.len() >= self.config.queue_cap {
            self.queue.pop_front();
            self.stats.overflow += 1;
        }
        self.stats.queued += 1;
        self.queue.push_back(Queued {
            what,
            target,
            at_ms: now_ms,
        });
    }

    fn rate_allow(&mut self, now_ms: u64) -> bool {
        let window = self.config.window_ms;
        let burst = u64::from(self.config.burst);
        let cap = burst.saturating_mul(window);
        let elapsed = self
            .bucket_ms
            .map_or(0, |since| now_ms.saturating_sub(since));
        self.bucket_ms = Some(now_ms);
        self.bucket = self
            .bucket
            .saturating_add(elapsed.saturating_mul(burst))
            .min(cap);
        if self.bucket >= window {
            self.bucket -= window;
            true
        } else {
            false
        }
    }

    fn stop(&mut self, now_ms: u64) {
        self.playing = false;
        self.audio = None;
        self.frames = 0;
        self.targets.clear();
        self.last_busy_ms = Some(now_ms);
    }

    /// The next frame of what is playing: supplied audio, or the voice.
    fn next_frame(&mut self, out: &mut [u8; FRAME_SAMPLES]) -> bool {
        let Some((audio, at)) = &mut self.audio else {
            return self.voice.next_frame(out);
        };
        let left = audio.get(*at..).unwrap_or(&[]);
        if left.is_empty() {
            return false;
        }
        let n = left.len().min(FRAME_SAMPLES);
        out[..n].copy_from_slice(&left[..n]);
        out[n..].fill(crate::ulaw::encode(0));
        *at += n;
        true
    }

    /// Runs one 20 ms bridge frame. `busy` is true when any leg is keyed;
    /// `resolve` lists the legs a [`Target`] reaches now (after the
    /// [`Audience`] rule). Returns true when `out` holds a frame for
    /// [`Announcer::targets`].
    pub fn step(
        &mut self,
        now_ms: u64,
        busy: bool,
        resolve: impl FnOnce(Target, Audience) -> Vec<LegId>,
        out: &mut [u8; FRAME_SAMPLES],
    ) -> bool {
        if busy {
            if self.playing {
                self.stats.aborted += 1;
            }
            self.stop(now_ms);
            return false;
        }
        let max_age = self.config.max_age_ms;
        while self
            .queue
            .front()
            .is_some_and(|q| now_ms.saturating_sub(q.at_ms) > max_age)
        {
            self.queue.pop_front();
            self.stats.stale += 1;
        }
        if self.playing {
            if self.frames >= self.config.max_frames || !self.next_frame(out) {
                self.stats.finished += 1;
                self.stop(now_ms);
                return false;
            }
            self.frames += 1;
            self.stats.frames += 1;
            return true;
        }
        let quiet = self
            .last_busy_ms
            .map_or(true, |t| now_ms.saturating_sub(t) >= self.config.quiet_ms);
        if !quiet || self.queue.is_empty() {
            return false;
        }
        if !self.rate_allow(now_ms) {
            self.queue.pop_front();
            self.stats.rate_limited += 1;
            return false;
        }
        let Some(q) = self.queue.pop_front() else {
            return false;
        };
        let targets = resolve(q.target, self.config.audience);
        if targets.is_empty() {
            self.stats.no_listener += 1;
            return false;
        }
        self.targets = targets;
        self.playing = true;
        self.frames = 0;
        self.stats.started += 1;
        match q.what {
            Announcement::Audio { ulaw } => self.audio = Some((ulaw, 0)),
            what => self.voice.start(&what),
        }
        if !self.next_frame(out) {
            self.stats.finished += 1;
            self.stop(now_ms);
            return false;
        }
        self.frames = 1;
        self.stats.frames += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// Plays `frames` frames of a constant byte.
    struct Fixed {
        frames: u32,
        left: u32,
        started: u32,
    }

    impl Voice for Fixed {
        fn start(&mut self, _what: &Announcement) {
            self.left = self.frames;
            self.started += 1;
        }
        fn next_frame(&mut self, out: &mut [u8; FRAME_SAMPLES]) -> bool {
            if self.left == 0 {
                return false;
            }
            self.left -= 1;
            out.fill(0x42);
            true
        }
    }

    fn announcer(frames: u32) -> Announcer {
        Announcer::new(
            AnnounceConfig::default(),
            Box::new(Fixed {
                frames,
                left: 0,
                started: 0,
            }),
        )
    }

    #[test]
    fn supplied_audio_is_played_as_it_is_and_padded() {
        let mut a = announcer(3);
        let ulaw: Arc<[u8]> = (0..400u32).map(|i| i as u8 | 1).collect();
        a.enqueue(0, Announcement::Audio { ulaw: ulaw.clone() }, Target::Here);
        a.enqueue(0, connected(), Target::Local);
        let mut got = Vec::new();
        let mut out = [0u8; FRAME_SAMPLES];
        while a.step(
            0,
            false,
            |t, _| {
                assert_eq!(t, Target::Here);
                vec![LegId(1)]
            },
            &mut out,
        ) {
            got.extend_from_slice(&out);
        }
        assert_eq!(got.len(), 480);
        assert_eq!(got[..400], ulaw[..]);
        assert!(got[400..].iter().all(|b| *b == crate::ulaw::encode(0)));
        // The next one is the voice's again.
        assert!(a.step(2_000, false, |_, _| vec![LegId(1)], &mut out));
        assert_eq!(out, [0x42; FRAME_SAMPLES]);
    }

    fn connected() -> Announcement {
        Announcement::Connected {
            node: "123456".into(),
        }
    }

    fn one(_: Target, _: Audience) -> Vec<LegId> {
        vec![LegId(7)]
    }

    #[test]
    fn waits_for_quiet_then_plays_to_the_end() {
        let mut a = announcer(3);
        let mut buf = [0u8; FRAME_SAMPLES];
        // Someone talks until t=1000.
        assert!(!a.step(1_000, true, one, &mut buf));
        a.enqueue(1_000, connected(), Target::Local);
        // Not before quiet_ms of silence.
        assert!(!a.step(1_020, false, one, &mut buf));
        assert!(!a.step(1_999, false, one, &mut buf));
        assert!(a.step(2_000, false, one, &mut buf));
        assert_eq!(buf, [0x42; FRAME_SAMPLES]);
        assert_eq!(a.targets(), &[LegId(7)]);
        assert!(a.step(2_020, false, one, &mut buf));
        assert!(a.step(2_040, false, one, &mut buf));
        assert!(!a.step(2_060, false, one, &mut buf));
        assert!(a.targets().is_empty());
        let s = a.stats();
        assert_eq!((s.started, s.finished, s.frames), (1, 1, 3));
    }

    #[test]
    fn keying_up_stops_it_and_it_is_not_resumed() {
        let mut a = announcer(100);
        let mut buf = [0u8; FRAME_SAMPLES];
        a.enqueue(0, connected(), Target::Local);
        assert!(a.step(5_000, false, one, &mut buf));
        assert!(!a.step(5_020, true, one, &mut buf));
        assert!(!a.is_playing());
        for t in (5_040..10_000).step_by(20) {
            assert!(!a.step(t, false, one, &mut buf));
        }
        assert_eq!(a.stats().aborted, 1);
    }

    #[test]
    fn stale_announcements_are_dropped() {
        let mut a = announcer(1);
        let mut buf = [0u8; FRAME_SAMPLES];
        a.enqueue(0, connected(), Target::Local);
        // A long QSO: busy for 20 s.
        for t in (0..20_000).step_by(20) {
            a.step(t, true, one, &mut buf);
        }
        for t in (20_000..25_000).step_by(20) {
            assert!(!a.step(t, false, one, &mut buf));
        }
        assert_eq!(a.stats().stale, 1);
        assert_eq!(a.stats().started, 0);
    }

    #[test]
    fn queue_is_bounded_and_rate_limited() {
        let mut a = announcer(1);
        let mut buf = [0u8; FRAME_SAMPLES];
        for _ in 0..6 {
            a.enqueue(0, connected(), Target::Local);
        }
        assert_eq!(a.queued(), 4);
        assert_eq!(a.stats().overflow, 2);
        // Three a minute: one every 2 s for 30 s gets three at once, then
        // one more 20 s later.
        let cfg = AnnounceConfig {
            burst: 3,
            ..AnnounceConfig::default()
        };
        let mut a = Announcer::new(
            cfg,
            Box::new(Fixed {
                frames: 1,
                left: 0,
                started: 0,
            }),
        );
        let mut t = 0;
        for _ in 0..15 {
            a.enqueue(t, connected(), Target::Local);
            for _ in 0..100 {
                t += 20;
                a.step(t, false, one, &mut buf);
            }
        }
        let s = a.stats();
        assert_eq!(s.started, 3 + 1, "{s:?}");
        assert_eq!(s.rate_limited, 11, "{s:?}");
    }

    #[test]
    fn nobody_to_hear_it() {
        let mut a = announcer(1);
        let mut buf = [0u8; FRAME_SAMPLES];
        a.enqueue(0, connected(), Target::Requester(LegId(3)));
        assert!(!a.step(5_000, false, |_, _| Vec::new(), &mut buf));
        assert_eq!(a.stats().no_listener, 1);
        assert_eq!(a.queued(), 0);
    }

    #[test]
    fn audience_names() {
        assert_eq!(Audience::parse("local"), Some(Audience::Local));
        assert_eq!(Audience::parse("all"), Some(Audience::All));
        assert_eq!(Audience::parse("ALL"), None);
        assert_eq!(Audience::All.as_str(), "all");
    }
}
