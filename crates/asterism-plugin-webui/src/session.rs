//! Logged-in sessions and the login rate limit, both in small fixed-size
//! tables.
//!
//! A session is a random 128-bit token in a cookie (`HttpOnly`,
//! `SameSite=Strict`), with its own random 128-bit CSRF token that every
//! form carries. Tokens are compared in constant time against every slot.
//! Sessions end after [`IDLE_MS`] without a request or [`MAX_AGE_MS`] after
//! login, whichever is first; when the table is full the least recently used
//! session makes way for a new login.

use alloc::string::String;
use alloc::vec::Vec;
use core::net::IpAddr;

use crate::password::{ct_eq, parse_hex, push_hex};

/// Random bytes in a session or CSRF token.
pub const TOKEN_BYTES: usize = 16;
/// Most sessions at once.
pub const MAX_SESSIONS: usize = 4;
/// A session ends after this long without a request.
pub const IDLE_MS: u64 = 30 * 60 * 1000;
/// A session ends this long after login.
pub const MAX_AGE_MS: u64 = 12 * 60 * 60 * 1000;

/// A random token.
pub type Token = [u8; TOKEN_BYTES];

/// Hex form of a token (32 characters).
pub fn token_hex(t: &Token) -> String {
    let mut s = String::with_capacity(2 * TOKEN_BYTES);
    push_hex(&mut s, t);
    s
}

#[derive(Clone)]
struct Session {
    id: Token,
    csrf: Token,
    created_ms: u64,
    last_ms: u64,
}

/// The session table.
#[derive(Default)]
pub struct Sessions {
    slots: Vec<Session>,
}

/// A live session, as found for a request.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionRef {
    /// Its id (the cookie value).
    pub id: Token,
    /// Its CSRF token.
    pub csrf: Token,
}

impl core::fmt::Debug for SessionRef {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("SessionRef(..)")
    }
}

impl Sessions {
    /// An empty table.
    pub fn new() -> Self {
        Sessions {
            slots: Vec::with_capacity(MAX_SESSIONS),
        }
    }

    /// Sessions currently held (expired ones included until the next
    /// lookup or login).
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// True when no session is held.
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    fn expire(&mut self, now_ms: u64) {
        self.slots.retain(|s| {
            now_ms.saturating_sub(s.last_ms) < IDLE_MS
                && now_ms.saturating_sub(s.created_ms) < MAX_AGE_MS
        });
    }

    /// Starts a session with fresh tokens. Evicts the least recently used
    /// session if the table is full.
    pub fn create(&mut self, now_ms: u64, id: Token, csrf: Token) -> SessionRef {
        self.expire(now_ms);
        if self.slots.len() >= MAX_SESSIONS {
            if let Some(oldest) = self
                .slots
                .iter()
                .enumerate()
                .min_by_key(|(_, s)| s.last_ms)
                .map(|(i, _)| i)
            {
                self.slots.swap_remove(oldest);
            }
        }
        self.slots.push(Session {
            id,
            csrf,
            created_ms: now_ms,
            last_ms: now_ms,
        });
        SessionRef { id, csrf }
    }

    /// The live session whose id is the hex `cookie`, refreshing its idle
    /// timer. Every slot is compared, in constant time.
    pub fn find(&mut self, cookie: &str, now_ms: u64) -> Option<SessionRef> {
        self.expire(now_ms);
        let wanted = parse_hex::<TOKEN_BYTES>(cookie)?;
        let mut found = None;
        for (i, s) in self.slots.iter().enumerate() {
            if ct_eq(&s.id, &wanted) {
                found = Some(i);
            }
        }
        let s = &mut self.slots[found?];
        s.last_ms = now_ms;
        Some(SessionRef {
            id: s.id,
            csrf: s.csrf,
        })
    }

    /// Ends one session.
    pub fn remove(&mut self, id: &Token) {
        self.slots.retain(|s| !ct_eq(&s.id, id));
    }

    /// Ends every session.
    pub fn clear(&mut self) {
        self.slots.clear();
    }
}

/// True if the hex `form_token` equals `expected` (constant time).
pub fn csrf_ok(expected: &Token, form_token: Option<&str>) -> bool {
    match form_token.and_then(parse_hex::<TOKEN_BYTES>) {
        Some(t) => ct_eq(&t, expected),
        None => false,
    }
}

/// Sources tracked by the login limit.
pub const LIMIT_SOURCES: usize = 8;
/// Wrong passwords a source may send per [`LIMIT_WINDOW_MS`].
pub const MAX_FAILURES: u32 = 5;
/// Wrong passwords from all sources together per [`LIMIT_WINDOW_MS`]
/// (bounds guessing from many addresses, which the per-source table could
/// otherwise forget).
pub const MAX_FAILURES_ALL: u32 = 20;
/// The window, which is also how long a source stays paused.
pub const LIMIT_WINDOW_MS: u64 = 10 * 60 * 1000;

#[derive(Clone, Copy)]
struct Failures {
    source: IpAddr,
    count: u32,
    since_ms: u64,
}

/// Per-source (and overall) limit on wrong admin passwords.
#[derive(Default)]
pub struct LoginLimiter {
    sources: Vec<Failures>,
    all: u32,
    all_since_ms: u64,
}

impl LoginLimiter {
    /// No failures yet.
    pub fn new() -> Self {
        LoginLimiter {
            sources: Vec::with_capacity(LIMIT_SOURCES),
            all: 0,
            all_since_ms: 0,
        }
    }

    fn expire(&mut self, now_ms: u64) {
        self.sources
            .retain(|f| now_ms.saturating_sub(f.since_ms) < LIMIT_WINDOW_MS);
        if now_ms.saturating_sub(self.all_since_ms) >= LIMIT_WINDOW_MS {
            self.all = 0;
        }
    }

    /// True if `source` may try a password now. While it may not, the
    /// password is not even checked.
    pub fn allowed(&mut self, source: IpAddr, now_ms: u64) -> bool {
        self.expire(now_ms);
        if self.all >= MAX_FAILURES_ALL {
            return false;
        }
        !self
            .sources
            .iter()
            .any(|f| f.source == source && f.count >= MAX_FAILURES)
    }

    /// Records a wrong password from `source`.
    pub fn failed(&mut self, source: IpAddr, now_ms: u64) {
        self.expire(now_ms);
        if self.all == 0 {
            self.all_since_ms = now_ms;
        }
        self.all = self.all.saturating_add(1);
        if let Some(f) = self.sources.iter_mut().find(|f| f.source == source) {
            f.count = f.count.saturating_add(1);
            return;
        }
        if self.sources.len() >= LIMIT_SOURCES {
            if let Some(oldest) = self
                .sources
                .iter()
                .enumerate()
                .min_by_key(|(_, f)| f.since_ms)
                .map(|(i, _)| i)
            {
                self.sources.swap_remove(oldest);
            }
        }
        self.sources.push(Failures {
            source,
            count: 1,
            since_ms: now_ms,
        });
    }

    /// Forgets `source`'s failures after a correct password.
    pub fn succeeded(&mut self, source: IpAddr) {
        self.sources.retain(|f| f.source != source);
    }

    /// Sources tracked now.
    pub fn tracked(&self) -> usize {
        self.sources.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::net::Ipv4Addr;

    fn ip(last: u8) -> IpAddr {
        IpAddr::V4(Ipv4Addr::new(192, 168, 1, last))
    }

    #[test]
    fn sessions_are_found_only_by_their_token() {
        let mut t = Sessions::new();
        let s = t.create(0, [1; 16], [2; 16]);
        assert_eq!(t.find(&token_hex(&s.id), 1).unwrap().csrf, [2; 16]);
        assert!(t.find(&token_hex(&[3; 16]), 1).is_none());
        assert!(t.find("not hex", 1).is_none());
        assert!(t.find("", 1).is_none());
        assert!(t.find(&token_hex(&s.id)[..30], 1).is_none());
    }

    #[test]
    fn sessions_expire_when_idle_and_when_old() {
        let mut t = Sessions::new();
        let s = t.create(0, [1; 16], [2; 16]);
        let cookie = token_hex(&s.id);
        assert!(t.find(&cookie, IDLE_MS - 1).is_some());
        // Activity keeps it alive...
        let mut now = IDLE_MS - 1;
        while now + IDLE_MS / 2 < MAX_AGE_MS {
            now += IDLE_MS / 2;
            assert!(t.find(&cookie, now).is_some(), "at {now}");
        }
        // ...but not past the absolute limit.
        assert!(t.find(&cookie, MAX_AGE_MS).is_none());
        assert!(t.is_empty());

        let s = t.create(1_000, [4; 16], [5; 16]);
        assert!(t.find(&token_hex(&s.id), 1_000 + IDLE_MS).is_none());
    }

    #[test]
    fn the_table_is_bounded_and_evicts_the_least_recently_used() {
        let mut t = Sessions::new();
        let mut ids = Vec::new();
        for i in 0..MAX_SESSIONS as u8 {
            ids.push(t.create(u64::from(i), [i; 16], [0; 16]).id);
        }
        // Use the first one, so the second is now the least recently used.
        assert!(t.find(&token_hex(&ids[0]), 10).is_some());
        let newest = t.create(11, [99; 16], [0; 16]);
        assert_eq!(t.len(), MAX_SESSIONS);
        assert!(t.find(&token_hex(&ids[1]), 12).is_none());
        assert!(t.find(&token_hex(&ids[0]), 12).is_some());
        assert!(t.find(&token_hex(&newest.id), 12).is_some());
        for i in 0..50u8 {
            t.create(100 + u64::from(i), [i.wrapping_add(100); 16], [0; 16]);
            assert!(t.len() <= MAX_SESSIONS);
        }
    }

    #[test]
    fn remove_and_clear() {
        let mut t = Sessions::new();
        let a = t.create(0, [1; 16], [0; 16]);
        let b = t.create(0, [2; 16], [0; 16]);
        t.remove(&a.id);
        assert!(t.find(&token_hex(&a.id), 1).is_none());
        assert!(t.find(&token_hex(&b.id), 1).is_some());
        t.clear();
        assert!(t.find(&token_hex(&b.id), 1).is_none());
    }

    #[test]
    fn csrf_tokens_must_match_exactly() {
        let t = [9u8; 16];
        assert!(csrf_ok(&t, Some(&token_hex(&t))));
        assert!(csrf_ok(&t, Some(&token_hex(&t).to_uppercase())));
        assert!(!csrf_ok(&t, Some(&token_hex(&[8; 16]))));
        assert!(!csrf_ok(&t, Some("")));
        assert!(!csrf_ok(&t, None));
    }

    #[test]
    fn a_source_is_paused_after_five_wrong_passwords() {
        let mut l = LoginLimiter::new();
        for _ in 0..MAX_FAILURES {
            assert!(l.allowed(ip(5), 0));
            l.failed(ip(5), 0);
        }
        assert!(!l.allowed(ip(5), 1));
        // Others are not affected.
        assert!(l.allowed(ip(6), 1));
        // The pause ends with the window.
        assert!(l.allowed(ip(5), LIMIT_WINDOW_MS));
    }

    #[test]
    fn a_correct_password_clears_the_source() {
        let mut l = LoginLimiter::new();
        for _ in 0..MAX_FAILURES - 1 {
            l.failed(ip(5), 0);
        }
        l.succeeded(ip(5));
        l.failed(ip(5), 0);
        assert!(l.allowed(ip(5), 0));
    }

    #[test]
    fn many_sources_are_limited_together_and_the_table_is_bounded() {
        let mut l = LoginLimiter::new();
        for i in 0..MAX_FAILURES_ALL {
            let src = ip(10 + i as u8);
            assert!(l.allowed(src, 0), "{i}");
            l.failed(src, 0);
            assert!(l.tracked() <= LIMIT_SOURCES);
        }
        assert!(!l.allowed(ip(200), 1));
        assert!(l.allowed(ip(200), LIMIT_WINDOW_MS));
    }
}
