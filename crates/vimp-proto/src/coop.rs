//! Co-op messages between players (relayed by the server): shared wanted level, quick chat,
//! summoning, and the story co-op status (the host's mission, objective and cutscene vote).

use crate::codec::{DecodeError, Reader, Result, Writer};

/// Highest wanted level a message may carry.
pub const MAX_WANTED: u8 = 6;

/// The canned quick-chat lines, by index (sent as the index, shown as the text).
pub const QUICK_CHAT: [&str; 8] = ["Follow me", "Wait here", "Get in", "Need help!", "On my way", "Go go go", "Nice!", "Thanks"];

/// One co-op message. Sent as [`crate::ClientMsg::Coop`] (to one player, or to everyone with
/// [`crate::SERVER_ID`]) and received as [`crate::ServerMsg::Coop`] with its sender.
#[derive(Debug, Clone, PartialEq)]
pub enum CoopMsg {
    /// The sender's wanted level now (0 none).
    Wanted { level: u8 },
    /// A quick-chat line ([`QUICK_CHAT`] index).
    QuickChat { line: u8 },
    /// The sender asks the receiver to come to `pos`; nothing happens until the receiver accepts.
    SummonAsk { pos: [f32; 3] },
    /// The receiver's answer to a [`CoopMsg::SummonAsk`].
    SummonAnswer { accept: bool },
    /// The story co-op host's status: its active mission (0 none), its stage, and the objective
    /// marker's position, if any.
    Mission { mission: u32, stage: u16, objective: Option<[f32; 3]> },
    /// A cutscene skip vote: `cutscene` the cutscene being voted on (0: the one playing), `yes`.
    /// Each game skips its own once more than half the players voted yes.
    SkipVote { cutscene: u32, yes: bool },
}

impl CoopMsg {
    pub(crate) fn write(&self, w: &mut Writer) {
        match self {
            CoopMsg::Wanted { level } => {
                w.u8(0).u8(*level);
            }
            CoopMsg::QuickChat { line } => {
                w.u8(1).u8(*line);
            }
            CoopMsg::SummonAsk { pos } => {
                w.u8(2).vec3(*pos);
            }
            CoopMsg::SummonAnswer { accept } => {
                w.u8(3).bool(*accept);
            }
            CoopMsg::Mission { mission, stage, objective } => {
                w.u8(4).u32(*mission).u16(*stage).bool(objective.is_some());
                if let Some(p) = objective {
                    w.vec3(*p);
                }
            }
            CoopMsg::SkipVote { cutscene, yes } => {
                w.u8(5).u32(*cutscene).bool(*yes);
            }
        }
    }

    pub(crate) fn read(r: &mut Reader) -> Result<Self> {
        let fin = |p: [f32; 3]| if p.iter().all(|c| c.is_finite()) { p } else { [0.0; 3] };
        Ok(match r.u8()? {
            0 => CoopMsg::Wanted { level: r.u8()?.min(MAX_WANTED) },
            1 => {
                let line = r.u8()?;
                if usize::from(line) >= QUICK_CHAT.len() {
                    return Err(DecodeError::BadTag("quick chat line", u64::from(line)));
                }
                CoopMsg::QuickChat { line }
            }
            2 => CoopMsg::SummonAsk { pos: fin(r.vec3()?) },
            3 => CoopMsg::SummonAnswer { accept: r.bool()? },
            4 => {
                let (mission, stage) = (r.u32()?, r.u16()?);
                let objective = if r.bool()? { Some(fin(r.vec3()?)) } else { None };
                CoopMsg::Mission { mission, stage, objective }
            }
            5 => CoopMsg::SkipVote { cutscene: r.u32()?, yes: r.bool()? },
            t => return Err(DecodeError::BadTag("co-op message", u64::from(t))),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ClientMsg, SERVER_ID, ServerMsg};

    #[test]
    fn round_trips_and_bounds() {
        let all = [
            CoopMsg::Wanted { level: 3 },
            CoopMsg::QuickChat { line: 7 },
            CoopMsg::SummonAsk { pos: [1.0, -2.0, 3.5] },
            CoopMsg::SummonAnswer { accept: true },
            CoopMsg::Mission { mission: 0xDEAD_BEEF, stage: 4, objective: Some([10.0, 20.0, 30.0]) },
            CoopMsg::Mission { mission: 0, stage: 0, objective: None },
            CoopMsg::SkipVote { cutscene: 9, yes: true },
        ];
        for m in all {
            let c = ClientMsg::Coop { to: SERVER_ID, msg: m.clone() };
            assert_eq!(ClientMsg::decode(&c.encode()).unwrap(), c);
            let s = ServerMsg::Coop { from: 3, msg: m };
            assert_eq!(ServerMsg::decode(&s.encode()).unwrap(), s);
        }
        // Out of range: a wanted level is capped, an unknown quick-chat line refused.
        let mut b = ClientMsg::Coop { to: 1, msg: CoopMsg::Wanted { level: 200 } }.encode();
        assert_eq!(ClientMsg::decode(&b).unwrap(), ClientMsg::Coop { to: 1, msg: CoopMsg::Wanted { level: MAX_WANTED } });
        b = ClientMsg::Coop { to: 1, msg: CoopMsg::QuickChat { line: 0 } }.encode();
        *b.last_mut().unwrap() = 99;
        assert!(ClientMsg::decode(&b).is_err());
    }
}
