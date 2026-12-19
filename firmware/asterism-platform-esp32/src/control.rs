//! Link commands from outside the audio path (the web UI): one at a time,
//! over a bounded channel to the node thread, which runs them exactly as
//! DTMF commands (so `link_allowlist` and maintenance apply) and answers.

use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::time::Duration;

use asterism_core::node::{DtmfCommand, LegId};

/// The pseudo-leg these commands run as (real legs never use call number 0).
pub const CONTROL_LEG: LegId = LegId(0);
/// How long to wait for the node: its DNS lookup gives up after 5 s.
const ANSWER_WAIT: Duration = Duration::from_secs(7);

/// What the node said: what it did, or why not.
pub type Answer = Result<String, String>;

/// A command on its way to the node thread.
pub struct Command {
    /// The command.
    pub command: DtmfCommand,
    /// Where its answer goes.
    pub answer: SyncSender<Answer>,
}

/// Runs link commands on the node. Cheap to clone.
#[derive(Clone)]
pub struct LinkControl {
    commands: SyncSender<Command>,
}

impl LinkControl {
    /// The control and the node thread's end of it.
    pub fn new() -> (Self, Receiver<Command>) {
        let (commands, rx) = sync_channel(1);
        (LinkControl { commands }, rx)
    }

    /// Runs `command` and waits for the node's answer; `None` if the node
    /// is busy with another or did not answer in time. Blocks the caller,
    /// never the node.
    pub fn run(&self, command: DtmfCommand) -> Option<Answer> {
        let (answer, rx) = sync_channel(1);
        self.commands.try_send(Command { command, answer }).ok()?;
        rx.recv_timeout(ANSWER_WAIT).ok()
    }
}
