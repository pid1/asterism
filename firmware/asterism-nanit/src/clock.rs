//! The four-digit clock display: a TM1652 LED driver on UART2 at 19200
//! baud, 8 data bits, odd parity.
//!
//! Frames: digits `08 d0 d1 colon d2 d3` (segment bytes gfedcba, bit 0 =
//! a; the colon byte is `00` or `ff`), brightness `18 (level | 0e)`. The
//! chip merges frames sent back to back, so each one is followed by a
//! short idle gap. It holds its last frame, so only changes are sent.
//!
//! A thread owns the UART. Callers set a [`Message`]: text of up to four
//! characters is shown as it is; longer text (a six-digit node number or
//! Bluetooth passkey) scrolls through from the right.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use esp_idf_svc::hal::gpio::Pin;
use esp_idf_svc::sys::{self as idf, esp};
use log::warn;

use crate::board::ClockPins;

/// Brightness level bits, off to brightest (the chip reverses the order).
const LEVELS: [u8; 8] = [0x00, 0x80, 0xc0, 0xa0, 0xe0, 0x90, 0xd0, 0xb0];
/// Default brightness, 1 to 7: dim, for a bedroom.
pub const BRIGHTNESS: u8 = 3;
/// Time per scroll step.
const STEP: Duration = Duration::from_millis(300);
/// The thread's period.
const POLL: Duration = Duration::from_millis(50);

/// What the display shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// Up to four characters, left-aligned; longer text scrolls.
    Text(String),
    /// Scrolls `text` through once, then shows `then`.
    Once { text: String, then: String },
}

#[derive(Default)]
struct Shared {
    message: Option<Message>,
    colon: bool,
    /// Bumped on every change, so the thread restarts a scroll.
    generation: u32,
}

/// Handle on the display thread. Cheap to clone.
#[derive(Clone)]
pub struct Clock {
    shared: Arc<Mutex<Shared>>,
}

impl Clock {
    /// Starts the display thread. If the UART cannot be set up the display
    /// stays dark and everything else runs.
    pub fn start(pins: ClockPins) -> Clock {
        let shared = Arc::new(Mutex::new(Shared::default()));
        match Uart::new(pins) {
            Ok(uart) => {
                let s = shared.clone();
                let spawned = std::thread::Builder::new()
                    .name("clock".into())
                    .stack_size(4096)
                    .spawn(move || run(uart, s));
                if let Err(e) = spawned {
                    warn!("clock: thread not started ({e}); display dark");
                }
            }
            Err(e) => warn!("clock: UART2 not set up ({e}); display dark"),
        }
        Clock { shared }
    }

    /// Shows `m` (restarting any scroll) unless it is already showing.
    pub fn show(&self, m: Message) {
        let mut s = self.shared.lock().unwrap();
        if s.message.as_ref() != Some(&m) {
            s.message = Some(m);
            s.generation = s.generation.wrapping_add(1);
        }
    }

    /// Shows `text` (scrolling if longer than four characters).
    pub fn text(&self, text: &str) {
        self.show(Message::Text(text.to_string()));
    }

    /// Lights or clears the colon.
    pub fn colon(&self, on: bool) {
        self.shared.lock().unwrap().colon = on;
    }
}

fn run(mut uart: Uart, shared: Arc<Mutex<Shared>>) {
    send(&mut uart, &[0x18, LEVELS[BRIGHTNESS as usize] | 0x0e]);
    let mut shown: Option<([u8; 4], bool)> = None;
    let mut generation = u32::MAX;
    let mut message: Option<Message> = None;
    let mut step: usize = 0;
    let mut since_step = Duration::ZERO;
    loop {
        let colon = {
            let s = shared.lock().unwrap();
            if s.generation != generation {
                generation = s.generation;
                message = s.message.clone();
                step = 0;
                since_step = Duration::ZERO;
            }
            s.colon
        };
        let digits = match &message {
            None => [0; 4],
            Some(Message::Text(t)) => {
                let segs = segments(t);
                if segs.len() <= 4 {
                    window(&segs, 0)
                } else {
                    // Loop: blank lead-in, the text, a blank gap.
                    window(&segs, step % (segs.len() + 4))
                }
            }
            Some(Message::Once { text, then }) => {
                let segs = segments(text);
                if step < segs.len() + 4 {
                    window(&segs, step)
                } else {
                    let rest = segments(then);
                    window(&rest, 0)
                }
            }
        };
        let frame = (digits, colon);
        if shown != Some(frame) {
            send(
                &mut uart,
                &[
                    0x08,
                    digits[0],
                    digits[1],
                    if colon { 0xff } else { 0x00 },
                    digits[2],
                    digits[3],
                ],
            );
            shown = Some(frame);
        }
        std::thread::sleep(POLL);
        since_step += POLL;
        if since_step >= STEP {
            since_step = Duration::ZERO;
            step = step.wrapping_add(1);
        }
    }
}

fn send(uart: &mut Uart, bytes: &[u8]) {
    uart.write(bytes);
    // The idle gap that keeps frames apart.
    std::thread::sleep(Duration::from_millis(5));
}

/// UART2, transmit only, through ESP-IDF directly: esp-idf-hal's
/// transmit-only driver installs with a zero receive buffer, which
/// `uart_driver_install` refuses.
struct Uart {
    _pins: ClockPins,
}

const PORT: idf::uart_port_t = 2;

impl Uart {
    fn new(pins: ClockPins) -> Result<Uart, idf::EspError> {
        let cfg = idf::uart_config_t {
            baud_rate: 19_200,
            data_bits: idf::uart_word_length_t_UART_DATA_8_BITS,
            parity: idf::uart_parity_t_UART_PARITY_ODD,
            stop_bits: idf::uart_stop_bits_t_UART_STOP_BITS_1,
            flow_ctrl: idf::uart_hw_flowcontrol_t_UART_HW_FLOWCTRL_DISABLE,
            ..Default::default()
        };
        let tx = pins.tx.pin() as i32;
        // The peripheral is held so nothing else can take UART2.
        let _uart = &pins.uart;
        // SAFETY: plain ESP-IDF driver calls on UART2, which this struct
        // owns (the UART2 peripheral and its pin are moved in).
        unsafe {
            // The receive buffer must exceed the hardware FIFO even though
            // nothing is received.
            esp!(idf::uart_driver_install(
                PORT,
                256,
                0,
                0,
                core::ptr::null_mut(),
                0
            ))?;
            esp!(idf::uart_param_config(PORT, &cfg))?;
            esp!(idf::uart_set_pin(PORT, tx, -1, -1, -1))?;
        }
        Ok(Uart { _pins: pins })
    }

    fn write(&mut self, bytes: &[u8]) {
        // SAFETY: the driver is installed; `bytes` is valid for its length.
        unsafe {
            idf::uart_write_bytes(PORT, bytes.as_ptr().cast(), bytes.len());
            idf::uart_wait_tx_done(PORT, 100);
        }
    }
}

/// Segment bytes for `text`. A `.` lights the previous digit's point.
fn segments(text: &str) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(text.len());
    for c in text.chars() {
        if c == '.' {
            if let Some(last) = out.last_mut() {
                *last |= 0x80;
                continue;
            }
        }
        out.push(glyph(c));
    }
    out
}

/// Four digits of `segs`: for text of four or fewer, the text itself; for
/// longer text, step `n` of it scrolling in from the right (step 0 is
/// blank, the text has fully passed after `len + 4` steps).
fn window(segs: &[u8], n: usize) -> [u8; 4] {
    let mut d = [0u8; 4];
    if segs.len() <= 4 {
        d[..segs.len()].copy_from_slice(segs);
        return d;
    }
    for (i, slot) in d.iter_mut().enumerate() {
        // Position of digit i in the text at step n.
        let pos = (n + i) as isize - 4;
        if pos >= 0 && (pos as usize) < segs.len() {
            *slot = segs[pos as usize];
        }
    }
    d
}

/// A seven-segment glyph (bit 0 = a .. bit 6 = g). Letters take the form
/// that reads best; unknown characters are blank.
fn glyph(c: char) -> u8 {
    match c {
        '0' | 'O' => 0x3f,
        '1' => 0x06,
        '2' => 0x5b,
        '3' => 0x4f,
        '4' => 0x66,
        '5' | 'S' | 's' => 0x6d,
        '6' => 0x7d,
        '7' => 0x07,
        '8' | 'B' => 0x7f,
        '9' | 'g' => 0x6f,
        'A' | 'a' => 0x77,
        'b' => 0x7c,
        'C' => 0x39,
        'c' => 0x58,
        'd' | 'D' => 0x5e,
        'E' | 'e' => 0x79,
        'F' | 'f' => 0x71,
        'G' => 0x3d,
        'H' => 0x76,
        'h' => 0x74,
        'I' => 0x30,
        'i' => 0x10,
        'J' | 'j' => 0x1e,
        'L' => 0x38,
        'l' => 0x30,
        'n' | 'N' => 0x54,
        'o' => 0x5c,
        'P' | 'p' => 0x73,
        'q' => 0x67,
        'r' | 'R' => 0x50,
        't' | 'T' => 0x78,
        'U' => 0x3e,
        'u' => 0x1c,
        'y' | 'Y' => 0x6e,
        '-' => 0x40,
        '_' => 0x08,
        _ => 0x00,
    }
}
