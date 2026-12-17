//! Link control for a logged-in admin: the status page's form and
//! `POST /links.json` both run the node's own link commands (`*1`, `*2`,
//! `*3`, `*76`), so the node's rules (`link_allowlist`, maintenance, one
//! link per node) apply exactly as they do to DTMF.

use alloc::string::String;

use asterism_core::node::DtmfCommand;

use crate::form::Form;

/// Fewest digits of a node number, as for DTMF commands.
const NODE_MIN: usize = 4;
/// Most digits of a node number, as for DTMF commands.
const NODE_MAX: usize = 6;

/// Why a link command did nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    /// The node refused it, in its words.
    Refused(String),
    /// The node did not answer in time; the command may still run.
    NoAnswer,
    /// This platform cannot run link commands.
    Unsupported,
}

impl LinkError {
    /// The message for the page or the JSON answer.
    pub fn message(&self) -> &str {
        match self {
            LinkError::Refused(m) => m,
            LinkError::NoAnswer => {
                "the node did not answer in time; check its links before trying again"
            }
            LinkError::Unsupported => "this build cannot control links",
        }
    }

    /// HTTP status of the answer.
    pub fn status(&self) -> u16 {
        match self {
            LinkError::Refused(_) => 409,
            LinkError::NoAnswer => 503,
            LinkError::Unsupported => 404,
        }
    }
}

/// Reads `action` (`monitor`, `transceive`, `disconnect` or
/// `disconnect-all`) and `node` from a form. There is no default action: a
/// request that does not say whether to transmit is refused.
pub fn parse(form: &Form) -> Result<DtmfCommand, &'static str> {
    let action = form.get("action").unwrap_or("");
    if action == "disconnect-all" {
        return Ok(DtmfCommand::DisconnectAll);
    }
    let make = match action {
        "monitor" => DtmfCommand::Monitor,
        "transceive" => DtmfCommand::Transceive,
        "disconnect" => DtmfCommand::Disconnect,
        _ => return Err("action must be monitor, transceive, disconnect or disconnect-all"),
    };
    let node = form.get("node").unwrap_or("").trim();
    if !(NODE_MIN..=NODE_MAX).contains(&node.len()) || !node.bytes().all(|b| b.is_ascii_digit()) {
        return Err("a node number is 4 to 6 digits");
    }
    Ok(make(node.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(body: &str) -> Result<DtmfCommand, &'static str> {
        parse(&Form::parse(body.as_bytes()))
    }

    #[test]
    fn actions_and_node_numbers() {
        assert_eq!(
            p("action=monitor&node=654321"),
            Ok(DtmfCommand::Monitor("654321".into()))
        );
        assert_eq!(
            p("action=transceive&node=+1998+"),
            Ok(DtmfCommand::Transceive("1998".into()))
        );
        assert_eq!(
            p("action=disconnect&node=1998"),
            Ok(DtmfCommand::Disconnect("1998".into()))
        );
        assert_eq!(p("action=disconnect-all"), Ok(DtmfCommand::DisconnectAll));
        for bad in [
            "",
            "node=654321",
            "action=link&node=654321",
            "action=monitor",
            "action=monitor&node=123",
            "action=monitor&node=1234567",
            "action=monitor&node=12a4",
            "action=monitor&node=*31998",
        ] {
            assert!(p(bad).is_err(), "{bad}");
        }
    }
}
