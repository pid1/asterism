//! Media format bitmask values (RFC 5456 section 8.7; IANA "IAX Media Formats").
//!
//! These values are used in the subclass of voice, video and image full
//! frames (coded with the 'C' bit when above 0x7f, see [`crate::frame`]) and
//! in the 4-octet CAPABILITY and FORMAT information elements (sections 8.6.7,
//! 8.6.8). Several formats may be OR'ed together in CAPABILITY; FORMAT carries
//! exactly one.
//!
//! Not defined here: a 16 kHz signed-linear ("SLIN16") bit. It is in neither
//! RFC 5456 nor the IANA registry (last updated 2011); its value must be taken
//! from ASL3 packet captures before it is added.

/// G.723.1 (4-, 20- and 24-byte frames of 240 samples).
pub const G723_1: u32 = 0x0000_0001;
/// GSM Full Rate (33-byte chunks of 160 samples).
pub const GSM: u32 = 0x0000_0002;
/// G.711 μ-law, 1 byte per sample. The AllStarLink common format.
pub const ULAW: u32 = 0x0000_0004;
/// G.711 A-law, 1 byte per sample.
pub const ALAW: u32 = 0x0000_0008;
/// G.726.
pub const G726: u32 = 0x0000_0010;
/// IMA ADPCM, 1 byte per 2 samples.
pub const ADPCM: u32 = 0x0000_0020;
/// 16-bit signed linear at 8 kHz. RFC 5456 and IANA both say little-endian.
pub const SLIN: u32 = 0x0000_0040;
/// LPC10.
pub const LPC10: u32 = 0x0000_0080;
/// G.729.
pub const G729: u32 = 0x0000_0100;
/// Speex.
pub const SPEEX: u32 = 0x0000_0200;
/// iLBC (50 bytes per 240 samples).
pub const ILBC: u32 = 0x0000_0400;
/// G.726 AAL2.
pub const G726_AAL2: u32 = 0x0000_0800;
/// G.722 (16 kHz ADPCM).
pub const G722: u32 = 0x0000_1000;
/// AMR.
pub const AMR: u32 = 0x0000_2000;
/// JPEG image.
pub const JPEG: u32 = 0x0001_0000;
/// PNG image.
pub const PNG: u32 = 0x0002_0000;
/// H.261 video.
pub const H261: u32 = 0x0004_0000;
/// H.263 video.
pub const H263: u32 = 0x0008_0000;
/// H.263+ video.
pub const H263P: u32 = 0x0010_0000;
/// H.264 video.
pub const H264: u32 = 0x0020_0000;

/// Bits of the registered audio formats (G723_1 through AMR).
pub const AUDIO_MASK: u32 = 0x0000_3fff;
/// Bits of the registered image formats.
pub const IMAGE_MASK: u32 = JPEG | PNG;
/// Bits of the registered video formats.
pub const VIDEO_MASK: u32 = H261 | H263 | H263P | H264;

/// Samples per second for a single audio format, if this crate knows it.
///
/// Only formats whose rate the RFC states or implies are listed.
pub fn sample_rate(format: u32) -> Option<u32> {
    match format {
        G723_1 | GSM | ULAW | ALAW | G726 | ADPCM | SLIN | LPC10 | G729 | ILBC | G726_AAL2 => {
            Some(8000)
        }
        G722 => Some(16000),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_match_rfc_table() {
        // RFC 5456 section 8.7, in table order.
        let table = [
            G723_1, GSM, ULAW, ALAW, G726, ADPCM, SLIN, LPC10, G729, SPEEX, ILBC, G726_AAL2, G722,
            AMR,
        ];
        for (i, v) in table.iter().enumerate() {
            assert_eq!(*v, 1u32 << i);
        }
        assert_eq!(table.iter().fold(0, |a, b| a | b), AUDIO_MASK);
        assert_eq!(
            [JPEG, PNG, H261, H263, H263P, H264],
            [1 << 16, 1 << 17, 1 << 18, 1 << 19, 1 << 20, 1 << 21]
        );
        assert_eq!(AUDIO_MASK & (IMAGE_MASK | VIDEO_MASK), 0);
    }

    #[test]
    fn rates() {
        assert_eq!(sample_rate(ULAW), Some(8000));
        assert_eq!(sample_rate(G722), Some(16000));
        assert_eq!(sample_rate(ULAW | GSM), None);
        assert_eq!(sample_rate(H264), None);
    }
}
