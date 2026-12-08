//! Import saves and Back up saves, on folders made here: finding saves in each layout (an older
//! pack, a larp/Darner/VIctory home or data folder, upstream larp's folder, the saves folder, a
//! folder of containers, a converted console export several levels down, a zip), the backup made
//! first, the refusal while the game runs, nothing touched outside the saves, and failures that
//! leave the old saves as they were.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use vimp_launcher::saves::{self, Found, Hooks, Kind, Layout, Options, Origin, When};

const SAVES_PATH: &str = "7952987A/saves/0009000000000001/00000000-0000-0000-0000-00007952987a";
const SARC0: &str = "SARC0000~f3a9b4e1a0576c96";
const SARC15: &str = "SARC0015~f3ad35e1a05a7da0";
const PLAYER: &str = "Player~333dc56ddffd8ea0";
const SETTINGS_PROFILE: &str = "SettingsProfileSettings~0b4e25fca06268d0";
const NOW: When = When { year: 2026, month: 12, day: 8, hour: 1, minute: 2, second: 3 };

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("vimp-saves-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn put(p: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

/// A container like larp writes it: `<name>\v<n>\{0,1,manifest}`.
fn container(profile: &Path, name: &str, version: u32, tag: &str) {
    let d = profile.join(name).join(format!("v{version}"));
    put(&d.join("0"), format!("{tag} data of {name}").as_bytes());
    put(&d.join("1"), b"header");
    put(&d.join("manifest"), format!("manifest {version}").as_bytes());
}

/// A data dir (`<data>\7952987A\...`) with the four containers and settings.xml.
fn data_dir(data: &Path, tag: &str) {
    let p = data.join(SAVES_PATH);
    container(&p, SARC0, 3, tag);
    container(&p, SARC15, 827, tag);
    container(&p, PLAYER, 242, tag);
    container(&p, SETTINGS_PROFILE, 14, tag);
    put(&data.join("7952987A/storage/settings/settings.xml"), format!("<settings>{tag}</settings>").as_bytes());
    put(&data.join("7952987A/temp/crash.log"), b"not a save");
}

/// Every file under `dir`: relative path -> bytes.
fn snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let rel = p.strip_prefix(dir).unwrap().to_string_lossy().replace('\\', "/");
                out.insert(rel, std::fs::read(&p).unwrap());
            }
        }
    }
    out
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap()
}

fn no_stop() -> Option<String> {
    None
}

fn run(layout: &Layout, found: &Found, opts: Options) -> Result<saves::Imported, String> {
    let mut lines = Vec::new();
    let mut progress = |l: String| lines.push(l);
    saves::import(layout, found, opts, Hooks { stop: &no_stop, fail_move: None, progress: &mut progress }, NOW)
}

fn names(f: &Found) -> Vec<String> {
    f.containers.iter().map(|c| c.name.clone()).collect()
}

fn all4() -> Vec<String> {
    let mut v: Vec<String> = [PLAYER, SARC0, SARC15, SETTINGS_PROFILE].iter().map(|s| s.to_string()).collect();
    v.sort_by_key(|s| s.to_ascii_lowercase());
    v
}

#[test]
fn finds_saves_in_every_layout() {
    let d = temp("layouts");

    // An older VIMP pack: home\data, home\cache, an earlier backup that must not win.
    let pack = d.join("VIMP-old");
    data_dir(&pack.join("home/data"), "pack");
    put(&pack.join("home/cache/pipelines/a.bin"), &[7u8; 1000]);
    put(&pack.join("home/logs/play-1.log"), b"log");
    put(&pack.join("play.ps1"), b"#");
    data_dir(&pack.join("home/saves-backup-20260101-000000"), "older");
    let f = saves::find(&pack).unwrap();
    assert_eq!(f.kind, Kind::Pack);
    assert_eq!(f.profile, format!("home/data/{SAVES_PATH}"));
    assert_eq!(names(&f), all4());
    assert_eq!(f.settings.as_deref(), Some("home/data/7952987A/storage/settings/settings.xml"));
    let cache = f.cache.as_ref().expect("an older pack's cache is offered");
    assert_eq!((cache.files, cache.size), (1, 1000));
    let sarc = f.containers.iter().find(|c| c.name == SARC15).unwrap();
    assert_eq!(sarc.files, 3);
    assert_eq!(sarc.size, (format!("pack data of {SARC15}").len() + "header".len() + "manifest 827".len()) as u64);
    assert!(sarc.modified.is_some_and(|m| m.year >= 2024), "{:?}", sarc.modified);

    // A larp home with data\ and several data-backup-*\ (the developer's folder), and Darner's.
    let larp_home = d.join("larp-home");
    data_dir(&larp_home.join("data"), "larp");
    data_dir(&larp_home.join("data-backup-2026-12-06"), "b1");
    data_dir(&larp_home.join("data-backup-20261206-042230"), "b2");
    put(&larp_home.join("cache/x.bin"), b"c");
    let f = saves::find(&larp_home).unwrap();
    assert_eq!((f.kind, f.profile.as_str()), (Kind::Larp, format!("data/{SAVES_PATH}").as_str()));
    assert!(f.cache.is_none(), "only an older pack's cache is offered");
    assert_eq!(names(&f), all4());

    // Upstream larp: %LOCALAPPDATA%\larp\data\7952987A\saves.
    let local = d.join("LocalAppData");
    data_dir(&local.join("larp/data"), "public");
    assert_eq!(saves::public_larp_in(&local), Some(local.join("larp")));
    assert_eq!(saves::public_larp_in(&d), None);
    let f = saves::find(&local.join("larp")).unwrap();
    assert_eq!(f.kind, Kind::Larp);
    assert!(f.settings.is_some());

    // The data dir, the 7952987A folder, the saves folder, the containers' folder.
    for (pick, profile) in [
        (larp_home.join("data"), SAVES_PATH.to_string()),
        (larp_home.join("data/7952987A"), SAVES_PATH.trim_start_matches("7952987A/").to_string()),
        (larp_home.join(format!("data/{SAVES_PATH}")), String::new()),
    ] {
        let f = saves::find(&pick).unwrap();
        assert_eq!(f.profile, profile, "{}", pick.display());
        assert_eq!(names(&f), all4());
    }
    // The 7952987A folder still finds settings.xml beside saves\.
    assert!(saves::find(&larp_home.join("data")).unwrap().settings.is_some());

    // Loose containers in a folder (a converted console export), and one four levels down.
    let loose = d.join("export");
    container(&loose, SARC15, 5, "xbox");
    container(&loose, PLAYER, 6, "xbox");
    let f = saves::find(&loose).unwrap();
    assert_eq!((f.kind, f.profile.as_str(), f.containers.len()), (Kind::Folder, "", 2));
    let deep = d.join("SaveGarage");
    container(&deep.join("GTA6 Save Manager/out/user/profile"), SARC15, 5, "xbox");
    let f = saves::find(&deep).unwrap();
    assert_eq!(f.profile, "GTA6 Save Manager/out/user/profile");
    assert_eq!(names(&f), vec![SARC15.to_string()]);

    // Nothing there: say what was expected.
    let empty = d.join("empty");
    put(&empty.join("readme.txt"), b"hi");
    let e = saves::find(&empty).unwrap_err();
    assert!(e.contains("SARC0015~") && e.contains("Player~"), "{e}");
    // A single save picked: ask for its folder.
    let e = saves::find(&larp_home.join(format!("data/{SAVES_PATH}/{PLAYER}"))).unwrap_err();
    assert!(e.contains("pick the folder it is in"), "{e}");
    // Two equal candidates: list them.
    let two = d.join("two");
    container(&two.join("a/x"), PLAYER, 1, "a");
    container(&two.join("b/y"), PLAYER, 1, "b");
    let e = saves::find(&two).unwrap_err();
    assert!(e.contains("a\\x") && e.contains("b\\y"), "{e}");

    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn finds_and_imports_from_a_zip() {
    let d = temp("zip");
    let zip_path = d.join("saves.zip");
    {
        let f = std::fs::File::create(&zip_path).unwrap();
        let mut z = zip::ZipWriter::new(f);
        let o = zip::write::SimpleFileOptions::default();
        // A pack's home zipped one level down, and a stray file.
        for (name, body) in [
            (format!("VIMP-old/home/data/{SAVES_PATH}/{SARC15}/v9/0"), "zip save"),
            (format!("VIMP-old/home/data/{SAVES_PATH}/{SARC15}/v9/manifest"), "m"),
            (format!("VIMP-old/home/data/{SAVES_PATH}/{PLAYER}/v2/0"), "zip player"),
            ("VIMP-old/home/data/7952987A/storage/settings/settings.xml".to_string(), "<zip/>"),
            ("VIMP-old/readme.txt".to_string(), "hi"),
        ] {
            z.start_file(name.as_str(), o).unwrap();
            z.write_all(body.as_bytes()).unwrap();
        }
        z.finish().unwrap();
    }
    let f = saves::find(&zip_path).unwrap();
    assert_eq!(f.origin, Origin::Zip(zip_path.clone()));
    assert_eq!(f.kind, Kind::Pack);
    assert_eq!(names(&f), vec![PLAYER.to_string(), SARC15.to_string()]);
    assert_eq!(f.containers.iter().find(|c| c.name == SARC15).unwrap().files, 2);
    assert!(f.settings.is_some());
    assert!(f.cache.is_none());

    let pack = d.join("pack");
    data_dir(&pack.join("home/data"), "mine");
    let layout = Layout::of(&pack);
    let r = run(&layout, &f, Options { settings: true, cache: false }).unwrap();
    assert!(r.settings);
    let p = layout.profile();
    assert_eq!(read(&p.join(SARC15).join("v9/0")), "zip save");
    assert!(!p.join(SARC15).join("v827").exists(), "a same-named save is replaced whole, not merged");
    assert_eq!(read(&p.join(PLAYER).join("v2/0")), "zip player");
    assert_eq!(read(&layout.settings_xml()), "<zip/>");
    // Not in the zip: kept.
    assert!(p.join(SARC0).join("v3/0").is_file());
    assert!(r.message().contains("saves-backup-20261208-010203"), "{}", r.message());

    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn import_backs_up_first_and_touches_nothing_else() {
    let d = temp("import");
    let old_pack = d.join("VIMP-old");
    data_dir(&old_pack.join("home/data"), "old");
    put(&old_pack.join("home/cache/pipelines/a.bin"), b"cache from the old pack");
    put(&old_pack.join("home/cache/images/b.bin"), b"image");

    let pack = d.join("VIMP-new");
    data_dir(&pack.join("home/data"), "new");
    // A save only the new pack has, and files that are not saves.
    container(&pack.join(format!("home/data/{SAVES_PATH}")), "SARC0003~00aa11bb22cc33dd", 1, "new");
    put(&pack.join("home/cache/pipelines/a.bin"), b"cache compiled here");
    put(&pack.join("home/cache/pipelines/c.bin"), b"only here");
    put(&pack.join("home/logs/play-1.log"), b"log");
    put(&pack.join("play.ps1"), b"#");
    put(&pack.join("larp/larp.exe"), b"MZ");
    put(&pack.join("vimp-pack.json"), b"{}");

    let layout = Layout::of(&pack);
    assert_eq!(layout.data, pack.join("home").join("data"));
    let before_source = snapshot(&old_pack);
    let before = snapshot(&pack);
    let found = saves::find(&old_pack).unwrap();
    let r = run(&layout, &found, Options { settings: true, cache: true }).unwrap();

    // The backup holds the saves and settings.xml as they were, laid out like the data dir.
    let backup = r.backup.clone().expect("a backup");
    assert_eq!(backup, pack.join("home").join("saves-backup-20261208-010203"));
    assert_eq!(read(&backup.join(SAVES_PATH).join(SARC15).join("v827/0")), format!("new data of {SARC15}"));
    assert!(backup.join(SAVES_PATH).join("SARC0003~00aa11bb22cc33dd").is_dir());
    assert_eq!(read(&backup.join("7952987A/storage/settings/settings.xml")), "<settings>new</settings>");
    assert!(backup.join("HOW-TO-RESTORE.txt").is_file());

    // The imported saves are in place; the save only this pack had is kept.
    let p = layout.profile();
    for c in [SARC0, SARC15, PLAYER, SETTINGS_PROFILE] {
        assert!(read(&p.join(c).join(std::fs::read_dir(p.join(c)).unwrap().next().unwrap().unwrap().file_name()).join("0")).starts_with("old data"), "{c}");
    }
    assert!(p.join("SARC0003~00aa11bb22cc33dd").is_dir());
    assert_eq!(read(&layout.settings_xml()), "<settings>old</settings>");
    // The cache: same-named replaced, others kept.
    assert_eq!(read(&pack.join("home/cache/pipelines/a.bin")), "cache from the old pack");
    assert_eq!(read(&pack.join("home/cache/images/b.bin")), "image");
    assert_eq!(read(&pack.join("home/cache/pipelines/c.bin")), "only here");
    assert_eq!(r.cache_files, 2);
    let msg = r.message();
    assert!(msg.contains("Imported 4 saves") && msg.contains("settings.xml") && msg.contains("To undo"), "{msg}");

    // Nothing else changed: compare everything outside the saves, settings.xml, the cache and the backup.
    let outside = |m: &BTreeMap<String, Vec<u8>>| -> BTreeMap<String, Vec<u8>> {
        m.iter()
            .filter(|(k, _)| {
                !k.starts_with("home/data/7952987A/saves/") && !k.starts_with("home/saves-backup-") && !k.starts_with("home/cache/") && *k != "home/data/7952987A/storage/settings/settings.xml"
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    };
    let after = snapshot(&pack);
    assert_eq!(outside(&before), outside(&after));
    assert!(outside(&after).contains_key("home/data/7952987A/temp/crash.log"));
    // No staging folder left, and the source untouched.
    assert!(!std::fs::read_dir(pack.join("home")).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with(".saves-import")));
    assert_eq!(before_source, snapshot(&old_pack));

    // A second import the same second gets its own backup folder.
    let r2 = run(&layout, &found, Options::default()).unwrap();
    assert_eq!(r2.backup, Some(pack.join("home").join("saves-backup-20261208-010203-2")));
    // Importing the folder's own saves is refused.
    let own = saves::find(&pack.join("home/data")).unwrap();
    assert!(run(&layout, &own, Options::default()).unwrap_err().contains("own saves"));

    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn import_into_a_new_pack_and_a_developers_folder() {
    let d = temp("targets");
    let src = d.join("src");
    data_dir(&src.join("data"), "src");
    let found = saves::find(&src).unwrap();

    // A pack before its first start: no home\ yet, nothing to back up.
    let fresh = d.join("fresh");
    put(&fresh.join("play.ps1"), b"#");
    let layout = Layout::of(&fresh);
    assert_eq!(layout.data, fresh.join("home").join("data"));
    let r = run(&layout, &found, Options { settings: true, cache: false }).unwrap();
    assert_eq!(r.backup, None);
    assert!(r.message().contains("nothing to back up"));
    assert_eq!(saves::Layout::of(&fresh).containers().len(), 4);

    // A developer's larp folder: data\ beside the folder's files, no home\, no stamp.
    let dev = d.join("larp-home");
    data_dir(&dev.join("data"), "dev");
    put(&dev.join("play-larp.ps1"), b"#");
    let layout = Layout::of(&dev);
    assert_eq!(layout.data, dev.join("data"));
    assert_eq!(layout.root, dev);
    let r = run(&layout, &found, Options::default()).unwrap();
    let backup = r.backup.unwrap();
    assert_eq!(backup, dev.join("saves-backup-20261208-010203"));
    assert_eq!(read(&backup.join(SAVES_PATH).join(PLAYER).join("v242/0")), format!("dev data of {PLAYER}"));
    assert_eq!(read(&layout.profile().join(PLAYER).join("v242/0")), format!("src data of {PLAYER}"));
    assert!(!dev.join("home").exists(), "no home\\ made in a developer's folder");
    // settings.xml was not asked for: kept.
    assert_eq!(read(&layout.settings_xml()), "<settings>dev</settings>");

    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn refused_while_the_game_runs() {
    let d = temp("running");
    let src = d.join("src");
    data_dir(&src.join("data"), "src");
    let pack = d.join("pack");
    data_dir(&pack.join("home/data"), "mine");
    let before = snapshot(&pack);
    let found = saves::find(&src).unwrap();
    let running = || Some("the game is running from this folder: close it first".to_string());
    let mut progress = |_: String| {};
    let e = saves::import(&Layout::of(&pack), &found, Options { settings: true, cache: true }, Hooks { stop: &running, fail_move: None, progress: &mut progress }, NOW).unwrap_err();
    assert!(e.contains("running"), "{e}");
    assert_eq!(before, snapshot(&pack), "nothing written, not even a backup");

    // The game started while the saves were being copied: stopped before anything moved.
    let calls = std::cell::Cell::new(0);
    let second = || {
        calls.set(calls.get() + 1);
        (calls.get() > 1).then(|| "larp is running".to_string())
    };
    let e = saves::import(&Layout::of(&pack), &found, Options::default(), Hooks { stop: &second, fail_move: None, progress: &mut progress }, NOW).unwrap_err();
    assert!(e.contains("nothing was changed"), "{e}");
    let after = snapshot(&pack);
    let saves_of = |m: &BTreeMap<String, Vec<u8>>| m.iter().filter(|(k, _)| !k.starts_with("home/saves-backup-")).map(|(k, v)| (k.clone(), v.clone())).collect::<BTreeMap<_, _>>();
    assert_eq!(saves_of(&before), saves_of(&after));

    // The real check: this test's own exe stands in for a running larp.exe.
    let me = std::env::current_exe().unwrap();
    // A hard link to it (same drive as the test exe) is the same running file.
    let fake = me.parent().unwrap().join(format!("vimp-saves-fake-pack-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&fake);
    std::fs::create_dir_all(fake.join("larp")).unwrap();
    std::fs::hard_link(&me, fake.join("larp").join("larp.exe")).unwrap();
    let why = saves::game_running(&fake);
    // Windows may refuse to delete a running exe's other name: leave it in the target folder then.
    let _ = std::fs::remove_dir_all(&fake);
    assert!(why.is_some_and(|w| w.contains("running from this folder")));
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_failed_move_puts_everything_back() {
    let d = temp("failmove");
    let src = d.join("src");
    data_dir(&src.join("data"), "src");
    let pack = d.join("pack");
    data_dir(&pack.join("home/data"), "mine");
    let before = snapshot(&pack);
    let found = saves::find(&src).unwrap();
    // The third save fails to move, after two were already swapped: both are put back.
    let fail = |name: &str| name == SARC15;
    let mut progress = |_: String| {};
    let e = saves::import(&Layout::of(&pack), &found, Options { settings: true, cache: false }, Hooks { stop: &|| None, fail_move: Some(&fail), progress: &mut progress }, NOW).unwrap_err();
    assert!(e.contains("left as they were"), "{e}");
    let after = snapshot(&pack);
    let keep = |m: &BTreeMap<String, Vec<u8>>| m.iter().filter(|(k, _)| !k.starts_with("home/saves-backup-")).map(|(k, v)| (k.clone(), v.clone())).collect::<BTreeMap<_, _>>();
    assert_eq!(keep(&before), keep(&after), "the old saves are as they were");
    assert!(pack.join("home/saves-backup-20261208-010203").is_dir(), "the backup stays");
    assert!(!std::fs::read_dir(pack.join("home")).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with(".saves-import")));
    std::fs::remove_dir_all(&d).unwrap();
}

#[cfg(windows)]
#[test]
fn a_failed_copy_leaves_the_old_saves() {
    use std::os::windows::fs::OpenOptionsExt;
    let d = temp("failcopy");
    let src = d.join("src");
    data_dir(&src.join("data"), "src");
    let pack = d.join("pack");
    data_dir(&pack.join("home/data"), "mine");
    let before = snapshot(&pack);
    let found = saves::find(&src).unwrap();
    // Another program holds one of the source files with no sharing: the copy fails midway.
    let locked = std::fs::OpenOptions::new().read(true).share_mode(0).open(src.join("data").join(SAVES_PATH).join(SARC15).join("v827/0")).unwrap();
    let e = run(&Layout::of(&pack), &found, Options::default()).unwrap_err();
    drop(locked);
    assert!(e.contains("could not be copied") && e.contains("nothing was changed"), "{e}");
    let after = snapshot(&pack);
    let keep = |m: &BTreeMap<String, Vec<u8>>| m.iter().filter(|(k, _)| !k.starts_with("home/saves-backup-")).map(|(k, v)| (k.clone(), v.clone())).collect::<BTreeMap<_, _>>();
    assert_eq!(keep(&before), keep(&after));
    assert!(!std::fs::read_dir(pack.join("home")).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with(".saves-import")));
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn back_up_to_a_zip_and_import_it_again() {
    let d = temp("backupzip");
    let pack = d.join("pack");
    data_dir(&pack.join("home/data"), "mine");
    let layout = Layout::of(&pack);
    let before = snapshot(&pack);
    let zip_path = d.join("my saves.zip");
    let (files, size) = saves::backup_zip(&layout, &zip_path).unwrap();
    assert_eq!(files, 13, "12 save files and settings.xml");
    assert!(size > 0);
    assert_eq!(before, snapshot(&pack), "backing up writes nothing in the pack");
    assert!(!PathBuf::from(format!("{}.tmp", zip_path.display())).exists());

    let other = d.join("other");
    data_dir(&other.join("home/data"), "other");
    let f = saves::find(&zip_path).unwrap();
    assert_eq!(f.kind, Kind::Larp);
    assert_eq!(names(&f), all4());
    let r = run(&Layout::of(&other), &f, Options { settings: true, cache: false }).unwrap();
    assert_eq!(r.containers.len(), 4);
    assert_eq!(snapshot(&Layout::of(&other).saves()), snapshot(&layout.saves()));
    assert_eq!(read(&Layout::of(&other).settings_xml()), "<settings>mine</settings>");

    // An empty pack has nothing to back up.
    let empty = d.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    assert!(saves::backup_zip(&Layout::of(&empty), &d.join("x.zip")).unwrap_err().contains("no saves"));
    std::fs::remove_dir_all(&d).unwrap();
}
