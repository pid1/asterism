//! The ESP-IDF app image header: the first 24 bytes of an app image. Checked
//! before anything is written, so a file that is not an app for this chip
//! (a merged image, a bootloader, another chip's build, a text file) is
//! refused early. ESP-IDF checks the whole image again (segments, checksum,
//! appended SHA-256) when the update finishes.

/// Header length.
pub const HEADER_LEN: usize = 24;
/// Bytes from the start of an app image to the end of its app
/// descriptor's version field: the image header, the first segment's
/// header, then `esp_app_desc_t` up to `version` (magic word at 32, version
/// at 48..80). The board holds these back until both checks have passed.
pub const PREFIX_LEN: usize = 80;
/// `ESP_APP_DESC_MAGIC_WORD`.
pub const APP_DESC_MAGIC: u32 = 0xABCD_5432;
const DESC_OFFSET: usize = HEADER_LEN + 8;
/// First byte of every ESP-IDF image.
pub const MAGIC: u8 = 0xE9;
/// `esp_chip_id_t` for the ESP32-S3.
pub const CHIP_ID_ESP32S3: u16 = 9;
/// `esp_chip_id_t` for the ESP32-S2 (the MagTag).
pub const CHIP_ID_ESP32S2: u16 = 2;

/// The chip id in an image header, if `header` is long enough to hold one.
pub fn chip_id(header: &[u8]) -> Option<u16> {
    let h = header.get(..HEADER_LEN)?;
    Some(u16::from_le_bytes([h[12], h[13]]))
}

/// What is wrong with an image header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderError {
    /// Not an ESP-IDF image (first byte is not 0xE9).
    NotAnImage,
    /// No segments, or more than ESP-IDF allows (16).
    Segments(u8),
    /// Built for another chip.
    Chip(u16),
    /// No app descriptor where ESP-IDF puts it, or its version field is not
    /// text.
    NoAppDescriptor,
}

impl core::fmt::Display for HeaderError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            HeaderError::NotAnImage => f.write_str("not an ESP-IDF app image"),
            HeaderError::Segments(n) => write!(f, "image header has {n} segments"),
            HeaderError::Chip(id) => write!(f, "image is built for chip id {id}, not this chip"),
            HeaderError::NoAppDescriptor => {
                f.write_str("image has no ESP-IDF app descriptor (so no version of its own)")
            }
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

/// The version the image says it is (`esp_app_desc_t.version`, which
/// Asterism builds set to the crate version), from the first
/// [`PREFIX_LEN`] bytes of an app image.
pub fn app_version(prefix: &[u8]) -> Result<&str, HeaderError> {
    let p = prefix
        .get(..PREFIX_LEN)
        .ok_or(HeaderError::NoAppDescriptor)?;
    let magic = u32::from_le_bytes([
        p[DESC_OFFSET],
        p[DESC_OFFSET + 1],
        p[DESC_OFFSET + 2],
        p[DESC_OFFSET + 3],
    ]);
    if magic != APP_DESC_MAGIC {
        return Err(HeaderError::NoAppDescriptor);
    }
    let field = &p[DESC_OFFSET + 16..DESC_OFFSET + 48];
    let len = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    let v = core::str::from_utf8(&field[..len]).map_err(|_| HeaderError::NoAppDescriptor)?;
    if v.is_empty() || !v.is_ascii() {
        return Err(HeaderError::NoAppDescriptor);
    }
    Ok(v)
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
