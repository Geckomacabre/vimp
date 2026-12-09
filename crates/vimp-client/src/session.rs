//! Taking the launcher's session (see `vimp_proto::session`): once, from the file the launcher
//! wrote, which is deleted as it is read. vimp.asi calls [`take_from_env`] at start; tests and
//! vimp-ghost call [`take`] with a file they wrote.

use std::path::Path;

use vimp_proto::session::{ENV_FILE, ENV_TOKEN, Session};

/// What the start found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Taken {
    /// No session: story mode.
    None,
    Session(Box<Session>),
    /// A session that may not be used (read, but expired, not this start's, unreadable).
    Refused(String),
}

/// Reads `file`, deletes it, and checks it against `token`.
pub fn take(token: &str, file: &Path, now_s: u64) -> Result<Session, String> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("the session file could not be read ({e})"));
    // One use only, whatever it holds.
    let _ = std::fs::remove_file(file);
    let s = Session::parse(&text?)?;
    s.check(token, now_s)?;
    Ok(s)
}

/// The session this start was given (`VIMP_SESSION`, `VIMP_SESSION_FILE`), if any.
pub fn take_from_env(env: &dyn Fn(&str) -> Option<String>, now_s: u64) -> Taken {
    let Some(token) = env(ENV_TOKEN).filter(|t| !t.trim().is_empty()) else { return Taken::None };
    let Some(file) = env(ENV_FILE).filter(|f| !f.trim().is_empty()) else { return Taken::Refused("the launcher's session file is missing".into()) };
    match take(&token, Path::new(file.trim()), now_s) {
        Ok(s) => Taken::Session(Box::new(s)),
        Err(e) => Taken::Refused(e),
    }
}

/// Joins a join session's server with its password (false for a host session: the embedder
/// starts its server first).
pub fn join(client: &mut crate::Client, s: &Session) -> bool {
    match &s.mode {
        vimp_proto::session::SessionMode::Join { target, password } => {
            client.cfg.password = password.clone();
            client.join(target);
            true
        }
        vimp_proto::session::SessionMode::Host(_) => false,
    }
}

pub fn now_s() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vimp_proto::session::SessionMode;

    #[test]
    fn taken_once() {
        let dir = std::env::temp_dir().join(format!("vimp-session-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("vimp-session.txt");
        let s = Session::new(SessionMode::Join { target: "127.0.0.1:30120".into(), password: "pw".into() }, 1_000);
        std::fs::write(&file, s.encode()).unwrap();
        let path = file.display().to_string();
        let token = s.token.clone();
        let env = |k: &str| match k {
            ENV_TOKEN => Some(token.clone()),
            ENV_FILE => Some(path.clone()),
            _ => None,
        };
        assert_eq!(take_from_env(&env, 1_010), Taken::Session(Box::new(s.clone())));
        assert!(!file.exists(), "deleted as it is read");
        assert!(matches!(take_from_env(&env, 1_010), Taken::Refused(_)), "only once");
        assert_eq!(take_from_env(&|_| None, 1_010), Taken::None, "no session: story mode");
        // Expired or another start's: refused, and still deleted.
        std::fs::write(&file, s.encode()).unwrap();
        assert!(matches!(take_from_env(&env, 1_000 + vimp_proto::session::TTL_S), Taken::Refused(e) if e.contains("expired")));
        assert!(!file.exists());
        std::fs::write(&file, s.encode()).unwrap();
        assert!(take("ffffffffffffffffffffffffffffffff", &file, 1_010).is_err());
        assert!(!file.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
