use core::fmt;

/// Why a frame or information element could not be encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodeError {
    /// The output buffer is too small; `needed` bytes are required.
    BufferTooSmall {
        /// Bytes required for the whole encoding.
        needed: usize,
    },
    /// A call number is outside the 15-bit range (RFC 5456 section 8.1.1), or
    /// a mini frame was given source call number 0, which would make it a
    /// meta frame (section 8.1.3).
    CallNumberOutOfRange(u16),
    /// The subclass value is neither below 0x80 nor a power of two up to
    /// 2^31, so it cannot be coded in the 8-bit subclass field (section 8.1.1,
    /// 'C' bit).
    SubclassNotRepresentable(u32),
    /// The frame kind is recognised but not supported by this crate (video).
    Unsupported,
    /// An information element's data is longer than 255 octets (section 8.6).
    IeTooLong {
        /// IE identifier.
        id: u8,
        /// Data length that was attempted.
        len: usize,
    },
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EncodeError::BufferTooSmall { needed } => {
                write!(f, "output buffer too small: {needed} bytes needed")
            }
            EncodeError::CallNumberOutOfRange(n) => write!(f, "call number {n} out of range"),
            EncodeError::SubclassNotRepresentable(v) => {
                write!(f, "subclass {v:#x} cannot be encoded")
            }
            EncodeError::Unsupported => f.write_str("frame kind not supported"),
            EncodeError::IeTooLong { id, len } => {
                write!(
                    f,
                    "information element {id:#04x} data too long ({len} > 255)"
                )
            }
        }
    }
}
