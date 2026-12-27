//! One log line per node event. Never contains secrets or tokens.
//!
//! Same wording as the host platform (`asterism-platform-host`), which the
//! firmware cannot link (it uses std::process and the OS RNG).

use asterism_core::node::{AuthFailure, CallRejectReason};
use asterism_core::Event;

/// The part of a CALLING NAME that is safe to log: for `TOKEN/CALLSIGN`
/// only the callsign.
pub fn loggable_name(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or("")
}

/// One line describing an event.
pub fn describe(e: &Event) -> String {
    match e {
        Event::LegUp {
            leg,
            kind,
            role,
            peer,
            username,
            calling_number,
            calling_name,
        } => format!(
            "leg up {leg} from {peer} kind={kind:?} role={role:?} user={username:?} calling={calling_number:?} name={:?}",
            loggable_name(calling_name)
        ),
        Event::LegDown { leg, reason } => format!("leg down {leg}: {reason}"),
        Event::Dtmf { leg, digit } => format!("dtmf {leg} {digit}"),
        Event::Text { leg, text } => format!("text {leg} {text:?}"),
        Event::Keyed { leg, keyed } => {
            format!("{} {leg}", if *keyed { "keyed" } else { "unkeyed" })
        }
        Event::AuthExternal {
            from,
            username,
            calling_name,
            ..
        } => format!(
            "external auth check from {from} user={username:?} callsign={:?}",
            // Without a '/', all of it is the token.
            calling_name.split_once('/').map_or("", |(_, callsign)| callsign)
        ),
        Event::AuthRejected {
            from,
            username,
            reason,
        } => {
            let why = match reason {
                AuthFailure::Denied => "denied",
                AuthFailure::BadPassword => "bad password or unknown user",
                AuthFailure::Timeout => "timeout",
            };
            format!("auth rejected from {from} user={username:?}: {why}")
        }
        Event::CallRejected { from, reason } => {
            let why = match reason {
                CallRejectReason::LegLimit => "bridge full",
                CallRejectReason::Codec => "no ulaw",
                CallRejectReason::Maintenance => "maintenance",
            };
            format!("call rejected from {from}: {why}")
        }
        Event::AuthPending {
            from,
            username,
            calling_number,
            ..
        } => format!("auth pending from {from} user={username:?} calling={calling_number:?} (node lookup)"),
        Event::LinkConnecting {
            leg,
            node,
            peer,
            role,
        } => format!("link {leg} to node {node} at {peer} role={role:?}: connecting"),
        Event::StartupLinkFailed {
            node,
            reason,
            retry_ms,
        } => format!(
            "startup link to node {node}: {reason}; trying again in {} s",
            retry_ms / 1000
        ),
        Event::DtmfCommand {
            leg,
            digits,
            result,
        } => match result {
            Ok(m) => format!("command {digits} from {leg}: {m}"),
            Err(e) => format!("command {digits} from {leg} refused: {e}"),
        },
        Event::Status { leg, text } => format!("status for {leg}: {text}"),
        // Events added to the core later are logged without their fields,
        // which could hold a credential.
        _ => "event (not described by this firmware)".into(),
    }
}
