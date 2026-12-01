//! PBKDF2-HMAC-SHA256 for the admin password on the board.
//!
//! The pure-Rust SHA-256 took about 2.1 s for 20 000 iterations on an
//! E290, without yielding, inside the HTTP task: a password change (then
//! three hashes) starved the idle task and the task watchdog reset the
//! board. Here:
//!
//! - **The SHA accelerator** does the work, through ESP-IDF's mbedTLS
//!   (`CONFIG_MBEDTLS_HARDWARE_SHA=y`). HMAC's inner and outer key blocks
//!   are hashed once; each iteration clones those two states and hashes one
//!   block in each, so an iteration is two accelerated compressions. The
//!   accelerator is shared with TLS (registration, OTA fetch): ESP-IDF takes
//!   its lock for each block and saves the state in the context, so
//!   contexts from different tasks interleave safely; the lock has priority
//!   inheritance, and nothing here holds it between blocks.
//! - **Slices**: after every [`SLICE`] iterations the task sleeps 1 ms, so
//!   the idle task (and anything else on core 0) runs at least every few
//!   milliseconds, whatever the hash costs.
//! - **A self-check and a measurement at start** ([`BoardKdf::start`]):
//!   the shared test vector (20 000 iterations) must come out exactly as
//!   the pure-Rust code and `provision.py` compute it, or the board uses the
//!   pure-Rust hash (also sliced). The same run measures the cost: new
//!   records use 20 000 iterations if one hash takes at most
//!   [`TARGET_MS`] plus a margin, else the count that takes about
//!   [`TARGET_MS`], never fewer than [`MIN_NEW_ITERATIONS`]. Existing
//!   records are always verified at their own count.

use std::time::{Duration, Instant};

use asterism_plugin_webui::password::{
    pbkdf2_sha256_sliced, Kdf, PasswordRecord, HASH_LEN, ITERATIONS, SHARED_VECTOR,
};
use esp_idf_svc::sys::{
    mbedtls_sha256_clone, mbedtls_sha256_context, mbedtls_sha256_finish, mbedtls_sha256_free,
    mbedtls_sha256_init, mbedtls_sha256_starts, mbedtls_sha256_update,
};
use log::{error, info};

/// Iterations between 1 ms sleeps.
pub const SLICE: u32 = 256;
/// The time one hash should take on the board.
pub const TARGET_MS: u64 = 250;
/// New records never use fewer iterations than this.
pub const MIN_NEW_ITERATIONS: u32 = 5_000;

/// A SHA-256 context in mbedTLS (accelerated).
struct Sha(mbedtls_sha256_context);

impl Sha {
    fn new() -> Sha {
        let mut c = mbedtls_sha256_context::default();
        // SAFETY: a valid, owned context; init then starts it as SHA-256.
        unsafe {
            mbedtls_sha256_init(&mut c);
            mbedtls_sha256_starts(&mut c, 0);
        }
        Sha(c)
    }

    fn update(&mut self, data: &[u8]) {
        // SAFETY: the context is initialised; data is valid for its length.
        unsafe { mbedtls_sha256_update(&mut self.0, data.as_ptr(), data.len()) };
    }

    fn finish(mut self) -> [u8; HASH_LEN] {
        let mut out = [0u8; HASH_LEN];
        // SAFETY: the context is initialised; out holds 32 bytes.
        unsafe { mbedtls_sha256_finish(&mut self.0, out.as_mut_ptr()) };
        out
    }

    fn fork(&self) -> Sha {
        let mut c = mbedtls_sha256_context::default();
        // SAFETY: c is initialised before the clone copies src into it.
        unsafe {
            mbedtls_sha256_init(&mut c);
            mbedtls_sha256_clone(&mut c, &self.0);
        }
        Sha(c)
    }
}

impl Drop for Sha {
    fn drop(&mut self) {
        // SAFETY: an initialised context; free also zeroes it.
        unsafe { mbedtls_sha256_free(&mut self.0) };
    }
}

/// HMAC-SHA256 with its key blocks hashed once.
struct Hmac {
    inner: Sha,
    outer: Sha,
}

impl Hmac {
    fn new(key: &[u8]) -> Hmac {
        let mut block = [0u8; 64];
        if key.len() > 64 {
            let mut h = Sha::new();
            h.update(key);
            block[..HASH_LEN].copy_from_slice(&h.finish());
        } else {
            block[..key.len()].copy_from_slice(key);
        }
        let mut inner = Sha::new();
        let mut outer = Sha::new();
        let mut pad = [0u8; 64];
        for (p, k) in pad.iter_mut().zip(block.iter()) {
            *p = k ^ 0x36;
        }
        inner.update(&pad);
        for (p, k) in pad.iter_mut().zip(block.iter()) {
            *p = k ^ 0x5c;
        }
        outer.update(&pad);
        block.fill(0);
        pad.fill(0);
        Hmac { inner, outer }
    }

    fn mac(&self, parts: &[&[u8]]) -> [u8; HASH_LEN] {
        let mut i = self.inner.fork();
        for p in parts {
            i.update(p);
        }
        let inner = i.finish();
        let mut o = self.outer.fork();
        o.update(&inner);
        o.finish()
    }
}

fn pause() {
    std::thread::sleep(Duration::from_millis(1));
}

/// PBKDF2-HMAC-SHA256 on the accelerator, sliced.
pub fn pbkdf2_hw(password: &[u8], salt: &[u8], iterations: u32) -> [u8; HASH_LEN] {
    let h = Hmac::new(password);
    let mut u = h.mac(&[salt, &1u32.to_be_bytes()]);
    let mut t = u;
    for i in 1..iterations.max(1) {
        u = h.mac(&[&u]);
        for (a, b) in t.iter_mut().zip(u.iter()) {
            *a ^= b;
        }
        if i % SLICE == 0 {
            pause();
        }
    }
    t
}

/// The board's [`Kdf`].
pub struct BoardKdf {
    hardware: bool,
    iterations: u32,
}

impl Kdf for BoardKdf {
    fn pbkdf2(&self, password: &[u8], salt: &[u8], iterations: u32) -> [u8; HASH_LEN] {
        if self.hardware {
            pbkdf2_hw(password, salt, iterations)
        } else {
            pbkdf2_sha256_sliced(password, salt, iterations, SLICE / 4, &mut pause)
        }
    }

    fn iterations(&self) -> u32 {
        self.iterations
    }
}

/// Iterations for new records, from the time one hash of [`ITERATIONS`]
/// took.
pub fn iterations_for(ms: u64) -> u32 {
    // A margin of 20 % over the target before giving up any strength.
    if ms <= TARGET_MS * 6 / 5 {
        return ITERATIONS;
    }
    let n = u64::from(ITERATIONS) * TARGET_MS / ms.max(1);
    let n = (n / 1000 * 1000) as u32;
    n.clamp(MIN_NEW_ITERATIONS, ITERATIONS)
}

impl BoardKdf {
    /// Checks the accelerated hash against the shared test vector and
    /// measures it. Call from a task that may block for a second (the main
    /// task, before the node's service loop).
    pub fn start() -> BoardKdf {
        let (pw, salt, record) = SHARED_VECTOR;
        let expected = PasswordRecord::decode(record).expect("the shared vector is a record");
        let t = Instant::now();
        let hw = BoardKdf {
            hardware: true,
            iterations: ITERATIONS,
        };
        let ok = PasswordRecord::with_iterations(pw, salt, ITERATIONS, &hw) == expected;
        let ms = t.elapsed().as_millis() as u64;
        if ok {
            let n = iterations_for(ms);
            info!(
                "webui: admin password hash: SHA accelerator, shared test vector OK, {ITERATIONS} iterations in {ms} ms; new passwords use {n} iterations"
            );
            return BoardKdf {
                hardware: true,
                iterations: n,
            };
        }
        error!("webui: admin password hash: the SHA accelerator gave a wrong result for the shared test vector; using the software hash");
        let soft = BoardKdf {
            hardware: false,
            iterations: ITERATIONS,
        };
        let t = Instant::now();
        let _ = soft.pbkdf2(pw.as_bytes(), &salt, 1_000);
        let ms = t.elapsed().as_millis() as u64 * u64::from(ITERATIONS / 1_000);
        let n = iterations_for(ms);
        info!("webui: admin password hash: software, about {ms} ms for {ITERATIONS} iterations; new passwords use {n} iterations");
        BoardKdf {
            hardware: false,
            iterations: n,
        }
    }
}
