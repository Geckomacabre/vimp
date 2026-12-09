//! vimp's in-game UI on Larp's two overlay panels: the side menu (connect, host, players)
//! and the bottom-right panel (chat, notices). Pure state and text; the game draws it.
//!
//! Panel text format (Larp's `panel_of`): one row a line, the first character the band (`H`
//! head, `T` title, `S` selected, `P` plain, `R` rule), then spans `\x1f<column>\x1e<tone>\x1e<text>`;
//! tones `h t d v f n l` or `#rrggbb`.

use std::collections::VecDeque;

pub mod vk {
    pub const BACK: u32 = 0x08;
    pub const TAB: u32 = 0x09;
    pub const RETURN: u32 = 0x0D;
    pub const ESCAPE: u32 = 0x1B;
    pub const SPACE: u32 = 0x20;
    pub const LEFT: u32 = 0x25;
    pub const UP: u32 = 0x26;
    pub const RIGHT: u32 = 0x27;
    pub const DOWN: u32 = 0x28;
    pub const T: u32 = 0x54;
    pub const F7: u32 = 0x76;
}

/// One panel's text.
#[derive(Default, Debug, Clone)]
pub struct Panel {
    rows: Vec<String>,
}

fn clean(text: &str) -> String {
    text.chars().map(|c| if c == '\n' || c == '\x1e' || c == '\x1f' || c.is_control() { ' ' } else { c }).collect()
}

impl Panel {
    pub fn new() -> Self {
        Self::default()
    }
    /// A row: band and (column, tone, text) spans.
    pub fn row(&mut self, band: char, spans: &[(u16, &str, &str)]) -> &mut Self {
        let mut r = String::new();
        r.push(band);
        for (col, tone, text) in spans {
            r.push('\x1f');
            r.push_str(&col.to_string());
            r.push('\x1e');
            r.push_str(tone);
            r.push('\x1e');
            r.push_str(&clean(text));
        }
        self.rows.push(r);
        self
    }
    pub fn rule(&mut self) -> &mut Self {
        self.rows.push("R".into());
        self
    }
    pub fn text(&self) -> String {
        self.rows.join("\n")
    }
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

/// The character a key gives (US layout), if any.
pub fn key_char(vk: u32, shift: bool) -> Option<char> {
    let c = match vk {
        0x41..=0x5A => {
            let c = char::from_u32(vk)?;
            return Some(if shift { c } else { c.to_ascii_lowercase() });
        }
        0x30..=0x39 => {
            if shift {
                [')', '!', '@', '#', '$', '%', '^', '&', '*', '('][(vk - 0x30) as usize]
            } else {
                char::from_u32(vk)?
            }
        }
        0x60..=0x69 => char::from_u32(vk - 0x30)?,
        0x6A => '*',
        0x6B => '+',
        0x6D => '-',
        0x6E => '.',
        0x6F => '/',
        0x20 => ' ',
        0xBA => if shift { ':' } else { ';' },
        0xBB => if shift { '+' } else { '=' },
        0xBC => if shift { '<' } else { ',' },
        0xBD => if shift { '_' } else { '-' },
        0xBE => if shift { '>' } else { '.' },
        0xBF => if shift { '?' } else { '/' },
        0xC0 => if shift { '~' } else { '`' },
        0xDB => if shift { '{' } else { '[' },
        0xDC => if shift { '|' } else { '\\' },
        0xDD => if shift { '}' } else { ']' },
        0xDE => if shift { '"' } else { '\'' },
        _ => return None,
    };
    Some(c)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiAction {
    Host,
    StopHosting,
    Join(String),
    Disconnect,
    Chat(String),
    /// A built-in command from the co-op menu (as typed after `/` in chat).
    Command(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Host,
    Join,
    Players,
    Coop,
    Disconnect,
    Close,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Closed,
    Menu { index: usize },
    Typing { join: bool },
    Players,
    Coop { index: usize },
}

/// The co-op menu: label and the built-in command it runs.
pub const COOP_ITEMS: [(&str, &str); 14] = [
    ("Get in a friend's car", "board"),
    ("Teleport to the nearest friend", "tp"),
    ("Summon the nearest friend", "summon"),
    ("Accept a summon", "accept"),
    ("Decline a summon", "deny"),
    ("Vote to skip the cutscene", "skip"),
    ("Say: Follow me", "q 1"),
    ("Say: Wait here", "q 2"),
    ("Say: Get in", "q 3"),
    ("Say: Need help!", "q 4"),
    ("Say: On my way", "q 5"),
    ("Say: Go go go", "q 6"),
    ("Say: Nice!", "q 7"),
    ("Say: Thanks", "q 8"),
];

#[derive(Debug, Clone)]
pub struct ChatLine {
    pub author: String,
    pub text: String,
    pub rgb: u32,
    pub at_ms: u64,
}

/// What the menu shows about the session.
#[derive(Debug, Clone, Default)]
pub struct Status {
    pub line: String,
    pub hosting: bool,
    pub connected: bool,
    pub join_code: Option<String>,
    pub players: Vec<(u16, String, u32)>,
}

pub const CHAT_LINES: usize = 8;
pub const CHAT_FADE_MS: u64 = 15_000;

#[derive(Debug, Clone)]
pub struct Ui {
    mode: Mode,
    pub open_key: u32,
    pub chat_key: u32,
    input: String,
    pub join_text: String,
    pub chat: VecDeque<ChatLine>,
    history: Vec<String>,
    /// A resource's NUI-lite page holds the side panel and keys while set.
    pub nui_focus: bool,
    /// The co-op compass: a row per other player (name, distance, direction, wanted level),
    /// shown above the chat.
    pub compass: Vec<String>,
    /// Streamer mode (`streamer_mode` in vimp.ini): no IP address, address code or room code is
    /// drawn (the menu, the status line, what is typed into Join, chat).
    pub streamer: bool,
}

/// Streamer mode: every IPv4 address (with its port) in `s` replaced by "[hidden]".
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
                out.push_str("[hidden]");
                i = j;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

impl Default for Ui {
    fn default() -> Self {
        Self {
            mode: Mode::Closed,
            open_key: vk::F7,
            chat_key: vk::T,
            input: String::new(),
            join_text: String::new(),
            chat: VecDeque::new(),
            history: Vec::new(),
            nui_focus: false,
            compass: Vec::new(),
            streamer: false,
        }
    }
}

const ITEMS: [Item; 6] = [Item::Host, Item::Join, Item::Players, Item::Coop, Item::Disconnect, Item::Close];

impl Ui {
    /// Is the UI taking the keyboard (the game's input must be held)?
    pub fn wants_input(&self) -> bool {
        self.mode != Mode::Closed || self.nui_focus
    }

    pub fn menu_open(&self) -> bool {
        matches!(self.mode, Mode::Menu { .. } | Mode::Players | Mode::Coop { .. } | Mode::Typing { join: true })
    }

    pub fn chat_open(&self) -> bool {
        self.mode == (Mode::Typing { join: false })
    }

    pub fn add_chat(&mut self, author: &str, text: &str, rgb: u32, now_ms: u64) {
        let hidden;
        let text = if self.streamer {
            hidden = hide_ips(text);
            hidden.as_str()
        } else {
            text
        };
        // Long lines are split so the panel stays narrow.
        let mut rest: Vec<char> = text.chars().collect();
        let mut first = true;
        while first || !rest.is_empty() {
            let take = rest.len().min(70);
            let part: String = rest.drain(..take).collect();
            self.chat.push_back(ChatLine { author: if first { author.to_string() } else { String::new() }, text: part, rgb, at_ms: now_ms });
            first = false;
        }
        while self.chat.len() > 50 {
            self.chat.pop_front();
        }
    }

    /// A key change; returns what the user asked for.
    pub fn key(&mut self, vkey: u32, down: bool, shift: bool) -> Option<UiAction> {
        if !down || self.nui_focus {
            return None;
        }
        match self.mode.clone() {
            Mode::Closed => {
                if vkey == self.open_key {
                    self.mode = Mode::Menu { index: 0 };
                } else if vkey == self.chat_key {
                    self.input.clear();
                    self.mode = Mode::Typing { join: false };
                }
                None
            }
            Mode::Menu { index } => match vkey {
                k if k == self.open_key || k == vk::ESCAPE || k == vk::BACK => {
                    self.mode = Mode::Closed;
                    None
                }
                vk::UP => {
                    self.mode = Mode::Menu { index: (index + ITEMS.len() - 1) % ITEMS.len() };
                    None
                }
                vk::DOWN => {
                    self.mode = Mode::Menu { index: (index + 1) % ITEMS.len() };
                    None
                }
                vk::RETURN => match ITEMS[index] {
                    Item::Host => {
                        self.mode = Mode::Closed;
                        Some(UiAction::Host)
                    }
                    Item::Join => {
                        self.input = self.join_text.clone();
                        self.mode = Mode::Typing { join: true };
                        None
                    }
                    Item::Players => {
                        self.mode = Mode::Players;
                        None
                    }
                    Item::Coop => {
                        self.mode = Mode::Coop { index: 0 };
                        None
                    }
                    Item::Disconnect => {
                        self.mode = Mode::Closed;
                        Some(UiAction::Disconnect)
                    }
                    Item::Close => {
                        self.mode = Mode::Closed;
                        None
                    }
                },
                _ => None,
            },
            Mode::Players => {
                if matches!(vkey, vk::ESCAPE | vk::BACK | vk::RETURN) || vkey == self.open_key {
                    self.mode = Mode::Menu { index: 2 };
                }
                None
            }
            Mode::Coop { index } => match vkey {
                k if k == self.open_key || k == vk::ESCAPE || k == vk::BACK => {
                    self.mode = Mode::Menu { index: 3 };
                    None
                }
                vk::UP => {
                    self.mode = Mode::Coop { index: (index + COOP_ITEMS.len() - 1) % COOP_ITEMS.len() };
                    None
                }
                vk::DOWN => {
                    self.mode = Mode::Coop { index: (index + 1) % COOP_ITEMS.len() };
                    None
                }
                vk::RETURN => {
                    self.mode = Mode::Closed;
                    Some(UiAction::Command(COOP_ITEMS[index].1.to_string()))
                }
                _ => None,
            },
            Mode::Typing { join } => match vkey {
                vk::ESCAPE => {
                    self.mode = if join { Mode::Menu { index: 1 } } else { Mode::Closed };
                    None
                }
                vk::BACK => {
                    self.input.pop();
                    None
                }
                vk::UP if !join => {
                    if let Some(h) = self.history.last() {
                        self.input = h.clone();
                    }
                    None
                }
                vk::RETURN => {
                    let text = std::mem::take(&mut self.input);
                    if join {
                        self.join_text = text.trim().to_string();
                        self.mode = Mode::Closed;
                        Some(UiAction::Join(self.join_text.clone()))
                    } else {
                        self.mode = Mode::Closed;
                        let t = text.trim().to_string();
                        if t.is_empty() {
                            return None;
                        }
                        self.history.push(t.clone());
                        if self.history.len() > 20 {
                            self.history.remove(0);
                        }
                        Some(UiAction::Chat(t))
                    }
                }
                k => {
                    if let Some(c) = key_char(k, shift)
                        && self.input.chars().count() < 200
                    {
                        self.input.push(c);
                    }
                    None
                }
            },
        }
    }

    /// The side menu's text (None: hidden).
    pub fn menu_text(&self, s: &Status) -> Option<String> {
        let mut p = Panel::new();
        p.row('H', &[(1, "h", "vimp multiplayer"), (24, "d", if s.hosting { "hosting" } else if s.connected { "online" } else { "offline" })]);
        let mut line = s.line.clone();
        if self.streamer {
            // Address and room codes carry the address: hidden too, wherever they appear.
            for code in s.join_code.iter().chain(std::iter::once(&self.join_text)).filter(|c| !c.trim().is_empty()) {
                line = line.replace(code.trim(), "[hidden]");
            }
            line = hide_ips(&line);
            if line.starts_with("looking up room ") || line.starts_with("connecting to ") {
                line = line.split(' ').take(2).collect::<Vec<_>>().join(" ") + " [hidden]...";
            }
        }
        p.row('P', &[(1, "d", &line)]);
        if let Some(code) = &s.join_code {
            p.row('P', &[(1, "d", "join code"), (12, "v", if self.streamer { "hidden (streamer mode)" } else { code })]);
        }
        p.rule();
        match &self.mode {
            Mode::Menu { index } => {
                p.row('T', &[(1, "#5db6e5", "MENU"), (30, "t", &format!("{} / {}", index + 1, ITEMS.len()))]);
                for (i, item) in ITEMS.iter().enumerate() {
                    let band = if i == *index { 'S' } else { 'P' };
                    let (label, value) = match item {
                        Item::Host => (if s.hosting { "Stop hosting" } else { "Host a server" }, String::new()),
                        Item::Join => ("Join", if self.join_text.is_empty() { "ip:port or code".into() } else if self.streamer { "*".repeat(self.join_text.chars().count().min(12)) } else { self.join_text.clone() }),
                        Item::Players => ("Players", s.players.len().to_string()),
                        Item::Coop => ("Co-op", String::new()),
                        Item::Disconnect => ("Disconnect", String::new()),
                        Item::Close => ("Close", String::new()),
                    };
                    p.row(band, &[(1, "t", label), (16, "v", &value)]);
                }
                p.rule();
                p.row('P', &[(1, "d", "Up/Down, Enter, Esc")]);
            }
            Mode::Typing { join: true } => {
                p.row('T', &[(1, "#5db6e5", "JOIN")]);
                let shown = if self.streamer { "*".repeat(self.input.chars().count()) } else { self.input.clone() };
                p.row('S', &[(1, "t", &format!("{shown}_"))]);
                p.row('P', &[(1, "d", "ip:port, address code or room code")]);
                p.row('P', &[(1, "d", "Enter joins, Esc goes back")]);
            }
            Mode::Coop { index } => {
                p.row('T', &[(1, "#5db6e5", "CO-OP"), (30, "t", &format!("{} / {}", index + 1, COOP_ITEMS.len()))]);
                for (i, (label, _)) in COOP_ITEMS.iter().enumerate() {
                    let band = if i == *index { 'S' } else { 'P' };
                    p.row(band, &[(1, "t", label)]);
                }
                p.rule();
                p.row('P', &[(1, "d", "Up/Down, Enter, Esc")]);
            }
            Mode::Players => {
                p.row('T', &[(1, "#5db6e5", "PLAYERS"), (30, "t", &s.players.len().to_string())]);
                for (id, name, ping) in &s.players {
                    p.row('P', &[(1, "d", &id.to_string()), (6, "t", name), (30, "v", &format!("{ping} ms"))]);
                }
                if s.players.is_empty() {
                    p.row('P', &[(1, "d", "nobody yet")]);
                }
            }
            _ => return None,
        }
        Some(p.text())
    }

    /// The bottom-right panel: chat (recent lines, or all while typing) and its input line.
    pub fn hud_text(&self, now_ms: u64) -> Option<String> {
        let typing = self.chat_open();
        let lines: Vec<&ChatLine> = self
            .chat
            .iter()
            .rev()
            .filter(|l| typing || now_ms.saturating_sub(l.at_ms) < CHAT_FADE_MS)
            .take(CHAT_LINES)
            .collect();
        if lines.is_empty() && !typing && self.compass.is_empty() {
            return None;
        }
        let mut p = Panel::new();
        for row in &self.compass {
            p.row('P', &[(1, "#5db6e5", ">"), (3, "d", row)]);
        }
        for l in lines.into_iter().rev() {
            let tone = format!("#{:06x}", l.rgb & 0xFF_FFFF);
            if l.author.is_empty() {
                p.row('P', &[(3, "t", &l.text)]);
            } else {
                let a = format!("{}:", l.author);
                let col = (a.chars().count() as u16 + 2).min(20);
                p.row('P', &[(1, tone.as_str(), &a), (col, "t", &l.text)]);
            }
        }
        if typing {
            p.row('S', &[(1, "h", ">"), (3, "t", &format!("{}_", self.input))]);
        }
        Some(p.text())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(ui: &mut Ui, s: &str) {
        for c in s.chars() {
            let (vk, shift) = match c {
                'a'..='z' => (c.to_ascii_uppercase() as u32, false),
                'A'..='Z' => (c as u32, true),
                '0'..='9' => (c as u32, false),
                ' ' => (vk::SPACE, false),
                '.' => (0xBE, false),
                ':' => (0xBA, true),
                '/' => (0xBF, false),
                _ => panic!("{c}"),
            };
            ui.key(vk, true, shift);
        }
    }

    #[test]
    fn streamer_mode_hides_addresses_and_codes() {
        assert_eq!(hide_ips("connecting to 203.0.113.10:30120..."), "connecting to [hidden]...");
        assert_eq!(hide_ips("from 127.0.0.1 and 10.0.0.2:5"), "from [hidden] and [hidden]");
        assert_eq!(hide_ips("v1.2.3.4a 1.2.3 2026.12.08 999.1.1.1.1"), "v1.2.3.4a 1.2.3 2026.12.08 999.1.1.1.1");
        assert_eq!(hide_ips("12 of 49 items"), "12 of 49 items");
        let mut ui = Ui { streamer: true, ..Default::default() };
        ui.add_chat("Ann", "join me at 198.51.100.7:30120", 0, 0);
        assert_eq!(ui.chat.back().unwrap().text, "join me at [hidden]");
        let s = Status { line: "hosting; code ABCDE-FGHIJ".into(), hosting: true, join_code: Some("ABCDE-FGHIJ".into()), ..Default::default() };
        ui.key(vk::F7, true, false);
        let t = ui.menu_text(&s).unwrap();
        assert!(!t.contains("ABCDE") && t.contains("hidden (streamer mode)"), "{t}");
        ui.key(vk::DOWN, true, false);
        ui.key(vk::RETURN, true, false);
        typed(&mut ui, "127.0.0.1:30120");
        let t = ui.menu_text(&Status::default()).unwrap();
        assert!(!t.contains("127.0.0.1") && t.contains("***************_"), "{t}");
        assert_eq!(ui.key(vk::RETURN, true, false), Some(UiAction::Join("127.0.0.1:30120".into())), "still joins");
        let t = ui.menu_text(&Status { line: "connecting to XYZ12-34567...".into(), ..Default::default() });
        assert!(t.is_none() || !t.unwrap().contains("XYZ12"));
        ui.key(vk::F7, true, false);
        let t = ui.menu_text(&Status { line: "looking up room QWERTY...".into(), ..Default::default() }).unwrap();
        assert!(!t.contains("QWERTY"), "{t}");
    }

    #[test]
    fn keys_give_characters() {
        assert_eq!(key_char(0x41, false), Some('a'));
        assert_eq!(key_char(0x41, true), Some('A'));
        assert_eq!(key_char(0x31, true), Some('!'));
        assert_eq!(key_char(0xBA, true), Some(':'));
        assert_eq!(key_char(0x63, false), Some('3'));
        assert_eq!(key_char(vk::F7, false), None);
    }

    #[test]
    fn chat_and_join_flow() {
        let mut ui = Ui::default();
        assert!(!ui.wants_input());
        ui.key(vk::T, true, false);
        assert!(ui.chat_open() && ui.wants_input());
        typed(&mut ui, "Hi /there");
        assert_eq!(ui.key(vk::RETURN, true, false), Some(UiAction::Chat("Hi /there".into())));
        assert!(!ui.wants_input());
        // Menu: down to Join, type an address, enter.
        ui.key(vk::F7, true, false);
        assert!(ui.menu_open());
        ui.key(vk::DOWN, true, false);
        ui.key(vk::RETURN, true, false);
        typed(&mut ui, "127.0.0.1:30120");
        let t = ui.menu_text(&Status::default()).unwrap();
        assert!(t.contains("127.0.0.1:30120_"), "{t}");
        assert_eq!(ui.key(vk::RETURN, true, false), Some(UiAction::Join("127.0.0.1:30120".into())));
        assert_eq!(ui.join_text, "127.0.0.1:30120");
        // Host is the first item.
        ui.key(vk::F7, true, false);
        assert_eq!(ui.key(vk::RETURN, true, false), Some(UiAction::Host));
        // Key ups do nothing.
        assert_eq!(ui.key(vk::F7, false, false), None);
    }

    #[test]
    fn panels_have_the_overlay_format() {
        let mut ui = Ui::default();
        ui.add_chat("ann", "hello\x1fworld", 0xFF0000, 0);
        let t = ui.hud_text(10).unwrap();
        assert_eq!(t, "P\x1f1\x1e#ff0000\x1eann:\x1f6\x1et\x1ehello world");
        assert!(ui.hud_text(CHAT_FADE_MS + 1).is_none(), "faded");
        ui.add_chat("x", &"y".repeat(150), 0xFFFFFF, 0);
        assert_eq!(ui.chat.len(), 4, "a long line is split");
        ui.key(vk::F7, true, false);
        let m = ui.menu_text(&Status { players: vec![(1, "a".into(), 20)], ..Default::default() }).unwrap();
        assert!(m.lines().all(|l| matches!(l.chars().next(), Some('H' | 'T' | 'S' | 'P' | 'R'))), "{m}");
        assert!(m.contains("\nS\x1f1\x1et\x1eHost a server"));
    }
}
