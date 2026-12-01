//! The phrase sequencer: what to say for each [`Announcement`], as a list of
//! phrases and pauses; and what to send instead when there is no phrase
//! bank (tones and CW).

use alloc::string::String;
use alloc::vec::Vec;

use asterism_core::announce::Announcement;
use asterism_core::LegRole;

use crate::phrase::Phrase;

/// Pause between the parts of a status report, ms.
pub const PART_PAUSE_MS: u16 = 300;

/// One step of an announcement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    /// Speak this phrase.
    Say(Phrase),
    /// Silence, in ms.
    Pause(u16),
}

fn is_node_number(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn say_node(out: &mut Vec<Item>, node: &str) {
    out.push(Item::Say(Phrase::Node));
    out.extend(node.chars().filter_map(Phrase::digit).map(Item::Say));
}

/// Appends what to say for `what`. Node numbers are spoken digit by digit.
/// A status report names node links only (a client's name cannot be spoken
/// from the word list).
///
/// | Announcement | Spoken |
/// |---|---|
/// | Status, no node links | node 1 2 3 4 5 6, no links |
/// | Status | node 1 2 3 4 5 6, linked to, node 1 9 9 8 transceive, node 1 9 9 9 monitor |
/// | Connected | node 1 9 9 8 connected |
/// | Disconnected | node 1 9 9 8 disconnected |
/// | Failed | node 1 9 9 8 connection failed |
pub fn phrases(what: &Announcement, out: &mut Vec<Item>) {
    match what {
        Announcement::Status { node, links } => {
            say_node(out, node);
            out.push(Item::Pause(PART_PAUSE_MS));
            let mut nodes = links.iter().filter(|(_, id)| is_node_number(id)).peekable();
            if nodes.peek().is_none() {
                out.push(Item::Say(Phrase::NoLinks));
                return;
            }
            out.push(Item::Say(Phrase::LinkedTo));
            for (role, id) in nodes {
                out.push(Item::Pause(PART_PAUSE_MS));
                say_node(out, id);
                out.push(Item::Say(match role {
                    LegRole::Transceive => Phrase::Transceive,
                    LegRole::MonitorOnly => Phrase::Monitor,
                }));
            }
        }
        Announcement::Connected { node } => {
            say_node(out, node);
            out.push(Item::Say(Phrase::Connected));
        }
        Announcement::Disconnected { node } => {
            say_node(out, node);
            out.push(Item::Say(Phrase::Disconnected));
        }
        Announcement::Failed { node } => {
            say_node(out, node);
            out.push(Item::Say(Phrase::ConnectionFailed));
        }
        _ => {}
    }
}

/// The fallback for `what` when the phrase bank cannot say it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fallback {
    /// A tone shape first, if any.
    pub shape: Option<crate::ToneShape>,
    /// Then this text in CW (may be empty).
    pub cw: String,
}

/// Tones and CW for `what`: a link change is its [`crate::ToneShape`] then
/// the node number in CW; a status report is the node links in CW as in
/// the link list (`T1998 R1999`), or `NIL` with none.
pub fn fallback(what: &Announcement) -> Fallback {
    use crate::ToneShape;
    let link = |shape, node: &str| Fallback {
        shape: Some(shape),
        cw: node.into(),
    };
    match what {
        Announcement::Connected { node } => link(ToneShape::Connected, node),
        Announcement::Disconnected { node } => link(ToneShape::Disconnected, node),
        Announcement::Failed { node } => link(ToneShape::Failed, node),
        Announcement::Status { links, .. } => {
            let mut cw = String::new();
            for (role, id) in links.iter().filter(|(_, id)| is_node_number(id)) {
                if !cw.is_empty() {
                    cw.push(' ');
                }
                cw.push(match role {
                    LegRole::Transceive => 'T',
                    LegRole::MonitorOnly => 'R',
                });
                cw.push_str(id);
            }
            if cw.is_empty() {
                cw.push_str("NIL");
            }
            Fallback { shape: None, cw }
        }
        _ => Fallback {
            shape: None,
            cw: String::new(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ToneShape;
    use alloc::vec;
    use Phrase::*;

    fn say(what: &Announcement) -> Vec<Item> {
        let mut v = vec![];
        phrases(what, &mut v);
        v
    }

    fn words(v: &[Item]) -> Vec<Phrase> {
        v.iter()
            .filter_map(|i| match i {
                Item::Say(p) => Some(*p),
                Item::Pause(_) => None,
            })
            .collect()
    }

    #[test]
    fn link_changes() {
        let n = || "1998".into();
        assert_eq!(
            words(&say(&Announcement::Connected { node: n() })),
            vec![Node, One, Nine, Nine, Eight, Connected]
        );
        assert_eq!(
            words(&say(&Announcement::Disconnected { node: n() })),
            vec![Node, One, Nine, Nine, Eight, Disconnected]
        );
        assert_eq!(
            words(&say(&Announcement::Failed { node: n() })),
            vec![Node, One, Nine, Nine, Eight, ConnectionFailed]
        );
    }

    #[test]
    fn status() {
        let none = Announcement::Status {
            node: "123456".into(),
            links: vec![(LegRole::Transceive, "N0CALL-P".into())],
        };
        assert_eq!(
            say(&none),
            vec![
                Item::Say(Node),
                Item::Say(One),
                Item::Say(Two),
                Item::Say(Three),
                Item::Say(Four),
                Item::Say(Five),
                Item::Say(Six),
                Item::Pause(PART_PAUSE_MS),
                Item::Say(NoLinks),
            ]
        );
        let two = Announcement::Status {
            node: "123456".into(),
            links: vec![
                (LegRole::Transceive, "1998".into()),
                (LegRole::Transceive, "N0CALL-P".into()),
                (LegRole::MonitorOnly, "1999".into()),
            ],
        };
        assert_eq!(
            words(&say(&two)),
            vec![
                Node, One, Two, Three, Four, Five, Six, LinkedTo, Node, One, Nine, Nine, Eight,
                Transceive, Node, One, Nine, Nine, Nine, Monitor
            ]
        );
    }

    #[test]
    fn fallbacks() {
        assert_eq!(
            fallback(&Announcement::Connected {
                node: "123456".into()
            }),
            Fallback {
                shape: Some(ToneShape::Connected),
                cw: "123456".into()
            }
        );
        let st = Announcement::Status {
            node: "123456".into(),
            links: vec![
                (LegRole::Transceive, "1998".into()),
                (LegRole::MonitorOnly, "1999".into()),
            ],
        };
        assert_eq!(fallback(&st).cw, "T1998 R1999");
        let none = Announcement::Status {
            node: "123456".into(),
            links: vec![],
        };
        assert_eq!(fallback(&none).cw, "NIL");
    }
}
