//! TEXT frames on node links: every string Asterism sends, and the link-list
//! parser.
//!
//! All formats are taken from ASL3 captures (`conformance/captures/asl3/`,
//! summarised in `reference/asl3/FINDINGS.md`), never from memory. Each
//! builder has a test that compares it with the captured bytes.
//!
//! | String | When (as observed from app_rpt) |
//! |---|---|
//! | `!NEWKEY1!` | First TEXT from each side after ANSWER |
//! | `L <list>` | Sender's other links, `T`/`R` prefix, comma separated; after connect, every 30 s and on change |
//! | `T <me> COMPLETE` | Side that ran a connect or disconnect command, to its links |
//! | `T <me> CONNECTED,<me>,<other>` | Side that ran a connect command (or took a phone-mode client), to its links |
//! | `T <me> REMDISC,<other>` | A link or client went away without our command, to the remaining links |
//! | `!!DISCONNECT!!` | Side that disconnects, to the link it drops, ~400 ms before HANGUP |
//!
//! Every frame is NUL-terminated on the wire (`L ` is `4c 20 00`).

use alloc::string::String;
use alloc::vec::Vec;

/// First TEXT after ANSWER (link pcap frames 11 and 19).
pub const NEWKEY1: &str = "!NEWKEY1!";
/// Sent to a link we drop, before HANGUP (link pcap frames 469 and 695).
pub const DISCONNECT: &str = "!!DISCONNECT!!";

/// Appends the NUL terminator app_rpt puts on every TEXT payload.
pub fn wire(s: &str) -> Vec<u8> {
    let mut v = Vec::with_capacity(s.len() + 1);
    v.extend_from_slice(s.as_bytes());
    v.push(0);
    v
}

/// Concatenates `parts` into one string, allocated once (no `format!`:
/// these run on the audio thread when a leg comes up).
fn concat(parts: &[&str]) -> String {
    let mut s = String::with_capacity(parts.iter().map(|p| p.len()).sum());
    for p in parts {
        s.push_str(p);
    }
    s
}

/// `T <me> COMPLETE` (link pcap frame 13).
pub fn telemetry_complete(me: &str) -> String {
    concat(&["T ", me, " COMPLETE"])
}

/// `T <me> CONNECTED,<me>,<other>` (link pcap frame 15; client pcap 600).
pub fn telemetry_connected(me: &str, other: &str) -> String {
    concat(&["T ", me, " CONNECTED,", me, ",", other])
}

/// `T <me> REMDISC,<other>` (client pcap 2844; srcip pcap 1990).
pub fn telemetry_remdisc(me: &str, other: &str) -> String {
    concat(&["T ", me, " REMDISC,", other])
}

/// Mode letter of a link-list entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkMode {
    /// `T`: transceive.
    Transceive,
    /// `R`: receive only (monitor).
    Monitor,
}

impl LinkMode {
    /// The letter used on the wire.
    pub fn letter(self) -> char {
        match self {
            LinkMode::Transceive => 'T',
            LinkMode::Monitor => 'R',
        }
    }
}

/// `L <list>`: `entries` as mode letter immediately followed by the id,
/// comma separated; an empty list is `"L "` (link pcap frame 14; client
/// pcap 596 `L T1999`, 621 `L TASTTEST-P`).
pub fn link_list<'a>(entries: impl IntoIterator<Item = (LinkMode, &'a str)>) -> String {
    let mut s = String::from("L ");
    for (i, (mode, id)) in entries.into_iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push(mode.letter());
        s.push_str(id);
    }
    s
}

/// Parses a received link list (`L T1999,RASTTEST-P`) into its entries as
/// sent (mode letter plus id). Returns `None` if `text` is not a link list.
/// Unknown mode letters are kept as-is; empty entries are skipped.
pub fn parse_link_list(text: &str) -> Option<Vec<String>> {
    let rest = text.strip_prefix('L')?;
    let rest = match rest.strip_prefix(' ') {
        Some(r) => r,
        None if rest.is_empty() => rest,
        None => return None,
    };
    Some(
        rest.split(',')
            .map(str::trim)
            .filter(|e| !e.is_empty())
            .map(String::from)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    // Captured payloads (tshark TEXT field, NUL removed) from
    // conformance/captures/asl3/*.summary.txt.

    #[test]
    fn newkey_and_disconnect() {
        // link pcap 11: "!NEWKEY1!"; 469: "!!DISCONNECT!!"
        assert_eq!(NEWKEY1, "!NEWKEY1!");
        assert_eq!(DISCONNECT, "!!DISCONNECT!!");
        assert_eq!(wire("L "), b"L \0");
    }

    #[test]
    fn complete() {
        // link pcap 13: "T 1998 COMPLETE"
        assert_eq!(telemetry_complete("1998"), "T 1998 COMPLETE");
    }

    #[test]
    fn connected() {
        // link pcap 15: "T 1998 CONNECTED,1998,1999"
        assert_eq!(
            telemetry_connected("1998", "1999"),
            "T 1998 CONNECTED,1998,1999"
        );
        // client pcap 600: "T 1998 CONNECTED,1998,ASTTEST-P"
        assert_eq!(
            telemetry_connected("1998", "ASTTEST-P"),
            "T 1998 CONNECTED,1998,ASTTEST-P"
        );
    }

    #[test]
    fn remdisc() {
        // client pcap 2844 and srcip pcap 1990
        assert_eq!(
            telemetry_remdisc("1998", "ASTTEST-P"),
            "T 1998 REMDISC,ASTTEST-P"
        );
        assert_eq!(telemetry_remdisc("1998", "1997"), "T 1998 REMDISC,1997");
    }

    #[test]
    fn link_lists() {
        // link pcap 14: "L " (4c 20 00 on the wire)
        assert_eq!(link_list([]), "L ");
        // client pcap 596 and 621; srcip 1454
        assert_eq!(link_list([(LinkMode::Transceive, "1999")]), "L T1999");
        assert_eq!(
            link_list([(LinkMode::Transceive, "ASTTEST-P")]),
            "L TASTTEST-P"
        );
        // link markers: rpt nodes 1999 = R1998 for a monitor link
        assert_eq!(
            link_list([(LinkMode::Transceive, "1999"), (LinkMode::Monitor, "1998")]),
            "L T1999,R1998"
        );
    }

    #[test]
    fn parse_lists() {
        assert_eq!(parse_link_list("L "), Some(vec![]));
        assert_eq!(parse_link_list("L"), Some(vec![]));
        assert_eq!(
            parse_link_list("L T1999,RASTTEST-P"),
            Some(vec!["T1999".into(), "RASTTEST-P".into()])
        );
        assert_eq!(parse_link_list("T 1998 COMPLETE"), None);
        assert_eq!(parse_link_list("LX"), None);
        assert_eq!(parse_link_list("!NEWKEY1!"), None);
    }
}
