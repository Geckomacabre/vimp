//! The player's saves: where a folder keeps them, finding saves in another folder or a zip,
//! importing them and backing them up to a zip.
//!
//! larp (like Darner and the VIctory family) keeps its data dir as
//! `<data>\7952987A\saves\0009000000000001\00000000-0000-0000-0000-00007952987a\`, holding the save
//! containers (`SARC0000~<hash>`, `Player~<hash>`, `SettingsProfileSettings~<hash>`, each a folder
//! with versioned files), and the game's options in `<data>\7952987A\storage\settings\settings.xml`.
//! A pack's data dir is `<pack>\home\data` (play.ps1); a developer's larp folder without the pack
//! layout uses `<folder>\data`. Upstream larp keeps it in `%LOCALAPPDATA%\larp\data`.
//!
//! An import, so that a failure leaves the old saves working:
//!   1. refuse while larp runs (it writes the saves);
//!   2. copy the current saves (and settings.xml) to `saves-backup-<yyyyMMdd-HHmmss>\` beside the
//!      data dir, laid out like the data dir, so copying it back undoes the import;
//!   3. copy the chosen containers into a staging folder beside the data dir (same drive);
//!   4. move each same-named container aside and the new one into place; any failure puts every
//!      moved one back. Other files are never deleted.

use std::io::{Read, Write};
use std::path::{Component as PathPart, Path, PathBuf};
use std::time::Duration;

use crate::manifest;

/// The game's title id: the folder under the data dir.
pub const TITLE: &str = "7952987A";
/// The user and profile folders larp keeps the containers in, under `saves`.
pub const USER: &str = "0009000000000001";
pub const PROFILE: &str = "00000000-0000-0000-0000-00007952987a";
/// Folders not searched below the picked one (big, or never holding saves).
const SKIP: &[&str] = &["logs", "larp", "shvi", "target", ".git", "source", "node_modules", "temp", "cloudcache", "dlss5-kit", "nvidia-sdk", "shader-replace", manifest::WORK_DIR];
/// How deep below the picked folder the search goes (layout prefix, the saves path, inside a container).
const MAX_DEPTH: usize = 12;
/// Most files and folders a search looks at.
const MAX_ITEMS: usize = 80_000;

// ---------------------------------------------------------------------------------------------
// Local time, without a time crate.

/// A local date and time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct When {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl std::fmt::Display for When {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:04}-{:02}-{:02} {:02}:{:02}", self.year, self.month, self.day, self.hour, self.minute)
    }
}

#[cfg(windows)]
mod win {
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    pub struct SystemTime {
        pub year: u16,
        pub month: u16,
        pub day_of_week: u16,
        pub day: u16,
        pub hour: u16,
        pub minute: u16,
        pub second: u16,
        pub ms: u16,
    }
    #[repr(C)]
    pub struct FileTime {
        pub low: u32,
        pub high: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn GetLocalTime(st: *mut SystemTime);
        pub fn FileTimeToSystemTime(ft: *const FileTime, st: *mut SystemTime) -> i32;
        pub fn SystemTimeToTzSpecificLocalTime(tz: *const core::ffi::c_void, utc: *const SystemTime, local: *mut SystemTime) -> i32;
    }
    impl SystemTime {
        pub fn when(&self) -> super::When {
            super::When { year: self.year, month: self.month as u8, day: self.day as u8, hour: self.hour as u8, minute: self.minute as u8, second: self.second as u8 }
        }
    }
}

impl When {
    /// Now, local time.
    pub fn now() -> Self {
        #[cfg(windows)]
        {
            let mut st = win::SystemTime::default();
            // SAFETY: GetLocalTime fills the struct it is given.
            unsafe { win::GetLocalTime(&mut st) };
            st.when()
        }
        #[cfg(not(windows))]
        {
            Self::of(std::time::SystemTime::now())
        }
    }

    /// A file time, local time.
    pub fn of(t: std::time::SystemTime) -> Self {
        let Ok(d) = t.duration_since(std::time::UNIX_EPOCH) else { return Self::default() };
        #[cfg(windows)]
        {
            // 100 ns intervals since 1601-01-01.
            let ft = d.as_nanos() / 100 + 116_444_736_000_000_000;
            let ft = win::FileTime { low: ft as u32, high: (ft >> 32) as u32 };
            let mut utc = win::SystemTime::default();
            let mut local = win::SystemTime::default();
            // SAFETY: both calls read and write the structs they are given.
            let ok = unsafe { win::FileTimeToSystemTime(&ft, &mut utc) != 0 && win::SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) != 0 };
            if ok {
                return local.when();
            }
        }
        Self::utc(d.as_secs() as i64)
    }

    /// Seconds since 1970 as a UTC date (days to civil date: H. Hinnant's algorithm).
    pub fn utc(secs: i64) -> Self {
        let days = secs.div_euclid(86_400);
        let rem = secs.rem_euclid(86_400);
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        Self { year: year as u16, month: month as u8, day: day as u8, hour: (rem / 3600) as u8, minute: (rem / 60 % 60) as u8, second: (rem % 60) as u8 }
    }

    /// `yyyyMMdd-HHmmss`, for folder and file names.
    pub fn stamp(&self) -> String {
        format!("{:04}{:02}{:02}-{:02}{:02}{:02}", self.year, self.month, self.day, self.hour, self.minute, self.second)
    }

    fn of_zip(t: zip::DateTime) -> Self {
        Self { year: t.year(), month: t.month(), day: t.day(), hour: t.hour(), minute: t.minute(), second: t.second() }
    }

    fn to_zip(self) -> zip::DateTime {
        zip::DateTime::from_date_and_time(self.year, self.month, self.day, self.hour, self.minute, self.second.min(58)).unwrap_or_default()
    }
}

// ---------------------------------------------------------------------------------------------
// Where a folder keeps its saves.

/// The data dir of a pack (`home\data`) or of a developer's larp folder (`data`), and the folder
/// beside it that holds the cache, the backups and the import's staging folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// `<pack>\home`, or the developer's folder itself.
    pub root: PathBuf,
    pub data: PathBuf,
}

impl Layout {
    /// A pack (stamped, or with `home\`, or new) uses `home\data`; a folder with `data\7952987A`
    /// and no `home\` is a developer's larp folder and uses `data`.
    pub fn of(folder: &Path) -> Self {
        let home = folder.join("home");
        let pack = folder.join(manifest::STAMP).is_file() || home.is_dir() || !folder.join("data").join(TITLE).is_dir();
        let root = if pack { home } else { folder.to_path_buf() };
        Self { data: root.join("data"), root }
    }

    /// `<data>\7952987A\saves`: everything that is backed up.
    pub fn saves(&self) -> PathBuf {
        self.data.join(TITLE).join("saves")
    }

    /// The folder holding the containers.
    pub fn profile(&self) -> PathBuf {
        self.saves().join(USER).join(PROFILE)
    }

    pub fn settings_xml(&self) -> PathBuf {
        self.data.join(TITLE).join("storage").join("settings").join("settings.xml")
    }

    /// The shader cache.
    pub fn cache(&self) -> PathBuf {
        self.root.join("cache")
    }

    /// The containers there now.
    pub fn containers(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.profile())
            .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| is_container_name(n)).collect())
            .unwrap_or_default();
        v.sort();
        v
    }
}

/// `%LOCALAPPDATA%\larp` when upstream larp has saves there.
pub fn public_larp_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).and_then(|b| public_larp_in(&b))
}

/// `<base>\larp` when it holds `data\7952987A\saves`.
pub fn public_larp_in(base: &Path) -> Option<PathBuf> {
    let d = base.join("larp");
    d.join("data").join(TITLE).join("saves").is_dir().then_some(d)
}

/// A save container's name: `SARC0015~f3ad35e1a05a7da0`, `Player~333dc56ddffd8ea0`, ...
pub fn is_container_name(name: &str) -> bool {
    let Some((a, b)) = name.split_once('~') else { return false };
    a.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && a.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && b.len() >= 8
        && b.chars().all(|c| c.is_ascii_hexdigit())
}

/// Why the saves cannot be written now: larp from this folder, or any larp, is running (play.ps1
/// also refuses to start a second larp).
pub fn game_running(folder: &Path) -> Option<String> {
    if crate::update::larp_running(folder) {
        return Some("the game is running from this folder: close it first".into());
    }
    if larp_process_running() {
        return Some("larp is running: close the game first (it writes the saves while it runs)".into());
    }
    None
}

/// Is any larp.exe running?
pub fn larp_process_running() -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut c = std::process::Command::new("tasklist");
        c.args(["/FI", "IMAGENAME eq larp.exe", "/NH", "/FO", "CSV"]).creation_flags(CREATE_NO_WINDOW);
        c.stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        c.output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).to_ascii_lowercase().contains("\"larp.exe\""))
    }
    #[cfg(not(windows))]
    {
        false
    }
}

// ---------------------------------------------------------------------------------------------
// Finding saves in a folder or a zip.

/// Where saves are imported from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    Dir(PathBuf),
    Zip(PathBuf),
}

/// What kind of folder the saves were found in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An older VIMP pack: `home\data\7952987A\saves\...`.
    Pack,
    /// A larp, Darner or VIctory home or data folder: `...\7952987A\saves\...`.
    Larp,
    /// A folder holding the containers.
    Folder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    pub name: String,
    /// Its path in the source ('/' separated).
    pub rel: String,
    pub dir: bool,
    pub size: u64,
    pub files: usize,
    /// Its newest file.
    pub modified: Option<When>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cache {
    pub dir: PathBuf,
    pub files: usize,
    pub size: u64,
}

/// Saves found in a folder or zip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub origin: Origin,
    pub kind: Kind,
    /// The folder holding the containers, in the source ('/' separated, "" for the top).
    pub profile: String,
    pub containers: Vec<Container>,
    /// settings.xml in the source, when there is one.
    pub settings: Option<String>,
    /// An older pack's shader cache (`home\cache`).
    pub cache: Option<Cache>,
}

impl Found {
    /// Where the containers are, for the player.
    pub fn location(&self) -> String {
        let os = |rel: &str| rel.replace('/', "\\");
        match &self.origin {
            Origin::Dir(d) if self.profile.is_empty() => d.display().to_string(),
            Origin::Dir(d) => d.join(os(&self.profile)).display().to_string(),
            Origin::Zip(z) if self.profile.is_empty() => z.display().to_string(),
            Origin::Zip(z) => format!("{} > {}", z.display(), os(&self.profile)),
        }
    }

    pub fn describe(&self) -> &'static str {
        match (&self.origin, self.kind) {
            (Origin::Zip(_), _) => "a zip",
            (_, Kind::Pack) => "an older VIMP pack",
            (_, Kind::Larp) => "a larp, Darner or VIctory folder",
            (_, Kind::Folder) => "a save folder",
        }
    }

    pub fn size(&self) -> u64 {
        self.containers.iter().map(|c| c.size).sum()
    }
}

#[derive(Debug, Clone)]
struct Item {
    rel: String,
    dir: bool,
    size: u64,
    modified: Option<When>,
}

fn parent_of(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(p, _)| p)
}

fn name_of(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

fn skip_dir(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    SKIP.contains(&l.as_str()) || l == "cache" || l.starts_with("cache-") || l.starts_with(".saves-import")
}

const TOO_MANY: &str = "this folder has too many files to search: pick the folder with the saves in it";

fn walk(root: &Path) -> Result<Vec<Item>, String> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), String::new(), 0usize)];
    while let Some((dir, rel, depth)) = stack.pop() {
        let rd = match std::fs::read_dir(&dir) {
            Ok(r) => r,
            Err(e) if depth == 0 => return Err(format!("{}: {e}", dir.display())),
            Err(_) => continue,
        };
        for e in rd.flatten() {
            let path = e.path();
            if manifest::is_link(&path) {
                continue;
            }
            let Ok(md) = std::fs::symlink_metadata(&path) else { continue };
            let name = e.file_name().to_string_lossy().into_owned();
            let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            if md.is_dir() {
                if skip_dir(&name) {
                    continue;
                }
                out.push(Item { rel: r.clone(), dir: true, size: 0, modified: None });
                if depth + 1 < MAX_DEPTH {
                    stack.push((path, r, depth + 1));
                }
            } else {
                out.push(Item { rel: r, dir: false, size: md.len(), modified: md.modified().ok().map(When::of) });
            }
            if out.len() > MAX_ITEMS {
                return Err(TOO_MANY.into());
            }
        }
    }
    Ok(out)
}

/// A zip entry's safe path, '/' separated (None: unsafe, empty or a link).
fn zip_rel<R: Read>(e: &zip::read::ZipFile<'_, R>) -> Option<String> {
    if e.is_symlink() {
        return None;
    }
    let p = e.enclosed_name()?;
    let parts: Vec<String> = p
        .components()
        .filter_map(|c| match c {
            PathPart::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn open_zip(path: &Path) -> Result<zip::ZipArchive<std::fs::File>, String> {
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    zip::ZipArchive::new(f).map_err(|e| format!("{} is not a zip that can be read ({e})", path.display()))
}

fn zip_items(path: &Path) -> Result<Vec<Item>, String> {
    let mut z = open_zip(path)?;
    let mut items: std::collections::BTreeMap<String, Item> = std::collections::BTreeMap::new();
    if z.len() > MAX_ITEMS {
        return Err("this zip has too many files to search".into());
    }
    for i in 0..z.len() {
        let Ok(e) = z.by_index_raw(i) else { continue };
        let Some(rel) = zip_rel(&e) else { continue };
        let mut at = 0;
        while let Some(k) = rel[at..].find('/') {
            let d = &rel[..at + k];
            items.entry(d.to_string()).or_insert_with(|| Item { rel: d.to_string(), dir: true, size: 0, modified: None });
            at += k + 1;
        }
        let item = if e.is_dir() { Item { rel: rel.clone(), dir: true, size: 0, modified: None } } else { Item { rel: rel.clone(), dir: false, size: e.size(), modified: e.last_modified().map(When::of_zip) } };
        if item.dir {
            items.entry(rel).or_insert(item);
        } else {
            items.insert(rel, item);
        }
    }
    Ok(items.into_values().collect())
}

/// What is expected when nothing is found.
pub const EXPECTED: &str = "no saves found there. Expected folders named like SARC0015~... and Player~... (save containers), \
     for example in data\\7952987A\\saves\\0009000000000001\\00000000-0000-0000-0000-00007952987a, \
     an older pack's home folder, or a zip of one of these";

/// Where `pat` starts in `lower` at a folder boundary.
fn at_folder(lower: &str, pat: &str) -> Option<usize> {
    if lower.starts_with(pat) {
        return Some(0);
    }
    lower.find(&format!("/{pat}")).map(|i| i + 1)
}

/// A pack's saves: `<...>home/data/7952987A/saves/`; the index of `home`.
fn pack_at(lower: &str) -> Option<usize> {
    at_folder(lower, &format!("home/data/{}/saves/", TITLE.to_ascii_lowercase()))
}

/// How a set of saves is preferred: a pack's, then a data dir's, then the rest.
fn rank(profile: &str) -> u8 {
    let l = profile.to_ascii_lowercase();
    let t = TITLE.to_ascii_lowercase();
    if pack_at(&l).is_some() {
        0
    } else if at_folder(&l, &format!("data/{t}/saves/")).is_some() {
        1
    } else if l.is_empty() || l.starts_with(&format!("{t}/saves/")) || l.starts_with("saves/") || !l.contains('/') {
        2
    } else {
        3
    }
}

fn is_backup(profile: &str) -> bool {
    profile.split('/').any(|c| c.to_ascii_lowercase().contains("backup"))
}

/// Picks the set of saves in a listing.
fn choose(items: &[Item]) -> Result<String, String> {
    let mut cands: Vec<&str> = items
        .iter()
        .filter(|i| is_container_name(name_of(&i.rel)))
        .map(|i| parent_of(&i.rel))
        .filter(|p| !p.split('/').any(is_container_name))
        .collect();
    cands.sort();
    cands.dedup();
    if cands.is_empty() {
        return Err(EXPECTED.into());
    }
    // Backups (larp-home's data-backup-*, a pack's saves-backup-*) only when nothing else is there.
    let main: Vec<&str> = cands.iter().copied().filter(|p| !is_backup(p)).collect();
    let pool = if main.is_empty() { cands } else { main };
    let best = pool.iter().map(|p| rank(p)).min().unwrap_or(3);
    let top: Vec<&str> = pool.into_iter().filter(|p| rank(p) == best).collect();
    match top.as_slice() {
        [one] => Ok(one.to_string()),
        many => Err(format!(
            "saves were found in {} places here; pick one of these folders: {}",
            many.len(),
            many.iter().take(6).map(|p| if p.is_empty() { ".".to_string() } else { p.replace('/', "\\") }).collect::<Vec<_>>().join(", ")
        )),
    }
}

fn cache_info(dir: &Path) -> Option<Cache> {
    if !dir.is_dir() || manifest::is_link(dir) {
        return None;
    }
    let (mut files, mut size) = (0usize, 0u64);
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            let Ok(md) = std::fs::symlink_metadata(&p) else { continue };
            if manifest::is_link(&p) {
                continue;
            }
            if md.is_dir() {
                stack.push(p);
            } else {
                files += 1;
                size += md.len();
            }
        }
    }
    (files > 0).then(|| Cache { dir: dir.to_path_buf(), files, size })
}

/// Finds the saves in a folder or a .zip: an older pack, a larp/Darner/VIctory home or data folder,
/// the saves folder itself, a folder of containers, or any of these up to several levels down
/// (a converted console export).
pub fn find(path: &Path) -> Result<Found, String> {
    let path = crate::pack::clean_dir(&path.display().to_string());
    let is_zip = path.is_file() && path.extension().is_some_and(|x| x.eq_ignore_ascii_case("zip"));
    if path.is_dir() && path.file_name().is_some_and(|n| is_container_name(&n.to_string_lossy())) {
        return Err(format!("that is a single save ({}): pick the folder it is in", path.display()));
    }
    let (origin, items) = if is_zip {
        (Origin::Zip(path.clone()), zip_items(&path)?)
    } else if path.is_dir() {
        (Origin::Dir(path.clone()), walk(&path)?)
    } else if path.is_file() {
        return Err(format!("{} is a file: pick a folder or a .zip", path.display()));
    } else {
        return Err(format!("{} was not found", path.display()));
    };
    let profile = choose(&items)?;
    let lower = profile.to_ascii_lowercase();
    let t = format!("{}/saves/", TITLE.to_ascii_lowercase());
    let kind = if pack_at(&lower).is_some() {
        Kind::Pack
    } else if lower.contains(&t) || lower.starts_with("saves/") {
        Kind::Larp
    } else {
        Kind::Folder
    };
    let mut containers = Vec::new();
    for it in items.iter().filter(|i| parent_of(&i.rel) == profile && is_container_name(name_of(&i.rel))) {
        let (size, files, modified) = if it.dir {
            let prefix = format!("{}/", it.rel);
            items.iter().filter(|x| !x.dir && x.rel.starts_with(&prefix)).fold((0u64, 0usize, None::<When>), |(s, n, m), x| (s + x.size, n + 1, m.max(x.modified)))
        } else {
            (it.size, 1, it.modified)
        };
        containers.push(Container { name: name_of(&it.rel).to_string(), rel: it.rel.clone(), dir: it.dir, size, files, modified });
    }
    containers.sort_by_key(|c| c.name.to_ascii_lowercase());
    // settings.xml: <...>\7952987A\storage\settings\settings.xml beside <...>\7952987A\saves.
    let settings = lower.find(&t).and_then(|i| {
        let want = format!("{}{}/storage/settings/settings.xml", &profile[..i], &profile[i..i + TITLE.len()]);
        items.iter().find(|x| !x.dir && x.rel.eq_ignore_ascii_case(&want)).map(|x| x.rel.clone())
    });
    let cache = match (&origin, kind) {
        (Origin::Dir(d), Kind::Pack) => pack_at(&lower).and_then(|i| cache_info(&d.join(rel_path(&profile[..i])).join("home").join("cache"))),
        _ => None,
    };
    Ok(Found { origin, kind, profile, containers, settings, cache })
}

// ---------------------------------------------------------------------------------------------
// Copying.

fn rel_path(rel: &str) -> PathBuf {
    rel.split('/').filter(|s| !s.is_empty()).collect()
}

/// Copies a file or a folder tree (links are skipped).
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<u64> {
    let md = std::fs::symlink_metadata(from)?;
    if manifest::is_link(from) {
        return Ok(0);
    }
    if md.is_file() {
        if let Some(p) = to.parent() {
            std::fs::create_dir_all(p)?;
        }
        return std::fs::copy(from, to).map(|_| 1);
    }
    std::fs::create_dir_all(to)?;
    let mut n = 0;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        n += copy_tree(&e.path(), &to.join(e.file_name()))?;
    }
    Ok(n)
}

fn files_in(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), String::new())];
    while let Some((d, rel)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if manifest::is_link(&p) {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            let r = if rel.is_empty() { name } else { format!("{rel}/{name}") };
            if p.is_dir() {
                stack.push((p, r));
            } else {
                out.push((r, p));
            }
        }
    }
    out.sort();
    out
}

fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if tries < 5 && from.exists() && e.kind() != std::io::ErrorKind::NotFound => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(e),
        }
    }
}

/// `base`, or `base-2`, `base-3`, ... if that exists.
fn unused(base: PathBuf) -> PathBuf {
    if !base.exists() {
        return base;
    }
    (2..1000).map(|n| PathBuf::from(format!("{}-{n}", base.display()))).find(|p| !p.exists()).unwrap_or(base)
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// Copies this folder's saves (and settings.xml) to `saves-backup-<time>\` beside the data dir,
/// laid out like the data dir. None: there was nothing to back up.
pub fn backup_now(layout: &Layout, now: When) -> Result<Option<PathBuf>, String> {
    let saves = layout.saves();
    let settings = layout.settings_xml();
    let has_saves = !files_in(&saves).is_empty();
    let has_settings = settings.is_file();
    if !has_saves && !has_settings {
        return Ok(None);
    }
    let dir = unused(layout.root.join(format!("saves-backup-{}", now.stamp())));
    let r = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(&dir)?;
        if has_saves {
            copy_tree(&saves, &dir.join(TITLE).join("saves"))?;
        }
        if has_settings {
            copy_tree(&settings, &dir.join(TITLE).join("storage").join("settings").join("settings.xml"))?;
        }
        let text = format!(
            "The saves this folder had on {now}, before saves were imported.\r\n\r\n\
             To go back: close the game, then copy the {TITLE} folder that is here into\r\n  {}\r\n\
             and let it replace the files.\r\n",
            layout.data.display()
        );
        std::fs::write(dir.join("HOW-TO-RESTORE.txt"), text)
    })();
    if let Err(e) = r {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(format!("the current saves could not be backed up ({e}), so nothing was changed"));
    }
    Ok(Some(dir))
}

/// Copies what an import brings into `staged`: `c\<container>`, `settings.xml`, `cache\...`.
fn stage(found: &Found, opts: Options, staged: &Path, progress: &mut dyn FnMut(String)) -> Result<(), String> {
    let cdir = staged.join("c");
    std::fs::create_dir_all(&cdir).map_err(|e| format!("{}: {e}", cdir.display()))?;
    match &found.origin {
        Origin::Dir(root) => {
            for c in &found.containers {
                progress(format!("copying {}", c.name));
                copy_tree(&root.join(rel_path(&c.rel)), &cdir.join(&c.name)).map_err(|e| format!("{}: {e}", c.name))?;
            }
            if opts.settings
                && let Some(s) = &found.settings
            {
                std::fs::copy(root.join(rel_path(s)), staged.join("settings.xml")).map_err(|e| format!("settings.xml: {e}"))?;
            }
            if opts.cache
                && let Some(c) = &found.cache
            {
                progress(format!("copying the shader cache ({})", manifest::size_text(c.size)));
                copy_tree(&c.dir, &staged.join("cache")).map_err(|e| format!("the shader cache: {e}"))?;
            }
        }
        Origin::Zip(path) => {
            progress("unpacking".into());
            let mut z = open_zip(path)?;
            let settings = if opts.settings { found.settings.clone() } else { None };
            for i in 0..z.len() {
                let mut e = z.by_index(i).map_err(|e| format!("{}: {e}", path.display()))?;
                let Some(rel) = zip_rel(&e) else { continue };
                let dest = if settings.as_deref() == Some(rel.as_str()) && !e.is_dir() {
                    staged.join("settings.xml")
                } else if let Some(c) = found.containers.iter().find(|c| rel == c.rel || rel.starts_with(&format!("{}/", c.rel))) {
                    cdir.join(&c.name).join(rel_path(&rel[c.rel.len()..]))
                } else {
                    continue;
                };
                if e.is_dir() {
                    std::fs::create_dir_all(&dest).map_err(|x| format!("{}: {x}", dest.display()))?;
                    continue;
                }
                if let Some(p) = dest.parent() {
                    std::fs::create_dir_all(p).map_err(|x| format!("{}: {x}", p.display()))?;
                }
                let mut out = std::fs::File::create(&dest).map_err(|x| format!("{}: {x}", dest.display()))?;
                std::io::copy(&mut e, &mut out).map_err(|x| format!("{rel}: {x}"))?;
            }
        }
    }
    Ok(())
}

/// What an import brings besides the containers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Options {
    /// settings.xml (the game's options).
    pub settings: bool,
    /// An older pack's shader cache.
    pub cache: bool,
}

/// What an import is told by its caller.
pub struct Hooks<'a> {
    /// Asked before anything is written and again before anything is moved: Some(why) stops.
    pub stop: &'a dyn Fn() -> Option<String>,
    /// Tests: fail the move of this item (a container's name, or "settings.xml").
    pub fail_move: Option<&'a dyn Fn(&str) -> bool>,
    pub progress: &'a mut dyn FnMut(String),
}

/// What an import did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    pub from: String,
    pub containers: Vec<String>,
    pub settings: bool,
    pub cache_files: usize,
    /// Where the old saves went (None: there were none).
    pub backup: Option<PathBuf>,
    pub data: PathBuf,
    pub notes: Vec<String>,
}

impl Imported {
    /// For the player: what was imported, where the backup is, how to undo.
    pub fn message(&self) -> String {
        let mut m = format!(
            "Imported {} save{} ({}){} from {}.",
            self.containers.len(),
            if self.containers.len() == 1 { "" } else { "s" },
            self.containers.join(", "),
            match (self.settings, self.cache_files) {
                (true, 0) => " and settings.xml".to_string(),
                (true, n) => format!(", settings.xml and the shader cache ({n} files)"),
                (false, 0) => String::new(),
                (false, n) => format!(" and the shader cache ({n} files)"),
            },
            self.from
        );
        match &self.backup {
            Some(b) => m.push_str(&format!(
                " Your old saves are backed up in {}. To undo: close the game and copy the {TITLE} folder from there into {}, replacing the files.",
                b.display(),
                self.data.display()
            )),
            None => m.push_str(" This folder had no saves before, so there was nothing to back up."),
        }
        for n in &self.notes {
            m.push(' ');
            m.push_str(n);
        }
        m
    }
}

/// One step of the move: `dest` was put in place from `src`, the old one set aside at `aside`.
struct Moved {
    src: PathBuf,
    dest: PathBuf,
    aside: Option<PathBuf>,
}

/// Puts back what `done` moved, newest first. False: something could not be put back.
fn roll_back(done: Vec<Moved>) -> bool {
    let mut ok = true;
    for m in done.into_iter().rev() {
        ok &= rename(&m.dest, &m.src).is_ok();
        if let Some(a) = &m.aside {
            ok &= rename(a, &m.dest).is_ok();
        }
    }
    ok
}

/// Imports `found` into the folder whose saves are at `layout`: backup first, staged copy, then
/// a move into place with rollback (see the module's notes).
pub fn import(layout: &Layout, found: &Found, opts: Options, hooks: Hooks<'_>, now: When) -> Result<Imported, String> {
    let Hooks { stop, fail_move, progress } = hooks;
    if let Some(why) = stop() {
        return Err(why);
    }
    if found.containers.is_empty() {
        return Err(EXPECTED.into());
    }
    if let Origin::Dir(root) = &found.origin
        && same_dir(&root.join(rel_path(&found.profile)), &layout.profile())
    {
        return Err("those are this folder's own saves: nothing to import".into());
    }
    progress("backing up the current saves".into());
    let backup = backup_now(layout, now)?;
    let kept = backup.as_ref().map(|b| format!(" (the backup made first is in {})", b.display())).unwrap_or_default();

    let staging = unused(layout.root.join(format!(".saves-import-{}", now.stamp())));
    let staged = staging.join("new");
    let old = staging.join("old");
    if let Err(e) = stage(found, opts, &staged, progress) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("the saves could not be copied ({e}), so nothing was changed{kept}"));
    }
    if let Some(why) = stop() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("{why}; nothing was changed{kept}"));
    }

    progress("putting the saves in place".into());
    let profile = layout.profile();
    let mut moves: Vec<(String, PathBuf, PathBuf)> = found.containers.iter().map(|c| (c.name.clone(), staged.join("c").join(&c.name), profile.join(&c.name))).collect();
    let settings = opts.settings && staged.join("settings.xml").is_file();
    if settings {
        moves.push(("settings.xml".into(), staged.join("settings.xml"), layout.settings_xml()));
    }
    let mut done: Vec<Moved> = Vec::new();
    for (i, (name, src, dest)) in moves.iter().enumerate() {
        let step = || -> std::io::Result<Option<PathBuf>> {
            if let Some(p) = dest.parent() {
                std::fs::create_dir_all(p)?;
            }
            if fail_move.is_some_and(|f| f(name)) {
                return Err(std::io::Error::other("test failure"));
            }
            let aside = if std::fs::symlink_metadata(dest).is_ok() {
                std::fs::create_dir_all(&old)?;
                let a = old.join(i.to_string());
                rename(dest, &a)?;
                Some(a)
            } else {
                None
            };
            if let Err(e) = rename(src, dest) {
                if let Some(a) = &aside {
                    let _ = rename(a, dest);
                }
                return Err(e);
            }
            Ok(aside)
        };
        match step() {
            Ok(aside) => done.push(Moved { src: src.clone(), dest: dest.clone(), aside }),
            Err(e) => {
                if roll_back(done) {
                    let _ = std::fs::remove_dir_all(&staging);
                    return Err(format!(
                        "{name} could not be put in place ({e}), so the saves were left as they were{kept}. If a program has a save open, close it and try again."
                    ));
                }
                return Err(format!(
                    "{name} could not be put in place ({e}) and not everything could be put back: the old saves are in {}{kept}",
                    old.display()
                ));
            }
        }
    }

    let mut notes = Vec::new();
    let mut cache_files = 0;
    let staged_cache = staged.join("cache");
    if opts.cache && staged_cache.is_dir() {
        progress("putting the shader cache in place".into());
        let mut failed = 0;
        for (rel, from) in files_in(&staged_cache) {
            let dest = layout.cache().join(rel_path(&rel));
            let r = (|| -> std::io::Result<()> {
                if let Some(p) = dest.parent() {
                    std::fs::create_dir_all(p)?;
                }
                if dest.is_file() {
                    std::fs::remove_file(&dest)?;
                }
                rename(&from, &dest)
            })();
            if r.is_ok() { cache_files += 1 } else { failed += 1 }
        }
        if failed > 0 {
            notes.push(format!("{failed} shader cache files could not be copied: the game compiles those again on its first start."));
        }
    }
    let _ = std::fs::remove_dir_all(&staging);
    Ok(Imported {
        from: found.location(),
        containers: found.containers.iter().map(|c| c.name.clone()).collect(),
        settings,
        cache_files,
        backup,
        data: layout.data.clone(),
        notes,
    })
}

// ---------------------------------------------------------------------------------------------
// Backing up to a zip.

/// Zips this folder's saves and settings.xml to `dest` (laid out like the data dir:
/// `7952987A\saves\...`, `7952987A\storage\settings\settings.xml`), so Import saves takes it back.
/// Returns the number of files and their size.
pub fn backup_zip(layout: &Layout, dest: &Path) -> Result<(usize, u64), String> {
    let mut files: Vec<(String, PathBuf)> = files_in(&layout.saves()).into_iter().map(|(r, p)| (format!("{TITLE}/saves/{r}"), p)).collect();
    if files.is_empty() {
        return Err("there are no saves here yet: nothing to back up".into());
    }
    if layout.settings_xml().is_file() {
        files.push((format!("{TITLE}/storage/settings/settings.xml"), layout.settings_xml()));
    }
    let tmp = PathBuf::from(format!("{}.tmp", dest.display()));
    let r = (|| -> Result<u64, String> {
        let out = std::fs::File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        let mut z = zip::ZipWriter::new(std::io::BufWriter::new(out));
        let mut size = 0;
        for (name, from) in &files {
            let md = std::fs::metadata(from).map_err(|e| format!("{}: {e}", from.display()))?;
            let when = md.modified().map(When::of).unwrap_or_default();
            let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).last_modified_time(when.to_zip());
            z.start_file(name.as_str(), opts).map_err(|e| e.to_string())?;
            let mut src = std::fs::File::open(from).map_err(|e| format!("{}: {e}", from.display()))?;
            size += std::io::copy(&mut src, &mut z).map_err(|e| e.to_string())?;
        }
        z.finish().map_err(|e| e.to_string())?.flush().map_err(|e| e.to_string())?;
        Ok(size)
    })();
    let size = match r {
        Ok(s) => s,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("the backup could not be written ({e})"));
        }
    };
    if dest.is_file() {
        std::fs::remove_file(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    }
    rename(&tmp, dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    Ok((files.len(), size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_names() {
        for n in ["SARC0000~f3a9b4e1a0576c96", "SARC0015~f3ad35e1a05a7da0", "Player~333dc56ddffd8ea0", "SettingsProfileSettings~0b4e25fca06268d0"] {
            assert!(is_container_name(n), "{n}");
        }
        for n in ["settings.xml", "v242", "manifest", "~abcdef0123", "SARC~xyz", "SARC0000~12", "0009000000000001"] {
            assert!(!is_container_name(n), "{n}");
        }
    }

    #[test]
    fn utc_dates() {
        assert_eq!(When::utc(0).stamp(), "19700101-000000");
        assert_eq!(When::utc(951_782_400).stamp(), "20000229-000000");
        assert_eq!(When::utc(1_796_688_000 + 3_723).stamp(), "20261208-010203");
        let now = When::now();
        assert!(now.year >= 2024 && (1..=12).contains(&now.month), "{now:?}");
        assert_eq!(now.stamp().len(), 15);
    }

    #[test]
    fn ranks() {
        assert_eq!(choose(&[it("data/7952987A/saves/u/g/Player~0123456789"), it("data-backup-1/7952987A/saves/u/g/Player~0123456789")]), Ok("data/7952987A/saves/u/g".into()));
        assert_eq!(choose(&[it("x/Player~0123456789"), it("home/data/7952987A/saves/u/g/SARC0000~0123456789")]), Ok("home/data/7952987A/saves/u/g".into()));
        assert_eq!(choose(&[it("backup/Player~0123456789")]), Ok("backup".into()));
        let e = choose(&[it("a/b/Player~0123456789"), it("c/d/Player~0123456789")]).unwrap_err();
        assert!(e.contains("a\\b") && e.contains("c\\d"), "{e}");
        assert!(choose(&[it("a/b/c.txt")]).unwrap_err().contains("SARC0015~"));
    }

    fn it(rel: &str) -> Item {
        Item { rel: rel.into(), dir: true, size: 0, modified: None }
    }
}
