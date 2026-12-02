//! The phrase list: what the phrase bank holds, one clip per [`Phrase`].
//! The committed word list is `phrases.txt` at the crate root
//! ([`WORD_LIST`]); a unit test keeps the two in step.

/// The committed word list (`phrases.txt`): `id name text` lines.
pub const WORD_LIST: &str = include_str!("../phrases.txt");

/// One clip in the phrase bank. The discriminant is its stable id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u16)]
#[allow(missing_docs)]
pub enum Phrase {
    Zero = 0,
    One = 1,
    Two = 2,
    Three = 3,
    Four = 4,
    Five = 5,
    Six = 6,
    Seven = 7,
    Eight = 8,
    Nine = 9,
    Node = 10,
    Connected = 11,
    Disconnected = 12,
    ConnectionFailed = 13,
    LinkedTo = 14,
    NoLinks = 15,
    Monitor = 16,
    Transceive = 17,
}

/// Every phrase, in id order.
pub const ALL: [Phrase; 18] = [
    Phrase::Zero,
    Phrase::One,
    Phrase::Two,
    Phrase::Three,
    Phrase::Four,
    Phrase::Five,
    Phrase::Six,
    Phrase::Seven,
    Phrase::Eight,
    Phrase::Nine,
    Phrase::Node,
    Phrase::Connected,
    Phrase::Disconnected,
    Phrase::ConnectionFailed,
    Phrase::LinkedTo,
    Phrase::NoLinks,
    Phrase::Monitor,
    Phrase::Transceive,
];

impl Phrase {
    /// The stable id the bank stores this clip under.
    pub fn id(self) -> u16 {
        self as u16
    }

    /// The phrase with id `id`.
    pub fn from_id(id: u16) -> Option<Phrase> {
        ALL.get(usize::from(id)).copied()
    }

    /// The phrase for a decimal digit.
    pub fn digit(c: char) -> Option<Phrase> {
        c.to_digit(10).and_then(|d| Phrase::from_id(d as u16))
    }

    /// File name of the clip (without extension), as in `phrases.txt`.
    pub fn name(self) -> &'static str {
        match self {
            Phrase::Zero => "zero",
            Phrase::One => "one",
            Phrase::Two => "two",
            Phrase::Three => "three",
            Phrase::Four => "four",
            Phrase::Five => "five",
            Phrase::Six => "six",
            Phrase::Seven => "seven",
            Phrase::Eight => "eight",
            Phrase::Nine => "nine",
            Phrase::Node => "node",
            Phrase::Connected => "connected",
            Phrase::Disconnected => "disconnected",
            Phrase::ConnectionFailed => "connection_failed",
            Phrase::LinkedTo => "linked_to",
            Phrase::NoLinks => "no_links",
            Phrase::Monitor => "monitor",
            Phrase::Transceive => "transceive",
        }
    }

    /// The phrase with file name `name`.
    pub fn from_name(name: &str) -> Option<Phrase> {
        ALL.iter().copied().find(|p| p.name() == name)
    }

    /// The words spoken, as in `phrases.txt`.
    pub fn text(self) -> &'static str {
        match self {
            Phrase::ConnectionFailed => "connection failed",
            Phrase::LinkedTo => "linked to",
            Phrase::NoLinks => "no links",
            p => p.name(),
        }
    }
}

/// Parses `phrases.txt` text into (id, name, text) entries, skipping blank
/// and `#` lines. `None` if a line is malformed.
pub fn parse_word_list(text: &str) -> Option<alloc::vec::Vec<(u16, &str, &str)>> {
    let mut out = alloc::vec::Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(3, ' ');
        let id = parts.next()?.parse().ok()?;
        let name = parts.next()?;
        let words = parts.next()?.trim();
        if words.is_empty() {
            return None;
        }
        out.push((id, name, words));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enum_matches_the_committed_word_list() {
        let list = parse_word_list(WORD_LIST).expect("phrases.txt parses");
        assert_eq!(list.len(), ALL.len());
        for ((id, name, text), p) in list.iter().zip(ALL) {
            assert_eq!(*id, p.id());
            assert_eq!(*name, p.name());
            assert_eq!(*text, p.text());
            assert_eq!(Phrase::from_id(*id), Some(p));
            assert_eq!(Phrase::from_name(name), Some(p));
        }
        assert_eq!(Phrase::from_id(ALL.len() as u16), None);
    }

    #[test]
    fn digits() {
        assert_eq!(Phrase::digit('0'), Some(Phrase::Zero));
        assert_eq!(Phrase::digit('9'), Some(Phrase::Nine));
        assert_eq!(Phrase::digit('x'), None);
    }
}
