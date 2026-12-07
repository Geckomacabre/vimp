//! Weather types by name. GTA VI's weather hashes are joaat of the type's name, as GTA V's are:
//! the title's scripts pass SUNNY (0x614A1F91: the game's scripts, OVERCAST
//! (0xBB898D2D: the game's scripts, FOG (0xD61BDE01: the game's scripts,
//! HURRICANE (0x320D0951: the game's scripts, and compare RAIN, THUNDER, DRIZZLE
//! and SHOWER the game's scripts.

use crate::model::joaat;

/// Names known to be (or likely to be) this game's weather types, for display.
pub const NAMES: &[&str] = &[
    "SUNNY", "OVERCAST", "FOG", "HURRICANE", "RAIN", "THUNDER", "DRIZZLE", "SHOWER", "CLEAR", "EXTRASUNNY", "CLOUDS", "SMOG",
    "FOGGY", "CLEARING", "NEUTRAL", "STORM", "HAZE", "CLOUDY",
];

/// A weather type from a name (`RAIN`, any case) or a number (`0x54A69840`, decimal); 0 empty.
pub fn parse(text: &str) -> u32 {
    let t = text.trim();
    if t.is_empty() {
        return 0;
    }
    if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return u32::from_str_radix(h, 16).unwrap_or(0);
    }
    if let Ok(n) = t.parse::<i64>() {
        return n as u32;
    }
    joaat(t)
}

/// The name of a weather type if known, else its hash (`0x1234ABCD`).
pub fn name(hash: u32) -> String {
    NAMES.iter().find(|n| joaat(n) == hash).map_or_else(|| format!("0x{hash:08X}"), |n| (*n).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_hashes() {
        assert_eq!(parse("SUNNY"), 0x614A_1F91, "the scripts' SUNNY");
        assert_eq!(parse("drizzle"), 0x995C_7F44);
        assert_eq!(parse("0x54A69840"), 0x54A6_9840);
        assert_eq!(parse(""), 0);
        assert_eq!(name(0x320D_0951), "HURRICANE");
        assert_eq!(name(0x1234_5678), "0x12345678");
        assert_eq!(name(parse("Shower")), "SHOWER");
    }
}
