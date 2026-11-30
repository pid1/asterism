//! A pcap of every datagram the host sends and receives (`--pcap`), with
//! synthetic IPv4/UDP headers (LINKTYPE_RAW). Wireshark and tshark dissect
//! IAX2 on UDP 4569 automatically; for other ports use
//! `tshark -d udp.port==4570,iax2`.

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const LINKTYPE_RAW: u32 = 101;

/// An open pcap file.
#[derive(Debug)]
pub struct PcapWriter {
    out: BufWriter<File>,
}

fn v4(ip: IpAddr) -> Ipv4Addr {
    match ip {
        IpAddr::V4(a) => a,
        IpAddr::V6(a) => a.to_ipv4_mapped().unwrap_or(Ipv4Addr::UNSPECIFIED),
    }
}

impl PcapWriter {
    /// Creates (truncates) `path` and writes the pcap header.
    pub fn create(path: &Path) -> io::Result<Self> {
        let mut out = BufWriter::new(File::create(path)?);
        out.write_all(&0xa1b2_c3d4u32.to_le_bytes())?;
        out.write_all(&2u16.to_le_bytes())?;
        out.write_all(&4u16.to_le_bytes())?;
        out.write_all(&0i32.to_le_bytes())?;
        out.write_all(&0u32.to_le_bytes())?;
        out.write_all(&65_535u32.to_le_bytes())?;
        out.write_all(&LINKTYPE_RAW.to_le_bytes())?;
        out.flush()?;
        Ok(PcapWriter { out })
    }

    /// Records one UDP datagram from `src` to `dst`.
    pub fn record(&mut self, src: SocketAddr, dst: SocketAddr, payload: &[u8]) -> io::Result<()> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let udp_len = 8 + payload.len();
        let ip_len = 20 + udp_len;
        let Ok(ip_len16) = u16::try_from(ip_len) else {
            return Ok(());
        };
        let mut ip = [0u8; 20];
        ip[0] = 0x45;
        ip[2..4].copy_from_slice(&ip_len16.to_be_bytes());
        ip[8] = 64;
        ip[9] = 17;
        ip[12..16].copy_from_slice(&v4(src.ip()).octets());
        ip[16..20].copy_from_slice(&v4(dst.ip()).octets());
        let mut sum: u32 = ip
            .chunks(2)
            .map(|c| u32::from(u16::from_be_bytes([c[0], c[1]])))
            .sum();
        while sum > 0xffff {
            sum = (sum & 0xffff) + (sum >> 16);
        }
        ip[10..12].copy_from_slice(&(!(sum as u16)).to_be_bytes());
        let mut udp = [0u8; 8];
        udp[0..2].copy_from_slice(&src.port().to_be_bytes());
        udp[2..4].copy_from_slice(&dst.port().to_be_bytes());
        udp[4..6].copy_from_slice(&(udp_len as u16).to_be_bytes());
        let len = ip_len as u32;
        self.out.write_all(&(now.as_secs() as u32).to_le_bytes())?;
        self.out.write_all(&now.subsec_micros().to_le_bytes())?;
        self.out.write_all(&len.to_le_bytes())?;
        self.out.write_all(&len.to_le_bytes())?;
        self.out.write_all(&ip)?;
        self.out.write_all(&udp)?;
        self.out.write_all(payload)?;
        Ok(())
    }

    /// Flushes buffered packets.
    pub fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_header_and_packet() {
        let dir = std::env::temp_dir().join(format!("asterism-pcap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.pcap");
        let mut w = PcapWriter::create(&p).unwrap();
        w.record(
            "127.0.0.1:4570".parse().unwrap(),
            "127.0.0.1:4569".parse().unwrap(),
            b"abc",
        )
        .unwrap();
        w.flush().unwrap();
        let b = std::fs::read(&p).unwrap();
        assert_eq!(&b[..4], &0xa1b2_c3d4u32.to_le_bytes());
        assert_eq!(b.len(), 24 + 16 + 20 + 8 + 3);
        assert_eq!(&b[24 + 16 + 20 + 8..], b"abc");
        std::fs::remove_dir_all(&dir).ok();
    }
}
