extern crate std;

use std::collections::VecDeque;
use std::string::ToString;
use std::vec::Vec;

use super::*;

/// A chip that records what it is sent and answers from a script.
#[derive(Default)]
struct Chip {
    sent: Vec<Vec<u8>>,
    absent: bool,
    errors: u16,
    /// (flags, packet, rssi, snr)
    air: VecDeque<(u16, Vec<u8>, u8, u8)>,
}

impl Bus for &mut Chip {
    type Error = &'static str;
    fn transfer(&mut self, tx: &[u8], rx: &mut [u8]) -> Result<(), &'static str> {
        self.sent.push(tx.to_vec());
        if self.absent {
            rx.fill(0xff);
            return Ok(());
        }
        let now = self.air.front().cloned();
        let reply: Vec<u8> = match (tx[0], now) {
            (READ_REGISTER, _) if tx[1..3] == [0x07, 0x40] => SYNC_PRIVATE.to_vec(),
            (READ_REGISTER, _) => [0x09].to_vec(),
            (GET_ERRORS, _) => [0, (self.errors >> 8) as u8, self.errors as u8].to_vec(),
            (GET_RSSI, _) => [0xd2, 220].to_vec(),
            (GET_IRQ, Some((f, ..))) => [0xd2, (f >> 8) as u8, f as u8].to_vec(),
            (GET_RX_BUFFER, Some((_, p, ..))) => [0xd2, p.len() as u8, 0x40].to_vec(),
            (GET_PACKET_STATUS, Some((_, _, r, s))) => [0xd2, r, s, r].to_vec(),
            (READ_BUFFER, Some((_, p, ..))) => {
                assert_eq!(tx, [READ_BUFFER, 0x40, 0]);
                p
            }
            (CLEAR_IRQ, Some(_)) => {
                self.air.pop_front();
                Vec::new()
            }
            _ => std::vec![0; rx.len()],
        };
        assert_eq!(reply.len(), rx.len(), "command {:#x}", tx[0]);
        rx.copy_from_slice(&reply);
        Ok(())
    }
    fn reset(&mut self) -> Result<(), &'static str> {
        Ok(())
    }
    fn delay_ms(&mut self, _ms: u32) {}
}

const E290: Board = Board {
    tcxo_1v8: true,
    dio2_switch: true,
};

fn usa() -> Settings {
    Settings::new(910_525_000, 62_500, 7, 5).unwrap()
}

#[test]
fn sets_up_what_was_asked() {
    let mut chip = Chip::default();
    Receiver::start(&mut chip, E290, &usa()).unwrap();
    let has = |c: &[u8]| assert!(chip.sent.iter().any(|s| s == c), "{c:02x?}");
    // 910.525 MHz * 2^25 / 32 MHz = 954 754 662.4 -> 0x38e86666
    has(&[0x86, 0x38, 0xe8, 0x66, 0x66]);
    has(&[0x8b, 7, 0x03, 0x01, 0]);
    has(&[0x8c, 0, 32, 0, 0xff, 1, 0]);
    has(&[0x98, 0xe1, 0xe9]);
    has(&[0x97, 0x02, 0, 0x01, 0x40]);
    has(&[0x0d, 0x07, 0x36, 0x0d]);
    assert_eq!(chip.sent.last().unwrap(), &[GET_ERRORS]);
    assert_eq!(chip.sent[chip.sent.len() - 2], [0x82, 0xff, 0xff, 0xff]);
}

#[test]
fn sync_words() {
    assert_eq!(usa().sync_register(), SYNC_PRIVATE);
    let mut chip = Chip::default();
    let s = Settings::new(906_875_000, 250_000, 11, 5)
        .unwrap()
        .with_sync_word(0x2b);
    Receiver::start(&mut chip, E290, &s).unwrap();
    let want = [0x0d, 0x07, 0x40, 0x24, 0xb4];
    assert!(chip.sent.iter().any(|s| s == &want));
}

/// The driver must never be able to transmit. Data sheet table 11-1.
#[test]
fn sends_no_command_that_transmits() {
    const ALLOWED: [u8; 23] = [
        0x80, 0x82, 0x89, 0x98, 0x8a, 0x86, 0x8b, 0x8c, 0x8f, 0x08, 0x9d, 0x97, 0x96, 0x02, 0x07,
        0x0d, 0x1d, 0x1e, 0x12, 0x13, 0x14, 0x17, 0x15,
    ];
    // SetTx, continuous wave, infinite preamble, PA config, TX params,
    // write buffer, TX fallback mode, CAD (which can start a transmission).
    const TRANSMIT: [u8; 8] = [0x83, 0xd1, 0xd2, 0x95, 0x8e, 0x0e, 0x93, 0xc5];
    assert!(ALLOWED.iter().all(|c| !TRANSMIT.contains(c)));
    let mut chip = Chip::default();
    chip.air
        .push_back((IRQ_RX_DONE, [1, 2, 3].to_vec(), 180, 20));
    chip.air
        .push_back((IRQ_RX_DONE | IRQ_CRC_ERR, [1].to_vec(), 180, 20));
    let mut r = Receiver::start(&mut chip, E290, &usa());
    // Setup clears the flags once, which takes the first packet off.
    let mut buf = [0; MAX_PACKET];
    r.as_mut().unwrap().poll(&mut buf).unwrap();
    assert_eq!(r.as_mut().unwrap().rssi_dbm().unwrap(), -110);
    drop(r);
    for s in &chip.sent {
        assert!(ALLOWED.contains(&s[0]), "command {:#04x}", s[0]);
    }
    // And none is in the source under another name.
    let src = include_str!("lib.rs");
    for c in TRANSMIT {
        assert!(!src.contains(&std::format!(": u8 = {c:#04x};")), "{c:#04x}");
    }
}

#[test]
fn receives() {
    let mut chip = Chip::default();
    chip.air.push_back((0, Vec::new(), 0, 0)); // taken by setup
    let long: Vec<u8> = (0..255).map(|i| i as u8).collect();
    chip.air.push_back((IRQ_RX_DONE, long.clone(), 181, 0xec));
    chip.air
        .push_back((IRQ_RX_DONE | IRQ_CRC_ERR, [9].to_vec(), 0, 0));
    chip.air.push_back((IRQ_HEADER_ERR, Vec::new(), 0, 0));
    chip.air.push_back((IRQ_RX_DONE, Vec::new(), 0, 0)); // empty
    chip.air.push_back((0, Vec::new(), 0, 0));
    let mut r = Receiver::start(&mut chip, E290, &usa()).unwrap();
    let mut buf = [0; MAX_PACKET];
    assert_eq!(
        r.poll(&mut buf).unwrap(),
        Event::Packet(Received {
            len: 255,
            rssi_dbm: -90,
            snr_q4: -20
        })
    );
    assert_eq!(buf[..], long[..]);
    for _ in 0..3 {
        assert_eq!(r.poll(&mut buf).unwrap(), Event::Damaged);
    }
    assert_eq!(r.poll(&mut buf).unwrap(), Event::Idle);
}

#[test]
fn a_missing_or_faulty_chip_is_reported() {
    let mut chip = Chip {
        absent: true,
        ..Chip::default()
    };
    assert_eq!(
        Receiver::start(&mut chip, E290, &usa()).err(),
        Some(Error::NoChip)
    );
    let mut chip = Chip {
        errors: 0x0020,
        ..Chip::default()
    };
    let e = Receiver::start(&mut chip, E290, &usa()).err().unwrap();
    assert_eq!(e.to_string(), "the SX1262 reports error 0x0020");
}

#[test]
fn settings_are_checked() {
    use BadSettings::*;
    let s = Settings::new;
    assert_eq!(s(433_000_000, 125_000, 7, 5), Err(Frequency));
    assert_eq!(s(910_525_000, 100_000, 7, 5), Err(Bandwidth));
    assert_eq!(s(910_525_000, 62_500, 4, 5), Err(SpreadingFactor));
    assert_eq!(s(910_525_000, 62_500, 7, 9), Err(CodingRate));
    assert_eq!(s(869_618_000, 7_800, 12, 8).unwrap().bw_code, 0);
    assert_eq!(usa().to_string(), "910.525 MHz, 62.50 kHz, SF7, CR 4/5");
    // 2^11 / 125 kHz = 16.384 ms; 2^11 / 250 kHz is half that.
    assert!(s(910_525_000, 125_000, 11, 5).unwrap().ldro());
    assert!(!s(910_525_000, 250_000, 11, 5).unwrap().ldro());
    assert!(!usa().ldro());
}
