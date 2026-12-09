//! Is the player's pack complete? The launcher starts the game through the pack's own
//! `play.ps1`, so it needs that script, larp, the vimp plugin (and which protocol it speaks)
//! and the game folder the script will be given.

use std::path::{Path, PathBuf};

pub const PLAY_PS1: &str = "play.ps1";
pub const LARP_EXE: &str = "larp/larp.exe";
pub const VIMP_ASI: &str = "shvi/scripts/vimp.asi";
/// The plugin's settings, beside it.
pub const VIMP_INI: &str = "shvi/scripts/vimp.ini";
pub const GAME_EXE: &str = "game_scarlett_master.exe";
/// Where play.ps1 remembers the game folder.
pub const GAME_DIR_TXT: &str = "game-dir.txt";

/// What the launcher found in a pack.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PackReport {
    pub dir: PathBuf,
    pub play_ps1: bool,
    pub larp_exe: bool,
    pub vimp_asi: bool,
    /// The protocol vimp.asi speaks (None: missing, or built before it carried the tag).
    pub protocol: Option<u16>,
    /// The game folder that will be used ("" if none is known).
    pub game_dir: PathBuf,
    pub game_exe: bool,
    /// vimp.ini's `rendezvous` (used when the launcher's own setting is empty).
    pub ini_rendezvous: String,
}

/// A key's value in an ini text (`key = value`, any section; `;` and `#` lines are comments).
pub fn ini_value(text: &str, key: &str) -> Option<String> {
    text.lines()
        .map(|l| l.trim_start_matches('\u{feff}').trim())
        .filter(|l| !l.starts_with(';') && !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case(key))
        .map(|(_, v)| v.trim().to_string())
}

/// Cleans a folder typed or pasted by a user, or read from game-dir.txt (a UTF-8 BOM, quotes,
/// spaces; a path to the exe means its folder).
pub fn clean_dir(text: &str) -> PathBuf {
    let t = text.trim_start_matches('\u{feff}').trim().trim_matches('"').trim();
    let p = PathBuf::from(t);
    if t.to_ascii_lowercase().ends_with(".exe") { p.parent().map(Path::to_path_buf).unwrap_or(p) } else { p }
}

/// The game folder: the launcher's setting, else what play.ps1 remembered.
pub fn game_dir_of(pack: &Path, setting: &str) -> PathBuf {
    if !setting.trim().is_empty() {
        return clean_dir(setting);
    }
    std::fs::read_to_string(pack.join(GAME_DIR_TXT)).ok().and_then(|t| t.lines().next().map(clean_dir)).unwrap_or_default()
}

pub fn check(pack: &Path, game_dir_setting: &str) -> PackReport {
    let asi = std::fs::read(pack.join(VIMP_ASI)).ok();
    let game_dir = game_dir_of(pack, game_dir_setting);
    PackReport {
        dir: pack.to_path_buf(),
        play_ps1: pack.join(PLAY_PS1).is_file(),
        larp_exe: pack.join(LARP_EXE).is_file(),
        vimp_asi: asi.is_some(),
        protocol: asi.as_deref().and_then(vimp_proto::status::protocol_in),
        game_exe: !game_dir.as_os_str().is_empty() && game_dir.join(GAME_EXE).is_file(),
        game_dir,
        ini_rendezvous: std::fs::read_to_string(pack.join(VIMP_INI)).ok().and_then(|t| ini_value(&t, "rendezvous")).unwrap_or_default(),
    }
}

impl PackReport {
    /// What stops the game from starting, as lines for the user. Empty: ready.
    pub fn problems(&self) -> Vec<String> {
        let mut p = Vec::new();
        let d = self.dir.display();
        if !self.play_ps1 {
            p.push(format!("no {PLAY_PS1} in {d}: set the pack folder in Settings (the folder with play.bat)"));
        }
        if !self.larp_exe {
            p.push(format!("no {LARP_EXE} in the pack"));
        }
        if !self.vimp_asi {
            p.push(format!("no {VIMP_ASI} in the pack"));
        }
        if self.game_dir.as_os_str().is_empty() {
            p.push(format!("no game folder: set it in Settings (the folder with {GAME_EXE})"));
        } else if !self.game_exe {
            p.push(format!("no {GAME_EXE} in {}", self.game_dir.display()));
        }
        p
    }

    pub fn ready(&self) -> bool {
        self.problems().is_empty()
    }

    /// Notes that do not stop the game.
    pub fn notes(&self) -> Vec<String> {
        let mut n = Vec::new();
        match self.protocol {
            None if self.vimp_asi => n.push(format!(
                "this vimp.asi does not say its protocol (an older build): servers are compared with protocol {}",
                vimp_proto::PROTOCOL_VERSION
            )),
            Some(p) if p != vimp_proto::PROTOCOL_VERSION => {
                n.push(format!("the pack's vimp.asi speaks protocol {p}; this launcher was built with {}", vimp_proto::PROTOCOL_VERSION))
            }
            _ => {}
        }
        n
    }

    /// The protocol servers must speak to be joined with this pack.
    pub fn protocol(&self) -> u16 {
        self.protocol.unwrap_or(vimp_proto::PROTOCOL_VERSION)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vimp-launcher-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn touch(p: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }

    #[test]
    fn empty_folder_lists_everything_missing() {
        let d = temp("empty");
        let r = check(&d, "");
        assert!(!r.ready());
        let p = r.problems().join("\n");
        for want in ["play.ps1", "larp/larp.exe", "vimp.asi", "no game folder"] {
            assert!(p.contains(want), "{want} in {p}");
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn complete_pack_with_remembered_game_dir() {
        let d = temp("full");
        let game = d.join("Game Files");
        touch(&d.join(PLAY_PS1), b"#");
        touch(&d.join(LARP_EXE), b"MZ");
        let mut asi = b"MZ\0\0".to_vec();
        asi.extend_from_slice(vimp_proto::PROTOCOL_TAG.as_bytes());
        touch(&d.join(VIMP_ASI), &asi);
        touch(&game.join(GAME_EXE), b"MZ");
        // play.ps1 writes game-dir.txt with PowerShell 5.1's UTF-8: a BOM first.
        touch(&d.join(GAME_DIR_TXT), format!("\u{feff}{}\r\n", game.display()).as_bytes());
        let r = check(&d, "");
        assert_eq!(r.problems(), Vec::<String>::new());
        assert!(r.ready());
        assert_eq!(r.game_dir, game);
        assert_eq!(r.protocol, Some(vimp_proto::PROTOCOL_VERSION));
        assert!(r.notes().is_empty());
        // The setting wins over game-dir.txt; a pasted exe path means its folder.
        let r = check(&d, &format!("\"{}\"", game.join(GAME_EXE).display()));
        assert_eq!(r.game_dir, game);
        let r = check(&d, "Z:\\nowhere");
        assert!(!r.ready());
        assert!(r.problems()[0].contains("no game_scarlett_master.exe"), "{:?}", r.problems());
        // A plugin from before the tag: unknown protocol, still allowed, with a note.
        touch(&d.join(VIMP_ASI), b"MZ old");
        let r = check(&d, "");
        assert!(r.ready());
        assert_eq!(r.protocol, None);
        assert_eq!(r.protocol(), vimp_proto::PROTOCOL_VERSION);
        assert_eq!(r.notes().len(), 1);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn the_plugins_ini_gives_the_rendezvous() {
        let t = "\u{feff}; comment\n[vimp]\nname = Ann\n; rendezvous = commented.example:1\nRendezvous =  rv.example.net:30199 \npublic = 1\n";
        assert_eq!(ini_value(t, "rendezvous").as_deref(), Some("rv.example.net:30199"));
        assert_eq!(ini_value(t, "missing"), None);
        assert_eq!(ini_value("rendezvous =\n", "rendezvous").as_deref(), Some(""));
        let d = temp("pack-vimp-ini");
        touch(&d.join(VIMP_INI), t.as_bytes());
        assert_eq!(check(&d, "").ini_rendezvous, "rv.example.net:30199");
        std::fs::remove_dir_all(&d).unwrap();
        assert_eq!(check(&d, "").ini_rendezvous, "");
    }
}
