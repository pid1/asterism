//! Mini conference bridge.
//!
//! Every 20 ms each keyed, transceiving leg contributes one decoded frame;
//! the bridge sums all contributions once (i32) and gives each leg the sum
//! minus its own contribution, through a soft limiter. O(N) per frame.
//! Monitor-only legs receive but are never summed.
//!
//! This module holds the pure pieces (mixing, limiting, per-leg key state and
//! the local-leg hook); [`crate::node::Node`] drives them from its tick.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::jitter::{Pcm, FRAME_SAMPLES};

/// Hard cap on legs (calls plus local legs) in one bridge.
pub const MAX_LEGS: usize = 8;
/// A leg with no KEY that sent voice within this many ms counts as keyed.
pub const VOICE_KEY_HOLD_MS: u64 = 200;

/// Linear region of the soft limiter: magnitudes up to this pass unchanged.
const KNEE: i32 = 24_576;
const HEADROOM: i32 = i16::MAX as i32 - KNEE;

/// Soft limiter: identity up to the knee, then a smooth curve
/// `knee + h * d / (d + h)` that approaches but never reaches full scale.
/// Continuous with slope 1 at the knee, monotonic, and never wraps.
pub fn soft_limit(x: i32) -> i16 {
    let mag = x.unsigned_abs().min(i32::MAX as u32) as i64;
    let knee = KNEE as i64;
    let out = if mag <= knee {
        mag
    } else {
        let d = mag - knee;
        let h = HEADROOM as i64;
        knee + h * d / (d + h)
    };
    // out <= 32767 by construction.
    let out = out.min(i16::MAX as i64) as i16;
    if x < 0 {
        -out
    } else {
        out
    }
}

/// Mixes one frame. `inputs[i]` is leg i's contribution (`None` if it is not
/// summed this frame). Writes, for every leg, the sum of all *other*
/// contributions through [`soft_limit`] into `outputs[i]`.
///
/// `outputs` is resized to `inputs.len()`.
pub fn mix(inputs: &[Option<Pcm>], outputs: &mut Vec<Pcm>) {
    let mut sum = [0i32; FRAME_SAMPLES];
    for frame in inputs.iter().flatten() {
        for (s, x) in sum.iter_mut().zip(frame) {
            *s += i32::from(*x);
        }
    }
    outputs.clear();
    for input in inputs {
        let mut out = [0i16; FRAME_SAMPLES];
        match input {
            Some(own) => {
                for ((o, s), x) in out.iter_mut().zip(&sum).zip(own) {
                    *o = soft_limit(s - i32::from(*x));
                }
            }
            None => {
                for (o, s) in out.iter_mut().zip(&sum) {
                    *o = soft_limit(*s);
                }
            }
        }
        outputs.push(out);
    }
}

/// Receive-side key state of one leg.
#[derive(Debug, Clone, Default)]
pub struct KeyState {
    /// Optional CONTROL KEY seen (cleared by UNKEY). ASL3 never sends it;
    /// it is accepted anyway.
    pub keyed_by_control: bool,
    /// Time of the last voice frame received.
    pub last_voice_ms: Option<u64>,
}

impl KeyState {
    /// True while keyed by CONTROL KEY or voice arrived within
    /// [`VOICE_KEY_HOLD_MS`]. CONTROL UNKEY clears both.
    pub fn is_keyed(&self, now_ms: u64) -> bool {
        self.keyed_by_control
            || self
                .last_voice_ms
                .is_some_and(|t| now_ms.saturating_sub(t) < VOICE_KEY_HOLD_MS)
    }
}

/// What to send to one leg this frame.
///
/// Matches ASL3 captures: keying is implicit (voice simply starts with a full
/// VOICE frame, no CONTROL KEY); unkeying is CONTROL UNKEY immediately
/// followed by an empty CNG frame; nothing is sent while idle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxAction {
    /// Nothing (idle).
    Idle,
    /// First audio frame of a burst.
    Start,
    /// Send this frame's audio.
    Audio,
    /// Send CONTROL UNKEY and an empty CNG, then stop.
    Unkey,
}

/// Transmit-side key state of one leg: whether we are currently sending it
/// audio because some other leg is keyed.
#[derive(Debug, Clone, Default)]
pub struct TxState {
    /// True between our KEY and UNKEY.
    pub sending: bool,
}

impl TxState {
    /// Updates for this frame given whether any *other* leg is keyed.
    pub fn step(&mut self, others_keyed: bool) -> TxAction {
        match (self.sending, others_keyed) {
            (false, false) => TxAction::Idle,
            (false, true) => {
                self.sending = true;
                TxAction::Start
            }
            (true, true) => TxAction::Audio,
            (true, false) => {
                self.sending = false;
                TxAction::Unkey
            }
        }
    }
}

/// Frames a local leg buffers in each direction.
pub const LOCAL_QUEUE_FRAMES: usize = 50;

/// A leg that lives on the platform side (a radio, or a test echo) rather
/// than behind an IAX2 call. The platform pushes 160-sample frames in and
/// pulls mixed frames out; the bridge treats it like any transceiving leg.
/// It counts as keyed while it has input queued.
#[derive(Debug, Clone, Default)]
pub struct LocalLeg {
    input: VecDeque<Pcm>,
    output: VecDeque<Pcm>,
    /// Transmit state (whether the bridge is currently sending to it).
    pub tx: TxState,
}

impl LocalLeg {
    /// Queues one frame of input. Returns false (and drops the frame) if
    /// [`LOCAL_QUEUE_FRAMES`] are already queued.
    pub fn push(&mut self, frame: Pcm) -> bool {
        if self.input.len() >= LOCAL_QUEUE_FRAMES {
            return false;
        }
        self.input.push_back(frame);
        true
    }

    /// Takes the oldest mixed frame, if any.
    pub fn pull(&mut self) -> Option<Pcm> {
        self.output.pop_front()
    }

    /// True while input is queued.
    pub fn is_keyed(&self) -> bool {
        !self.input.is_empty()
    }

    pub(crate) fn take_input(&mut self) -> Option<Pcm> {
        self.input.pop_front()
    }

    pub(crate) fn deliver(&mut self, frame: Pcm) {
        if self.output.len() >= LOCAL_QUEUE_FRAMES {
            self.output.pop_front();
        }
        self.output.push_back(frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(v: i16) -> Pcm {
        [v; FRAME_SAMPLES]
    }

    #[test]
    fn three_legs_hear_the_others_not_themselves() {
        let inputs = [Some(flat(100)), Some(flat(20)), Some(flat(3))];
        let mut out = Vec::new();
        mix(&inputs, &mut out);
        assert_eq!(out[0], flat(23));
        assert_eq!(out[1], flat(103));
        assert_eq!(out[2], flat(120));
    }

    #[test]
    fn monitor_leg_hears_all_and_is_not_summed() {
        // Leg 2 is monitor-only: the caller passes None for it even though it
        // has audio.
        let inputs = [Some(flat(100)), Some(flat(20)), None];
        let mut out = Vec::new();
        mix(&inputs, &mut out);
        assert_eq!(out[0], flat(20));
        assert_eq!(out[1], flat(100));
        assert_eq!(out[2], flat(120));
    }

    #[test]
    fn soft_limiter_is_smooth_and_never_wraps() {
        assert_eq!(soft_limit(0), 0);
        assert_eq!(soft_limit(KNEE), KNEE as i16);
        assert_eq!(soft_limit(-KNEE), -(KNEE as i16));
        let mut prev = soft_limit(i32::MIN);
        assert!(prev < 0);
        let mut x = i32::MIN as i64;
        while x <= i32::MAX as i64 {
            let y = soft_limit(x as i32);
            assert!(y >= prev, "monotonic at {x}");
            assert_eq!(y.signum() as i64, x.signum());
            prev = y;
            x += 65_521;
        }
        assert!(soft_limit(i32::MAX) > 32_000);
        // Eight legs at full scale, same sign: no wrap.
        let inputs: Vec<_> = (0..8).map(|_| Some(flat(i16::MAX))).collect();
        let mut out = Vec::new();
        mix(&inputs, &mut out);
        assert!(out.iter().all(|f| f[0] > 30_000));
        let inputs: Vec<_> = (0..8).map(|_| Some(flat(i16::MIN))).collect();
        mix(&inputs, &mut out);
        assert!(out.iter().all(|f| f[0] < -30_000));
        // Slope is ~1 just above the knee (smooth, no corner).
        let a = soft_limit(KNEE + 100) as i32 - KNEE;
        assert!((97..=100).contains(&a));
    }

    #[test]
    fn tx_key_transitions() {
        let mut tx = TxState::default();
        assert_eq!(tx.step(false), TxAction::Idle);
        assert_eq!(tx.step(true), TxAction::Start);
        assert_eq!(tx.step(true), TxAction::Audio);
        assert_eq!(tx.step(false), TxAction::Unkey);
        assert_eq!(tx.step(false), TxAction::Idle);
    }

    #[test]
    fn key_state_voice_hold() {
        let mut k = KeyState::default();
        assert!(!k.is_keyed(0));
        k.last_voice_ms = Some(1000);
        assert!(k.is_keyed(1199));
        assert!(!k.is_keyed(1200));
        k.keyed_by_control = true;
        assert!(k.is_keyed(5000));
    }

    #[test]
    fn local_leg_queues_are_bounded() {
        let mut l = LocalLeg::default();
        for _ in 0..LOCAL_QUEUE_FRAMES {
            assert!(l.push(flat(1)));
        }
        assert!(!l.push(flat(1)));
        assert!(l.is_keyed());
        for _ in 0..LOCAL_QUEUE_FRAMES + 5 {
            l.deliver(flat(2));
        }
        let mut n = 0;
        while l.pull().is_some() {
            n += 1;
        }
        assert_eq!(n, LOCAL_QUEUE_FRAMES);
    }
}
