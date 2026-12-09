//! The listen server: the full server (resources, Lua) on its own thread inside the game, so it
//! keeps serving while the game's script ticks pause (menus, loading).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

/// vimp.ini's master list keys (`license_key`, `master`).
#[derive(Debug, Clone, Default)]
pub struct MasterIni {
    pub license_key: vimp_server::master::LicenseKey,
    pub master: String,
}

impl MasterIni {
    /// A key from vimp.ini lists the server only with `public = 1`; without one, server.cfg's
    /// sv_licenseKey / sv_listed stay as they are.
    pub fn apply(&self, b: &mut vimp_server::Boot, public: bool) {
        if !self.master.trim().is_empty() {
            b.master.master = self.master.trim().to_string();
        }
        if !self.license_key.is_empty() {
            b.master.key = self.license_key.clone();
            b.master.listed = Some(public);
        }
    }
}

pub struct ListenServer {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub log: mpsc::Receiver<String>,
    commands: mpsc::Sender<String>,
    pub addr: SocketAddr,
    /// What others join with (never an address): the master list's join link
    /// (`vimp://join/<id>`) once listed, else the rendezvous service's room code.
    pub room: Arc<std::sync::Mutex<Option<String>>>,
}

impl ListenServer {
    /// Boots `cfg` (or defaults with no resources if it is missing) on UDP `port`.
    /// `public`: also list it on the rendezvous service's public list (or server.cfg's sv_public).
    /// `listing`: vimp.ini's name, description, tags... for the browser, over server.cfg's.
    /// `master`: vimp.ini's `license_key` (and `master`): with `public`, the server is on the master
    /// list (the launcher's Internet tab); empty: server.cfg's sv_licenseKey, if any.
    /// `password`: the server's (empty: the listen server.cfg's sv_password, if any).
    pub fn start(cfg: &Path, port: u16, rendezvous: Option<String>, public: bool, listing: vimp_server::Listing, master: MasterIni, password: String) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let (log_tx, log_rx) = mpsc::channel::<String>();
        let (cmd_tx, cmd_rx) = mpsc::channel::<String>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<SocketAddr, String>>();
        let room = Arc::new(std::sync::Mutex::new(None));
        let (stop2, room2, cfg) = (stop.clone(), room.clone(), cfg.to_path_buf());
        let thread = std::thread::Builder::new()
            .name("vimp-server".into())
            .spawn(move || {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| serve(&cfg, port, rendezvous, public, &listing, &master, &password, &stop2, &log_tx, &cmd_rx, &ready_tx, &room2)));
                if r.is_err() {
                    let _ = log_tx.send("vimp: the listen server stopped on an internal error (panic)".into());
                    let _ = ready_tx.send(Err("internal error".into()));
                }
            })
            .map_err(|e| e.to_string())?;
        match ready_rx.recv_timeout(Duration::from_secs(20)) {
            Ok(Ok(addr)) => Ok(Self { stop, thread: Some(thread), log: log_rx, commands: cmd_tx, addr, room }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                stop.store(true, Ordering::Relaxed);
                Err("the server did not start in 20 s".into())
            }
        }
    }

    pub fn console(&self, line: &str) {
        let _ = self.commands.send(line.to_string());
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for ListenServer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[allow(clippy::too_many_arguments)]
fn serve(
    cfg: &Path,
    port: u16,
    rendezvous: Option<String>,
    public: bool,
    listing: &vimp_server::Listing,
    master: &MasterIni,
    password: &str,
    stop: &AtomicBool,
    log: &mpsc::Sender<String>,
    commands: &mpsc::Receiver<String>,
    ready: &mpsc::Sender<Result<SocketAddr, String>>,
    room: &std::sync::Mutex<Option<String>>,
) {
    let mut boot = if cfg.is_file() {
        match vimp_server::Boot::load(cfg) {
            Ok(b) => b,
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        }
    } else {
        let _ = log.send(format!("vimp: {} not found: hosting with no resources", cfg.display()));
        vimp_server::Boot { base: cfg.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(".")), ..Default::default() }
    };
    boot.cfg.endpoint = SocketAddr::from(([0, 0, 0, 0], port));
    if rendezvous.is_some() {
        boot.rendezvous = rendezvous;
    }
    boot.public |= public;
    master.apply(&mut boot, public);
    if !password.is_empty() {
        boot.cfg.password = password.to_string();
    }
    listing.apply(&mut boot);
    let mut server = match vimp_server::boot(&boot, &[]) {
        Ok(s) => s,
        Err(e) => {
            let _ = ready.send(Err(format!("cannot host on udp {port}: {e}")));
            return;
        }
    };
    let _ = ready.send(Ok(server.local_addr()));
    server.run(|s| {
        while let Ok(l) = commands.try_recv() {
            s.console(&l);
        }
        for l in s.take_log() {
            let _ = log.send(format!("vimp server: {l}"));
        }
        let share = s.join_id().map(|id| format!("vimp://join/{id}")).or_else(|| s.room_code.clone());
        if let Ok(mut r) = room.lock()
            && *r != share
        {
            *r = share;
        }
        stop.load(Ordering::Relaxed)
    });
    for l in server.take_log() {
        let _ = log.send(format!("vimp server: {l}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ini_key_lists_only_when_public() {
        let mut b = vimp_server::Boot::default();
        let m = MasterIni { license_key: vimp_server::master::LicenseKey::new("vimp_k"), master: String::new() };
        m.apply(&mut b, false);
        assert_eq!(b.master.active(), None, "a key but public = 0: not listed");
        m.apply(&mut b, true);
        assert!(b.master.active().is_some());
        let mut c = vimp_server::Boot::from_text("sv_licenseKey \"vimp_cfg\"
", Path::new("."));
        MasterIni::default().apply(&mut c, false);
        assert_eq!(c.master.key.expose(), "vimp_cfg", "no ini key: server.cfg's stays");
    }
}
