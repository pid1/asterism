//! The `--control` interface: one command per line on stdin, one reply per
//! line on stdout. Meant for tests and the conformance harness, not for
//! operators (it has no authentication; it only reads the process's own
//! stdin).
//!
//! | Command | Reply |
//! |---|---|
//! | `connect <node> [transceive\|monitor]` | `ok *3<node> connecting ...` or `error *3<node> <why>` (when the lookup answers) |
//! | `disconnect <node>` | `ok *1<node> ...` or `error ...` |
//! | `disconnect-all` | `ok *76 ...` |
//! | `status` | `status {json}` (see [`status_json`]) |
//! | `quit` | `ok quit`, then the host stops |
//! | `advance <ms>` | With `--sim-clock` only: moves the clock on by `<ms>` (a multiple of 20), ticking every 20 ms; `ok advance <now_ms>` |
//! | `talk <ms>` | A test leg sends a 1 kHz tone into the bridge for `<ms>` ([`crate::radio::Talker`]); `ok talk <leg>` |
//! | `radio status` | `radio {json}` (see [`crate::radio::status_json`]) |
//! | `radio rx-file <path>` | Queues receive audio from a raw 16-bit little-endian 8 kHz file; `ok rx-file <samples>` |
//! | `radio rx-tone <hz>[+<hz>] <ms> <dBFS>` | Queues a tone, or two summed (DTMF); `ok rx-tone <samples>` |
//! | `radio dump-tx <path>` | Writes the transmitted audio and `<path>.json` (see [`crate::radio::SimPort::dump_tx`]); `ok dump-tx <frames>` |
//! | `radio clear-tx` | Forgets the transmitted audio recorded so far |
//!
//! Link commands run through the same path as DTMF commands
//! (`Node::run_command`), as if from leg 0. Every node event is also
//! printed as `event <text>`, and every radio event as `event radio ...`.
//! Paths are read and written by the host process: the interface is its
//! own stdin, for tests only.

use asterism_core::node::StatusSnapshot;
use asterism_core::{DtmfCommand, LegKind, LegRole};

/// A parsed control line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlCommand {
    /// Run a node command.
    Run(DtmfCommand),
    /// Print the status snapshot.
    Status,
    /// Stop the host.
    Quit,
    /// Move the simulated clock on (`--sim-clock`).
    Advance(u64),
    /// The test leg talks for this many ms.
    Talk(u64),
    /// A `radio` command.
    Radio(RadioCommand),
}

/// `radio ...` commands for the simulated port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RadioCommand {
    /// `radio status`.
    Status,
    /// `radio rx-file <path>`.
    RxFile(std::path::PathBuf),
    /// `radio rx-tone <hz>[+<hz>] <ms> <dBFS>`.
    RxTone {
        /// One or two frequencies.
        freqs: Vec<u32>,
        /// Duration.
        ms: u32,
        /// Level of each tone.
        dbfs: i32,
    },
    /// `radio dump-tx <path>`.
    DumpTx(std::path::PathBuf),
    /// `radio clear-tx`.
    ClearTx,
}

fn number<T: std::str::FromStr>(v: Option<&str>, what: &str) -> Result<T, String> {
    let v = v.ok_or_else(|| format!("missing {what}"))?;
    v.parse()
        .map_err(|_| format!("{v:?} is not a valid {what}"))
}

/// The rest of the line as a path (words joined by one space).
fn rest_path(w: &mut std::str::SplitWhitespace<'_>) -> Result<std::path::PathBuf, String> {
    let p: Vec<&str> = w.collect();
    if p.is_empty() {
        return Err("missing path".into());
    }
    Ok(p.join(" ").into())
}

fn parse_radio(w: &mut std::str::SplitWhitespace<'_>) -> Result<RadioCommand, String> {
    Ok(match w.next() {
        Some("status") => RadioCommand::Status,
        Some("rx-file") => RadioCommand::RxFile(rest_path(w)?),
        Some("dump-tx") => RadioCommand::DumpTx(rest_path(w)?),
        Some("clear-tx") => RadioCommand::ClearTx,
        Some("rx-tone") => {
            let f = w.next().ok_or("missing frequency")?;
            let freqs = f
                .split('+')
                .map(|x| number::<u32>(Some(x), "frequency"))
                .collect::<Result<Vec<_>, _>>()?;
            RadioCommand::RxTone {
                freqs,
                ms: number(w.next(), "duration")?,
                dbfs: number(w.next(), "level")?,
            }
        }
        Some(other) => return Err(format!("unknown radio command {other:?}")),
        None => return Err("missing radio command".into()),
    })
}

/// Parses one line. Blank lines are `Ok(None)`.
pub fn parse(line: &str) -> Result<Option<ControlCommand>, String> {
    let mut w = line.split_whitespace();
    let Some(cmd) = w.next() else {
        return Ok(None);
    };
    let node = |n: Option<&str>| -> Result<String, String> {
        match n {
            Some(n) if asterism_core::lookup::is_node_number(n) => Ok(n.to_string()),
            Some(n) => Err(format!("{n:?} is not a node number")),
            None => Err("missing node number".into()),
        }
    };
    let c = match cmd {
        "connect" => {
            let n = node(w.next())?;
            match w.next().unwrap_or("transceive") {
                "transceive" | "t" => ControlCommand::Run(DtmfCommand::Transceive(n)),
                "monitor" | "m" | "r" => ControlCommand::Run(DtmfCommand::Monitor(n)),
                other => return Err(format!("unknown mode {other:?}")),
            }
        }
        "disconnect" => ControlCommand::Run(DtmfCommand::Disconnect(node(w.next())?)),
        "disconnect-all" => ControlCommand::Run(DtmfCommand::DisconnectAll),
        "status" => ControlCommand::Status,
        "quit" | "exit" => ControlCommand::Quit,
        "advance" => {
            let ms: u64 = number(w.next(), "duration")?;
            if ms % 20 != 0 || ms > 86_400_000 {
                return Err("advance takes a multiple of 20 ms, at most a day".into());
            }
            ControlCommand::Advance(ms)
        }
        "talk" => ControlCommand::Talk(number(w.next(), "duration")?),
        "radio" => ControlCommand::Radio(parse_radio(&mut w)?),
        other => return Err(format!("unknown command {other:?}")),
    };
    if let Some(extra) = w.next() {
        return Err(format!("unexpected {extra:?}"));
    }
    Ok(Some(c))
}

/// `s` as a JSON string literal.
pub(crate) fn json_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// The snapshot as one line of JSON:
/// `{"node":"1997","legs":[{"leg":123,"id":"1998","kind":"node","role":"T",
/// "send":true,"receive":true,"outbound":true,"peer":"127.0.0.1:4569",
/// "rx_keyed":false,"tx_keyed":false,"may_command":false,
/// "remote_links":["T1999"],"jitter":{"received":0,"late":0,"lost":0,
/// "concealed":0,"depth":0,"target_ms":60,"dropped":0}}],
/// "connecting":[{"leg":5,"node":"1999"}],"calls":1}`.
pub fn status_json(s: &StatusSnapshot) -> String {
    let legs: Vec<String> = s
        .legs
        .iter()
        .map(|l| {
            let kind = match l.kind {
                Some(LegKind::Node) => "node",
                Some(LegKind::Client) => "client",
                None => "local",
            };
            let role = match l.role {
                LegRole::Transceive => "T",
                LegRole::MonitorOnly => "R",
            };
            let links: Vec<String> = l.remote_links.iter().map(|r| json_str(r)).collect();
            let j = &l.jitter;
            format!(
                "{{\"leg\":{},\"id\":{},\"kind\":\"{kind}\",\"role\":\"{role}\",\"send\":{},\"receive\":{},\"outbound\":{},\"peer\":{},\"rx_keyed\":{},\"tx_keyed\":{},\"may_command\":{},\"remote_links\":[{}],\"jitter\":{{\"received\":{},\"late\":{},\"lost\":{},\"concealed\":{},\"depth\":{},\"target_ms\":{},\"dropped\":{}}}}}",
                l.leg.0,
                json_str(&l.id),
                l.mode.send,
                l.mode.receive,
                l.outbound,
                l.peer.map_or("null".into(), |p| json_str(&p.to_string())),
                l.rx_keyed,
                l.tx_keyed,
                l.may_command,
                links.join(","),
                j.received,
                j.late,
                j.lost,
                j.concealed,
                j.depth,
                j.target_ms,
                j.dropped
            )
        })
        .collect();
    let connecting: Vec<String> = s
        .connecting
        .iter()
        .map(|(l, n)| format!("{{\"leg\":{},\"node\":{}}}", l.0, json_str(n)))
        .collect();
    format!(
        "{{\"node\":{},\"legs\":[{}],\"connecting\":[{}],\"calls\":{}}}",
        json_str(&s.node_number),
        legs.join(","),
        connecting.join(","),
        s.calls
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_commands() {
        assert_eq!(
            parse("connect 1998 transceive").unwrap(),
            Some(ControlCommand::Run(DtmfCommand::Transceive("1998".into())))
        );
        assert_eq!(
            parse("connect 1998").unwrap(),
            Some(ControlCommand::Run(DtmfCommand::Transceive("1998".into())))
        );
        assert_eq!(
            parse(" connect 1998 monitor ").unwrap(),
            Some(ControlCommand::Run(DtmfCommand::Monitor("1998".into())))
        );
        assert_eq!(
            parse("disconnect 1998").unwrap(),
            Some(ControlCommand::Run(DtmfCommand::Disconnect("1998".into())))
        );
        assert_eq!(parse("status").unwrap(), Some(ControlCommand::Status));
        assert_eq!(parse("").unwrap(), None);
        assert!(parse("connect").is_err());
        assert!(parse("connect 19x8").is_err());
        assert!(parse("connect 1998 loud").is_err());
        assert!(parse("status now").is_err());
        assert!(parse("bogus").is_err());
        assert_eq!(
            parse("advance 1000").unwrap(),
            Some(ControlCommand::Advance(1000))
        );
        assert!(parse("advance 1001").is_err());
        assert!(parse("advance").is_err());
        assert_eq!(parse("talk 200").unwrap(), Some(ControlCommand::Talk(200)));
        assert_eq!(
            parse("radio rx-tone 697+1209 100 -10").unwrap(),
            Some(ControlCommand::Radio(RadioCommand::RxTone {
                freqs: vec![697, 1209],
                ms: 100,
                dbfs: -10
            }))
        );
        assert_eq!(
            parse("radio rx-file /tmp/x.raw").unwrap(),
            Some(ControlCommand::Radio(RadioCommand::RxFile(
                "/tmp/x.raw".into()
            )))
        );
        assert_eq!(
            parse("radio status").unwrap(),
            Some(ControlCommand::Radio(RadioCommand::Status))
        );
        assert!(parse("radio").is_err());
        assert!(parse("radio rx-tone x 100 -10").is_err());
        assert!(parse("radio status now").is_err());
    }

    #[test]
    fn json_escapes() {
        assert_eq!(json_str("a\"b\\c\n"), "\"a\\\"b\\\\c\\u000a\"");
    }
}
