//! The ESP-IDF app image header: the first 24 bytes of an app image. Checked
//! before anything is written, so a file that is not an app for this chip
//! (a merged image, a bootloader, another chip's build, a text file) is
//! refused early. ESP-IDF checks the whole image again (segments, checksum,
//! appended SHA-256) when the update finishes.

/// Header length.
pub const HEADER_LEN: usize = 24;
/// First byte of every ESP-IDF image.
pub const MAGIC: u8 = 0xE9;
/// `esp_chip_id_t` for the ESP32-S3.
pub const CHIP_ID_ESP32S3: u16 = 9;

/// What is wrong with an image header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderError {
    /// Not an ESP-IDF image (first byte is not 0xE9).
    NotAnImage,
    /// No segments, or more than ESP-IDF allows (16).
    Segments(u8),
    /// Built for another chip.
    Chip(u16),
}

impl core::fmt::Display for HeaderError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            HeaderError::NotAnImage => f.write_str("not an ESP-IDF app image"),
            HeaderError::Segments(n) => write!(f, "image header has {n} segments"),
            HeaderError::Chip(id) => write!(f, "image is built for chip id {id}, not this chip"),
        }
    }
}

/// Checks an app image header (`header` holds at least [`HEADER_LEN`]
/// bytes) against the chip id the board expects.
pub fn check_header(header: &[u8], chip_id: u16) -> Result<(), HeaderError> {
    let h = header.get(..HEADER_LEN).ok_or(HeaderError::NotAnImage)?;
    if h[0] != MAGIC {
        return Err(HeaderError::NotAnImage);
    }
    if h[1] == 0 || h[1] > 16 {
        return Err(HeaderError::Segments(h[1]));
    }
    let id = u16::from_le_bytes([h[12], h[13]]);
    if id != chip_id {
        return Err(HeaderError::Chip(id));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn header() -> [u8; HEADER_LEN] {
        let mut h = [0u8; HEADER_LEN];
        h[0] = MAGIC;
        h[1] = 6;
        h[12] = 9;
        h
    }

    #[test]
    fn accepts_an_s3_app() {
        assert_eq!(check_header(&header(), CHIP_ID_ESP32S3), Ok(()));
    }

    #[test]
    fn refuses_others() {
        assert_eq!(check_header(&[0xE9; 10], 9), Err(HeaderError::NotAnImage));
        let mut h = header();
        h[0] = 0;
        assert_eq!(check_header(&h, 9), Err(HeaderError::NotAnImage));
        let mut h = header();
        h[1] = 0;
        assert_eq!(check_header(&h, 9), Err(HeaderError::Segments(0)));
        let mut h = header();
        h[12] = 5; // ESP32-C3
        assert_eq!(check_header(&h, 9), Err(HeaderError::Chip(5)));
    }
}
