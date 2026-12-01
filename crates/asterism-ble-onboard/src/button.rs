//! Turns button samples into presses: debounced, a long press reported
//! once when it reaches [`LONG_PRESS_MS`] (while still held, so the user
//! knows when to let go), a short press on release.

/// Held this long: a long press (opens a window on a configured board).
pub const LONG_PRESS_MS: u64 = 3_000;
/// Released before this: a short press (admits a client).
pub const SHORT_PRESS_MAX_MS: u64 = 1_000;
/// A level must hold this long to count (contact bounce).
pub const DEBOUNCE_MS: u64 = 40;

/// A recognised press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// Pressed and released within [`SHORT_PRESS_MAX_MS`].
    Short,
    /// Held for [`LONG_PRESS_MS`].
    Long,
}

/// The debouncer for one button.
#[derive(Debug, Clone, Default)]
pub struct Button {
    /// Debounced level.
    down: bool,
    /// When the debounced level last changed to down.
    down_since: u64,
    /// A raw level differing from `down`, and since when.
    pending: Option<(bool, u64)>,
    long_sent: bool,
}

impl Button {
    /// A released button.
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one sample (`down`: pressed) at `now` ms. Sample every 10 to
    /// 25 ms.
    pub fn sample(&mut self, now: u64, down: bool) -> Option<Press> {
        if down == self.down {
            self.pending = None;
        } else {
            match self.pending {
                Some((level, since)) if level == down => {
                    if now.saturating_sub(since) >= DEBOUNCE_MS {
                        self.pending = None;
                        self.down = down;
                        if down {
                            self.down_since = since;
                            self.long_sent = false;
                        } else {
                            let held = since.saturating_sub(self.down_since);
                            if !self.long_sent && held < SHORT_PRESS_MAX_MS {
                                return Some(Press::Short);
                            }
                        }
                    }
                }
                _ => self.pending = Some((down, now)),
            }
        }
        if self.down && !self.long_sent && now.saturating_sub(self.down_since) >= LONG_PRESS_MS {
            self.long_sent = true;
            return Some(Press::Long);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    /// Samples every 20 ms: `(from, to, down)` spans.
    fn run(spans: &[(u64, u64, bool)]) -> Vec<(u64, Press)> {
        let mut b = Button::new();
        let mut out = Vec::new();
        for &(from, to, down) in spans {
            let mut t = from;
            while t < to {
                if let Some(p) = b.sample(t, down) {
                    out.push((t, p));
                }
                t += 20;
            }
        }
        out
    }

    #[test]
    fn short_press() {
        let got = run(&[(0, 100, false), (100, 400, true), (400, 600, false)]);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1, Press::Short);
    }

    #[test]
    fn long_press_fires_once_while_held_and_not_again_on_release() {
        let got = run(&[(0, 100, false), (100, 5000, true), (5000, 5200, false)]);
        assert_eq!(got, [(3100, Press::Long)]);
    }

    #[test]
    fn bounce_is_ignored() {
        // 20 ms blips never last the debounce time.
        let mut spans = Vec::new();
        for i in 0..20u64 {
            spans.push((i * 40, i * 40 + 20, i % 2 == 0));
            spans.push((i * 40 + 20, i * 40 + 40, false));
        }
        assert!(run(&spans).is_empty());
    }

    #[test]
    fn a_medium_press_is_neither() {
        let got = run(&[(0, 100, false), (100, 2000, true), (2000, 2200, false)]);
        assert!(got.is_empty());
    }
}
