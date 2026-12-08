//! A pack release, file by file: the `manifest.json` every release carries, the components it is
//! cut into, which files belong to the player, what an installed pack lacks, and the privacy audit
//! a pack passes before it is published.
//!
//! A release is described by its manifest: its version, the protocol its vimp.asi speaks, and for
//! each component (a zip asset of the release) every file's path, size and sha256. The launcher
//! compares the files on disk with it, so any change to any file reaches players, whatever its
//! version says, and only the components with a changed file are downloaded.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Component as PathPart, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The stamp a pack install carries: the manifest of the release installed there. Without it the
/// folder is not a pack install (a developer's folder) and is never updated.
pub const STAMP: &str = "vimp-pack.json";
/// The manifest's asset name in a release.
pub const MANIFEST_ASSET: &str = "manifest.json";
/// The launcher's work folder inside the pack (downloads, the new files, the old ones set aside).
pub const WORK_DIR: &str = ".vimp-update";
pub const LAUNCHER_EXE: &str = "vimp-launcher.exe";
pub const FORMAT: u32 = 1;

/// How an update treats a file that is already there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Policy {
    /// A pack file: replaced whenever it differs.
    #[default]
    Replace,
    /// A default settings file: written only when it is missing.
    IfMissing,
    /// A file the player may edit (a host's server.cfg): replaced only while it is still the
    /// copy the last update installed, so an edited one stays.
    IfUnedited,
}

impl Policy {
    fn is_replace(&self) -> bool {
        *self == Policy::Replace
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    /// Relative to the pack folder, with `/`.
    pub path: String,
    pub size: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Policy::is_replace")]
    pub policy: Policy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Component {
    pub name: String,
    /// The release asset holding this component's files (paths as in the pack).
    pub asset: String,
    pub size: u64,
    pub sha256: String,
    pub files: Vec<FileEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub version: String,
    /// The protocol the release's vimp.asi speaks (None: it does not say).
    #[serde(default)]
    pub protocol: Option<u16>,
    pub components: Vec<Component>,
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Self, String> {
        let m: Manifest = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| format!("the release's manifest could not be read: {e}"))?;
        if m.format != FORMAT {
            return Err(format!("the release's manifest is format {}; this launcher reads format {FORMAT}: download the new pack by hand", m.format));
        }
        for c in &m.components {
            if !is_sha256(&c.sha256) || !safe_asset_name(&c.asset) {
                return Err(format!("the release's manifest has a bad component entry ({})", c.name));
            }
            for f in &c.files {
                if rel_path(&f.path).is_none() || !is_sha256(&f.sha256) {
                    return Err(format!("the release's manifest has a bad file entry ({})", f.path));
                }
            }
        }
        Ok(m)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("a manifest always serializes") + "\n"
    }

    pub fn files(&self) -> impl Iterator<Item = (&Component, &FileEntry)> {
        self.components.iter().flat_map(|c| c.files.iter().map(move |f| (c, f)))
    }

    /// The pack's total size.
    pub fn size(&self) -> u64 {
        self.files().map(|(_, f)| f.size).sum()
    }

    pub fn read_stamp(pack: &Path) -> Option<Result<Self, String>> {
        let text = std::fs::read_to_string(pack.join(STAMP)).ok()?;
        Some(Self::parse(&text))
    }
}

pub fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn safe_asset_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 100 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) && !s.starts_with('.')
}

/// A manifest path as a relative path inside the pack, or None if it would leave it (`..`, a
/// drive, a root, a backslash, an empty part).
pub fn rel_path(p: &str) -> Option<PathBuf> {
    if p.is_empty() || p.contains('\\') || p.contains(':') || p.starts_with('/') {
        return None;
    }
    let mut out = PathBuf::new();
    for part in p.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return None;
        }
        out.push(part);
    }
    out.components().all(|c| matches!(c, PathPart::Normal(_))).then_some(out)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Is the file at `path` exactly this entry?
pub fn matches(path: &Path, size: u64, sha: &str) -> bool {
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() && m.len() == size => sha256_file(path).is_ok_and(|h| h == sha),
        _ => false,
    }
}

// ---------------------------------------------------------------------------------------------
// Player files and components.

/// Files and folders that belong to the player. An update never writes, moves or deletes them;
/// one a release ships (a default settings file) is written only when it is missing.
const PLAYER_FILES: &[&str] = &[
    "game-dir.txt",
    "vimp-launcher.ini",
    "shvi/scripts/vimp.ini",
    "shvi/scripts/vimenu.ini",
    "shvi/scripts/VIMenu-World.ini",
];
const PLAYER_DIRS: &[&str] = &["home", "shvi/scripts/vimp-cache", WORK_DIR];
/// Files a player may edit that still take updates while unedited.
const EDITABLE_FILES: &[&str] = &["shvi/scripts/vimp-server/server.cfg"];

fn eq_path(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn under(path: &str, dir: &str) -> bool {
    path.len() > dir.len() && path[..dir.len()].eq_ignore_ascii_case(dir) && path.as_bytes()[dir.len()] == b'/'
}

/// The update machinery's own files and the player's: never replaced or removed.
pub fn is_player_file(path: &str) -> bool {
    eq_path(path, STAMP) || PLAYER_FILES.iter().any(|p| eq_path(path, p)) || PLAYER_DIRS.iter().any(|d| eq_path(path, d) || under(path, d))
}

/// The policy a file gets, whatever the manifest says: the player's files are only ever
/// written when missing.
pub fn effective_policy(f: &FileEntry) -> Policy {
    if is_player_file(&f.path) { Policy::IfMissing } else { f.policy }
}

/// The policy the publisher gives a pack file.
pub fn default_policy(path: &str) -> Policy {
    if is_player_file(path) {
        Policy::IfMissing
    } else if EDITABLE_FILES.iter().any(|p| eq_path(path, p)) {
        Policy::IfUnedited
    } else {
        Policy::Replace
    }
}

/// The components a release is cut into, in order, so a change to one part only sends that part.
pub const COMPONENTS: &[&str] = &["launcher", "pack-scripts", "larp", "larp-nvidia", "larp-fsr", "larp-d3d12", "shvi-base", "vimp", "vimenu", "source"];

/// Which component a pack file belongs to (None: the publisher refuses the file).
pub fn component_of(path: &str) -> Option<&'static str> {
    let lower = path.to_ascii_lowercase();
    let p = lower.as_str();
    if p == LAUNCHER_EXE {
        return Some("launcher");
    }
    if !p.contains('/') {
        return Some("pack-scripts");
    }
    if let Some(rest) = p.strip_prefix("larp/") {
        return Some(if rest.starts_with("nvidia/") {
            "larp-nvidia"
        } else if rest.starts_with("fsr/") {
            "larp-fsr"
        } else if rest.starts_with("d3d12/") {
            "larp-d3d12"
        } else {
            "larp"
        });
    }
    if let Some(rest) = p.strip_prefix("shvi/") {
        return Some(if rest == "scripts/vimp.asi" || rest.starts_with("scripts/vimp-server/") {
            "vimp"
        } else if rest.starts_with("scripts/vimenu") {
            "vimenu"
        } else {
            "shvi-base"
        });
    }
    if p.starts_with("source/") {
        return Some("source");
    }
    None
}

pub fn asset_name(component: &str) -> String {
    format!("pack-{component}.zip")
}

// ---------------------------------------------------------------------------------------------
// What an installed pack needs.

/// One component to download and the files to take from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Need {
    pub component: Component,
    pub files: Vec<FileEntry>,
}

/// What it takes to bring a pack to a release.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan {
    pub from: Option<String>,
    pub to: String,
    pub needs: Vec<Need>,
    /// Files the installed release shipped that the new one no longer has (and the player has
    /// not changed): set aside with the update and deleted after it.
    pub remove: Vec<String>,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.needs.is_empty() && self.remove.is_empty()
    }

    /// Bytes to download.
    pub fn download_size(&self) -> u64 {
        self.needs.iter().map(|n| n.component.size).sum()
    }

    pub fn file_count(&self) -> usize {
        self.needs.iter().map(|n| n.files.len()).sum()
    }

    /// One line per component, for the player: "larp: 3 files (12.4 MB download)".
    pub fn lines(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .needs
            .iter()
            .map(|n| format!("{}: {} file{} ({} download)", n.component.name, n.files.len(), if n.files.len() == 1 { "" } else { "s" }, size_text(n.component.size)))
            .collect();
        if !self.remove.is_empty() {
            v.push(format!("{} old file{} removed", self.remove.len(), if self.remove.len() == 1 { "" } else { "s" }));
        }
        v
    }
}

pub fn size_text(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1u64 << 20) as f64),
        b if b >= 1 << 10 => format!("{:.0} KB", b as f64 / (1u64 << 10) as f64),
        b => format!("{b} bytes"),
    }
}

/// Compares the pack on disk with `latest`. `installed` is the stamp's manifest (what the last
/// update put there): it tells an edited file from an old one, and which files the pack shipped.
pub fn plan(pack: &Path, installed: Option<&Manifest>, latest: &Manifest) -> Result<Plan, String> {
    let old: HashMap<String, &FileEntry> = installed.map(|m| m.files().map(|(_, f)| (f.path.to_ascii_lowercase(), f)).collect()).unwrap_or_default();
    let mut needs = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for c in &latest.components {
        let mut files = Vec::new();
        for f in &c.files {
            let rel = rel_path(&f.path).ok_or_else(|| format!("bad path in the manifest: {}", f.path))?;
            if !seen.insert(f.path.to_ascii_lowercase()) {
                return Err(format!("the manifest lists {} twice", f.path));
            }
            let local = pack.join(&rel);
            let exists = local.exists();
            let wanted = match effective_policy(f) {
                Policy::IfMissing => !exists,
                Policy::Replace => !matches(&local, f.size, &f.sha256),
                Policy::IfUnedited => {
                    !exists
                        || (!matches(&local, f.size, &f.sha256)
                            && old.get(&f.path.to_ascii_lowercase()).is_some_and(|o| matches(&local, o.size, &o.sha256)))
                }
            };
            if wanted {
                files.push(f.clone());
            }
        }
        if !files.is_empty() {
            needs.push(Need { component: c.clone(), files });
        }
    }
    let mut remove = Vec::new();
    if let Some(inst) = installed {
        for (_, f) in inst.files() {
            if seen.contains(&f.path.to_ascii_lowercase()) || is_player_file(&f.path) || f.policy != Policy::Replace {
                continue;
            }
            if let Some(rel) = rel_path(&f.path)
                && matches(&pack.join(rel), f.size, &f.sha256)
            {
                remove.push(f.path.clone());
            }
        }
    }
    Ok(Plan { from: installed.map(|m| m.version.clone()), to: latest.version.clone(), needs, remove })
}

// ---------------------------------------------------------------------------------------------
// Building a release (the publisher side).

/// A pack file to publish: its path in the pack and where its bytes are now.
#[derive(Debug, Clone)]
pub struct Source {
    pub path: String,
    pub from: PathBuf,
}

/// Every file under `dir`, as pack paths with `/`, sorted. Links are not followed (a junction in
/// a pack folder is refused: a developer's folder, not a pack).
pub fn list_files(dir: &Path) -> Result<Vec<Source>, String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<Source>) -> Result<(), String> {
        let rd = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for e in rd {
            let e = e.map_err(|e| e.to_string())?;
            let ft = e.file_type().map_err(|e| e.to_string())?;
            let p = e.path();
            if ft.is_symlink() || is_link(&p) {
                return Err(format!("{} is a link or junction: publish a real pack folder", p.display()));
            }
            if ft.is_dir() {
                walk(root, &p, out)?;
            } else {
                let rel = p.strip_prefix(root).map_err(|e| e.to_string())?;
                let path = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
                out.push(Source { path, from: p });
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// A junction or symbolic link (Windows reparse point).
pub fn is_link(p: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        std::fs::symlink_metadata(p).is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
    }
    #[cfg(not(windows))]
    {
        std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
    }
}

/// Groups the files into components (in [`COMPONENTS`] order). Fails on a file that belongs to none.
pub fn group(files: &[Source]) -> Result<BTreeMap<usize, (String, Vec<Source>)>, String> {
    let mut out: BTreeMap<usize, (String, Vec<Source>)> = BTreeMap::new();
    for f in files {
        let c = component_of(&f.path).ok_or_else(|| format!("{} belongs to no component (add it to component_of)", f.path))?;
        let i = COMPONENTS.iter().position(|x| *x == c).expect("component_of returns a listed component");
        out.entry(i).or_insert_with(|| (c.to_string(), Vec::new())).1.push(f.clone());
    }
    Ok(out)
}

fn entry_of(f: &Source) -> Result<FileEntry, String> {
    let size = std::fs::metadata(&f.from).map_err(|e| format!("{}: {e}", f.from.display()))?.len();
    let sha256 = sha256_file(&f.from).map_err(|e| format!("{}: {e}", f.from.display()))?;
    Ok(FileEntry { path: f.path.clone(), size, sha256, policy: default_policy(&f.path) })
}

/// Writes a zip of `files` (name in the zip, file on disk).
pub fn write_zip(dest: &Path, files: &[(String, PathBuf)]) -> Result<(), String> {
    use std::io::Write;
    let out = std::fs::File::create(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    let mut z = zip::ZipWriter::new(std::io::BufWriter::new(out));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, from) in files {
        z.start_file(name.as_str(), opts).map_err(|e| e.to_string())?;
        let mut src = std::fs::File::open(from).map_err(|e| format!("{}: {e}", from.display()))?;
        std::io::copy(&mut src, &mut z).map_err(|e| e.to_string())?;
    }
    z.finish().map_err(|e| e.to_string())?.flush().map_err(|e| e.to_string())
}

/// Builds a release from `files` into `out`: one `pack-<component>.zip` per component and
/// `manifest.json`; with `full`, also `VIMP-<version>.zip`, the whole pack in one folder with its
/// stamp, for a first install. `protocol` is what the pack's vimp.asi speaks.
pub fn build_release(files: &[Source], version: &str, protocol: Option<u16>, out: &Path, full: bool) -> Result<Manifest, String> {
    if version.is_empty() || !version.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') {
        return Err("the version must be letters, digits, dots and dashes".into());
    }
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let mut components = Vec::new();
    for (_, (name, group)) in group(files)? {
        let asset = asset_name(&name);
        let zip_path = out.join(&asset);
        write_zip(&zip_path, &group.iter().map(|f| (f.path.clone(), f.from.clone())).collect::<Vec<_>>())?;
        let entries = group.iter().map(entry_of).collect::<Result<Vec<_>, _>>()?;
        let size = std::fs::metadata(&zip_path).map_err(|e| e.to_string())?.len();
        let sha256 = sha256_file(&zip_path).map_err(|e| e.to_string())?;
        components.push(Component { name, asset, size, sha256, files: entries });
    }
    let m = Manifest { format: FORMAT, version: version.to_string(), protocol, components };
    // The publisher's own check: the manifest reads back and every path is a safe one.
    Manifest::parse(&m.to_json())?;
    std::fs::write(out.join(MANIFEST_ASSET), m.to_json()).map_err(|e| e.to_string())?;
    if full {
        let top = format!("VIMP-{version}");
        let stamp = out.join(format!("{top}.{STAMP}"));
        std::fs::write(&stamp, m.to_json()).map_err(|e| e.to_string())?;
        let mut all: Vec<(String, PathBuf)> = files.iter().map(|f| (format!("{top}/{}", f.path), f.from.clone())).collect();
        all.push((format!("{top}/{STAMP}"), stamp.clone()));
        let r = write_zip(&out.join(format!("{top}.zip")), &all);
        let _ = std::fs::remove_file(&stamp);
        r?;
    }
    Ok(m)
}

// ---------------------------------------------------------------------------------------------
// The privacy audit.

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Audit {
    /// Stop the release.
    pub errors: Vec<String>,
    /// Shown, not fatal.
    pub warnings: Vec<String>,
}

/// File names a pack must never carry: player data, logs, saves, secrets and the personal
/// DLSS 5 / ReShade kit.
fn forbidden(path: &str) -> Option<&'static str> {
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    // The settings files under shvi\scripts may ship as defaults (written only when missing);
    // the rest of the player's files never ship.
    if is_player_file(path) && !(lower.starts_with("shvi/scripts/") && name.ends_with(".ini") && !name.eq("vimp.ini")) {
        return Some("a player's own file (game folder, launcher settings, vimp.ini, home\\, cache)");
    }
    if lower.split('/').any(|p| p == "logs" || p == "saves" || p == "savegames") || name.ends_with(".log") || name.ends_with(".dmp") || name.ends_with(".sav") {
        return Some("a log, dump or save");
    }
    if matches!(name, "dxgi.dll" | "renodx-dlss5.addon64" | "nvngx_dlssnr.dll") || lower.split('/').any(|p| p.starts_with("reshade")) {
        return Some("the personal DLSS 5 / ReShade kit");
    }
    if name == ".env" || name.ends_with(".env") || name.ends_with(".pem") || name.ends_with(".pfx") || name.ends_with(".key") || name == "credentials.json" {
        return Some("a secret");
    }
    None
}

const TEXT_EXT: &[&str] = &["txt", "md", "ps1", "psm1", "bat", "cmd", "ini", "cfg", "lua", "json", "toml", "xml", "yml", "yaml", "py", "rs", "cs", "c", "h", "cpp", "hpp", "hlsl", "js", "html", "css", "csv", "log"];

fn is_text_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.rsplit_once('.').is_some_and(|(_, ext)| TEXT_EXT.contains(&ext)) || lower.ends_with("license") || lower.ends_with("readme")
}

/// Names that identify this PC: the Windows user and computer name (when long enough to mean something).
/// One that is part of the project's public GitHub name is not a secret and is left out.
pub fn local_markers() -> Vec<String> {
    let public = crate::update::REPO.split('/').next().unwrap_or("").to_ascii_lowercase();
    ["USERNAME", "COMPUTERNAME"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| s.len() >= 4 && !public.contains(&s.to_ascii_lowercase()))
        .collect()
}

/// Addresses that are fine in text: examples, loopback, any, broadcast and the documentation ranges.
/// 1.0.2.1 is the game's build number, not an address.
fn ip_allowed(ip: [u8; 4]) -> bool {
    matches!(ip, [127, ..] | [0, 0, 0, 0] | [255, 255, 255, 255] | [1, 2, 3, 4] | [1, 0, 2, 1] | [192, 0, 2, _] | [198, 51, 100, _] | [203, 0, 113, _])
}

/// LAN addresses (tests and examples use them; they reach no one outside a home network).
fn ip_lan(ip: [u8; 4]) -> bool {
    matches!(ip, [10, ..] | [192, 168, ..] | [169, 254, ..]) || (ip[0] == 172 && (16..32).contains(&ip[1]))
}

fn ipv4_at(b: &[u8], i: usize) -> Option<([u8; 4], usize)> {
    if i > 0 && (b[i - 1].is_ascii_digit() || b[i - 1] == b'.') {
        return None;
    }
    let mut ip = [0u8; 4];
    let mut j = i;
    for (k, o) in ip.iter_mut().enumerate() {
        let start = j;
        let mut v: u32 = 0;
        while j < b.len() && b[j].is_ascii_digit() && j - start < 3 {
            v = v * 10 + (b[j] - b'0') as u32;
            j += 1;
        }
        if j == start || v > 255 {
            return None;
        }
        *o = v as u8;
        if k < 3 {
            if j >= b.len() || b[j] != b'.' {
                return None;
            }
            j += 1;
        }
    }
    if j < b.len() && (b[j].is_ascii_digit() || (b[j] == b'.' && b.get(j + 1).is_some_and(u8::is_ascii_digit))) {
        return None;
    }
    Some((ip, j))
}

fn line_of(b: &[u8], i: usize) -> &[u8] {
    let s = b[..i].iter().rposition(|c| *c == b'\n').map_or(0, |p| p + 1);
    let e = b[i..].iter().position(|c| *c == b'\n').map_or(b.len(), |p| i + p);
    &b[s..e]
}

fn contains_ci(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle))
}

/// A personal path at `i`: `X:\Users\<name>` (not a `{user}`/`<user>` placeholder), a folder on
/// tools folder (an `Emulators` folder at a drive's root), or a UNC path to another PC's share.
fn personal_path_at(b: &[u8], i: usize) -> Option<usize> {
    let sep = |c: u8| c == b'\\' || c == b'/';
    // X:\Users\name or X:/Users/name (doubled backslashes in source code too)
    if i + 3 < b.len() && b[i].is_ascii_alphabetic() && b[i + 1] == b':' && sep(b[i + 2]) && (i == 0 || !b[i - 1].is_ascii_alphanumeric()) {
        let mut j = i + 2;
        while j < b.len() && sep(b[j]) {
            j += 1;
        }
        let rest = &b[j..];
        for dir in [&b"Users"[..], b"Emulators", b"Documents and Settings"] {
            if rest.len() > dir.len() && rest[..dir.len()].eq_ignore_ascii_case(dir) && sep(rest[dir.len()]) {
                if dir == b"Users" {
                    let mut k = j + dir.len();
                    while k < b.len() && sep(b[k]) {
                        k += 1;
                    }
                    let next = b.get(k).copied().unwrap_or(b' ');
                    if matches!(next, b'{' | b'<' | b'.' | b'%' | b'$' | b' ' | b'"' | b'\'' | b'*') {
                        return None;
                    }
                    let name: Vec<u8> = b[k..].iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'_' || **c == b'-').copied().collect();
                    if [&b"Public"[..], b"Default", b"All Users", b"user", b"name", b"you", b"me", b"x"].iter().any(|n| name.eq_ignore_ascii_case(n)) {
                        return None;
                    }
                }
                return Some(j + dir.len());
            }
        }
    }
    // \\PC\share (two backslashes, a host name, a backslash), not \\?\ or \\.\
    if i + 4 < b.len() && b[i] == b'\\' && b[i + 1] == b'\\' && (i == 0 || b[i - 1] != b'\\') && b[i + 2].is_ascii_alphabetic() {
        let mut j = i + 2;
        while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'-') && j - i < 20 {
            j += 1;
        }
        if j - (i + 2) >= 3 && j < b.len() && b[j] == b'\\' && b.get(j + 1).is_some_and(|c| c.is_ascii_alphanumeric()) {
            let host = &b[i + 2..j];
            // "\\n", "\\t" and other escapes in source code are not hosts.
            if !host.iter().all(|c| c.is_ascii_lowercase()) || contains_ci(host, b"desktop") || contains_ci(host, b"laptop") {
                return Some(j);
            }
        }
    }
    None
}

/// Checks one text file's bytes. `what` names it in the findings.
pub fn audit_text(what: &str, b: &[u8], markers: &[String], out: &mut Audit) {
    let mut found = 0;
    let mut i = 0;
    while i < b.len() && found < 5 {
        if let Some(end) = personal_path_at(b, i) {
            let s = String::from_utf8_lossy(&b[i..(end + 24).min(b.len())]).lines().next().unwrap_or("").to_string();
            out.errors.push(format!("{what}: personal path \"{s}\""));
            found += 1;
            i = end;
            continue;
        }
        if b[i].is_ascii_digit()
            && let Some((ip, end)) = ipv4_at(b, i)
        {
            let line = line_of(b, i);
            let versionish = contains_ci(line, b"version") || contains_ci(line, b"build") || contains_ci(line, b"assembly");
            if !ip_allowed(ip) && !versionish {
                let text = format!("{what}: IP address {}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]);
                if ip_lan(ip) {
                    out.warnings.push(format!("{text} (LAN)"));
                } else {
                    out.errors.push(text);
                    found += 1;
                }
            }
            i = end;
            continue;
        }
        i += 1;
    }
    for m in markers {
        if contains_ci(b, m.as_bytes()) {
            out.errors.push(format!("{what}: contains this PC's user or computer name"));
        }
    }
}

/// The audit of a pack about to be published: names, text files and the text inside zips (source
/// archives). Binaries are not read.
pub fn audit(files: &[Source], markers: &[String]) -> Audit {
    let mut out = Audit::default();
    for f in files {
        if let Some(why) = forbidden(&f.path) {
            out.errors.push(format!("{}: {why}", f.path));
            continue;
        }
        if f.path.eq_ignore_ascii_case(LAUNCHER_EXE) {
            continue;
        }
        let lower = f.path.to_ascii_lowercase();
        if is_text_name(&lower) {
            match std::fs::read(&f.from) {
                Ok(b) => audit_text(&f.path, &b, markers, &mut out),
                Err(e) => out.errors.push(format!("{}: {e}", f.path)),
            }
        } else if lower.ends_with(".zip") {
            audit_zip(&f.path, &f.from, markers, &mut out);
        }
    }
    out
}

fn audit_zip(what: &str, path: &Path, markers: &[String], out: &mut Audit) {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => return out.errors.push(format!("{what}: {e}")),
    };
    let mut z = match zip::ZipArchive::new(file) {
        Ok(z) => z,
        Err(e) => return out.errors.push(format!("{what}: not a readable zip ({e})")),
    };
    for i in 0..z.len() {
        let Ok(mut e) = z.by_index(i) else { continue };
        if e.is_dir() {
            continue;
        }
        let name = e.name().to_string();
        let inner = format!("{what} > {name}");
        // A source tree may hold a default settings file; logs, saves, secrets and the DLSS 5
        // kit are refused there too.
        // Source code that talks to ReShade (its addon headers) is not the ReShade kit.
        let lower_name = name.to_ascii_lowercase();
        let source_code = ["h", "hpp", "c", "cpp", "rs", "md", "txt"].iter().any(|x| lower_name.ends_with(&format!(".{x}")));
        if !is_player_file(&name)
            && let Some(why) = forbidden(&name).filter(|w| !(source_code && w.contains("ReShade")))
        {
            out.errors.push(format!("{inner}: {why}"));
            continue;
        }
        if is_text_name(&name) && e.size() < 16 << 20 {
            let mut b = Vec::new();
            if e.read_to_end(&mut b).is_ok() && !b[..b.len().min(4096)].contains(&0) {
                audit_text(&inner, &b, markers, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vimp-manifest-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn put(dir: &Path, rel: &str, bytes: &[u8]) {
        let p = dir.join(rel_path(rel).unwrap());
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }

    fn entry(path: &str, bytes: &[u8]) -> FileEntry {
        FileEntry { path: path.into(), size: bytes.len() as u64, sha256: sha256_hex(bytes), policy: default_policy(path) }
    }

    fn manifest(version: &str, files: &[(&str, &[u8])]) -> Manifest {
        let mut comps: BTreeMap<&str, Vec<FileEntry>> = BTreeMap::new();
        for (p, b) in files {
            comps.entry(component_of(p).unwrap()).or_default().push(entry(p, b));
        }
        Manifest {
            format: FORMAT,
            version: version.into(),
            protocol: Some(7),
            components: comps.into_iter().map(|(n, files)| Component { name: n.into(), asset: asset_name(n), size: 100, sha256: sha256_hex(n.as_bytes()), files }).collect(),
        }
    }

    #[test]
    fn paths_stay_inside_the_pack() {
        assert!(rel_path("larp/larp.exe").is_some());
        assert!(rel_path("shvi/scripts/vimp-server/resources/[examples]/example/client.lua").is_some());
        for bad in ["", "/etc/x", "../x", "a/../../x", "C:/x", "a\\b", "a//b", "./a"] {
            assert!(rel_path(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn components_cover_the_pack_layout() {
        for (p, c) in [
            ("vimp-launcher.exe", "launcher"),
            ("play.ps1", "pack-scripts"),
            ("AGENT.md", "pack-scripts"),
            ("larp/larp.exe", "larp"),
            ("larp/shader-replace/a.compute.dxil", "larp"),
            ("larp/vcruntime140.dll", "larp"),
            ("larp/nvidia/nvngx_dlss.dll", "larp-nvidia"),
            ("larp/fsr/amd_fidelityfx_loader_dx12.dll", "larp-fsr"),
            ("larp/D3D12/D3D12Core.dll", "larp-d3d12"),
            ("shvi/ScriptHookVI.dll", "shvi-base"),
            ("shvi/scripts/ScriptHookVIDotNet.asi", "shvi-base"),
            ("shvi/dotnet/ScriptHookVIDotNet.dll", "shvi-base"),
            ("shvi/scripts/vimp.asi", "vimp"),
            ("shvi/scripts/vimp-server/server.cfg", "vimp"),
            ("shvi/scripts/vimenu.asi", "vimenu"),
            ("shvi/scripts/vimenu_anims.txt", "vimenu"),
            ("source/vimp-src-bfdc333.zip", "source"),
        ] {
            assert_eq!(component_of(p), Some(c), "{p}");
        }
        assert_eq!(component_of("other/thing.bin"), None);
        assert_eq!(default_policy("shvi/scripts/vimenu.ini"), Policy::IfMissing);
        assert_eq!(default_policy("shvi/scripts/vimp-server/server.cfg"), Policy::IfUnedited);
        assert_eq!(default_policy("larp/larp.exe"), Policy::Replace);
    }

    #[test]
    fn manifest_round_trip_and_checks() {
        let m = manifest("2026.12.07-j", &[("larp/larp.exe", b"MZ1"), ("shvi/scripts/vimenu.ini", b"[menu]")]);
        let text = m.to_json();
        assert!(text.contains("\"policy\": \"if-missing\""), "{text}");
        assert!(!text.contains("\"replace\""), "the default policy is left out: {text}");
        assert_eq!(Manifest::parse(&text).unwrap(), m);
        let mut bad = m.clone();
        bad.components[0].files[0].path = "../evil.dll".into();
        assert!(Manifest::parse(&bad.to_json()).is_err());
        let mut bad = m.clone();
        bad.components[0].asset = "../x.zip".into();
        assert!(Manifest::parse(&bad.to_json()).is_err());
        let mut bad = m;
        bad.format = 2;
        assert!(Manifest::parse(&bad.to_json()).unwrap_err().contains("format 2"));
    }

    #[test]
    fn diff_finds_changed_and_missing_files_only() {
        let d = temp("diff");
        let v1 = manifest("1", &[("larp/larp.exe", b"larp v1"), ("larp/nvidia/nvngx_dlss.dll", b"dlss"), ("shvi/scripts/vimp.asi", b"vimp v1"), ("play.ps1", b"play v1")]);
        for (_, f) in v1.files() {
            let b: &[u8] = match f.path.as_str() {
                "larp/larp.exe" => b"larp v1",
                "larp/nvidia/nvngx_dlss.dll" => b"dlss",
                "shvi/scripts/vimp.asi" => b"vimp v1",
                _ => b"play v1",
            };
            put(&d, &f.path, b);
        }
        assert!(plan(&d, Some(&v1), &v1).unwrap().is_empty(), "the same release: nothing to do");
        let v2 = manifest("2", &[("larp/larp.exe", b"larp v2"), ("larp/nvidia/nvngx_dlss.dll", b"dlss"), ("shvi/scripts/vimp.asi", b"vimp v1"), ("play.ps1", b"play v1"), ("larp/shader-replace/new.dxil", b"new")]);
        let p = plan(&d, Some(&v1), &v2).unwrap();
        assert_eq!(p.needs.len(), 1, "only larp changed: {:?}", p.lines());
        assert_eq!(p.needs[0].component.name, "larp");
        let paths: Vec<&str> = p.needs[0].files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["larp/larp.exe", "larp/shader-replace/new.dxil"]);
        assert!(p.remove.is_empty());
        assert_eq!((p.from.as_deref(), p.to.as_str()), (Some("1"), "2"));
        // A file the player broke counts too: the content decides, not the version.
        put(&d, "shvi/scripts/vimp.asi", b"damaged");
        let p = plan(&d, Some(&v2), &v2).unwrap();
        assert_eq!(p.needs.iter().map(|n| n.component.name.as_str()).collect::<Vec<_>>(), ["larp", "vimp"]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn player_files_and_removed_files() {
        let d = temp("player");
        let v1 = manifest("1", &[("shvi/scripts/vimenu.ini", b"default 1"), ("shvi/scripts/vimp-server/server.cfg", b"cfg 1"), ("larp/old.dll", b"old"), ("larp/edited.dll", b"orig")]);
        // vimenu.ini edited by the player, server.cfg untouched, old.dll as shipped, edited.dll changed.
        put(&d, "shvi/scripts/vimenu.ini", b"my settings");
        put(&d, "shvi/scripts/vimp-server/server.cfg", b"cfg 1");
        put(&d, "larp/old.dll", b"old");
        put(&d, "larp/edited.dll", b"player's own");
        let v2 = manifest("2", &[("shvi/scripts/vimenu.ini", b"default 2"), ("shvi/scripts/vimp-server/server.cfg", b"cfg 2"), ("game-dir.txt", b"C:\\x")]);
        let p = plan(&d, Some(&v1), &v2).unwrap();
        let mut writes: Vec<&str> = p.needs.iter().flat_map(|n| n.files.iter().map(|f| f.path.as_str())).collect();
        writes.sort();
        // server.cfg: unedited, so it takes the update. vimenu.ini: kept. game-dir.txt is missing
        // here, so it would only be written as a default (the audit keeps it out of releases).
        assert_eq!(writes, ["game-dir.txt", "shvi/scripts/vimp-server/server.cfg"]);
        // old.dll went away in v2 and is still as shipped: removed. edited.dll was changed: kept.
        assert_eq!(p.remove, ["larp/old.dll"]);
        // An edited server.cfg stays.
        put(&d, "shvi/scripts/vimp-server/server.cfg", b"sv_hostname mine");
        put(&d, "game-dir.txt", b"D:\\Games");
        let p = plan(&d, Some(&v1), &v2).unwrap();
        assert!(p.needs.is_empty(), "{:?}", p);
        assert_eq!(p.remove, ["larp/old.dll"]);
        // No stamp (unknown installed release): only missing player-editable files are written,
        // and nothing is removed.
        let p = plan(&d, None, &v2).unwrap();
        assert!(p.is_empty(), "{:?}", p);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn player_paths() {
        for p in ["game-dir.txt", "GAME-DIR.TXT", "vimp-launcher.ini", "home/cache/x", "home", "shvi/scripts/vimp.ini", "shvi/scripts/VIMenu-World.ini", "shvi/scripts/vimenu.ini", "shvi/scripts/vimp-cache/a/b", ".vimp-update/new/x", "vimp-pack.json"] {
            assert!(is_player_file(p), "{p}");
        }
        for p in ["homework.txt", "larp/larp.exe", "shvi/scripts/vimp.asi", "shvi/scripts/vimp-cachex"] {
            assert!(!is_player_file(p), "{p}");
        }
    }

    #[test]
    fn audit_names() {
        let d = temp("audit-names");
        let names = [
            "game-dir.txt",
            "vimp-launcher.ini",
            "home/logs/play-1.log",
            "larp/dxgi.dll",
            "larp/renodx-dlss5.addon64",
            "larp/nvidia/nvngx_dlssnr.dll",
            "larp/ReShade.ini",
            "larp/reshade-shaders/x.fx",
            "shvi/scripts/vimp.ini",
            "shvi/scripts/vimp-cache/x.lua",
            "secrets.env",
        ];
        let ok = ["larp/nvidia/nvngx_dlss.dll", "larp/nvidia/nvngx_dlssg.dll", "shvi/scripts/vimenu.ini", "shvi/scripts/VIMenu-World.ini"];
        let mut files = Vec::new();
        for n in names.iter().chain(ok.iter()) {
            put(&d, n, b"x");
            files.push(Source { path: n.to_string(), from: d.join(rel_path(n).unwrap()) });
        }
        let a = audit(&files, &[]);
        for n in names {
            assert!(a.errors.iter().any(|e| e.starts_with(n)), "{n} not flagged: {:?}", a.errors);
        }
        for n in ok {
            assert!(!a.errors.iter().any(|e| e.starts_with(n)), "{n} flagged: {:?}", a.errors);
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn audit_text_finds_paths_and_addresses() {
        let check = |text: &str| {
            let mut a = Audit::default();
            audit_text("t", text.as_bytes(), &["SomePc-77".to_string()], &mut a);
            a.errors
        };
        assert!(check("play.bat -Join 1.2.3.4\nendpoint_add_udp \"0.0.0.0:30120\"\n127.0.0.1\n").is_empty());
        assert!(check("\"assemblyVersion\": \"4.11.0.0\"\n# build 1794606036 (1.0.2.1)\n").is_empty());
        assert!(check("example 192.0.2.1 and 203.0.113.5\n").is_empty());
        // The fixtures below are built at run time, so this file passes its own audit when it
        // ships in a source zip.
        let drive = |rest: &str| format!("{}{rest}", "X:");
        assert_eq!(check(&format!("join {}.64.1.2:30120 (a tailnet address)", 100)).len(), 1);
        assert!(check("lan 192.168.1.20 and 10.0.0.2 in a test\n").is_empty(), "LAN addresses are warnings");
        assert!(check("Series 1.0.2.1 image").is_empty());
        assert_eq!(check(&format!("see {}", drive("\\Emulators\\tools\\x.txt"))).len(), 1);
        assert_eq!(check(&format!("open('{}')", drive("/Emulators/review/x.json"))).len(), 1);
        assert_eq!(check(&drive("\\Users\\Ann\\Desktop")).len(), 1);
        assert_eq!(check(&format!("\"{}\"", drive("\\\\Users\\\\Ann\\\\.cargo"))).len(), 1);
        assert!(check("replace(\"C:\\\\Users\\\\{user}\", \"C:\\\\Users\\\\<user>\") and `C:\\Users\\..`").is_empty());
        assert!(check("a \\\\?\\C:\\long path, \"\\\\n\" escapes, \\\\.\\pipe\\x").is_empty());
        assert_eq!(check(&format!("token in {}Desktop-AB12CD\\share\\secrets", "\\\\")).len(), 1);
        assert_eq!(check("made on somepc-77 today").len(), 1);
    }
}
