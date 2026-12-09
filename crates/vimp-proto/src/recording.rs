//! Session recordings: the server writes every player's state to a text file (`sv_record`), and
//! `vimp-ghost --replay` plays one player's part back as a bot (and `--traffic` drives cars along
//! its paths). After ReVIved-MP's B107 (DerpyLeader), whose server recording fed its bot replay.
//!
//! One line per state, tab separated: ms since the recording started, player id, name, position
//! (3), heading, velocity (3), vehicle net id, seat, model, flags, weapon, aim (3), the model of
//! the vehicle it sits in (0 on foot), and the item-interaction state (left out in older
//! recordings: read as 0). Lines starting with `#` are comments.

use crate::msg::PlayerState;

pub const HEADER: &str = "# vimp recording 1: ms id name x y z heading vx vy vz vehicle seat model flags weapon ax ay az car_model item_state";

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub ms: u64,
    pub id: u16,
    pub name: String,
    pub state: PlayerState,
    /// The model of the vehicle it sits in (0: on foot).
    pub car_model: u64,
}

/// A row as one line (no newline). Tabs and line breaks in the name become spaces.
pub fn format_row(r: &Row) -> String {
    let s = &r.state;
    let name: String = r.name.chars().map(|c| if c == '\t' || c.is_control() { ' ' } else { c }).collect();
    format!(
        "{}\t{}\t{}\t{:.3}\t{:.3}\t{:.3}\t{:.4}\t{:.3}\t{:.3}\t{:.3}\t{}\t{}\t{:#x}\t{}\t{:#x}\t{:.2}\t{:.2}\t{:.2}\t{:#x}\t{:#x}",
        r.ms, r.id, name, s.pos[0], s.pos[1], s.pos[2], s.heading, s.vel[0], s.vel[1], s.vel[2], s.vehicle, s.seat, s.model, s.flags, s.weapon, s.aim[0], s.aim[1], s.aim[2], r.car_model, s.item_state
    )
}

fn hex(t: &str) -> Option<u64> {
    let t = t.trim();
    match t.strip_prefix("0x") {
        Some(h) => u64::from_str_radix(h, 16).ok(),
        None => t.parse().ok(),
    }
}

/// One line back (None for comments and lines that don't parse; numbers must be finite).
pub fn parse_row(line: &str) -> Option<Row> {
    let line = line.trim_end_matches(['\r', '\n']);
    if line.starts_with('#') || line.trim().is_empty() {
        return None;
    }
    let f: Vec<&str> = line.split('\t').collect();
    if f.len() != 19 && f.len() != 20 {
        return None;
    }
    let num = |i: usize| f[i].trim().parse::<f32>().ok().filter(|x| x.is_finite());
    let v3 = |i: usize| Some([num(i)?, num(i + 1)?, num(i + 2)?]);
    let ms: u64 = f[0].trim().parse().ok()?;
    let state = PlayerState {
        time_ms: ms as u32,
        pos: v3(3)?,
        heading: num(6)?,
        vel: v3(7)?,
        speed: 0.0,
        model: hex(f[12])?,
        vehicle: f[10].trim().parse().ok()?,
        seat: f[11].trim().parse().ok()?,
        health: 200,
        flags: f[13].trim().parse().ok()?,
        weapon: u32::try_from(hex(f[14])?).ok()?,
        aim: v3(15)?,
        item_state: match f.get(19) {
            Some(t) => u32::try_from(hex(t)?).ok()?,
            None => 0,
        },
    };
    let state = PlayerState { speed: (state.vel[0] * state.vel[0] + state.vel[1] * state.vel[1]).sqrt(), ..state };
    Some(Row { ms, id: f[1].trim().parse().ok()?, name: f[2].to_string(), state, car_model: hex(f[18])? })
}

/// Every row of a recording, in file order.
pub fn parse(text: &str) -> Vec<Row> {
    text.lines().filter_map(parse_row).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_goes_out_and_comes_back() {
        let r = Row {
            ms: 1250,
            id: 3,
            name: "Ann\tB".into(),
            state: PlayerState {
                time_ms: 1250,
                pos: [100.5, -200.25, 30.0],
                heading: 1.5,
                vel: [3.0, 4.0, 0.0],
                speed: 5.0,
                model: 0x6B13_B6B4_3F95_9856,
                vehicle: 7,
                seat: -1,
                health: 200,
                flags: 0x80,
                weapon: 0x1B06_D571,
                aim: [110.0, -200.0, 31.0],
                item_state: 0x45F9_C754,
            },
            car_model: 0x4A10_7770,
        };
        let line = format_row(&r);
        let back = parse_row(&line).unwrap();
        assert_eq!(back.name, "Ann B");
        assert_eq!(back.state, r.state);
        assert_eq!((back.ms, back.id, back.car_model), (1250, 3, 0x4A10_7770));
        let text = format!("{HEADER}\n{line}\nnot a row\n{line}\r\n");
        assert_eq!(parse(&text).len(), 2, "comments and junk skipped");
        assert!(parse_row(&line.replace("100.500", "NaN")).is_none());
        // A recording from before the item state: 19 columns, read as no item interaction.
        let old = line.rsplit_once('\t').unwrap().0;
        let back = parse_row(old).unwrap();
        assert_eq!(back.state, PlayerState { item_state: 0, ..r.state });
    }
}
