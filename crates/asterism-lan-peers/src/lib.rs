//! # asterism-lan-peers: when to ask for a LAN caller's hardware address
//!
//! lwIP forgets a host's hardware address 300 s after it last learned it,
//! and a received IP packet does not renew it. After five quiet minutes the
//! board's answer to a caller on its own network therefore waits for an ARP
//! exchange: up to about 0.3 s, and a second more if the first request is
//! lost, because lwIP repeats it only on a 1 s timer (issue #62).
//!
//! [`Keeper`] decides when to ask, and leaves the asking to the platform:
//!
//! - **Keep.** The last [`PEERS`] callers are asked for again every
//!   [`REFRESH_MS`] for [`KEEP_MS`] after their last call, so their entries
//!   never lapse.
//! - **Retry.** After a NEW, [`RETRY_MS`] later while there is still no
//!   entry, instead of lwIP's 1 s.
//!
//! At most [`MAX_PER_SECOND`] requests are sent a second, whatever arrives:
//! a flood of NEWs can't become a flood of broadcasts. The caller passes
//! only addresses on the station's own network. Fixed memory, no `alloc`.

#![no_std]
#![forbid(unsafe_code)]

use core::net::Ipv4Addr;

/// Callers kept. lwIP's table holds 10 entries; the router needs one.
pub const PEERS: usize = 6;
/// A caller is kept this long after its last NEW.
pub const KEEP_MS: u64 = 24 * 60 * 60 * 1000;
/// Between requests for a kept caller: two can be lost before lwIP's 300 s.
pub const REFRESH_MS: u64 = 90_000;
/// When to look after a NEW, in ms.
pub const RETRY_MS: [u64; 3] = [100, 250, 500];
/// Requests a second, over all callers.
pub const MAX_PER_SECOND: u32 = 8;

/// One request to make.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ask {
    /// Whose hardware address.
    pub ip: Ipv4Addr,
    /// Ask only if the address isn't known.
    pub only_if_missing: bool,
}

#[derive(Debug, Clone, Copy)]
struct Peer {
    ip: Ipv4Addr,
    last_new: u64,
    last_ask: u64,
    /// The NEW the retries count from.
    retry_from: u64,
    /// Next index into [`RETRY_MS`]; its length when there is none.
    retry: usize,
}

/// The recent callers and what is due for them.
#[derive(Debug, Default)]
pub struct Keeper {
    peers: [Option<Peer>; PEERS],
    second: u64,
    asked: u32,
}

impl Keeper {
    /// No callers yet.
    pub const fn new() -> Self {
        Self {
            peers: [None; PEERS],
            second: 0,
            asked: 0,
        }
    }

    /// A NEW arrived from this address on the station's own network.
    pub fn on_new(&mut self, now: u64, ip: Ipv4Addr) {
        if let Some(p) = self.peers.iter_mut().flatten().find(|p| p.ip == ip) {
            p.last_new = now;
            // A re-sent NEW doesn't restart the retries.
            if p.retry == RETRY_MS.len() && now.saturating_sub(p.retry_from) >= 2_000 {
                p.retry_from = now;
                p.retry = 0;
            }
            return;
        }
        // A free place, else the one whose last call is oldest.
        if let Some(place) = self
            .peers
            .iter_mut()
            .min_by_key(|p| p.map_or(0, |p| p.last_new.saturating_add(1)))
        {
            *place = Some(Peer {
                ip,
                last_new: now,
                last_ask: now,
                retry_from: now,
                retry: 0,
            });
        }
    }

    /// The next request due now. Call each tick until it returns `None`.
    pub fn poll(&mut self, now: u64) -> Option<Ask> {
        if now / 1_000 != self.second {
            self.second = now / 1_000;
            self.asked = 0;
        }
        if self.asked >= MAX_PER_SECOND {
            return None;
        }
        for place in &mut self.peers {
            let Some(p) = place else { continue };
            if now.saturating_sub(p.last_new) > KEEP_MS {
                *place = None;
                continue;
            }
            let retry = RETRY_MS
                .get(p.retry)
                .is_some_and(|ms| now >= p.retry_from.saturating_add(*ms));
            if retry {
                p.retry += 1;
            } else if now.saturating_sub(p.last_ask) >= REFRESH_MS {
                p.last_ask = now;
            } else {
                continue;
            }
            self.asked += 1;
            return Some(Ask {
                ip: p.ip,
                only_if_missing: retry,
            });
        }
        None
    }

    /// Callers kept now.
    pub fn len(&self) -> usize {
        self.peers.iter().flatten().count()
    }

    /// No callers kept.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    fn ip(n: u8) -> Ipv4Addr {
        Ipv4Addr::new(192, 0, 2, n)
    }

    /// Every request from `from` to `to`, polled each 20 ms tick.
    fn run(k: &mut Keeper, from: u64, to: u64) -> Vec<(u64, Ask)> {
        let mut out = Vec::new();
        for t in (from..=to).step_by(20) {
            while let Some(a) = k.poll(t) {
                out.push((t, a));
            }
        }
        out
    }

    #[test]
    fn a_new_is_followed_by_three_looks() {
        let mut k = Keeper::new();
        k.on_new(1_000, ip(1));
        let got = run(&mut k, 1_000, 5_000);
        assert_eq!(
            got.iter().map(|a| a.0).collect::<Vec<_>>(),
            [1_100, 1_260, 1_500]
        );
        assert!(got.iter().all(|a| a.1.only_if_missing && a.1.ip == ip(1)));
    }

    #[test]
    fn resent_news_do_not_restart_the_looks() {
        let mut k = Keeper::new();
        k.on_new(0, ip(1));
        assert_eq!(run(&mut k, 0, 480).len(), 2);
        k.on_new(500, ip(1));
        assert_eq!(run(&mut k, 500, 900).len(), 1);
        k.on_new(1_000, ip(1));
        assert!(run(&mut k, 1_000, 1_900).is_empty());
        k.on_new(60_000, ip(1));
        assert_eq!(run(&mut k, 60_000, 61_000).len(), 3);
    }

    #[test]
    fn a_caller_is_kept_for_a_day_with_two_losses_to_spare() {
        let mut k = Keeper::new();
        k.on_new(0, ip(1));
        let got: Vec<_> = run(&mut k, 0, KEEP_MS + REFRESH_MS)
            .into_iter()
            .filter(|a| !a.1.only_if_missing)
            .collect();
        assert_eq!(got.len() as u64, KEEP_MS / REFRESH_MS);
        // Three requests in a row span less than lwIP's 300 s.
        assert!(got.windows(3).all(|w| w[2].0 - w[0].0 < 300_000));
        const { assert!(REFRESH_MS * 3 < 300_000) };
        assert!(k.is_empty());
    }

    #[test]
    fn the_oldest_caller_makes_room() {
        let mut k = Keeper::new();
        for n in 0..PEERS as u8 {
            k.on_new(u64::from(n) * 10, ip(n));
        }
        k.on_new(1_000, ip(0));
        k.on_new(1_001, ip(100));
        assert_eq!(k.len(), PEERS);
        let kept: Vec<_> = k.peers.iter().flatten().map(|p| p.ip).collect();
        assert!(kept.contains(&ip(0)) && kept.contains(&ip(100)) && !kept.contains(&ip(1)));
    }

    #[test]
    fn a_flood_of_news_stays_within_the_rate() {
        let mut k = Keeper::new();
        let mut per_second = [0u32; 11];
        for t in (0..10_000u64).step_by(2) {
            k.on_new(t, Ipv4Addr::from(0xC000_0200 + (t as u32 % 250)));
            while k.poll(t).is_some() {
                per_second[(t / 1_000) as usize] += 1;
            }
        }
        assert!(
            per_second.iter().all(|n| *n <= MAX_PER_SECOND),
            "{per_second:?}"
        );
    }
}
