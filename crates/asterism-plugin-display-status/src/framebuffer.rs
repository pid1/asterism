//! A 1-bit, landscape 296 x 128 framebuffer.

use alloc::vec;
use alloc::vec::Vec;

use embedded_graphics::pixelcolor::BinaryColor;
use embedded_graphics::prelude::{DrawTarget, OriginDimensions, Pixel, Size};

/// Width in pixels (landscape).
pub const WIDTH: u32 = 296;
/// Height in pixels (landscape).
pub const HEIGHT: u32 = 128;
/// Bytes per row.
pub const ROW_BYTES: usize = (WIDTH as usize).div_ceil(8);
/// Bytes in a frame.
pub const LEN: usize = ROW_BYTES * HEIGHT as usize;

/// One frame: rows top to bottom, each row left to right, eight pixels per
/// byte with the leftmost pixel in the most significant bit. A set bit is
/// ink (black); a clear bit is paper (white).
///
/// This is the layout of a binary PBM (P4) image, so a frame can be saved
/// as one by prefixing `P4\n296 128\n`. [`BinaryColor::On`] draws ink.
#[derive(Clone, PartialEq, Eq)]
pub struct Framebuffer {
    bytes: Vec<u8>,
}

impl Framebuffer {
    /// A blank (all white) frame.
    pub fn new() -> Self {
        Framebuffer {
            bytes: vec![0; LEN],
        }
    }

    /// A frame from [`LEN`] bytes in this type's layout; `None` if the
    /// length is wrong.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        (bytes.len() == LEN).then(|| Framebuffer {
            bytes: bytes.to_vec(),
        })
    }

    /// The frame's bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// FNV-1a (32-bit) of the frame's bytes. The device logs it for every
    /// frame it sends to the panel, so a frame can be compared with the same
    /// scene rendered on a host (`--example frame-checksum`).
    pub fn checksum(&self) -> u32 {
        fnv1a32(&self.bytes)
    }

    /// True if the pixel at (`x`, `y`) is ink. Out of range is paper.
    pub fn is_ink(&self, x: u32, y: u32) -> bool {
        if x >= WIDTH || y >= HEIGHT {
            return false;
        }
        let i = y as usize * ROW_BYTES + x as usize / 8;
        self.bytes[i] & (0x80 >> (x % 8)) != 0
    }

    /// Sets the pixel at (`x`, `y`); out of range is ignored.
    pub fn set(&mut self, x: u32, y: u32, ink: bool) {
        if x >= WIDTH || y >= HEIGHT {
            return;
        }
        let i = y as usize * ROW_BYTES + x as usize / 8;
        let bit = 0x80 >> (x % 8);
        if ink {
            self.bytes[i] |= bit;
        } else {
            self.bytes[i] &= !bit;
        }
    }
}

/// FNV-1a, 32-bit (offset basis 0x811c9dc5, prime 0x01000193).
pub fn fnv1a32(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5u32, |h, b| {
        (h ^ u32::from(*b)).wrapping_mul(0x0100_0193)
    })
}

impl Default for Framebuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl core::fmt::Debug for Framebuffer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let ink = self.bytes.iter().map(|b| b.count_ones()).sum::<u32>();
        write!(f, "Framebuffer({WIDTH}x{HEIGHT}, {ink} ink pixels)")
    }
}

impl OriginDimensions for Framebuffer {
    fn size(&self) -> Size {
        Size::new(WIDTH, HEIGHT)
    }
}

impl DrawTarget for Framebuffer {
    type Color = BinaryColor;
    type Error = core::convert::Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        for Pixel(p, c) in pixels {
            if let (Ok(x), Ok(y)) = (u32::try_from(p.x), u32::try_from(p.y)) {
                self.set(x, y, c.is_on());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_is_msb_first_rows() {
        let mut f = Framebuffer::new();
        f.set(0, 0, true);
        f.set(9, 0, true);
        f.set(295, 127, true);
        assert_eq!(f.as_bytes()[0], 0x80);
        assert_eq!(f.as_bytes()[1], 0x40);
        assert_eq!(f.as_bytes()[LEN - 1], 0x01);
        assert!(f.is_ink(9, 0));
        assert!(!f.is_ink(8, 0));
        f.set(9, 0, false);
        assert!(!f.is_ink(9, 0));
        // Out of range is ignored.
        f.set(296, 0, true);
        f.set(0, 128, true);
        assert!(!f.is_ink(296, 0));
    }

    #[test]
    fn checksum_is_fnv1a() {
        // Published FNV-1a test vectors.
        assert_eq!(fnv1a32(b""), 0x811c_9dc5);
        assert_eq!(fnv1a32(b"a"), 0xe40c_292c);
        assert_eq!(fnv1a32(b"foobar"), 0xbf9c_f968);
        let mut f = Framebuffer::new();
        let blank = f.checksum();
        f.set(10, 10, true);
        assert_ne!(f.checksum(), blank);
    }

    #[test]
    fn from_bytes_checks_length() {
        assert!(Framebuffer::from_bytes(&[0; LEN]).is_some());
        assert!(Framebuffer::from_bytes(&[0; LEN - 1]).is_none());
    }
}
