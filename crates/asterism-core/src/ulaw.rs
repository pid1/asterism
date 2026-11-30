//! G.711 μ-law (ITU-T G.711; IAX2 media format 0x04, RFC 5456 section 8.7).
//!
//! Samples are 16-bit signed linear PCM. G.711 defines μ-law on a 14-bit
//! scale (peak magnitude 8031); here that scale is multiplied by 4, so the
//! largest decoded magnitude is 32124. The encoder uses the standard
//! segmented companding: add a bias of 0x84 (132), find the segment from the
//! highest set bit, keep 4 mantissa bits, invert all bits.
//!
//! No zero-code suppression is applied (code 0x00 is emitted for the most
//! negative input); G.711 itself does not require it.

const BIAS: i32 = 0x84;
const CLIP: i32 = 32635;

/// Encodes one linear sample to a μ-law code.
pub const fn encode(sample: i16) -> u8 {
    let mut s = sample as i32;
    let sign: u8 = if s < 0 {
        s = -s;
        0x80
    } else {
        0
    };
    if s > CLIP {
        s = CLIP;
    }
    s += BIAS;
    // s is in 132..=32767, so the top set bit is 7..=14 and exponent 0..=7.
    let exponent = (31 - s.leading_zeros()) as i32 - 7;
    let mantissa = ((s >> (exponent + 3)) & 0x0f) as u8;
    !(sign | ((exponent as u8) << 4) | mantissa)
}

/// Decodes one μ-law code to a linear sample.
pub const fn decode(code: u8) -> i16 {
    DECODE_TABLE[code as usize]
}

const fn decode_calc(code: u8) -> i16 {
    let u = !code;
    let exponent = ((u >> 4) & 0x07) as i32;
    let mantissa = (u & 0x0f) as i32;
    let magnitude = (((mantissa << 3) + BIAS) << exponent) - BIAS;
    if u & 0x80 != 0 {
        -magnitude as i16
    } else {
        magnitude as i16
    }
}

const DECODE_TABLE: [i16; 256] = {
    let mut t = [0i16; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = decode_calc(i as u8);
        i += 1;
    }
    t
};

/// Encodes `samples` into `out`, stopping at the shorter of the two.
/// Returns the number of samples encoded.
pub fn encode_slice(samples: &[i16], out: &mut [u8]) -> usize {
    let mut n = 0;
    for (s, o) in samples.iter().zip(out.iter_mut()) {
        *o = encode(*s);
        n += 1;
    }
    n
}

/// Decodes `codes` into `out`, stopping at the shorter of the two.
/// Returns the number of samples decoded.
pub fn decode_slice(codes: &[u8], out: &mut [i16]) -> usize {
    let mut n = 0;
    for (c, o) in codes.iter().zip(out.iter_mut()) {
        *o = decode(*c);
        n += 1;
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_vectors() {
        // G.711 μ-law decoder output (14-bit scale) times 4.
        let cases: [(u8, i16); 12] = [
            (0xff, 0), // +0
            (0x7f, 0), // -0
            (0xfe, 8), // segment 0 step 2 (x4)
            (0x7e, -8),
            (0xf0, 120),   // top of segment 0: 30 x 4
            (0xef, 132),   // bottom of segment 1: 33 x 4
            (0xdf, 396),   // segment 2 start: 99 x 4
            (0x8f, 16764), // segment 7 start: 4191 x 4
            (0x80, 32124), // peak: 8031 x 4
            (0x00, -32124),
            (0x81, 31100), // 7775 x 4
            (0x01, -31100),
        ];
        for (code, lin) in cases {
            assert_eq!(decode(code), lin, "decode({code:#04x})");
        }
        assert_eq!(encode(0), 0xff);
        assert_eq!(encode(-1), 0x7f);
        assert_eq!(encode(i16::MAX), 0x80);
        assert_eq!(encode(i16::MIN), 0x00);
        assert_eq!(encode(32124), 0x80);
        assert_eq!(encode(-32124), 0x00);
    }

    #[test]
    fn decode_then_encode_round_trips() {
        for c in 0..=255u8 {
            let expect = if c == 0x7f { 0xff } else { c }; // -0 encodes as +0
            assert_eq!(encode(decode(c)), expect, "code {c:#04x}");
        }
    }

    #[test]
    fn encode_is_monotonic_and_close() {
        let mut prev_level = i32::MIN;
        for s in i16::MIN..=i16::MAX {
            let c = encode(s);
            // Order codes by level: positive codes are 0x80..=0xff with level
            // falling as the code rises; negative are 0x00..=0x7f, rising.
            let level = if c & 0x80 != 0 {
                0x100 - i32::from(c & 0x7f)
            } else {
                i32::from(c)
            };
            assert!(level >= prev_level, "not monotonic at {s}");
            prev_level = level;
            // Quantisation error is at most half a step of the top segment
            // (step 1024) plus clipping above 32124.
            let err = (i32::from(decode(c)) - i32::from(s)).abs();
            assert!(err <= 1024, "error {err} at {s}");
        }
    }

    #[test]
    fn slices() {
        let pcm = [0i16, 1000, -1000, i16::MAX];
        let mut codes = [0u8; 3];
        assert_eq!(encode_slice(&pcm, &mut codes), 3);
        let mut back = [0i16; 8];
        assert_eq!(decode_slice(&codes, &mut back), 3);
        assert_eq!(back[0], 0);
        assert!((i32::from(back[1]) - 1000).abs() <= 32);
        assert!((i32::from(back[2]) + 1000).abs() <= 32);
    }
}
