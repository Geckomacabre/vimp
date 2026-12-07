//! Where a resource's files come from: a folder (server) or memory (a client's download).

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

pub trait Files {
    /// Every file, `/`-separated, relative to the resource.
    fn list(&self) -> Vec<String>;
    fn read(&self, path: &str) -> Option<Vec<u8>>;
    fn write(&self, _path: &str, _data: &[u8]) -> bool {
        false
    }
    /// The folder, when there is one.
    fn root(&self) -> Option<PathBuf> {
        None
    }
}

/// A relative path that stays inside its root (no `..`, no absolute parts).
pub fn safe_rel(path: &str) -> Option<PathBuf> {
    let p = Path::new(path.trim_start_matches(['/', '\\']));
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Normal(s) => out.push(s),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

pub struct DirFiles {
    pub root: PathBuf,
}

impl DirFiles {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
}

fn walk(dir: &Path, base: &Path, out: &mut Vec<String>, depth: usize) {
    if depth > 16 || out.len() > 20_000 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        if p.is_dir() {
            walk(&p, base, out, depth + 1);
        } else if let Ok(rel) = p.strip_prefix(base) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

impl Files for DirFiles {
    fn list(&self) -> Vec<String> {
        let mut out = Vec::new();
        walk(&self.root, &self.root, &mut out, 0);
        out.sort();
        out
    }
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        std::fs::read(self.root.join(safe_rel(path)?)).ok()
    }
    fn write(&self, path: &str, data: &[u8]) -> bool {
        let Some(rel) = safe_rel(path) else { return false };
        let p = self.root.join(rel);
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        std::fs::write(p, data).is_ok()
    }
    fn root(&self) -> Option<PathBuf> {
        Some(self.root.clone())
    }
}

#[derive(Default)]
pub struct MemFiles {
    pub files: std::cell::RefCell<BTreeMap<String, Vec<u8>>>,
}

impl MemFiles {
    pub fn new(files: BTreeMap<String, Vec<u8>>) -> Self {
        Self { files: std::cell::RefCell::new(files) }
    }
    pub fn with(list: &[(&str, &str)]) -> Self {
        Self::new(list.iter().map(|(p, d)| (p.to_string(), d.as_bytes().to_vec())).collect())
    }
}

impl Files for MemFiles {
    fn list(&self) -> Vec<String> {
        self.files.borrow().keys().cloned().collect()
    }
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        self.files.borrow().get(path.trim_start_matches("./")).cloned()
    }
    fn write(&self, path: &str, data: &[u8]) -> bool {
        self.files.borrow_mut().insert(path.to_string(), data.to_vec());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_stay_inside() {
        assert_eq!(safe_rel("a/b.lua"), Some(PathBuf::from("a").join("b.lua")));
        assert_eq!(safe_rel("./a.lua"), Some(PathBuf::from("a.lua")));
        assert_eq!(safe_rel("../x"), None);
        assert_eq!(safe_rel("a/../../x"), None);
        assert_eq!(safe_rel("C:/x"), None);
        assert_eq!(safe_rel(""), None);
    }
}
