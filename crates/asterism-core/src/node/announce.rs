//! The node's side of audio announcements (see [`crate::announce`]): which
//! legs a [`Target`] reaches, and the hooks that queue announcements.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use super::{Auth, Leg, LegId, LegKind, LegRole, Local, Node};
use crate::announce::{AnnounceConfig, Announcement, Announcer, Audience, Target, Voice};

/// The legs that hear an announcement for `target` under `audience`.
///
/// Only Up legs we send audio to can hear one. [`Audience::Local`]: a
/// [`Target::Requester`] reaches that leg alone; [`Target::Local`] reaches
/// every client and every local leg, never a node link. [`Audience::All`]:
/// every transceive leg and every local leg, plus the requester.
/// [`Target::Here`] is every client and every local leg under either, never a
/// node link.
pub(super) fn resolve(
    legs: &[Leg],
    locals: &[Local],
    target: Target,
    audience: Audience,
) -> Vec<LegId> {
    let hears = |l: &&Leg| l.is_listed() && l.mode.send;
    let id = |l: &Leg| LegId(l.call.local_call);
    let requester = match target {
        Target::Requester(r) => Some(r),
        Target::Local | Target::Here => None,
    };
    let mut out: Vec<LegId> = match (audience, target) {
        (_, Target::Here) | (Audience::Local, Target::Local) => legs
            .iter()
            .filter(hears)
            .filter(|l| l.kind == LegKind::Client)
            .map(id)
            .collect(),
        (Audience::All, _) => legs
            .iter()
            .filter(hears)
            .filter(|l| l.role == LegRole::Transceive || Some(id(l)) == requester)
            .map(id)
            .collect(),
        (Audience::Local, Target::Requester(r)) => legs
            .iter()
            .filter(hears)
            .filter(|l| id(l) == r)
            .map(id)
            .collect(),
    };
    let locals_hear = audience == Audience::All || requester.is_none();
    if locals_hear {
        out.extend(locals.iter().map(|l| l.id));
    } else if let Some(r) = requester {
        out.extend(locals.iter().filter(|l| l.id == r).map(|l| l.id));
    }
    out
}

impl<A: Auth> Node<A> {
    /// Turns announcements on: `voice` renders them (see
    /// [`crate::announce`]). Replaces any announcer already set.
    pub fn set_announcer(&mut self, config: AnnounceConfig, voice: Box<dyn Voice + Send>) {
        self.announcer = Some(Announcer::new(config, voice));
    }

    /// Turns announcements off (anything queued or playing is dropped).
    pub fn clear_announcer(&mut self) {
        self.announcer = None;
    }

    /// The announcer, if announcements are on.
    pub fn announcer(&self) -> Option<&Announcer> {
        self.announcer.as_ref()
    }

    /// Queues an announcement (ignored when announcements are off).
    pub fn announce(&mut self, now_ms: u64, what: Announcement, target: Target) {
        if let Some(a) = self.announcer.as_mut() {
            a.enqueue(now_ms, what, target);
        }
    }

    /// Listed legs as (mode, identifier), as in the link list.
    fn link_entries(&self) -> Vec<(LegRole, String)> {
        self.legs
            .iter()
            .filter(|l| l.is_listed())
            .map(|l| (l.role, l.link_id()))
            .collect()
    }

    /// `*70` from `leg`.
    pub(super) fn announce_status(&mut self, now_ms: u64, leg: LegId) {
        if self.announcer.is_none() {
            return;
        }
        let what = Announcement::Status {
            node: self.config.node_number.clone(),
            links: self.link_entries(),
        };
        self.announce(now_ms, what, Target::Requester(leg));
    }

    /// A link to `node` came up, went down or failed.
    pub(super) fn announce_link(
        &mut self,
        now_ms: u64,
        what: fn(String) -> Announcement,
        node: &str,
    ) {
        if self.announcer.is_some() {
            self.announce(now_ms, what(node.into()), Target::Local);
        }
    }

    /// A link command from `leg` could not start.
    pub(super) fn announce_failed_command(&mut self, now_ms: u64, leg: LegId, node: &str) {
        if self.announcer.is_some() {
            let what = Announcement::Failed { node: node.into() };
            self.announce(now_ms, what, Target::Requester(leg));
        }
    }
}

/// [`Announcement::Connected`] for `node`.
pub(super) fn connected(node: String) -> Announcement {
    Announcement::Connected { node }
}

/// [`Announcement::Disconnected`] for `node`.
pub(super) fn disconnected(node: String) -> Announcement {
    Announcement::Disconnected { node }
}

/// [`Announcement::Failed`] for `node`.
pub(super) fn failed(node: String) -> Announcement {
    Announcement::Failed { node }
}
