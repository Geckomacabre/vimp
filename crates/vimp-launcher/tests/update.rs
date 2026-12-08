//! Pack updates end to end against a fake GitHub on 127.0.0.1: releases are built with the
//! publisher's own code, a pack is installed from the full zip, played with (player files), and
//! updated. Also: the sha256 failure path, a refused token, a developer's folder without a stamp,
//! larp running, the swap of a running launcher, and the rollback when a file cannot be moved.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use vimp_launcher::manifest::{self, Manifest, Source};
use vimp_launcher::update::{self, Feed, Token};

const TOKEN: &str = "SENTINEL-update-token-0123";
const REPO: &str = "geckotest/vimp";

// ---------------------------------------------------------------------------------------------
// A fake GitHub: /repos/<repo>/releases/latest and /releases/assets/<id> need the token and
// answer like GitHub (404 without it; an asset with Accept: octet-stream redirects to /blob/<id>).

#[derive(Debug, Clone)]
struct Req {
    path: String,
    auth: Option<String>,
    accept: Option<String>,
}

#[derive(Default)]
struct State {
    /// The repository is public: no token needed, and a wrong one is refused (401) as GitHub does.
    public: bool,
    release_json: String,
    blobs: HashMap<u64, Vec<u8>>,
    log: Vec<Req>,
}

struct Fake {
    base: String,
    state: Arc<Mutex<State>>,
}

impl Fake {
    fn start() -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State::default()));
        let (st, b) = (state.clone(), base.clone());
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let (st, b) = (st.clone(), b.clone());
                std::thread::spawn(move || serve(c, &st, &b));
            }
        });
        Self { base, state }
    }

    /// Publishes the release in `out` (as written by manifest::build_release).
    fn publish(&self, tag: &str, out: &Path, tamper: Option<&str>) {
        let mut st = self.state.lock().unwrap();
        st.blobs.clear();
        let mut assets = Vec::new();
        let mut names: Vec<String> = std::fs::read_dir(out).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        for (i, name) in names.iter().enumerate() {
            let id = 100 + i as u64;
            let mut bytes = std::fs::read(out.join(name)).unwrap();
            let digest = manifest::sha256_hex(&bytes);
            if tamper == Some(name.as_str()) {
                // Same size, one byte changed: what a damaged download looks like.
                let mid = bytes.len() / 2;
                bytes[mid] ^= 0xff;
            }
            assets.push(serde_json::json!({
                "name": name, "size": bytes.len(), "digest": format!("sha256:{digest}"),
                "url": format!("{}/repos/{REPO}/releases/assets/{id}", self.base),
                "browser_download_url": format!("https://github.com/{REPO}/releases/download/{tag}/{name}"),
            }));
            st.blobs.insert(id, bytes);
        }
        st.release_json = serde_json::json!({ "tag_name": tag, "draft": false, "prerelease": false, "assets": assets }).to_string();
        st.log.clear();
    }

    fn log(&self) -> Vec<Req> {
        self.state.lock().unwrap().log.clone()
    }
}

fn respond(c: &mut TcpStream, code: u16, headers: &[(&str, String)], body: &[u8]) {
    let mut h = format!("HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
    for (k, v) in headers {
        h += &format!("{k}: {v}\r\n");
    }
    h += "\r\n";
    let _ = c.write_all(h.as_bytes());
    let _ = c.write_all(body);
}

fn serve(mut c: TcpStream, st: &Mutex<State>, base: &str) {
    let mut r = BufReader::new(c.try_clone().unwrap());
    let mut first = String::new();
    if r.read_line(&mut first).is_err() {
        return;
    }
    let path = first.split_whitespace().nth(1).unwrap_or("").to_string();
    let mut headers = HashMap::new();
    loop {
        let mut l = String::new();
        if r.read_line(&mut l).is_err() || l.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let req = Req { path: path.clone(), auth: headers.get("authorization").cloned(), accept: headers.get("accept").cloned() };
    let mut s = st.lock().unwrap();
    s.log.push(req.clone());
    let authed = req.auth.as_deref() == Some(&format!("Bearer {TOKEN}"));
    if s.public && req.auth.is_some() && !authed {
        return respond(&mut c, 401, &[], br#"{"message":"Bad credentials"}"#);
    }
    let authed = authed || s.public;
    let api = format!("/repos/{REPO}/releases");
    if path == format!("{api}/latest") {
        if !authed {
            return respond(&mut c, 404, &[], br#"{"message":"Not Found"}"#);
        }
        let body = s.release_json.clone();
        return respond(&mut c, 200, &[("Content-Type", "application/json".into())], body.as_bytes());
    }
    if let Some(id) = path.strip_prefix(&format!("{api}/assets/")) {
        if !authed {
            return respond(&mut c, 404, &[], br#"{"message":"Not Found"}"#);
        }
        if req.accept.as_deref() != Some("application/octet-stream") {
            return respond(&mut c, 200, &[], br#"{"note":"asset metadata"}"#);
        }
        return respond(&mut c, 302, &[("Location", format!("{base}/blob/{id}?sig=abc"))], b"");
    }
    if let Some(id) = path.strip_prefix("/blob/").and_then(|x| x.split('?').next()).and_then(|x| x.parse::<u64>().ok())
        && let Some(b) = s.blobs.get(&id).cloned()
    {
        drop(s);
        return respond(&mut c, 200, &[("Content-Type", "application/octet-stream".into())], &b);
    }
    respond(&mut c, 404, &[], b"");
}

// ---------------------------------------------------------------------------------------------
// Packs.

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("vimp-update-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn put(dir: &Path, rel: &str, bytes: &[u8]) {
    let p = dir.join(manifest::rel_path(rel).unwrap());
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

fn asi(protocol: u16, extra: &str) -> Vec<u8> {
    format!("MZ vimp {extra} vimp-protocol={protocol};").into_bytes()
}

/// A pack's files by path (what the publisher would read).
fn pack_v1() -> BTreeMap<&'static str, Vec<u8>> {
    let mut m: BTreeMap<&'static str, Vec<u8>> = BTreeMap::new();
    m.insert("vimp-launcher.exe", b"MZ launcher v1".to_vec());
    m.insert("play.ps1", b"# play v1".to_vec());
    m.insert("play.bat", b"@echo off".to_vec());
    m.insert("README.txt", b"readme v1".to_vec());
    m.insert("larp/larp.exe", b"MZ larp v1".to_vec());
    m.insert("larp/vcruntime140.dll", b"MZ vc".to_vec());
    m.insert("larp/shader-replace/a.compute.dxil", b"shader a".to_vec());
    m.insert("larp/shader-replace/gone.compute.dxil", b"shader that v2 drops".to_vec());
    m.insert("larp/nvidia/nvngx_dlss.dll", (0..200_000u32).map(|i| (i % 251) as u8).collect());
    m.insert("larp/D3D12/D3D12Core.dll", b"MZ d3d12".to_vec());
    m.insert("shvi/ScriptHookVI.dll", b"MZ shvi".to_vec());
    m.insert("shvi/scripts/vimp.asi", asi(7, "v1"));
    m.insert("shvi/scripts/vimenu.asi", b"MZ vimenu v1".to_vec());
    m.insert("shvi/scripts/vimenu.ini", b"[menu]\nkey = F5\n".to_vec());
    m.insert("shvi/scripts/vimp-server/server.cfg", b"sv_hostname \"vimp server\"\n".to_vec());
    m.insert("shvi/scripts/vimp-server/resources/[gameplay]/chat/client.lua", b"-- chat v1".to_vec());
    m.insert("source/LICENSE-GPL-3.0.txt", b"GNU GENERAL PUBLIC LICENSE".to_vec());
    m
}

fn pack_v2() -> BTreeMap<&'static str, Vec<u8>> {
    let mut m = pack_v1();
    m.insert("larp/larp.exe", b"MZ larp v2 (rebuilt)".to_vec());
    m.remove("larp/shader-replace/gone.compute.dxil");
    m.insert("larp/shader-replace/new.compute.dxil", b"new shader".to_vec());
    m.insert("shvi/scripts/vimp.asi", asi(8, "v2"));
    m.insert("shvi/scripts/vimenu.ini", b"[menu]\nkey = F5\nnew_default = 1\n".to_vec());
    m.insert("shvi/scripts/vimp-server/server.cfg", b"sv_hostname \"vimp server\"\nensure races\n".to_vec());
    m.insert("shvi/scripts/vimp-server/resources/[gameplay]/chat/client.lua", b"-- chat v2".to_vec());
    m
}

/// Builds a release from `files` with the publisher's code; returns its folder and manifest.
fn release(root: &Path, version: &str, files: &BTreeMap<&'static str, Vec<u8>>) -> (PathBuf, Manifest) {
    let src = root.join(format!("src-{version}"));
    let out = root.join(format!("out-{version}"));
    let _ = std::fs::remove_dir_all(&src);
    let _ = std::fs::remove_dir_all(&out);
    for (p, b) in files {
        put(&src, p, b);
    }
    let list = manifest::list_files(&src).unwrap();
    let audit = manifest::audit(&list, &[]);
    assert!(audit.errors.is_empty(), "{:?}", audit.errors);
    let protocol = vimp_proto::status::protocol_in(&files["shvi/scripts/vimp.asi"]);
    let m = manifest::build_release(&list, version, protocol, &out, true).unwrap();
    // The full zip is for first installs, not an update asset here.
    let full = out.join(format!("VIMP-{version}.zip"));
    let keep = root.join(format!("VIMP-{version}.zip"));
    std::fs::rename(&full, &keep).unwrap();
    (out, m)
}

/// Unpacks a full pack zip (one top folder) into `dest`: a player's first install.
fn install_full(zip_path: &Path, dest: &Path) {
    let mut z = zip::ZipArchive::new(std::fs::File::open(zip_path).unwrap()).unwrap();
    for i in 0..z.len() {
        let mut e = z.by_index(i).unwrap();
        let name = e.name().to_string();
        let rel = name.split_once('/').unwrap().1;
        let mut b = Vec::new();
        e.read_to_end(&mut b).unwrap();
        put(dest, rel, &b);
    }
}

/// Every file under `dir` with its bytes.
fn snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    manifest::list_files(dir).unwrap().into_iter().map(|s: Source| (s.path, std::fs::read(&s.from).unwrap())).collect()
}

fn player_files(pack: &Path) -> Vec<(&'static str, &'static [u8])> {
    let files: Vec<(&'static str, &'static [u8])> = vec![
        ("game-dir.txt", b"\xef\xbb\xbfD:\\Games\\GTA VI\r\n"),
        ("vimp-launcher.ini", b"[launcher]\nname = Ann\n"),
        ("home/data/savegame.bin", b"a save"),
        ("home/cache/shaders.bin", b"cache"),
        ("home/logs/play-1.log", b"log"),
        ("shvi/scripts/vimp.ini", b"public = 1\n"),
        ("shvi/scripts/vimenu.ini", b"[menu]\nkey = F9\n"),
        ("shvi/scripts/VIMenu-World.ini", b"[world]\n"),
        ("shvi/scripts/vimp-cache/res/x.lua", b"cached"),
        ("shvi/scripts/vimp-server/server.cfg", b"sv_hostname \"Ann's place\"\n"),
        ("larp/my-notes.txt", b"mine"),
        ("shvi/scripts/extra-plugin.asi", b"MZ someone's plugin"),
    ];
    for (p, b) in &files {
        put(pack, p, b);
    }
    files
}

fn feed(f: &Fake, token: Option<&str>) -> Feed {
    Feed::new(&f.base, REPO, token.map(Token::new)).unwrap()
}

fn no_progress() -> impl FnMut(String, f32) {
    |_, _| {}
}

// ---------------------------------------------------------------------------------------------

#[test]
fn full_update_against_a_fake_github() {
    let root = temp("full");
    let fake = Fake::start();
    let (_, m1) = release(&root, "2026.12.07-j", &pack_v1());
    let pack = root.join("player pack");
    install_full(&root.join("VIMP-2026.12.07-j.zip"), &pack);
    assert_eq!(update::eligible(&pack).unwrap(), m1, "the full zip carries the stamp");
    let mine = player_files(&pack);
    assert_eq!(vimp_launcher::pack::check(&pack, "").protocol, Some(7));

    // The same release: nothing to do, and only the manifest is read.
    fake.publish("v2026.12.07-j", &root.join("out-2026.12.07-j"), None);
    let c = update::check(&pack, &feed(&fake, Some(TOKEN))).unwrap();
    assert!(c.plan.is_empty(), "{:?}", c.plan);

    // A new release.
    let (out2, m2) = release(&root, "2026.12.08-a", &pack_v2());
    fake.publish("v2026.12.08-a", &out2, None);
    let f = feed(&fake, Some(TOKEN));
    let c = update::check(&pack, &f).unwrap();
    let names: Vec<&str> = c.plan.needs.iter().map(|n| n.component.name.as_str()).collect();
    assert_eq!(names, ["larp", "vimp"], "only the changed components: {:?}", c.plan.lines());
    assert_eq!(c.plan.remove, ["larp/shader-replace/gone.compute.dxil"]);
    let before = snapshot(&pack);
    let mut steps = Vec::new();
    let a = update::apply(&pack, &f, &c, None, &mut |l: String, _| steps.push(l)).unwrap();
    assert_eq!((a.from.as_deref(), a.to.as_str(), a.protocol, a.self_replaced), (Some("2026.12.07-j"), "2026.12.08-a", Some(8), false));
    assert!(steps.iter().any(|s| s.starts_with("downloading larp")), "{steps:?}");

    let after = snapshot(&pack);
    let v2 = pack_v2();
    for (p, b) in &v2 {
        if ["shvi/scripts/vimenu.ini", "shvi/scripts/vimp-server/server.cfg"].contains(p) {
            continue;
        }
        assert_eq!(after.get(*p), Some(b), "{p} is the new release's");
    }
    assert!(!after.contains_key("larp/shader-replace/gone.compute.dxil"), "a file the release dropped is removed");
    for (p, b) in &mine {
        assert_eq!(after.get(*p).map(Vec::as_slice), Some(*b), "player file {p} untouched");
    }
    // Unchanged pack files were not rewritten (same bytes, nothing downloaded for them).
    for p in ["larp/nvidia/nvngx_dlss.dll", "shvi/ScriptHookVI.dll", "vimp-launcher.exe"] {
        assert_eq!(before.get(p), after.get(p));
    }
    assert!(!pack.join(manifest::WORK_DIR).exists(), "the work folder is removed");
    assert_eq!(update::eligible(&pack).unwrap(), m2, "the stamp is the new release's manifest");
    assert_eq!(vimp_launcher::pack::check(&pack, "").protocol, Some(8), "the protocol shown is the new vimp.asi's");

    // What went over the wire: the token to the API only, never to the redirected download.
    let log = fake.log();
    let blobs: Vec<&Req> = log.iter().filter(|r| r.path.starts_with("/blob/")).collect();
    assert_eq!(blobs.len(), 3, "manifest + pack-larp + pack-vimp: {log:?}");
    assert!(blobs.iter().all(|r| r.auth.is_none()), "no token on a redirect: {blobs:?}");
    assert!(log.iter().filter(|r| r.path.starts_with("/repos/")).all(|r| r.auth.as_deref() == Some(&*format!("Bearer {TOKEN}"))));

    // Checked again: up to date.
    assert!(update::check(&pack, &f).unwrap().plan.is_empty());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_damaged_download_changes_nothing() {
    let root = temp("sha");
    let fake = Fake::start();
    release(&root, "1", &pack_v1());
    let pack = root.join("pack");
    install_full(&root.join("VIMP-1.zip"), &pack);
    player_files(&pack);
    let (out2, _) = release(&root, "2", &pack_v2());
    fake.publish("v2", &out2, Some("pack-larp.zip"));
    let f = feed(&fake, Some(TOKEN));
    let c = update::check(&pack, &f).unwrap();
    let before = snapshot(&pack);
    let e = update::apply(&pack, &f, &c, None, &mut no_progress()).unwrap_err();
    assert!(e.contains("pack-larp.zip failed its checksum"), "{e}");
    assert_eq!(snapshot(&pack), before, "nothing changed, the stamp included");
    assert!(!pack.join(manifest::WORK_DIR).exists());

    // A damaged manifest (GitHub's digest disagrees) is refused before anything is read.
    fake.publish("v2", &out2, Some("manifest.json"));
    let e = update::check(&pack, &f).unwrap_err();
    assert!(e.contains("does not match its checksum"), "{e}");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_refused_or_missing_token_is_reported_without_showing_it() {
    let root = temp("token");
    let fake = Fake::start();
    let (out1, _) = release(&root, "1", &pack_v1());
    let pack = root.join("pack");
    install_full(&root.join("VIMP-1.zip"), &pack);
    fake.publish("v1", &out1, None);
    let wrong = "SENTINEL-wrong-token-9876";
    let e = update::check(&pack, &feed(&fake, Some(wrong))).unwrap_err();
    assert!(e.contains("no release found"), "{e}");
    assert!(!e.contains(wrong) && !e.contains(TOKEN));
    let e = update::check(&pack, &feed(&fake, None)).unwrap_err();
    assert!(e.contains("no release found"), "a private repository without a token: {e}");
    assert!(fake.log().iter().all(|r| r.auth.as_deref() != Some(&*format!("Bearer {TOKEN}"))));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_public_repository_updates_without_a_token_or_with_a_refused_one() {
    let root = temp("public");
    let fake = Fake::start();
    fake.state.lock().unwrap().public = true;
    let (out1, _) = release(&root, "1", &pack_v1());
    let pack = root.join("pack");
    install_full(&root.join("VIMP-1.zip"), &pack);
    fake.publish("v1", &out1, None);
    assert!(update::check(&pack, &feed(&fake, None)).is_ok(), "no token");
    let wrong = "SENTINEL-revoked-token-1234";
    let c = update::check(&pack, &feed(&fake, Some(wrong))).unwrap();
    assert!(!format!("{:?}", c.release).contains(wrong));
    let log = fake.log();
    assert!(log.iter().any(|r| r.auth.is_none() && r.path.ends_with("/latest")), "asked again without the refused token");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_developers_folder_is_never_updated() {
    let root = temp("dev");
    let fake = Fake::start();
    let (out1, _) = release(&root, "1", &pack_v1());
    fake.publish("v1", &out1, None);
    // No stamp: a developer's folder, larp\ a junction to a build folder.
    let dev = root.join("dev-folder");
    let build = root.join("larp-build");
    put(&build, "larp.exe", b"MZ my build");
    put(&dev, "play.ps1", b"# mine");
    put(&dev, "shvi/scripts/vimp.asi", &asi(7, "dev"));
    let st = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(dev.join("larp")).arg(&build).output().unwrap();
    assert!(st.status.success(), "mklink: {st:?}");
    let before = snapshot(&build);
    let e = update::check(&dev, &feed(&fake, Some(TOKEN))).unwrap_err();
    assert_eq!(e, "updates off (not a pack install)");
    assert!(fake.log().is_empty(), "GitHub is not even asked");
    assert!(!dev.join(manifest::WORK_DIR).exists());
    // Even with a stamp, a junction for larp\ means a developer's folder.
    std::fs::copy(out1.join("manifest.json"), dev.join(manifest::STAMP)).unwrap();
    let e = update::check(&dev, &feed(&fake, Some(TOKEN))).unwrap_err();
    assert!(e.contains("larp\\ is a link"), "{e}");
    assert_eq!(snapshot(&build), before);
    std::fs::remove_dir(dev.join("larp")).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
}

/// A copy of this test exe, started so that it stays running (the `sleeper` test below).
fn run_copy_at(path: &Path) -> Child {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::copy(std::env::current_exe().unwrap(), path).unwrap();
    let child = Command::new(path).args(["--ignored", "--exact", "sleeper", "--test-threads=1", "--nocapture"]).env("VIMP_TEST_SLEEP", "1").spawn().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    child
}

#[test]
#[ignore = "helper: run by the other tests as a long-running exe"]
fn sleeper() {
    if std::env::var_os("VIMP_TEST_SLEEP").is_some() {
        std::thread::sleep(Duration::from_secs(30));
    }
}

#[test]
fn larp_running_blocks_the_update() {
    let root = temp("larp-running");
    let fake = Fake::start();
    release(&root, "1", &pack_v1());
    let pack = root.join("pack");
    install_full(&root.join("VIMP-1.zip"), &pack);
    // The fixture's fake vcruntime140.dll would be loaded by the exe started beside it.
    std::fs::remove_file(pack.join("larp/vcruntime140.dll")).unwrap();
    let mut larp = run_copy_at(&pack.join("larp/larp.exe"));
    assert!(update::larp_running(&pack));
    let (out2, _) = release(&root, "2", &pack_v2());
    fake.publish("v2", &out2, None);
    let f = feed(&fake, Some(TOKEN));
    let c = update::check(&pack, &f).unwrap();
    let before = snapshot(&pack);
    let e = update::apply(&pack, &f, &c, None, &mut no_progress()).unwrap_err();
    assert!(e.contains("game is running"), "{e}");
    assert_eq!(snapshot(&pack), before);
    larp.kill().unwrap();
    larp.wait().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(!update::larp_running(&pack));
    update::apply(&pack, &f, &c, None, &mut no_progress()).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn the_running_launcher_is_swapped() {
    let root = temp("self");
    let fake = Fake::start();
    release(&root, "1", &pack_v1());
    let pack = root.join("pack");
    install_full(&root.join("VIMP-1.zip"), &pack);
    // The launcher in the pack is running (a copy of this exe, sleeping).
    let exe = pack.join(manifest::LAUNCHER_EXE);
    let mut running = run_copy_at(&exe);
    assert!(update::in_use(&exe));
    let mut v2 = pack_v2();
    v2.insert("vimp-launcher.exe", b"MZ launcher v2".to_vec());
    let (out2, _) = release(&root, "2", &v2);
    fake.publish("v2", &out2, None);
    let f = feed(&fake, Some(TOKEN));
    let c = update::check(&pack, &f).unwrap();
    assert!(c.plan.needs.iter().any(|n| n.component.name == "launcher"));
    let a = update::apply(&pack, &f, &c, Some(&exe), &mut no_progress()).unwrap();
    assert!(a.self_replaced, "the running launcher was replaced");
    assert_eq!(std::fs::read(&exe).unwrap(), b"MZ launcher v2");
    // The old exe sits in the work folder until its process is gone.
    assert!(pack.join(manifest::WORK_DIR).exists());
    assert!(!update::clean_up(&pack), "held by the running old launcher");
    running.kill().unwrap();
    running.wait().unwrap();
    assert!(update::clean_up_after_update(&pack, Duration::from_secs(10)));
    assert!(!pack.join(manifest::WORK_DIR).exists());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_file_that_cannot_be_moved_rolls_everything_back() {
    use std::os::windows::fs::OpenOptionsExt;
    let root = temp("rollback");
    let fake = Fake::start();
    release(&root, "1", &pack_v1());
    let pack = root.join("pack");
    install_full(&root.join("VIMP-1.zip"), &pack);
    let (out2, _) = release(&root, "2", &pack_v2());
    fake.publish("v2", &out2, None);
    let f = feed(&fake, Some(TOKEN));
    let c = update::check(&pack, &f).unwrap();
    let before = snapshot(&pack);
    // vimp.asi (the last component) is held open with no sharing: it cannot be renamed. larp's
    // files are moved first and must come back.
    let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(pack.join("shvi/scripts/vimp.asi")).unwrap();
    let e = update::apply(&pack, &f, &c, None, &mut no_progress()).unwrap_err();
    assert!(e.contains("left as it was"), "{e}");
    drop(held);
    update::clean_up(&pack);
    assert_eq!(snapshot(&pack), before, "every file as it was, the stamp included");
    std::fs::remove_dir_all(&root).unwrap();
}

/// The real GitHub API over TLS (ring), no token: a public repository's latest release, and its
/// smallest asset through the API's redirect, checked against GitHub's digest. Needs the network:
/// `cargo test -p vimp-launcher --test update -- --ignored real_github`.
#[test]
#[ignore = "needs the network"]
fn real_github() {
    let f = Feed::new(update::API, "Geckomacabre/RewindTogether", None).unwrap();
    let r = f.latest().unwrap();
    let a = r.assets.iter().filter(|a| a.sha256.is_some()).min_by_key(|a| a.size).expect("an asset with a digest");
    let d = temp("real");
    let dest = d.join("asset");
    f.download(a, &dest, a.size, a.sha256.as_deref().unwrap(), &mut |_| {}).unwrap();
    assert_eq!(std::fs::metadata(&dest).unwrap().len(), a.size);
    println!("{} {} ({} bytes) ok", r.tag, a.name, a.size);
    std::fs::remove_dir_all(&d).unwrap();
}
