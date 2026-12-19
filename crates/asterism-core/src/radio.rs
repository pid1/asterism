//! The radio port abstraction: what a platform implements to put a radio on
//! the node.
//!
//! A radio interface (a codec and a PTT line on a board, or the simulated
//! port of `asterism-platform-host`) implements [`AudioPort`]: 8 kHz, 16-bit
//! receive audio in, 20 ms ([`FRAME_SAMPLES`] samples) at a time, and
//! transmit audio plus the PTT line out. Everything between the port and
//! the bridge (software squelch, DTMF decoding and muting, the timeout
//! timer, station identification, the callsign gate) is in the
//! `asterism-radio` crate, which drives a port through this trait and joins
//! the bridge as a local leg ([`crate::Node::add_local_leg`]). The core
//! itself never keys a transmitter.
//!
//! Sans-IO like the rest of the core: the port is polled from the node's
//! 20 ms tick and never blocks.

use crate::jitter::Pcm;
#[cfg(doc)]
use crate::jitter::FRAME_SAMPLES;

/// A radio: receive audio in, transmit audio and PTT out.
///
/// Contract the driver keeps (`asterism-radio`): [`AudioPort::set_ptt`] is
/// called with `false` once before anything else, then on every change;
/// [`AudioPort::transmit`] is called once per 20 ms frame while PTT is on,
/// and never while it is off.
pub trait AudioPort {
    /// The next 20 ms receive frame, if one is ready. Called until it
    /// returns `None` on every tick.
    fn receive(&mut self) -> Option<Pcm>;

    /// The radio's own squelch (COS) line, if it has one: `Some(true)` open
    /// (a signal), `Some(false)` closed. `None` (the default): no line; the
    /// software squelch decides from the audio alone.
    fn squelch(&mut self) -> Option<bool> {
        None
    }

    /// Sets the PTT line (`true` transmits). A port must also hold PTT off
    /// at power-up, reset and panic on its own; this call is not the only
    /// guard.
    fn set_ptt(&mut self, on: bool);

    /// One 20 ms frame to transmit, [`FRAME_SAMPLES`] samples.
    fn transmit(&mut self, frame: &Pcm);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jitter::FRAME_SAMPLES;

    struct Null(u32);
    impl AudioPort for Null {
        fn receive(&mut self) -> Option<Pcm> {
            None
        }
        fn set_ptt(&mut self, _on: bool) {}
        fn transmit(&mut self, f: &Pcm) {
            self.0 += f.len() as u32;
        }
    }

    #[test]
    fn default_has_no_squelch_line() {
        let mut p = Null(0);
        assert_eq!(p.squelch(), None);
        p.transmit(&[0; FRAME_SAMPLES]);
        assert_eq!(p.0, 160);
        assert!(p.receive().is_none());
        p.set_ptt(false);
    }
}
