//! When an e-ink panel should refresh.
//!
//! E-ink holds its image without power, a refresh takes a noticeable time
//! and flashes the panel, and partial refreshes leave faint ghosts that a
//! full refresh clears. The rules:
//!
//! - redraw only when the rendered frame differs from the one on the panel;
//! - never refresh while any leg is keyed (wait until all are unkeyed), so
//!   the panel's SPI traffic and power draw never coincide with audio;
//! - at most one refresh every [`MIN_INTERVAL_MS`]; with full refreshes
//!   only, at most one every [`FULL_ONLY_MIN_INTERVAL_MS`] unless the
//!   refresh is urgent ([`Urgency::NewScreen`]: another kind of screen,
//!   such as the node coming online or Wi-Fi being lost), so a busy node
//!   does not flash the panel every few seconds; [`Urgency::Immediate`]
//!   (for a screen the viewer must act on within seconds: the Bluetooth
//!   passkey appearing or going, as pairing gives the person 30 s) waits
//!   for no interval at all. Meanwhile the panel keeps showing the last
//!   frame; the newest one is shown at the next refresh;
//! - the first refresh is full (the panel's contents are unknown);
//! - **every refresh is full** ([`RefreshPolicy::new`]): on the Heltec
//!   E290's panel the partial sequence (display mode 2 from the
//!   controller's OTP) runs its 240 ms waveform but changes nothing on the
//!   glass, as the owner saw on 2026-12-02 (the running status never
//!   appeared).
//!   Partial refreshes stay off until one is seen to work by eye;
//! - with partial refreshes on ([`RefreshPolicy::with_partial`], for a
//!   panel where they are verified): a full refresh instead of the next
//!   partial after [`PARTIALS_PER_FULL`] partials, or once
//!   [`FULL_EVERY_MS`] has passed since the last full one; and a full
//!   refresh on its own once [`FULL_EVERY_MS`] has passed with partials on
//!   the panel, even if nothing changed, to clear ghosting.

use crate::Framebuffer;

/// Shortest time between two refreshes, ms.
pub const MIN_INTERVAL_MS: u64 = 5_000;
/// Shortest time between two non-urgent full refreshes when partial
/// refreshes are off, ms: a full refresh takes about 3.3 s and flashes the
/// panel black and white.
pub const FULL_ONLY_MIN_INTERVAL_MS: u64 = 30_000;
/// Partial refreshes between full ones.
pub const PARTIALS_PER_FULL: u32 = 30;
/// Longest time between full refreshes while partials are on the panel, ms.
pub const FULL_EVERY_MS: u64 = 30 * 60 * 1000;

/// How soon a change must reach the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Urgency {
    /// Within the same kind of screen: at most one refresh every
    /// [`FULL_ONLY_MIN_INTERVAL_MS`] (full refreshes only) or
    /// [`MIN_INTERVAL_MS`] (with partial refreshes).
    Normal,
    /// Another kind of screen: [`MIN_INTERVAL_MS`].
    NewScreen,
    /// A screen someone must act on within seconds (a pairing passkey):
    /// no minimum interval.
    Immediate,
}

/// A refresh to perform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshKind {
    /// Only the pixels that changed are driven: quick, no flashing, leaves
    /// faint ghosts.
    Partial,
    /// The whole panel is driven through black and white: slow, flashes,
    /// clears ghosts.
    Full,
}

/// The refresh state of one panel.
#[derive(Debug, Clone, Default)]
pub struct RefreshPolicy {
    /// Partial refreshes allowed (off by default: see the module notes).
    partial: bool,
    shown: Option<Framebuffer>,
    last_refresh_ms: Option<u64>,
    last_full_ms: u64,
    partials_since_full: u32,
}

impl RefreshPolicy {
    /// A panel whose contents are unknown; every refresh full.
    pub fn new() -> Self {
        Self::default()
    }

    /// The same, allowing partial refreshes between full ones. Only for a
    /// panel where a partial refresh has been seen to change the glass.
    pub fn with_partial() -> Self {
        RefreshPolicy {
            partial: true,
            ..Self::default()
        }
    }

    /// The frame last handed out for display, if any.
    pub fn shown(&self) -> Option<&Framebuffer> {
        self.shown.as_ref()
    }

    /// Decides whether to show `frame` at `now_ms` (a monotonic clock).
    /// `keyed` is true while any leg is keyed. When this returns a
    /// refresh, the caller must perform it: the policy records `frame` as
    /// shown.
    pub fn decide(&mut self, now_ms: u64, frame: &Framebuffer, keyed: bool) -> Option<RefreshKind> {
        self.decide_with(now_ms, frame, keyed, Urgency::Normal)
    }

    /// [`RefreshPolicy::decide`] for a change of the given [`Urgency`].
    /// Never while keyed, whatever the urgency.
    pub fn decide_with(
        &mut self,
        now_ms: u64,
        frame: &Framebuffer,
        keyed: bool,
        urgency: Urgency,
    ) -> Option<RefreshKind> {
        if keyed {
            return None;
        }
        let Some(last) = self.last_refresh_ms else {
            self.record(now_ms, frame, RefreshKind::Full);
            return Some(RefreshKind::Full);
        };
        let interval = match urgency {
            Urgency::Immediate => 0,
            Urgency::NewScreen => MIN_INTERVAL_MS,
            Urgency::Normal if self.partial => MIN_INTERVAL_MS,
            Urgency::Normal => FULL_ONLY_MIN_INTERVAL_MS,
        };
        if now_ms.saturating_sub(last) < interval {
            return None;
        }
        let changed = self.shown.as_ref() != Some(frame);
        let full_due = now_ms.saturating_sub(self.last_full_ms) >= FULL_EVERY_MS;
        let kind = if changed {
            if !self.partial || self.partials_since_full >= PARTIALS_PER_FULL || full_due {
                RefreshKind::Full
            } else {
                RefreshKind::Partial
            }
        } else if full_due && self.partials_since_full > 0 {
            RefreshKind::Full
        } else {
            return None;
        };
        self.record(now_ms, frame, kind);
        Some(kind)
    }

    fn record(&mut self, now_ms: u64, frame: &Framebuffer, kind: RefreshKind) {
        self.last_refresh_ms = Some(now_ms);
        match kind {
            RefreshKind::Full => {
                self.last_full_ms = now_ms;
                self.partials_since_full = 0;
            }
            RefreshKind::Partial => self.partials_since_full += 1,
        }
        if self.shown.as_ref() != Some(frame) {
            self.shown = Some(frame.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(n: u32) -> Framebuffer {
        let mut f = Framebuffer::new();
        f.set(
            n % crate::framebuffer::WIDTH,
            n / crate::framebuffer::WIDTH,
            true,
        );
        f
    }

    #[test]
    fn by_default_every_refresh_is_full() {
        let mut p = RefreshPolicy::new();
        let mut t = 0;
        assert_eq!(p.decide(t, &frame(0), false), Some(RefreshKind::Full));
        for n in 1..=40 {
            t += FULL_ONLY_MIN_INTERVAL_MS;
            assert_eq!(
                p.decide(t, &frame(n), false),
                Some(RefreshKind::Full),
                "{n}"
            );
        }
        // Still only on change and never while keyed.
        assert_eq!(
            p.decide(t + FULL_ONLY_MIN_INTERVAL_MS, &frame(40), false),
            None
        );
        let t = t + 2 * FULL_ONLY_MIN_INTERVAL_MS;
        assert_eq!(p.decide(t, &frame(41), true), None);
        assert_eq!(p.decide(t + 1, &frame(41), false), Some(RefreshKind::Full));
    }

    #[test]
    fn an_immediate_change_waits_for_no_interval_but_not_while_keyed() {
        let mut p = RefreshPolicy::new();
        assert_eq!(p.decide(0, &frame(0), false), Some(RefreshKind::Full));
        // 1 ms after a refresh, and again 1 ms later (the passkey going).
        assert_eq!(
            p.decide_with(1, &frame(1), false, Urgency::Immediate),
            Some(RefreshKind::Full)
        );
        assert_eq!(
            p.decide_with(2, &frame(2), false, Urgency::Immediate),
            Some(RefreshKind::Full)
        );
        assert_eq!(p.decide_with(3, &frame(3), true, Urgency::Immediate), None);
        // Unchanged: nothing to do.
        assert_eq!(p.decide_with(4, &frame(2), false, Urgency::Immediate), None);
    }

    #[test]
    fn full_only_rate_limit_and_urgent_changes() {
        let mut p = RefreshPolicy::new();
        assert_eq!(p.decide(0, &frame(0), false), Some(RefreshKind::Full));
        // An ordinary change waits 30 s from the last refresh...
        assert_eq!(p.decide(MIN_INTERVAL_MS, &frame(1), false), None);
        assert_eq!(
            p.decide(FULL_ONLY_MIN_INTERVAL_MS - 1, &frame(1), false),
            None
        );
        assert_eq!(
            p.decide(FULL_ONLY_MIN_INTERVAL_MS, &frame(1), false),
            Some(RefreshKind::Full)
        );
        // ...an urgent one (another kind of screen) only 5 s, never while
        // keyed.
        let t = FULL_ONLY_MIN_INTERVAL_MS;
        assert_eq!(
            p.decide_with(
                t + MIN_INTERVAL_MS - 1,
                &frame(2),
                false,
                Urgency::NewScreen
            ),
            None
        );
        assert_eq!(
            p.decide_with(t + MIN_INTERVAL_MS, &frame(2), true, Urgency::NewScreen),
            None
        );
        assert_eq!(
            p.decide_with(t + MIN_INTERVAL_MS, &frame(2), false, Urgency::NewScreen),
            Some(RefreshKind::Full)
        );
        // With partial refreshes on, urgency changes nothing.
        let mut p = RefreshPolicy::with_partial();
        p.decide(0, &frame(0), false);
        assert_eq!(
            p.decide(MIN_INTERVAL_MS, &frame(1), false),
            Some(RefreshKind::Partial)
        );
    }

    #[test]
    fn first_refresh_is_full_then_only_on_change() {
        let mut p = RefreshPolicy::with_partial();
        assert_eq!(p.decide(0, &frame(1), false), Some(RefreshKind::Full));
        assert_eq!(p.decide(10_000, &frame(1), false), None);
        assert_eq!(
            p.decide(20_000, &frame(2), false),
            Some(RefreshKind::Partial)
        );
        assert_eq!(p.decide(30_000, &frame(2), false), None);
        assert_eq!(p.shown(), Some(&frame(2)));
    }

    #[test]
    fn first_refresh_is_full_even_at_time_zero_with_a_blank_frame() {
        let mut p = RefreshPolicy::with_partial();
        assert_eq!(
            p.decide(0, &Framebuffer::new(), false),
            Some(RefreshKind::Full)
        );
    }

    #[test]
    fn at_most_one_refresh_every_five_seconds() {
        let mut p = RefreshPolicy::with_partial();
        p.decide(0, &frame(1), false);
        assert_eq!(p.decide(1_000, &frame(2), false), None);
        assert_eq!(p.decide(4_999, &frame(2), false), None);
        assert_eq!(
            p.decide(5_000, &frame(2), false),
            Some(RefreshKind::Partial)
        );
        // A change just after is held, then shown (only the newest frame).
        assert_eq!(p.decide(6_000, &frame(3), false), None);
        assert_eq!(p.decide(8_000, &frame(4), false), None);
        assert_eq!(
            p.decide(10_000, &frame(4), false),
            Some(RefreshKind::Partial)
        );
        assert_eq!(p.shown(), Some(&frame(4)));
    }

    #[test]
    fn never_while_keyed() {
        let mut p = RefreshPolicy::with_partial();
        // Not even the first refresh.
        assert_eq!(p.decide(0, &frame(1), true), None);
        assert_eq!(p.decide(1_000, &frame(1), false), Some(RefreshKind::Full));
        for t in (10_000..120_000).step_by(1_000) {
            assert_eq!(p.decide(t, &frame(2), true), None, "at {t} ms");
        }
        assert_eq!(
            p.decide(120_000, &frame(2), false),
            Some(RefreshKind::Partial)
        );
    }

    #[test]
    fn keyed_does_not_hold_back_a_due_full_refresh_forever() {
        let mut p = RefreshPolicy::with_partial();
        p.decide(0, &frame(1), false);
        p.decide(10_000, &frame(2), false);
        assert_eq!(p.decide(FULL_EVERY_MS + 1, &frame(2), true), None);
        assert_eq!(
            p.decide(FULL_EVERY_MS + 2, &frame(2), false),
            Some(RefreshKind::Full)
        );
    }

    #[test]
    fn full_after_thirty_partials() {
        let mut p = RefreshPolicy::with_partial();
        let mut t = 0;
        assert_eq!(p.decide(t, &frame(0), false), Some(RefreshKind::Full));
        for n in 1..=PARTIALS_PER_FULL {
            t += MIN_INTERVAL_MS;
            assert_eq!(
                p.decide(t, &frame(n), false),
                Some(RefreshKind::Partial),
                "{n}"
            );
        }
        t += MIN_INTERVAL_MS;
        assert_eq!(p.decide(t, &frame(99), false), Some(RefreshKind::Full));
        t += MIN_INTERVAL_MS;
        assert_eq!(p.decide(t, &frame(100), false), Some(RefreshKind::Partial));
    }

    #[test]
    fn change_after_thirty_minutes_is_full() {
        let mut p = RefreshPolicy::with_partial();
        p.decide(0, &frame(1), false);
        assert_eq!(
            p.decide(FULL_EVERY_MS, &frame(2), false),
            Some(RefreshKind::Full)
        );
    }

    #[test]
    fn idle_panel_with_partials_gets_a_full_refresh_every_thirty_minutes() {
        let mut p = RefreshPolicy::with_partial();
        p.decide(0, &frame(1), false);
        p.decide(10_000, &frame(2), false);
        assert_eq!(p.decide(FULL_EVERY_MS - 1, &frame(2), false), None);
        assert_eq!(
            p.decide(FULL_EVERY_MS, &frame(2), false),
            Some(RefreshKind::Full)
        );
        // Nothing has changed since, and no partials are on the panel.
        assert_eq!(p.decide(3 * FULL_EVERY_MS, &frame(2), false), None);
    }

    #[test]
    fn idle_panel_after_a_full_refresh_is_left_alone() {
        let mut p = RefreshPolicy::with_partial();
        p.decide(0, &frame(1), false);
        for h in 1..24 {
            assert_eq!(p.decide(h * 3_600_000, &frame(1), false), None);
        }
    }
}
