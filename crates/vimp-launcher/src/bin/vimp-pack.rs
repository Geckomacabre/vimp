//! vimp-pack: turns a pack folder into a release the launcher can update from.
//!
//!   vimp-pack audit <pack folder> [--set <pack path>=<file>]...
//!   vimp-pack build <pack folder> --version <version> --out <folder> [--set <pack path>=<file>]...
//!                   [--allow-findings] [--no-full]
//!
//! `build` runs the privacy audit, then writes into --out:
//!   pack-<component>.zip  one per component (see manifest::COMPONENTS), paths as in the pack;
//!   manifest.json         the version, the protocol vimp.asi speaks, every file's path, size and sha256;
//!   VIMP-<version>.zip    the whole pack in one folder, with its stamp (vimp-pack.json), for a first install.
//! `--set` adds or replaces a file (the newly built launcher, a new source zip). Nothing in the pack
//! folder is written. tools/publish-pack.ps1 runs this and creates the GitHub release.

use std::path::PathBuf;
use std::process::ExitCode;

use vimp_launcher::manifest::{self, LAUNCHER_EXE, STAMP, Source};

struct Args {
    cmd: String,
    pack: PathBuf,
    version: String,
    out: Option<PathBuf>,
    sets: Vec<(String, PathBuf)>,
    allow_findings: bool,
    full: bool,
}

fn usage() -> String {
    "usage: vimp-pack audit <pack> [--set path=file]... | vimp-pack build <pack> --version <v> --out <folder> [--set path=file]... [--allow-findings] [--no-full]".into()
}

fn parse_args() -> Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let cmd = it.next().ok_or_else(usage)?;
    let pack = PathBuf::from(it.next().ok_or_else(usage)?);
    let mut a = Args { cmd, pack, version: String::new(), out: None, sets: Vec::new(), allow_findings: false, full: true };
    while let Some(x) = it.next() {
        match x.as_str() {
            "--version" => a.version = it.next().ok_or_else(usage)?,
            "--out" => a.out = Some(PathBuf::from(it.next().ok_or_else(usage)?)),
            "--set" => {
                let v = it.next().ok_or_else(usage)?;
                let (p, f) = v.split_once('=').ok_or_else(|| format!("--set wants <pack path>=<file>, got {v}"))?;
                let p = p.trim().replace('\\', "/");
                manifest::rel_path(&p).ok_or_else(|| format!("--set: {p} is not a path inside the pack"))?;
                a.sets.push((p, PathBuf::from(f.trim())));
            }
            "--allow-findings" => a.allow_findings = true,
            "--no-full" => a.full = false,
            _ => return Err(format!("unknown argument {x}\n{}", usage())),
        }
    }
    Ok(a)
}

fn files_of(a: &Args) -> Result<Vec<Source>, String> {
    let mut files: Vec<Source> = manifest::list_files(&a.pack)?.into_iter().filter(|f| !f.path.eq_ignore_ascii_case(STAMP)).collect();
    for (p, from) in &a.sets {
        if !from.is_file() {
            return Err(format!("--set {p}: no file {}", from.display()));
        }
        match files.iter_mut().find(|f| f.path.eq_ignore_ascii_case(p)) {
            Some(f) => f.from = from.clone(),
            None => files.push(Source { path: p.clone(), from: from.clone() }),
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

fn run_audit(files: &[Source]) -> manifest::Audit {
    let a = manifest::audit(files, &manifest::local_markers());
    for w in &a.warnings {
        println!("audit warning: {w}");
    }
    for e in &a.errors {
        println!("AUDIT: {e}");
    }
    println!("audit: {} files, {} finding(s)", files.len(), a.errors.len());
    a
}

fn build(a: &Args, files: &[Source]) -> Result<(), String> {
    let out = a.out.clone().ok_or("build needs --out")?;
    let protocol = files
        .iter()
        .find(|f| f.path.eq_ignore_ascii_case(vimp_launcher::pack::VIMP_ASI))
        .and_then(|f| std::fs::read(&f.from).ok())
        .and_then(|b| vimp_proto::status::protocol_in(&b));
    let m = manifest::build_release(files, &a.version, protocol, &out, a.full)?;
    for c in &m.components {
        println!("{:<24} {:>4} files {:>10}", c.asset, c.files.len(), manifest::size_text(c.size));
    }
    println!("manifest.json            version {}, protocol {}, {} files, {}", m.version, protocol.map_or("?".into(), |p| p.to_string()), m.files().count(), manifest::size_text(m.size()));
    if a.full {
        let full = out.join(format!("VIMP-{}.zip", a.version));
        println!("{}  the whole pack with its stamp, {}", full.display(), manifest::size_text(std::fs::metadata(&full).map_err(|e| e.to_string())?.len()));
    }
    // Does the launcher in this release carry an update token? (The token itself is not printed.)
    let launcher = files.iter().find(|f| f.path.eq_ignore_ascii_case(LAUNCHER_EXE));
    match launcher.and_then(|f| std::fs::read(&f.from).ok()) {
        // The repository is public: launchers need no token, and one in a released exe can be read out of it.
        Some(b) if b.windows(11).any(|w| w == b"github_pat_") => {
            println!("launcher: WARNING: it carries an update token, which anyone can read out of a public release; build it without VIMP_UPDATE_TOKEN")
        }
        Some(_) => println!("launcher: no built-in token (none needed: the repository is public)"),
        None => println!("launcher: none in this pack"),
    }
    Ok(())
}

fn main() -> ExitCode {
    let a = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let files = match files_of(&a) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(1);
        }
    };
    let audit = run_audit(&files);
    let r = match a.cmd.as_str() {
        "audit" => {
            if audit.errors.is_empty() {
                Ok(())
            } else {
                Err("the audit found problems".into())
            }
        }
        "build" if !audit.errors.is_empty() && !a.allow_findings => Err("the audit found problems: fix the pack (or pass --allow-findings after checking each one)".to_string()),
        "build" => build(&a, &files),
        _ => Err(usage()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(1)
        }
    }
}
