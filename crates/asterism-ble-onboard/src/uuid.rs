//! The onboarding service's UUIDs.
//!
//! All share one random 128-bit base, `4937xxxx-a708-4ebb-a954-3b93f46381c4`,
//! with the 16 bits after the first two bytes numbering the attributes.
//! [`Uuid::le_bytes`] gives the little-endian byte order NimBLE stores.

/// A 128-bit UUID, most significant byte first (as written).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Uuid(pub [u8; 16]);

const fn with_short(short: u16) -> Uuid {
    let [hi, lo] = short.to_be_bytes();
    Uuid([
        0x49, 0x37, hi, lo, 0xa7, 0x08, 0x4e, 0xbb, 0xa9, 0x54, 0x3b, 0x93, 0xf4, 0x63, 0x81, 0xc4,
    ])
}

/// The onboarding service.
pub const SERVICE: Uuid = with_short(0x0001);
/// Info: profile version, firmware, board, pairing method, supported
/// fields. Readable without pairing.
pub const INFO: Uuid = with_short(0x0002);
/// Setting: write-only, one field per write. Paired link required.
pub const SETTING: Uuid = with_short(0x0003);
/// Control: apply, discard, close. Write-only, paired link required.
pub const CONTROL: Uuid = with_short(0x0004);
/// Status: session, Wi-Fi, registration. Read and notify, paired link
/// required.
pub const STATUS: Uuid = with_short(0x0005);

impl Uuid {
    /// Little-endian, as NimBLE's `ble_uuid128_t` holds it.
    pub const fn le_bytes(&self) -> [u8; 16] {
        let mut out = [0u8; 16];
        let mut i = 0;
        while i < 16 {
            out[i] = self.0[15 - i];
            i += 1;
        }
        out
    }
}

impl core::fmt::Display for Uuid {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        for (i, b) in self.0.iter().enumerate() {
            if matches!(i, 4 | 6 | 8 | 10) {
                f.write_str("-")?;
            }
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn text_form_matches_the_documented_uuids() {
        assert_eq!(SERVICE.to_string(), "49370001-a708-4ebb-a954-3b93f46381c4");
        assert_eq!(STATUS.to_string(), "49370005-a708-4ebb-a954-3b93f46381c4");
        assert_eq!(SERVICE.le_bytes()[15], 0x49);
        assert_eq!(SERVICE.le_bytes()[0], 0xc4);
    }
}
