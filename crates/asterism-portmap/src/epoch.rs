//! Gateway restart detection from the epoch both NAT-PMP and PCP put in
//! every response: seconds since the gateway's mapping table was last
//! cleared. If it runs backwards, or much slower than our own clock, the
//! gateway restarted and our mapping is gone.

/// Which RFC's test to apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// RFC 6886 section 3.6: lost if the epoch is more than 2 s behind
    /// `previous + 7/8 × our elapsed time`.
    NatPmp,
    /// RFC 6887 section 8.5: lost if the epoch went back more than 1 s, or
    /// either clock ran more than 1/16 + 2 s ahead of the other.
    Pcp,
}

/// The last epoch seen from one gateway, and when (our clock).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Epoch {
    prev: Option<(u32, u64)>,
}

impl Epoch {
    /// No epoch seen yet.
    pub const fn new() -> Self {
        Epoch { prev: None }
    }

    /// Forgets the previous epoch (another gateway, or a fresh start).
    pub fn reset(&mut self) {
        self.prev = None;
    }

    /// Records epoch `server_secs` received at `now_ms` and returns `true`
    /// if, compared with the previous one, the gateway lost its state. The
    /// first epoch seen never counts as lost.
    pub fn observe(&mut self, rule: Rule, server_secs: u32, now_ms: u64) -> bool {
        let lost = match self.prev {
            None => false,
            Some((prev_server, prev_ms)) => {
                let client = now_ms.saturating_sub(prev_ms) / 1000;
                let curr = u64::from(server_secs);
                let prev = u64::from(prev_server);
                match rule {
                    Rule::NatPmp => curr + 2 < prev + client * 7 / 8,
                    Rule::Pcp => {
                        if curr + 1 < prev {
                            true
                        } else {
                            let server = curr.saturating_sub(prev);
                            client + 2 < server - server / 16 || server + 2 < client - client / 16
                        }
                    }
                }
            }
        };
        self.prev = Some((server_secs, now_ms));
        lost
    }
}
