//! # asterism-plugin-auth-asl-public
//!
//! An [`Auth`] plugin for AllStarLink web-transceiver style logins, modelled
//! on the `[allstar-public]` user in the iax.conf the ASL3 packages install
//! (see reference/asl3/FINDINGS.md): the caller uses USERNAME
//! `allstar-public`, CALLED NUMBER `s`, puts the target node number in
//! CALLING NUMBER and `TOKEN/CALLSIGN` in CALLING NAME (an older app may send
//! `TOKEN` alone), and answers an MD5 challenge with the fixed secret
//! `allstar`.
//!
//! MD5 alone proves nothing (the secret is public), so the decision asks the
//! node for a second, external check (`then_external`). The platform then
//! asks ASL's validation service about the token (HTTPS; platform work) and
//! applies [`check_validate_response`] to the reply before calling
//! `Node::resolve_auth`.
//!
//! Pure functions only: no I/O, no clock, `no_std` + alloc.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

use alloc::string::String;

use asterism_core::node::{CAUSE_NO_AUTHORITY, Q850_NOT_SUBSCRIBED};
use asterism_core::{Auth, AuthDecision, InboundCall, LegKind, LegRole, Secret};

/// USERNAME this plugin handles.
pub const USERNAME: &str = "allstar-public";
/// CALLED NUMBER these logins use.
pub const CALLED_NUMBER: &str = "s";
/// The fixed, public MD5 secret of `[allstar-public]`.
pub const SECRET: &str = "allstar";
/// Prefix of a positive validation reply.
pub const OK_PREFIX: &str = "OHYES";
/// ASL's validation endpoint (the platform appends `?t=<token>&u=<callsign>`).
pub const VALIDATE_URL: &str = "https://api.allstarlink.org/v1/appauth/validate";

/// `allstar-public` logins for one node.
#[derive(Debug, Clone)]
pub struct AslPublicAuth {
    node_number: String,
}

impl AslPublicAuth {
    /// Accepts logins whose CALLING NUMBER is `node_number`.
    pub fn new(node_number: impl Into<String>) -> Self {
        AslPublicAuth {
            node_number: node_number.into(),
        }
    }
}

impl Auth for AslPublicAuth {
    fn handles(&self, call: &InboundCall<'_>) -> bool {
        call.username == USERNAME
    }

    fn decide(&self, call: &InboundCall<'_>) -> AuthDecision {
        let well_formed = call.username == USERNAME
            && call.called_number == CALLED_NUMBER
            && call.calling_number == self.node_number
            && split_calling_name(call.calling_name).is_some();
        if !well_formed {
            return AuthDecision::Reject {
                cause: CAUSE_NO_AUTHORITY,
                code: Q850_NOT_SUBSCRIBED,
            };
        }
        AuthDecision::Md5 {
            secret: Secret::new(SECRET.as_bytes()),
            role: LegRole::Transceive,
            kind: LegKind::Client,
            then_external: true,
        }
    }
}

/// Splits CALLING NAME `TOKEN/CALLSIGN` at the first '/' into
/// `(token, callsign)`. The callsign may be empty or left out, as older
/// web-transceiver apps do: the service then says whose token it is (ASL002,
/// RV2). The token may not be empty.
pub fn split_calling_name(name: &str) -> Option<(&str, &str)> {
    let (token, callsign) = name.split_once('/').unwrap_or((name, ""));
    if token.is_empty() {
        return None;
    }
    Some((token, callsign))
}

/// A callsign confirmed by the validation service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Callsign(pub String);

/// Why a validation reply was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The reply did not start with `OHYES`.
    NotValidated,
    /// `OHYES` with no callsign after it.
    NoCallsign,
    /// The validated callsign differs from the one the client supplied.
    CallsignMismatch,
}

impl core::fmt::Display for Reason {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Reason::NotValidated => "token not validated",
            Reason::NoCallsign => "validated without a callsign",
            Reason::CallsignMismatch => "callsign does not match the token",
        })
    }
}

/// Applies ASL3's dialplan rule to a validation reply: it must start with
/// `OHYES`; the remainder (surrounding whitespace removed) is the validated
/// callsign; if the client supplied a non-empty callsign it must be the same
/// one. Upper and lower case are the same callsign (ASL002).
pub fn check_validate_response(body: &str, callsign: &str) -> Result<Callsign, Reason> {
    let rest = body.strip_prefix(OK_PREFIX).ok_or(Reason::NotValidated)?;
    let validated = rest.trim();
    if validated.is_empty() {
        return Err(Reason::NoCallsign);
    }
    if !callsign.is_empty() && !callsign.eq_ignore_ascii_case(validated) {
        return Err(Reason::CallsignMismatch);
    }
    Ok(Callsign(validated.into()))
}

/// Percent-encodes a query value (RFC 3986 unreserved characters pass).
pub fn percent_encode(value: &str) -> String {
    let mut s = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            s.push(char::from(b));
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            s.push('%');
            s.push(char::from(HEX[usize::from(b >> 4)]));
            s.push(char::from(HEX[usize::from(b & 0x0f)]));
        }
    }
    s
}

/// The validation URL for `token` and `callsign`.
pub fn validate_url(token: &str, callsign: &str) -> String {
    let mut s = String::from(VALIDATE_URL);
    s.push_str("?t=");
    s.push_str(&percent_encode(token));
    s.push_str("&u=");
    s.push_str(&percent_encode(callsign));
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::net::{IpAddr, Ipv4Addr, SocketAddr};

    fn call<'a>(
        user: &'a str,
        called: &'a str,
        calling: &'a str,
        name: &'a str,
    ) -> InboundCall<'a> {
        InboundCall {
            from: SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 4569),
            username: user,
            called_number: called,
            calling_number: calling,
            calling_name: name,
        }
    }

    #[test]
    fn decides_only_well_formed_logins() {
        let p = AslPublicAuth::new("123456");
        let ok = call(USERNAME, "s", "123456", "tok/N0CALL");
        assert!(p.handles(&ok));
        let AuthDecision::Md5 {
            secret,
            role,
            kind,
            then_external,
        } = p.decide(&ok)
        else {
            panic!()
        };
        assert_eq!(secret.as_bytes(), b"allstar");
        assert_eq!(
            (role, kind, then_external),
            (LegRole::Transceive, LegKind::Client, true)
        );
        assert!(!p.handles(&call("example-client", "s", "123456", "tok/N0CALL")));
        for bad in [
            call(USERNAME, "123456", "123456", "tok/N0CALL"),
            call(USERNAME, "s", "654321", "tok/N0CALL"),
            call(USERNAME, "s", "123456", ""),
            call(USERNAME, "s", "123456", "/"),
            call(USERNAME, "s", "123456", "/N0CALL"),
        ] {
            assert!(matches!(
                p.decide(&bad),
                AuthDecision::Reject { code: 50, .. }
            ));
        }
    }

    #[test]
    fn a_token_without_a_callsign_still_needs_the_external_check() {
        let p = AslPublicAuth::new("123456");
        assert!(matches!(
            p.decide(&call(USERNAME, "s", "123456", "0123456789ab")),
            AuthDecision::Md5 {
                then_external: true,
                ..
            }
        ));
    }

    #[test]
    fn split_name() {
        assert_eq!(split_calling_name("abc/N0CALL"), Some(("abc", "N0CALL")));
        assert_eq!(split_calling_name("abc/"), Some(("abc", "")));
        assert_eq!(split_calling_name("a/b/c"), Some(("a", "b/c")));
        assert_eq!(split_calling_name("abc"), Some(("abc", "")));
        assert_eq!(split_calling_name(""), None);
        assert_eq!(split_calling_name("/"), None);
        assert_eq!(split_calling_name("/N0CALL"), None);
    }

    #[test]
    fn validate_response_rule() {
        assert_eq!(
            check_validate_response("OHYESN0CALL", "N0CALL"),
            Ok(Callsign("N0CALL".into()))
        );
        assert_eq!(
            check_validate_response("OHYESN0CALL\n", ""),
            Ok(Callsign("N0CALL".into()))
        );
        assert_eq!(
            check_validate_response("OHYESN0CALL", "N1CALL"),
            Err(Reason::CallsignMismatch)
        );
        assert_eq!(
            check_validate_response("OHYESN0CALL", "n0call"),
            Ok(Callsign("N0CALL".into()))
        );
        assert_eq!(
            check_validate_response("OHYESN0CALL", "n1call"),
            Err(Reason::CallsignMismatch)
        );
        assert_eq!(
            check_validate_response("OHNO", "N0CALL"),
            Err(Reason::NotValidated)
        );
        assert_eq!(check_validate_response("", ""), Err(Reason::NotValidated));
        assert_eq!(
            check_validate_response(" OHYESX", ""),
            Err(Reason::NotValidated)
        );
        assert_eq!(
            check_validate_response("OHYES", ""),
            Err(Reason::NoCallsign)
        );
    }

    #[test]
    fn url_building() {
        assert_eq!(
            validate_url("a b&c", "N0CALL"),
            "https://api.allstarlink.org/v1/appauth/validate?t=a%20b%26c&u=N0CALL"
        );
    }
}
