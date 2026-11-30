//! A minimal DNS client message codec (RFC 1035) for the node's TXT record,
//! for platforms whose resolver cannot ask for TXT (lwIP on ESP-IDF only
//! does A/AAAA). No I/O: the platform sends [`encode_txt_query`]'s bytes to
//! its resolver over UDP and hands the reply to [`parse_txt_response`] (or
//! [`node_from_response`]).
//!
//! The parser takes any bytes without panicking: every read is bounds
//! checked, compression pointers are followed at most [`MAX_POINTERS`]
//! times, and names longer than 255 bytes are refused.

use alloc::string::String;
use alloc::vec::Vec;

use crate::{parse_txt, record_name, NodeRecord, RecordError};

/// RR type TXT.
pub const TYPE_TXT: u16 = 16;
/// RR type CNAME.
pub const TYPE_CNAME: u16 = 5;
/// Class IN.
pub const CLASS_IN: u16 = 1;
/// Largest reply a plain UDP query gets (no EDNS).
pub const MAX_UDP_MESSAGE: usize = 512;
/// Compression pointers followed per name before the message is refused.
pub const MAX_POINTERS: usize = 16;
/// Longest name in wire form (RFC 1035 section 2.3.4).
const MAX_NAME_WIRE: usize = 255;
const HEADER_LEN: usize = 12;

/// Why a reply was not usable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireError {
    /// The message is cut short or malformed.
    Malformed,
    /// Not a reply to our query (ID, QR bit, opcode or question differ).
    NotOurReply,
    /// The server set TC: the answer did not fit (we do not retry on TCP).
    Truncated,
    /// NXDOMAIN: the name does not exist.
    NameError,
    /// Any other RCODE (SERVFAIL, REFUSED, ...).
    ServerError(u8),
}

impl core::fmt::Display for WireError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            WireError::Malformed => f.write_str("malformed DNS reply"),
            WireError::NotOurReply => f.write_str("DNS reply does not match the query"),
            WireError::Truncated => f.write_str("DNS reply truncated (TC)"),
            WireError::NameError => f.write_str("no such name (NXDOMAIN)"),
            WireError::ServerError(r) => write!(f, "DNS server error (RCODE {r})"),
        }
    }
}

/// One TXT record of the reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxtRecord {
    /// Its character-strings (lossy UTF-8).
    pub strings: Vec<String>,
    /// TTL in seconds.
    pub ttl: u32,
}

/// Encodes a recursive (RD) query for `name`'s TXT record, class IN, with
/// message ID `id`. `None` if `name` is not a valid domain name (empty
/// label, label over 63 bytes, name over 253 characters, or a byte outside
/// letters, digits, `-` and `_`).
pub fn encode_txt_query(id: u16, name: &str) -> Option<Vec<u8>> {
    let name = name.strip_suffix('.').unwrap_or(name);
    if name.is_empty() || name.len() > 253 {
        return None;
    }
    let mut m = Vec::with_capacity(HEADER_LEN + name.len() + 6);
    m.extend_from_slice(&id.to_be_bytes());
    m.extend_from_slice(&[0x01, 0x00]); // QR=0, opcode QUERY, RD=1
    m.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]); // QD=1, AN=NS=AR=0
    for label in name.split('.') {
        let ok = (1..=63).contains(&label.len())
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !ok {
            return None;
        }
        m.push(label.len() as u8);
        m.extend_from_slice(label.as_bytes());
    }
    m.push(0);
    m.extend_from_slice(&TYPE_TXT.to_be_bytes());
    m.extend_from_slice(&CLASS_IN.to_be_bytes());
    Some(m)
}

fn u16_at(m: &[u8], i: usize) -> Result<u16, WireError> {
    match m.get(i..i + 2) {
        Some(b) => Ok(u16::from_be_bytes([b[0], b[1]])),
        None => Err(WireError::Malformed),
    }
}

fn u32_at(m: &[u8], i: usize) -> Result<u32, WireError> {
    match m.get(i..i + 4) {
        Some(b) => Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]])),
        None => Err(WireError::Malformed),
    }
}

/// Reads a (possibly compressed) name at `pos`: its lower-case dotted form
/// (no trailing dot) and the offset just after it in the message.
fn read_name(m: &[u8], pos: usize) -> Result<(String, usize), WireError> {
    let mut out = String::new();
    let mut wire_len = 0usize;
    let mut i = pos;
    let mut end: Option<usize> = None;
    let mut jumps = 0usize;
    loop {
        let len = *m.get(i).ok_or(WireError::Malformed)?;
        match len & 0xc0 {
            0x00 => {
                if len == 0 {
                    return Ok((out, end.unwrap_or(i + 1)));
                }
                let label = m
                    .get(i + 1..i + 1 + usize::from(len))
                    .ok_or(WireError::Malformed)?;
                wire_len += 1 + label.len();
                if wire_len + 1 > MAX_NAME_WIRE {
                    return Err(WireError::Malformed);
                }
                if !out.is_empty() {
                    out.push('.');
                }
                for &b in label {
                    out.push(char::from(b.to_ascii_lowercase()));
                }
                i += 1 + usize::from(len);
            }
            0xc0 => {
                let lo = *m.get(i + 1).ok_or(WireError::Malformed)?;
                jumps += 1;
                if jumps > MAX_POINTERS {
                    return Err(WireError::Malformed);
                }
                if end.is_none() {
                    end = Some(i + 2);
                }
                i = usize::from(len & 0x3f) << 8 | usize::from(lo);
            }
            // 0x40 and 0x80 label types are obsolete or reserved.
            _ => return Err(WireError::Malformed),
        }
    }
}

fn same_name(a: &str, b: &str) -> bool {
    a.trim_end_matches('.')
        .eq_ignore_ascii_case(b.trim_end_matches('.'))
}

/// Parses the reply to `encode_txt_query(id, name)`: the TXT records for
/// `name` (following CNAMEs in the answer section). An empty list is
/// NOERROR with no data. NXDOMAIN is [`WireError::NameError`].
pub fn parse_txt_response(id: u16, name: &str, m: &[u8]) -> Result<Vec<TxtRecord>, WireError> {
    if m.len() < HEADER_LEN {
        return Err(WireError::Malformed);
    }
    let flags = u16_at(m, 2)?;
    let (qr, opcode, tc, rcode) = (
        flags & 0x8000 != 0,
        (flags >> 11) & 0xf,
        flags & 0x0200 != 0,
        (flags & 0xf) as u8,
    );
    if u16_at(m, 0)? != id || !qr || opcode != 0 {
        return Err(WireError::NotOurReply);
    }
    if tc {
        return Err(WireError::Truncated);
    }
    let qd = u16_at(m, 4)?;
    let an = u16_at(m, 6)?;
    if qd != 1 {
        return Err(WireError::NotOurReply);
    }
    let (qname, mut i) = read_name(m, HEADER_LEN)?;
    let (qtype, qclass) = (u16_at(m, i)?, u16_at(m, i + 2)?);
    i += 4;
    if !same_name(&qname, name) || qtype != TYPE_TXT || qclass != CLASS_IN {
        return Err(WireError::NotOurReply);
    }
    match rcode {
        0 => {}
        3 => return Err(WireError::NameError),
        r => return Err(WireError::ServerError(r)),
    }
    let mut target: String = qname;
    let mut out = Vec::new();
    for _ in 0..an {
        let (owner, j) = read_name(m, i)?;
        let rtype = u16_at(m, j)?;
        let class = u16_at(m, j + 2)?;
        let ttl = u32_at(m, j + 4)?;
        let rdlen = usize::from(u16_at(m, j + 8)?);
        let rdata_at = j + 10;
        let rdata = m
            .get(rdata_at..rdata_at + rdlen)
            .ok_or(WireError::Malformed)?;
        i = rdata_at + rdlen;
        if class != CLASS_IN || !same_name(&owner, &target) {
            continue;
        }
        match rtype {
            TYPE_CNAME => {
                let (alias, _) = read_name(m, rdata_at)?;
                target = alias;
            }
            TYPE_TXT => {
                let mut strings = Vec::new();
                let mut k = 0;
                while k < rdata.len() {
                    let n = usize::from(rdata[k]);
                    let s = rdata.get(k + 1..k + 1 + n).ok_or(WireError::Malformed)?;
                    strings.push(String::from_utf8_lossy(s).into_owned());
                    k += 1 + n;
                }
                // RFC 2181: a TTL with the top bit set is treated as zero.
                let ttl = if ttl & 0x8000_0000 != 0 { 0 } else { ttl };
                out.push(TxtRecord { strings, ttl });
            }
            _ => {}
        }
    }
    Ok(out)
}

/// The node's address from a reply to `encode_txt_query(id,
/// record_name(node, domain))`, with the record's TTL. No such name, or no
/// TXT record, is [`RecordError::NoRecord`]; a reply that is not usable is
/// [`RecordError::QueryFailed`]. With several TXT records the first that
/// parses wins.
pub fn node_from_response(
    node: &str,
    domain: &str,
    id: u16,
    m: &[u8],
) -> Result<(NodeRecord, u32), RecordError> {
    let name = record_name(node, domain).ok_or(RecordError::NoRecord)?;
    let records = match parse_txt_response(id, &name, m) {
        Ok(r) => r,
        Err(WireError::NameError) => return Err(RecordError::NoRecord),
        Err(_) => return Err(RecordError::QueryFailed),
    };
    let mut first_err = RecordError::NoRecord;
    for (n, r) in records.iter().enumerate() {
        match parse_txt(node, r.strings.iter().map(String::as_str)) {
            Ok(rec) => return Ok((rec, r.ttl)),
            Err(e) if n == 0 => first_err = e,
            Err(_) => {}
        }
    }
    Err(first_err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DOMAIN;
    use alloc::vec;

    const NAME: &str = "123456.nodes.allstarlink.org";

    /// A reply as a resolver sends it: our question, then answers whose
    /// owner is a compression pointer to the question name (offset 12).
    fn reply(id: u16, rcode: u8, answers: &[(u16, u32, Vec<u8>)]) -> Vec<u8> {
        let q = encode_txt_query(id, NAME).unwrap();
        let mut m = q.clone();
        m[2] = 0x81; // QR, RD
        m[3] = 0x80 | rcode; // RA
        m[6..8].copy_from_slice(&(answers.len() as u16).to_be_bytes());
        for (rtype, ttl, rdata) in answers {
            m.extend_from_slice(&[0xc0, 12]);
            m.extend_from_slice(&rtype.to_be_bytes());
            m.extend_from_slice(&CLASS_IN.to_be_bytes());
            m.extend_from_slice(&ttl.to_be_bytes());
            m.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
            m.extend_from_slice(rdata);
        }
        m
    }

    fn txt(strings: &[&str]) -> Vec<u8> {
        let mut r = Vec::new();
        for s in strings {
            r.push(s.len() as u8);
            r.extend_from_slice(s.as_bytes());
        }
        r
    }

    #[test]
    fn query_bytes() {
        let q = encode_txt_query(0xbeef, "1.nodes.example.").unwrap();
        assert_eq!(
            q,
            [
                0xbe, 0xef, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0, // header
                1, b'1', 5, b'n', b'o', b'd', b'e', b's', 7, b'e', b'x', b'a', b'm', b'p', b'l',
                b'e', 0, // name
                0, 16, 0, 1, // TXT IN
            ]
        );
        assert_eq!(encode_txt_query(1, ""), None);
        assert_eq!(encode_txt_query(1, "a..b"), None);
        assert_eq!(encode_txt_query(1, "a b.c"), None);
        let long = "a".repeat(64);
        assert_eq!(encode_txt_query(1, &long), None);
        assert!(encode_txt_query(1, &"a".repeat(63)).is_some());
    }

    #[test]
    fn observed_record_over_the_wire() {
        let m = reply(
            7,
            0,
            &[(
                TYPE_TXT,
                300,
                txt(&["NN=123456", "IP=203.0.113.7", "PT=4569"]),
            )],
        );
        let r = parse_txt_response(7, NAME, &m).unwrap();
        assert_eq!(r[0].strings, vec!["NN=123456", "IP=203.0.113.7", "PT=4569"]);
        let (rec, ttl) = node_from_response("123456", DOMAIN, 7, &m).unwrap();
        assert_eq!(rec.addr, "203.0.113.7:4569".parse().unwrap());
        assert_eq!(ttl, 300);
        // Case-insensitive question match.
        assert!(parse_txt_response(7, "123456.NODES.allstarlink.org.", &m).is_ok());
    }

    #[test]
    fn no_data_nxdomain_and_errors() {
        // NOERROR, no answers: no such node.
        let m = reply(7, 0, &[]);
        assert_eq!(parse_txt_response(7, NAME, &m), Ok(vec![]));
        assert_eq!(
            node_from_response("123456", DOMAIN, 7, &m),
            Err(RecordError::NoRecord)
        );
        let m = reply(7, 3, &[]);
        assert_eq!(parse_txt_response(7, NAME, &m), Err(WireError::NameError));
        assert_eq!(
            node_from_response("123456", DOMAIN, 7, &m),
            Err(RecordError::NoRecord)
        );
        let m = reply(7, 2, &[]);
        assert_eq!(
            parse_txt_response(7, NAME, &m),
            Err(WireError::ServerError(2))
        );
        assert_eq!(
            node_from_response("123456", DOMAIN, 7, &m),
            Err(RecordError::QueryFailed)
        );
        // Wrong ID, a query rather than a reply, another question, TC.
        assert_eq!(parse_txt_response(8, NAME, &m), Err(WireError::NotOurReply));
        let q = encode_txt_query(7, NAME).unwrap();
        assert_eq!(parse_txt_response(7, NAME, &q), Err(WireError::NotOurReply));
        let m = reply(7, 0, &[]);
        assert_eq!(
            parse_txt_response(7, "654321.nodes.allstarlink.org", &m),
            Err(WireError::NotOurReply)
        );
        let mut tc = m.clone();
        tc[2] |= 0x02;
        assert_eq!(parse_txt_response(7, NAME, &tc), Err(WireError::Truncated));
        // An A record only is no TXT data.
        let m = reply(7, 0, &[(1, 300, vec![203, 0, 113, 7])]);
        assert_eq!(parse_txt_response(7, NAME, &m), Ok(vec![]));
    }

    #[test]
    fn cname_and_several_records() {
        // CNAME to a name written out in full, then that name's TXT.
        let mut m = reply(9, 0, &[]);
        let alias_at = m.len() + 12; // after the CNAME RR header
        let alias = [
            4u8, b'h', b'o', b's', b't', 7, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 0,
        ];
        m[6..8].copy_from_slice(&2u16.to_be_bytes());
        m.extend_from_slice(&[0xc0, 12, 0, 5, 0, 1, 0, 0, 0, 60, 0, alias.len() as u8]);
        assert_eq!(alias_at, m.len());
        m.extend_from_slice(&alias);
        let t = txt(&["IP=192.0.2.1", "PT=4570"]);
        m.extend_from_slice(&[
            0xc0,
            alias_at as u8,
            0,
            16,
            0,
            1,
            0,
            0,
            0,
            120,
            0,
            t.len() as u8,
        ]);
        m.extend_from_slice(&t);
        let (rec, ttl) = node_from_response("123456", DOMAIN, 9, &m).unwrap();
        assert_eq!(rec.addr, "192.0.2.1:4570".parse().unwrap());
        assert_eq!(ttl, 120);

        // Two TXT records: the first that parses wins; the top-bit TTL is 0.
        let m = reply(
            9,
            0,
            &[
                (TYPE_TXT, 300, txt(&["v=other"])),
                (TYPE_TXT, 0x8000_0001, txt(&["IP=192.0.2.2"])),
            ],
        );
        let (rec, ttl) = node_from_response("123456", DOMAIN, 9, &m).unwrap();
        assert_eq!(rec.addr, "192.0.2.2:4569".parse().unwrap());
        assert_eq!(ttl, 0);
        // A record for another node is refused.
        let m = reply(9, 0, &[(TYPE_TXT, 300, txt(&["NN=1", "IP=192.0.2.2"]))]);
        assert_eq!(
            node_from_response("123456", DOMAIN, 9, &m),
            Err(RecordError::WrongNode("1".into()))
        );
    }

    #[test]
    fn hostile_messages_do_not_panic() {
        let good = reply(
            7,
            0,
            &[(TYPE_TXT, 300, txt(&["NN=123456", "IP=203.0.113.7"]))],
        );
        // Every truncation.
        for n in 0..good.len() {
            assert!(parse_txt_response(7, NAME, &good[..n]).is_err(), "len {n}");
        }
        // A pointer loop in the answer's owner name.
        let mut looped = reply(7, 0, &[(TYPE_TXT, 300, txt(&["IP=192.0.2.1"]))]);
        let owner = encode_txt_query(7, NAME).unwrap().len();
        looped[owner..owner + 2].copy_from_slice(&[0xc0, owner as u8]);
        assert_eq!(
            parse_txt_response(7, NAME, &looped),
            Err(WireError::Malformed)
        );
        // A character-string running past its RDATA.
        let mut over = reply(7, 0, &[(TYPE_TXT, 300, vec![5, b'a'])]);
        over.extend_from_slice(b"bcdef"); // bytes after RDATA are not RDATA
        assert_eq!(
            parse_txt_response(7, NAME, &over),
            Err(WireError::Malformed)
        );
        // Pseudo-random bytes and mutations of a good reply (xorshift).
        let mut x: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for _ in 0..20_000 {
            let mut m = good.clone();
            for _ in 0..(next() % 4 + 1) {
                let i = (next() as usize) % m.len();
                m[i] = next() as u8;
            }
            let _ = parse_txt_response(7, NAME, &m);
            let len = (next() % 80) as usize;
            let junk: Vec<u8> = (0..len).map(|_| next() as u8).collect();
            let _ = parse_txt_response(
                u16::from_be_bytes([
                    junk.first().copied().unwrap_or(0),
                    junk.get(1).copied().unwrap_or(0),
                ]),
                NAME,
                &junk,
            );
        }
    }
}
