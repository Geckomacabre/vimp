//! A small version of FiveM's ACE permissions: `add_ace`, `add_principal` and their removal.
//!
//! - Principals: `player.<id>`, `identifier.<type>:<value>`, groups (`group.admin`) and
//!   `builtin.everyone`; `add_principal child parent` makes `child` inherit `parent`'s aces.
//! - Objects are dotted names (`command.kick`); an ace on `command` covers `command.kick`.
//! - A deny anywhere on the chain wins over an allow.

use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default, Clone)]
pub struct Acl {
    aces: BTreeMap<String, Vec<(String, bool)>>,
    parents: BTreeMap<String, BTreeSet<String>>,
}

fn covers(ace: &str, object: &str) -> bool {
    ace == object || object.starts_with(&format!("{ace}.")) || ace == "*" || ace.is_empty()
}

impl Acl {
    pub fn add_ace(&mut self, principal: &str, object: &str, allow: bool) {
        let l = self.aces.entry(principal.to_string()).or_default();
        l.retain(|(o, _)| o != object);
        l.push((object.to_string(), allow));
    }

    pub fn remove_ace(&mut self, principal: &str, object: &str) {
        if let Some(l) = self.aces.get_mut(principal) {
            l.retain(|(o, _)| o != object);
        }
    }

    pub fn add_principal(&mut self, child: &str, parent: &str) {
        if child != parent {
            self.parents.entry(child.to_string()).or_default().insert(parent.to_string());
        }
    }

    pub fn remove_principal(&mut self, child: &str, parent: &str) {
        if let Some(p) = self.parents.get_mut(child) {
            p.remove(parent);
        }
    }

    /// Every principal `start` stands for (itself, its parents, theirs...) plus everyone.
    fn chain(&self, start: &[String]) -> Vec<String> {
        let mut seen: Vec<String> = Vec::new();
        let mut todo: Vec<String> = start.to_vec();
        todo.push("builtin.everyone".into());
        while let Some(p) = todo.pop() {
            if seen.contains(&p) || seen.len() > 256 {
                continue;
            }
            if let Some(ps) = self.parents.get(&p) {
                todo.extend(ps.iter().cloned());
            }
            seen.push(p);
        }
        seen
    }

    /// Is `object` allowed for these principals?
    pub fn allowed(&self, principals: &[String], object: &str) -> bool {
        let mut allow = false;
        for p in self.chain(principals) {
            for (o, a) in self.aces.get(&p).into_iter().flatten() {
                if covers(o, object) {
                    if !a {
                        return false;
                    }
                    allow = true;
                }
            }
        }
        allow
    }

    /// Runs an ACL console command; None if `cmd` is not one.
    pub fn command(&mut self, cmd: &str, args: &[&str]) -> Option<Result<(), String>> {
        let r = match cmd {
            "add_ace" => match args {
                [p, o, a, ..] => match a.to_ascii_lowercase().as_str() {
                    "allow" => Ok(self.add_ace(p, o, true)),
                    "deny" => Ok(self.add_ace(p, o, false)),
                    _ => Err("usage: add_ace <principal> <object> allow|deny".into()),
                },
                _ => Err("usage: add_ace <principal> <object> allow|deny".into()),
            },
            "remove_ace" => match args {
                [p, o, ..] => Ok(self.remove_ace(p, o)),
                _ => Err("usage: remove_ace <principal> <object>".into()),
            },
            "add_principal" => match args {
                [c, p, ..] => Ok(self.add_principal(c, p)),
                _ => Err("usage: add_principal <child> <parent>".into()),
            },
            "remove_principal" => match args {
                [c, p, ..] => Ok(self.remove_principal(c, p)),
                _ => Err("usage: remove_principal <child> <parent>".into()),
            },
            _ => return None,
        };
        Some(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aces_inherit_and_deny_wins() {
        let mut a = Acl::default();
        a.command("add_ace", &["group.admin", "command", "allow"]).unwrap().unwrap();
        a.command("add_ace", &["group.admin", "command.quit", "deny"]).unwrap().unwrap();
        a.command("add_principal", &["identifier.ip:127.0.0.1", "group.admin"]).unwrap().unwrap();
        let me = vec!["player.1".to_string(), "identifier.ip:127.0.0.1".to_string()];
        let other = vec!["player.2".to_string(), "identifier.ip:10.0.0.2".to_string()];
        assert!(a.allowed(&me, "command.kick"));
        assert!(!a.allowed(&me, "command.quit"));
        assert!(!a.allowed(&me, "commandx"));
        assert!(!a.allowed(&other, "command.kick"));
        a.add_ace("builtin.everyone", "command.help", true);
        assert!(a.allowed(&other, "command.help"));
        assert!(a.command("add_ace", &["x"]).unwrap().is_err());
        assert!(a.command("status", &[]).is_none());
    }
}
