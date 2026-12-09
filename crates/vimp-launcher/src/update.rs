//! Keeping a player's pack up to date from the project's GitHub Releases.
//!
//! The repository is public (since 2026-12-08): no token is needed. Launchers built while it was
//! private carry a read-only token (baked in at build time from `VIMP_UPDATE_TOKEN`, or
//! `update_token` in vimp-launcher.ini); a token GitHub refuses (expired, revoked) is dropped and
//! the request made again without it. A token goes to the GitHub API only: an asset download is
//! answered with a redirect to a signed address on another host, and redirects are followed by
//! hand, without it. It is never shown, logged or put in a message.
//!
//! An update, all or nothing:
//!   1. read `/releases/latest` and its `manifest.json`;
//!   2. compare the pack's files with it (see [`crate::manifest::plan`]): only components with a
//!      changed or missing file are downloaded;
//!   3. download them into `<pack>\.vimp-update\<run>\dl`, check each zip's sha256, unpack the
//!      needed files into `new\` and check each file's sha256;
//!   4. only then, with larp not running, move each old file aside into `old\` and the new one into
//!      place (the running launcher too: Windows lets a running exe be renamed). Anything that
//!      fails puts every moved file back;
//!   5. write the stamp (`vimp-pack.json`, the release's manifest) and remove the work folder.
//!
//! When the launcher itself was replaced, it starts the new one with `--after-update` and exits;
//! the new one removes what is left (the old exe) once the old process is gone.
//!
//! Updates run only in a pack install: a folder with the stamp, whose `larp\` is a real folder.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::manifest::{self, Component, MANIFEST_ASSET, Manifest, Plan, STAMP, WORK_DIR};

pub const REPO: &str = "Geckomacabre/vimp";
pub const API: &str = "https://api.github.com";
/// The launcher started after an update replaced it: `--after-update <old version>`.
pub const AFTER_UPDATE: &str = "--after-update";
/// Most bytes a release's JSON or manifest may have.
const MAX_JSON: u64 = 8 << 20;

/// GitHub refused the request's token (401).
const REFUSED: &str = "GitHub refused the update request (401)";

/// The update token. It never appears in `Debug` output, messages or logs.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Token(String);

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_empty() { "Token(none)" } else { "Token(<hidden>)" })
    }
}

impl Token {
    pub fn new(s: &str) -> Self {
        Self(s.trim().to_string())
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// The text, for the settings file only.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

/// The token built into this launcher (`VIMP_UPDATE_TOKEN` at build time).
pub fn built_in_token() -> Option<Token> {
    option_env!("VIMP_UPDATE_TOKEN").map(Token::new).filter(|t| !t.is_empty())
}

/// The token to use: vimp-launcher.ini's `update_token` first, else the built-in one.
pub fn token(setting: &Token) -> Option<Token> {
    if setting.is_empty() { built_in_token() } else { Some(setting.clone()) }
}

/// https anywhere; plain http only to this PC (the tests' fake release server).
pub fn allowed_url(url: &str) -> bool {
    if url.starts_with("https://") {
        return true;
    }
    let Some(rest) = url.strip_prefix("http://") else { return false };
    let host = rest.split(['/', '?']).next().unwrap_or("");
    let host = host.rsplit_once(':').map_or(host, |(h, _)| h);
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    /// The API address of the asset (answers with the bytes for `Accept: application/octet-stream`).
    pub url: String,
    pub size: u64,
    /// GitHub's sha256 of the asset, when it gives one.
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub assets: Vec<Asset>,
    /// The release's title (its tag if it has none), date (`YYYY-MM-DD`) and notes, for the
    /// launcher's news column.
    pub title: String,
    pub date: String,
    pub notes: String,
}

impl Release {
    pub fn parse(json: &str) -> Result<Self, String> {
        let v: serde_json::Value = serde_json::from_str(json).map_err(|_| "GitHub's answer could not be read".to_string())?;
        let tag = v["tag_name"].as_str().unwrap_or("").to_string();
        if tag.is_empty() || v["draft"].as_bool() == Some(true) {
            return Err("the latest release has no tag".into());
        }
        let assets = v["assets"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| {
                        Some(Asset {
                            name: x["name"].as_str()?.to_string(),
                            url: x["url"].as_str()?.to_string(),
                            size: x["size"].as_u64().unwrap_or(0),
                            sha256: x["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).map(str::to_ascii_lowercase).filter(|d| manifest::is_sha256(d)),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let title = v["name"].as_str().map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&tag).to_string();
        let date = v["published_at"].as_str().unwrap_or("").chars().take(10).collect();
        let notes = v["body"].as_str().unwrap_or("").replace("\r\n", "\n").trim().to_string();
        Ok(Self { tag, assets, title, date, notes })
    }

    pub fn asset(&self, name: &str) -> Result<&Asset, String> {
        self.assets.iter().find(|a| a.name.eq_ignore_ascii_case(name)).ok_or_else(|| format!("release {} has no {name}", self.tag))
    }
}

/// Where releases are read from.
#[derive(Clone)]
pub struct Feed {
    api: String,
    repo: String,
    token: Option<Token>,
    agent: ureq::Agent,
}

impl std::fmt::Debug for Feed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Feed").field("api", &self.api).field("repo", &self.repo).field("token", &self.token).finish()
    }
}

impl Feed {
    pub fn github(token: Option<Token>) -> Self {
        Self::new(API, REPO, token).expect("the GitHub API address is allowed")
    }

    pub fn new(api: &str, repo: &str, token: Option<Token>) -> Result<Self, String> {
        let api = api.trim_end_matches('/').to_string();
        if !allowed_url(&api) {
            return Err(format!("{api} is not an https address"));
        }
        let tls = ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::Rustls)
            // ring builds with the C compiler larp and vimp already need; aws-lc needs more tools.
            .unversioned_rustls_crypto_provider(std::sync::Arc::new(ring_provider()))
            .build();
        let config = ureq::Agent::config_builder()
            .tls_config(tls)
            .http_status_as_error(false)
            .max_redirects(0)
            .user_agent(concat!("vimp-launcher/", env!("CARGO_PKG_VERSION")))
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_per_read(Some(Duration::from_secs(60)))
            .build();
        Ok(Self { api, repo: repo.trim_matches('/').to_string(), token, agent: ureq::Agent::new_with_config(config) })
    }

    pub fn has_token(&self) -> bool {
        self.token.as_ref().is_some_and(|t| !t.is_empty())
    }

    /// A GET that follows up to five redirects by hand. The token is sent with the first request
    /// only, and only when it goes to the API.
    fn get(&self, url: &str, accept: &str) -> Result<ureq::http::Response<ureq::Body>, String> {
        match self.get_as(url, accept, true) {
            // A token GitHub refuses: the repository is public, so the same request without it.
            Err(e) if e == REFUSED && self.has_token() => self.get_as(url, accept, false),
            r => r,
        }
    }

    fn get_as(&self, url: &str, accept: &str, with_token: bool) -> Result<ureq::http::Response<ureq::Body>, String> {
        let mut url = url.to_string();
        for hop in 0..6 {
            if !allowed_url(&url) {
                return Err("GitHub sent an address that is not https".into());
            }
            let mut req = self.agent.get(&url).header("Accept", accept).header("X-GitHub-Api-Version", "2022-11-28");
            if hop == 0
                && with_token
                && url.starts_with(&format!("{}/", self.api))
                && let Some(t) = &self.token
            {
                req = req.header("Authorization", &format!("Bearer {}", t.0));
            }
            let resp = req.call().map_err(|e| net_error(&e))?;
            let status = resp.status().as_u16();
            if (300..400).contains(&status) {
                let loc = resp.headers().get("location").and_then(|v| v.to_str().ok()).ok_or("GitHub sent a redirect without an address")?;
                url = if loc.starts_with('/') { format!("{}{loc}", origin(&url)) } else { loc.to_string() };
                continue;
            }
            return match status {
                200..=299 => Ok(resp),
                401 => Err(REFUSED.into()),
                403 | 429 => Err("GitHub is limiting update checks right now: try again later".into()),
                404 => Err("no release found (none published yet, or the releases cannot be read)".into()),
                s => Err(format!("GitHub answered {s}")),
            };
        }
        Err("too many redirects".into())
    }

    fn read_small(&self, url: &str, accept: &str) -> Result<Vec<u8>, String> {
        let mut resp = self.get(url, accept)?;
        resp.body_mut().with_config().limit(MAX_JSON).read_to_vec().map_err(|e| net_error(&e))
    }

    /// The latest (not draft, not pre-release) release.
    pub fn latest(&self) -> Result<Release, String> {
        let url = format!("{}/repos/{}/releases/latest", self.api, self.repo);
        let body = self.read_small(&url, "application/vnd.github+json")?;
        Release::parse(&String::from_utf8_lossy(&body))
    }

    /// The release's manifest, checked against GitHub's digest when there is one.
    pub fn manifest(&self, release: &Release) -> Result<Manifest, String> {
        let asset = release.asset(MANIFEST_ASSET)?;
        let bytes = self.read_small(&asset.url, "application/octet-stream")?;
        if let Some(d) = &asset.sha256
            && manifest::sha256_hex(&bytes) != *d
        {
            return Err(format!("release {}'s manifest does not match its checksum", release.tag));
        }
        Manifest::parse(&String::from_utf8_lossy(&bytes))
    }

    /// Downloads an asset to `dest`, checking its size and sha256. `progress` gets the bytes so far.
    pub fn download(&self, asset: &Asset, dest: &Path, size: u64, sha256: &str, progress: &mut dyn FnMut(u64)) -> Result<(), String> {
        let mut resp = self.get(&asset.url, "application/octet-stream")?;
        let mut reader = resp.body_mut().with_config().limit(size + 1).reader();
        let mut out = std::fs::File::create(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; 1 << 16];
        let mut got = 0u64;
        loop {
            let n = reader.read(&mut buf).map_err(|e| format!("the download of {} broke off ({e})", asset.name))?;
            if n == 0 {
                break;
            }
            got += n as u64;
            if got > size {
                return Err(format!("{} is larger than the release says: nothing was changed", asset.name));
            }
            h.update(&buf[..n]);
            out.write_all(&buf[..n]).map_err(|e| format!("{}: {e}", dest.display()))?;
            progress(got);
        }
        out.flush().map_err(|e| e.to_string())?;
        let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if got != size || hex != sha256 {
            return Err(format!("{} failed its checksum (a damaged or changed download): nothing was changed", asset.name));
        }
        Ok(())
    }
}

#[allow(deprecated)] // ring has no post-quantum key exchange; plain TLS 1.3/1.2 is what GitHub needs.
fn ring_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

fn origin(url: &str) -> String {
    let scheme_end = url.find("://").map_or(0, |i| i + 3);
    let end = url[scheme_end..].find('/').map_or(url.len(), |i| scheme_end + i);
    url[..end].to_string()
}

fn net_error(e: &ureq::Error) -> String {
    match e {
        ureq::Error::Timeout(_) => "GitHub did not answer in time".into(),
        ureq::Error::Io(_) | ureq::Error::HostNotFound | ureq::Error::ConnectionFailed => "could not reach GitHub: check that you are online".into(),
        ureq::Error::BodyExceedsLimit(_) => "GitHub's answer was larger than expected".into(),
        other => format!("could not talk to GitHub ({other})"),
    }
}

// ---------------------------------------------------------------------------------------------
// Is this a pack install?

/// The installed release (the stamp), or why this folder is not updated.
pub fn eligible(pack: &Path) -> Result<Manifest, String> {
    let stamp = match Manifest::read_stamp(pack) {
        None => return Err("updates off (not a pack install)".into()),
        Some(Err(e)) => return Err(format!("updates off ({STAMP}: {e})")),
        Some(Ok(m)) => m,
    };
    for dir in ["larp", "shvi"] {
        if manifest::is_link(&pack.join(dir)) {
            return Err(format!("updates off ({dir}\\ is a link: a developer's folder)"));
        }
    }
    Ok(stamp)
}

/// Is larp.exe from this pack running? A running exe cannot be opened for writing.
pub fn larp_running(pack: &Path) -> bool {
    in_use(&pack.join(crate::pack::LARP_EXE))
}

/// A file a running program holds (its exe): opening it to write fails with a sharing violation.
/// Nothing is written.
pub fn in_use(path: &Path) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    match std::fs::OpenOptions::new().write(true).open(path) {
        Ok(_) => false,
        Err(e) => matches!(e.raw_os_error(), Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)),
    }
}

// ---------------------------------------------------------------------------------------------
// Checking and applying.

/// A check's answer.
#[derive(Debug, Clone)]
pub struct Checked {
    pub release: Release,
    pub latest: Manifest,
    pub installed: Manifest,
    pub plan: Plan,
}

pub fn check(pack: &Path, feed: &Feed) -> Result<Checked, String> {
    let installed = eligible(pack)?;
    let release = feed.latest()?;
    let latest = feed.manifest(&release)?;
    let plan = manifest::plan(pack, Some(&installed), &latest)?;
    Ok(Checked { release, latest, installed, plan })
}

/// What an update did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub from: Option<String>,
    pub to: String,
    pub lines: Vec<String>,
    pub downloaded: u64,
    pub protocol: Option<u16>,
    /// The running launcher was replaced: start the new one and exit.
    pub self_replaced: bool,
}

/// Progress for the window: a line of text and how far (0..=1).
pub type Progress<'a> = &'a mut dyn FnMut(String, f32);

/// Downloads, checks and installs what `checked.plan` needs. `self_exe` is the running launcher.
/// The pack is either fully updated or left as it was.
pub fn apply(pack: &Path, feed: &Feed, checked: &Checked, self_exe: Option<&Path>, progress: Progress) -> Result<Applied, String> {
    let plan = &checked.plan;
    if larp_running(pack) {
        return Err("the game is running from this pack: close it, then Check for updates".into());
    }
    let total = plan.download_size().max(1);
    let mut done = 0u64;
    let staged = stage(pack, plan, &mut |c: &Component, dest: &Path| {
        let asset = checked.release.asset(&c.asset)?;
        let base = done;
        let name = c.name.clone();
        let r = feed.download(asset, dest, c.size, &c.sha256, &mut |got| {
            progress(format!("downloading {name} ({} of {})", manifest::size_text(got), manifest::size_text(c.size)), (base + got) as f32 / total as f32);
        });
        done += c.size;
        r
    })?;
    progress("installing".into(), 1.0);
    let self_replaced = install(pack, plan, &staged, self_exe, &|| larp_running(pack).then(|| "the game started from this pack: close it, then Check for updates".to_string()))?;
    write_stamp(pack, &checked.latest)?;
    clean_up(pack);
    Ok(Applied {
        from: plan.from.clone(),
        to: plan.to.clone(),
        lines: plan.lines(),
        downloaded: plan.download_size(),
        protocol: checked.latest.protocol,
        self_replaced,
    })
}

/// A run's work folders.
#[derive(Debug, Clone)]
pub struct Staged {
    pub run: PathBuf,
}

impl Staged {
    fn dl(&self) -> PathBuf {
        self.run.join("dl")
    }
    fn new_dir(&self) -> PathBuf {
        self.run.join("new")
    }
    fn old(&self) -> PathBuf {
        self.run.join("old")
    }
}

/// Downloads each needed component with `fetch` into the work folder, checks it and unpacks the
/// files the plan takes from it, each checked against the manifest. Nothing in the pack changes.
pub fn stage(pack: &Path, plan: &Plan, fetch: &mut dyn FnMut(&Component, &Path) -> Result<(), String>) -> Result<Staged, String> {
    clean_up(pack);
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let staged = Staged { run: pack.join(WORK_DIR).join(format!("{}-{nonce}", std::process::id())) };
    let r = stage_into(plan, &staged, fetch);
    if r.is_err() {
        let _ = std::fs::remove_dir_all(&staged.run);
        clean_up(pack);
    }
    r.map(|_| staged)
}

fn stage_into(plan: &Plan, staged: &Staged, fetch: &mut dyn FnMut(&Component, &Path) -> Result<(), String>) -> Result<(), String> {
    std::fs::create_dir_all(staged.dl()).map_err(|e| format!("cannot write in the pack folder ({e})"))?;
    for need in &plan.needs {
        let c = &need.component;
        let zip_path = staged.dl().join(&c.asset);
        fetch(c, &zip_path)?;
        if !manifest::matches(&zip_path, c.size, &c.sha256) {
            return Err(format!("{} failed its checksum (a damaged or changed download): nothing was changed", c.asset));
        }
        let file = std::fs::File::open(&zip_path).map_err(|e| e.to_string())?;
        let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("{} could not be unpacked ({e})", c.asset))?;
        for f in &need.files {
            let rel = manifest::rel_path(&f.path).ok_or_else(|| format!("bad path {}", f.path))?;
            let dest = staged.new_dir().join(&rel);
            std::fs::create_dir_all(dest.parent().expect("a file path has a parent")).map_err(|e| e.to_string())?;
            let mut entry = zip.by_name(&f.path).map_err(|_| format!("{} has no {}", c.asset, f.path))?;
            let mut out = std::fs::File::create(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
            std::io::copy(&mut (&mut entry).take(f.size + 1), &mut out).map_err(|e| format!("{} could not be unpacked ({e})", c.asset))?;
            drop(out);
            if !manifest::matches(&dest, f.size, &f.sha256) {
                return Err(format!("{} in {} does not match the manifest: nothing was changed", f.path, c.asset));
            }
        }
        drop(zip);
        let _ = std::fs::remove_file(&zip_path);
    }
    Ok(())
}

/// A rename, retried for up to two seconds (an antivirus scan or the indexer can hold a file).
fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if tries < 10 && from.exists() && e.kind() != std::io::ErrorKind::NotFound => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(e) => return Err(e),
        }
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()).to_string_lossy().to_ascii_lowercase();
    canon(a) == canon(b)
}

/// Moves the staged files into the pack, the old ones aside first, and sets aside the files the
/// plan removes. `stop` is asked once more before anything moves (larp started meanwhile?). Any
/// failure puts everything back. Returns whether `self_exe` was replaced.
pub fn install(pack: &Path, plan: &Plan, staged: &Staged, self_exe: Option<&Path>, stop: &dyn Fn() -> Option<String>) -> Result<bool, String> {
    if let Some(why) = stop() {
        return Err(why);
    }
    let old_root = staged.old();
    let mut set_aside: Vec<(PathBuf, PathBuf)> = Vec::new(); // (pack file, where it went)
    let mut placed: Vec<(PathBuf, PathBuf)> = Vec::new(); // (pack file, staged file it came from)
    let mut self_replaced = false;
    let result = (|| -> std::io::Result<()> {
        for need in &plan.needs {
            for f in &need.files {
                let rel = manifest::rel_path(&f.path).ok_or_else(|| std::io::Error::other(format!("bad path {}", f.path)))?;
                let target = pack.join(&rel);
                let staged_file = staged.new_dir().join(&rel);
                if target.exists() {
                    if self_exe.is_some_and(|s| same_file(s, &target)) {
                        self_replaced = true;
                    }
                    let aside = old_root.join(&rel);
                    std::fs::create_dir_all(aside.parent().expect("has a parent"))?;
                    rename(&target, &aside)?;
                    set_aside.push((target.clone(), aside));
                } else if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                rename(&staged_file, &target)?;
                placed.push((target, staged_file));
            }
        }
        for path in &plan.remove {
            let rel = manifest::rel_path(path).ok_or_else(|| std::io::Error::other(format!("bad path {path}")))?;
            let target = pack.join(&rel);
            if target.is_file() {
                let aside = old_root.join(&rel);
                std::fs::create_dir_all(aside.parent().expect("has a parent"))?;
                rename(&target, &aside)?;
                set_aside.push((target, aside));
            }
        }
        Ok(())
    })();
    if let Err(e) = result {
        for (target, from) in placed.iter().rev() {
            let _ = rename(target, from);
        }
        for (target, aside) in set_aside.iter().rev() {
            if !target.exists() {
                let _ = rename(aside, target);
            }
        }
        return Err(format!(
            "the new files could not be put in place, so the pack was left as it was. If a program has a file from the pack open, close it and try again. ({e})"
        ));
    }
    Ok(self_replaced)
}

/// Writes the stamp: the manifest of the release now installed.
pub fn write_stamp(pack: &Path, m: &Manifest) -> Result<(), String> {
    let tmp = pack.join(format!("{STAMP}.tmp"));
    std::fs::write(&tmp, m.to_json()).and_then(|_| std::fs::rename(&tmp, pack.join(STAMP))).map_err(|e| format!("the update is in place, but {STAMP} could not be written ({e})"))
}

/// Removes the work folder. False when something is still held (the old launcher, until it exits).
pub fn clean_up(pack: &Path) -> bool {
    let work = pack.join(WORK_DIR);
    if !work.exists() {
        return true;
    }
    let _ = std::fs::remove_dir_all(&work);
    !work.exists()
}

/// After a self-update: waits (up to `wait`) for the old launcher to let go of its exe, then
/// removes the work folder.
pub fn clean_up_after_update(pack: &Path, wait: Duration) -> bool {
    let until = std::time::Instant::now() + wait;
    loop {
        if clean_up(pack) {
            return true;
        }
        if std::time::Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Starts the launcher that is now at `exe`, telling it which version it came from.
pub fn restart(exe: &Path, from: &str) -> std::io::Result<std::process::Child> {
    let mut c = std::process::Command::new(exe);
    c.arg(AFTER_UPDATE).arg(from);
    if let Some(dir) = exe.parent() {
        c.current_dir(dir);
    }
    c.spawn()
}

/// What to tell a player whose pack speaks `ours` about a server speaking `server`, knowing the
/// newest release speaks `latest`.
pub fn mismatch_advice(server: u16, ours: u16, latest: Option<u16>) -> String {
    match latest {
        Some(l) if l == server && l != ours => {
            format!("This server speaks protocol {server}, the newest pack's. Your pack speaks {ours}: update it (Check for updates).")
        }
        Some(l) if l == ours => format!(
            "This server speaks protocol {server}; your pack is the newest (protocol {ours}). The host is on {} pack and needs the newest one.",
            if server < ours { "an older" } else { "a different" }
        ),
        Some(l) => format!("This server speaks protocol {server}, your pack {ours}, and the newest pack {l}: you both need the newest pack."),
        None => format!("Protocol {server}: your pack speaks {ours}. You need the same pack as the host."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_never_shown() {
        let t = Token::new("  SENTINEL-token  ");
        assert_eq!(t.expose(), "SENTINEL-token");
        assert_eq!(format!("{t:?}"), "Token(<hidden>)");
        let f = Feed::new("http://127.0.0.1:9", "o/r", Some(t)).unwrap();
        assert!(!format!("{f:?}").contains("SENTINEL"));
        assert_eq!(token(&Token::default()), built_in_token());
        assert_eq!(token(&Token::new("x")), Some(Token::new("x")));
    }

    #[test]
    fn only_https_or_this_pc() {
        assert!(allowed_url("https://api.github.com/repos"));
        assert!(allowed_url("http://127.0.0.1:5555/x"));
        assert!(allowed_url("http://localhost/x"));
        assert!(!allowed_url("http://api.github.com/x"));
        assert!(!allowed_url("http://127.0.0.1.evil.example/x"));
        assert!(!allowed_url("ftp://x"));
        assert!(Feed::new("http://example.com", "o/r", None).is_err());
    }

    #[test]
    fn release_json() {
        let r = Release::parse(
            r#"{"tag_name":"v2026.12.07-j","draft":false,"prerelease":false,"assets":[
            {"name":"manifest.json","url":"https://api.github.com/repos/o/r/releases/assets/1","size":10,"digest":"sha256:ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789"},
            {"name":"pack-larp.zip","url":"https://api.github.com/repos/o/r/releases/assets/2","size":99}]}"#,
        )
        .unwrap();
        assert_eq!(r.tag, "v2026.12.07-j");
        assert_eq!((r.title.as_str(), r.date.as_str(), r.notes.as_str()), ("v2026.12.07-j", "", ""), "no title: the tag");
        let n = Release::parse(r#"{"tag_name":"v1","name":" Beach week ","published_at":"2026-12-07T20:01:02Z","body":"New:\r\n- jet skis\r\n","assets":[]}"#).unwrap();
        assert_eq!((n.title.as_str(), n.date.as_str(), n.notes.as_str()), ("Beach week", "2026-12-07", "New:\n- jet skis"));
        assert_eq!(r.asset("manifest.json").unwrap().sha256.as_deref(), Some("abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789"));
        assert_eq!(r.asset("PACK-LARP.zip").unwrap().size, 99);
        assert!(r.asset("pack-vimp.zip").is_err());
        assert!(Release::parse("{}").is_err());
        assert!(Release::parse("not json").is_err());
    }

    #[test]
    fn in_use_sees_a_running_exe() {
        let me = std::env::current_exe().unwrap();
        assert!(in_use(&me), "this test's own exe is running");
        let d = std::env::temp_dir().join(format!("vimp-inuse-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("larp.exe");
        std::fs::write(&p, b"MZ").unwrap();
        assert!(!in_use(&p));
        assert_eq!(std::fs::read(&p).unwrap(), b"MZ", "the probe writes nothing");
        assert!(!in_use(&d.join("missing.exe")));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn protocol_advice() {
        assert!(mismatch_advice(8, 7, Some(8)).contains("update it"));
        assert!(mismatch_advice(6, 7, Some(7)).contains("older pack"));
        assert!(mismatch_advice(9, 7, Some(7)).contains("different pack"));
        assert!(mismatch_advice(9, 7, Some(8)).contains("both need"));
        assert!(mismatch_advice(6, 7, None).contains("same pack"));
    }
}
