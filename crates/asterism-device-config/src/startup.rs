//! The startup link: the node this one links to by itself
//! ([`asterism_core::Node::set_startup_link`]).
//!
//! | NVS key | Type | What |
//! |---|---|---|
//! | `startup_link` | string | `startup_link`: the node number |
//! | `startup_mode` | string | `startup_link_mode`: `monitor` (listen only, the default) or `transceive` |
//!
//! An unusable setting means no startup link, never a guess; the node runs
//! without it and reports a configuration problem.

use alloc::string::String;
use core::fmt;

use asterism_core::lookup::is_node_number;
use asterism_core::LegRole;

use crate::{key, Store};

/// A usable startup link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupLink {
    /// Node to link to.
    pub node: String,
    /// [`LegRole::MonitorOnly`] unless two-way was asked for.
    pub role: LegRole,
}

/// Why a startup link cannot be used. Never holds a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupLinkProblem {
    /// Not one node number.
    BadNode,
    /// This node's own number.
    OwnNode,
    /// `link_allowlist` is set and does not have it.
    NotAllowed,
    /// The mode is not `monitor` or `transceive`.
    BadMode,
}

impl StartupLinkProblem {
    /// The setting it is about.
    pub fn setting(self) -> &'static str {
        match self {
            StartupLinkProblem::BadMode => "startup_link_mode",
            _ => "startup_link",
        }
    }
}

impl fmt::Display for StartupLinkProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            StartupLinkProblem::BadNode => "startup_link must be one node number",
            StartupLinkProblem::OwnNode => "startup_link is this node's own number",
            StartupLinkProblem::NotAllowed => "startup_link is not in link_allowlist",
            StartupLinkProblem::BadMode => "startup_link_mode must be monitor or transceive",
        })
    }
}

impl StartupLink {
    /// Checks the two settings (empty counts as unset, and a mode alone as
    /// no link) against this node's number and `link_allowlist`.
    pub fn check(
        node: Option<&str>,
        mode: Option<&str>,
        own_number: Option<&str>,
        allowlist: Option<&[String]>,
    ) -> Result<Option<StartupLink>, StartupLinkProblem> {
        let node = node.map(str::trim).filter(|n| !n.is_empty());
        let role = match mode.filter(|m| !m.is_empty()) {
            None | Some("monitor") => LegRole::MonitorOnly,
            Some("transceive") => LegRole::Transceive,
            Some(_) => return Err(StartupLinkProblem::BadMode),
        };
        let Some(node) = node else {
            return Ok(None);
        };
        if !is_node_number(node) {
            return Err(StartupLinkProblem::BadNode);
        }
        if own_number == Some(node) {
            return Err(StartupLinkProblem::OwnNode);
        }
        if allowlist.is_some_and(|l| !l.iter().any(|n| n == node)) {
            return Err(StartupLinkProblem::NotAllowed);
        }
        Ok(Some(StartupLink {
            node: node.into(),
            role,
        }))
    }

    /// Reads and checks it. The outer `Err` is a store error.
    #[allow(clippy::type_complexity)]
    pub fn read<S: Store>(
        s: &S,
        own_number: Option<&str>,
        allowlist: Option<&[String]>,
    ) -> Result<Result<Option<StartupLink>, StartupLinkProblem>, S::Error> {
        let node = s.get_str(key::STARTUP_LINK)?;
        let mode = s.get_str(key::STARTUP_MODE)?;
        Ok(StartupLink::check(
            node.as_deref(),
            mode.as_deref(),
            own_number,
            allowlist,
        ))
    }
}
