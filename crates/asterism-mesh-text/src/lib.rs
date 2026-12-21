//! # asterism-mesh-text
//!
//! Decides which received mesh messages are read aloud, and turns each into
//! a sentence. No I/O: the platform offers messages as they arrive and asks
//! for the next one to speak.
//!
//! Anyone on a mesh channel can send anything, repeats of one message arrive
//! by several paths, and every character spoken costs the owner money at the
//! speech service. So:
//!
//! - a message seen before (same id) is dropped;
//! - one sent more than [`Config::max_age_secs`] ago by its own clock is
//!   dropped, when the message says when and the node knows the time;
//! - at most one is spoken per [`Config::gap_ms`]; [`QUEUE`] wait, the
//!   oldest giving way, and one that waited [`Config::max_wait_ms`] is
//!   dropped;
//! - text is cut to [`Config::max_chars`] at a word, web addresses become
//!   "a link", and only letters, digits and plain punctuation are kept;
//! - at most [`Config::daily_chars`] characters a day go to the speech
//!   service.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::string::String;

pub mod key;

/// Messages waiting at once.
pub const QUEUE: usize = 3;
/// Message ids remembered.
pub const REMEMBERED: usize = 64;
/// Longest sender name spoken, in characters.
pub const MAX_SENDER: usize = 24;
const DAY_MS: u64 = 86_400_000;

/// The limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Least time between two messages read out.
    pub gap_ms: u64,
    /// A message sent longer ago than this is not read out.
    pub max_age_secs: u32,
    /// A message that waited this long is not read out any more.
    pub max_wait_ms: u64,
    /// Longest message text spoken, in characters.
    pub max_chars: usize,
    /// Characters spoken a day at most (0: no limit). Refills evenly over
    /// the day.
    pub daily_chars: u32,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            gap_ms: 15_000,
            max_age_secs: 600,
            max_wait_ms: 120_000,
            max_chars: 200,
            daily_chars: 5_000,
        }
    }
}

/// A channel message, from either network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// The same for every copy of one message, whatever path it took.
    pub id: u64,
    /// The sender's name, if known. Anyone on the channel can use any name.
    pub sender: Option<String>,
    /// What was said.
    pub text: String,
    /// The sender's clock, Unix seconds, on a network whose messages carry
    /// it (MeshCore's do, Meshtastic's do not).
    pub sent_at: Option<u32>,
    /// Relays the message came through.
    pub hops: u8,
}

/// Counters, for the status page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    /// Messages accepted for reading out.
    pub accepted: u32,
    /// Copies of a message already seen.
    pub repeats: u32,
    /// Too old, by the sender's clock or after waiting.
    pub old: u32,
    /// Nothing left to say after clean-up.
    pub empty: u32,
    /// Pushed out by newer ones.
    pub overflow: u32,
    /// Dropped because the day's characters were used up.
    pub over_budget: u32,
    /// Handed over to be spoken.
    pub spoken: u32,
}

struct Waiting {
    words: String,
    at_ms: u64,
}

/// The filter and queue.
pub struct Reader {
    config: Config,
    seen: VecDeque<u64>,
    waiting: VecDeque<Waiting>,
    last_ms: Option<u64>,
    /// Characters left, in units of 1/DAY_MS of a character.
    budget: u64,
    budget_ms: u64,
    stats: Stats,
}

impl Reader {
    /// An empty queue with a full day's characters.
    pub fn new(config: Config, now_ms: u64) -> Self {
        Reader {
            budget: u64::from(config.daily_chars) * DAY_MS,
            budget_ms: now_ms,
            config,
            seen: VecDeque::with_capacity(REMEMBERED),
            waiting: VecDeque::with_capacity(QUEUE),
            last_ms: None,
            stats: Stats::default(),
        }
    }

    /// Counters.
    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// Offers a received message. `unix` is the time now, if known. Returns
    /// whether it was accepted.
    pub fn offer(&mut self, now_ms: u64, unix: Option<u64>, m: &Message) -> bool {
        if self.seen.contains(&m.id) {
            self.stats.repeats += 1;
            return false;
        }
        if self.seen.len() == REMEMBERED {
            self.seen.pop_front();
        }
        self.seen.push_back(m.id);
        let age = unix.zip(m.sent_at).map(|(t, s)| t.saturating_sub(s.into()));
        if age.is_some_and(|a| a > u64::from(self.config.max_age_secs)) {
            self.stats.old += 1;
            return false;
        }
        let Some(words) = sentence(m.sender.as_deref(), &m.text, self.config.max_chars) else {
            self.stats.empty += 1;
            return false;
        };
        if self.waiting.len() == QUEUE {
            self.waiting.pop_front();
            self.stats.overflow += 1;
        }
        self.waiting.push_back(Waiting {
            words,
            at_ms: now_ms,
        });
        self.stats.accepted += 1;
        true
    }

    /// The next sentence to speak, if one is due.
    pub fn next(&mut self, now_ms: u64) -> Option<String> {
        while self
            .waiting
            .front()
            .is_some_and(|w| now_ms.saturating_sub(w.at_ms) > self.config.max_wait_ms)
        {
            self.waiting.pop_front();
            self.stats.old += 1;
        }
        if self
            .last_ms
            .is_some_and(|t| now_ms.saturating_sub(t) < self.config.gap_ms)
        {
            return None;
        }
        let w = self.waiting.pop_front()?;
        if !self.spend(now_ms, w.words.chars().count() as u64) {
            self.stats.over_budget += 1;
            return None;
        }
        self.last_ms = Some(now_ms);
        self.stats.spoken += 1;
        Some(w.words)
    }

    fn spend(&mut self, now_ms: u64, chars: u64) -> bool {
        let daily = u64::from(self.config.daily_chars);
        if daily == 0 {
            return true;
        }
        let passed = now_ms.saturating_sub(self.budget_ms).min(DAY_MS);
        self.budget_ms = now_ms;
        self.budget = (self.budget + passed * daily).min(daily * DAY_MS);
        let cost = chars * DAY_MS;
        if cost > self.budget {
            return false;
        }
        self.budget -= cost;
        true
    }
}

/// `<sender> says: <text>`, or the text alone; `None` when nothing speakable
/// is left.
pub fn sentence(sender: Option<&str>, text: &str, max_chars: usize) -> Option<String> {
    let text = speakable(text, max_chars);
    if !text.chars().any(char::is_alphanumeric) {
        return None;
    }
    let mut out = String::from("Mesh message. ");
    if let Some(s) = sender.map(|s| speakable(s, MAX_SENDER)) {
        if s.chars().any(char::is_alphanumeric) {
            out.push_str(&s);
            out.push_str(" says: ");
        }
    }
    out.push_str(&text);
    Some(out)
}

/// Keeps what a voice can say: words of letters, digits and plain
/// punctuation, one space apart, web addresses as "a link", at most
/// `max_chars` characters, cut between words (inside one only if the first
/// word is longer than that).
fn speakable(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut len = 0;
    for word in s.split_whitespace() {
        let link = word.contains("://") || word.starts_with("www.");
        let mut w = String::new();
        if link {
            w.push_str("a link");
        } else {
            let (mut last, mut run) = (' ', 0);
            for c in word.chars() {
                let ok = c.is_alphanumeric() || ".,:;!?\'\u{2019}-+/&%$@#()\u{b0}".contains(c);
                run = if c == last { run + 1 } else { 1 };
                last = c;
                // "nooooooo" and "!!!!!!!!" cost money and say no more.
                if ok && (run <= 3 || c.is_ascii_digit()) {
                    w.push(c);
                }
            }
        }
        let n = w.chars().count();
        if n == 0 {
            continue;
        }
        let space = usize::from(len > 0);
        if len + space + n > max_chars {
            if len == 0 {
                out.extend(w.chars().take(max_chars));
            }
            break;
        }
        if space == 1 {
            out.push(' ');
        }
        out.push_str(&w);
        len += space + n;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    fn msg(id: u64, text: &str) -> Message {
        Message {
            id,
            sender: Some("KA1ABC".into()),
            text: text.into(),
            sent_at: Some(1_000_000),
            hops: 0,
        }
    }

    #[test]
    fn a_message_is_read_once() {
        let mut r = Reader::new(Config::default(), 0);
        assert!(r.offer(0, None, &msg(1, "hello")));
        assert!(!r.offer(10, None, &msg(1, "hello")));
        assert_eq!(
            r.next(20).as_deref(),
            Some("Mesh message. KA1ABC says: hello")
        );
        assert_eq!(r.next(60_000), None);
        assert!(!r.offer(70_000, None, &msg(1, "hello")));
        assert_eq!(r.stats().repeats, 2);
    }

    #[test]
    fn gap_queue_and_wait() {
        let mut r = Reader::new(Config::default(), 0);
        for i in 0..5 {
            r.offer(0, None, &msg(i, &format!("number {i}")));
        }
        assert_eq!(r.stats().overflow, 2);
        assert!(r.next(0).unwrap().ends_with("number 2"));
        assert_eq!(r.next(14_999), None);
        assert!(r.next(15_000).unwrap().ends_with("number 3"));
        assert_eq!(r.next(120_001), None);
        assert_eq!(r.stats().old, 1);
    }

    #[test]
    fn old_messages_are_dropped_when_the_time_is_known() {
        let mut r = Reader::new(Config::default(), 0);
        assert!(r.offer(0, Some(1_000_600), &msg(1, "a")));
        assert!(!r.offer(0, Some(1_000_601), &msg(2, "b")));
        // A sender whose clock is ahead is still read.
        assert!(r.offer(0, Some(900_000), &msg(3, "c")));
    }

    #[test]
    fn a_message_without_a_time_is_never_too_old() {
        let mut r = Reader::new(Config::default(), 0);
        let m = Message {
            sent_at: None,
            ..msg(1, "a")
        };
        assert!(r.offer(0, Some(u64::MAX), &m));
    }

    #[test]
    fn the_day_has_a_limit_that_refills() {
        let c = Config {
            daily_chars: 100,
            gap_ms: 0,
            ..Config::default()
        };
        let mut r = Reader::new(c, 0);
        let text = "word ".repeat(10); // 27 + 49 = 76 characters
        r.offer(0, None, &msg(1, &text));
        r.offer(0, None, &msg(2, &text));
        assert!(r.next(0).is_some());
        assert_eq!(r.next(0), None);
        assert_eq!(r.stats().over_budget, 1);
        r.offer(DAY_MS / 2, None, &msg(3, &text));
        assert_eq!(r.next(DAY_MS / 2), None); // 74 left
        r.offer(DAY_MS, None, &msg(4, &text));
        assert!(r.next(DAY_MS).is_some());
    }

    #[test]
    fn text_is_made_speakable() {
        let s = |t: &str| sentence(None, t, 40);
        let p = |t: &str| Some(format!("Mesh message. {t}"));
        assert_eq!(s("see https://example.com/x?y=1 now"), p("see a link now"));
        assert_eq!(s("hi \u{1f600}\u{1f600}  there\n73"), p("hi there 73"));
        assert_eq!(s("<break time=\"9s\"/> ok"), p("break time9s/ ok"));
        assert_eq!(s("nooooooo!!!!!!"), p("nooo!!!"));
        assert_eq!(s("call 5555555"), p("call 5555555"));
        assert_eq!(s("\u{1f600} !!"), None);
        assert_eq!(
            s("one two three four five six seven eight nine"),
            p("one two three four five six seven eight")
        );
        assert_eq!(s(&"ab".repeat(50)), p(&"ab".repeat(20)));
    }

    #[test]
    fn sender_names_are_cleaned_too() {
        let long = "x1".repeat(40);
        assert_eq!(
            sentence(Some(&long), "hi", 40).unwrap(),
            format!("Mesh message. {} says: hi", "x1".repeat(12))
        );
        assert_eq!(
            sentence(Some("\u{1f98a}"), "hi", 40).unwrap(),
            "Mesh message. hi"
        );
    }
}
