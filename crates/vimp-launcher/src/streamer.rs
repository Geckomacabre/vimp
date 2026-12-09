//! Streamer mode (Settings > Streamer mode): no IP address, address code or room code is drawn.
//! Where one would be, the window shows "hidden"; what is typed into an address field is masked.
//! The same rule as vimp.asi's in-game menu (`streamer_mode` in vimp.ini).

/// What is shown in place of an address or a code.
pub const HIDDEN: &str = "hidden";

/// Every IPv4 address (with its port) in `s` replaced by [`HIDDEN`].
pub fn hide_ips(s: &str) -> String {
    let b: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_digit() && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == '.')) {
            // Four dot-separated runs of 1-3 digits, then an optional :port.
            let mut j = i;
            let mut parts = 0;
            loop {
                let start = j;
                while j < b.len() && b[j].is_ascii_digit() && j - start < 3 {
                    j += 1;
                }
                if j == start || (j < b.len() && b[j].is_ascii_digit()) {
                    break;
                }
                parts += 1;
                if parts == 4 || j >= b.len() || b[j] != '.' || !b.get(j + 1).is_some_and(|c| c.is_ascii_digit()) {
                    break;
                }
                j += 1;
            }
            if parts == 4 && !b.get(j).is_some_and(|c| c.is_ascii_alphanumeric() || *c == '.') {
                if b.get(j) == Some(&':') && b.get(j + 1).is_some_and(|c| c.is_ascii_digit()) {
                    j += 1;
                    while j < b.len() && b[j].is_ascii_digit() {
                        j += 1;
                    }
                }
                out.push_str(HIDDEN);
                i = j;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// `text` with each of `secrets` (server keys, room codes, addresses, what was typed) and every
/// IPv4 address replaced by [`HIDDEN`]. Codes are matched in any case.
pub fn scrub(text: &str, secrets: &[&str]) -> String {
    let mut s: Vec<&str> = secrets.iter().map(|x| x.trim()).filter(|x| x.len() >= 3).collect();
    // Longest first, so an address is not half replaced by a shorter secret inside it.
    s.sort_by_key(|x| std::cmp::Reverse(x.len()));
    let mut out = text.to_string();
    for secret in s {
        out = replace_ci(&out, secret, HIDDEN);
    }
    hide_ips(&out)
}

fn replace_ci(hay: &str, needle: &str, with: &str) -> String {
    let lower = hay.to_lowercase();
    let n = needle.to_lowercase();
    // Lower-casing can change lengths outside ASCII: then only exact matches are replaced.
    if lower.len() != hay.len() || n.len() != needle.len() {
        return hay.replace(needle, with);
    }
    let mut out = String::with_capacity(hay.len());
    let mut i = 0;
    while let Some(at) = lower[i..].find(&n) {
        out.push_str(&hay[i..i + at]);
        out.push_str(with);
        i += at + n.len();
    }
    out.push_str(&hay[i..]);
    out
}

/// What is typed into an address field, masked.
pub fn mask(typed: &str) -> String {
    "\u{2022}".repeat(typed.chars().count().min(24))
}

/// `key` (an address or a code) as shown: [`HIDDEN`] in streamer mode.
pub fn target(key: &str, on: bool) -> String {
    if on { HIDDEN.to_string() } else { key.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_go() {
        assert_eq!(hide_ips("connecting to 203.0.113.10:30120..."), "connecting to hidden...");
        assert_eq!(hide_ips("from 127.0.0.1 and 10.0.0.2:5"), "from hidden and hidden");
        assert_eq!(hide_ips("v1.2.3.4a 1.2.3 2026.12.08 999.1.1.1.1"), "v1.2.3.4a 1.2.3 2026.12.08 999.1.1.1.1");
        assert_eq!(hide_ips("12 of 49 items, 52 / 200"), "12 of 49 items, 52 / 200");
    }

    #[test]
    fn codes_and_typed_text_go() {
        let s = scrub("asking K7Q2MZ first... (k7q2mz, 203.0.113.11:30120)", &["K7Q2MZ", "", " "]);
        assert_eq!(s, "asking hidden first... (hidden, hidden)");
        assert_eq!(scrub("joining Vice Nights (203.0.113.11:30120)", &["203.0.113.11:30120", "203.0"]), "joining Vice Nights (hidden)");
        assert_eq!(scrub("Ünïcode K7Q2MZ", &["K7Q2MZ"]), "Ünïcode hidden");
        assert_eq!(mask("203.0.113.5"), "\u{2022}".repeat(11));
        assert_eq!(target("K7Q2MZ", true), "hidden");
        assert_eq!(target("K7Q2MZ", false), "K7Q2MZ");
    }
}
