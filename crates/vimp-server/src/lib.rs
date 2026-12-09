//! vimp's server: one player's game hosts it in-process (listen server), or
//! `vimp-server.exe` runs it headless (dedicated). Same code either way.

pub mod acl;
pub mod config;
pub mod master;
pub mod scripted;
pub mod server;
pub mod world;
pub mod worldsync;

pub use config::{Boot, Listing};
pub use scripted::ResourceScripts;
pub use server::{NoScripts, Scripts, Server, ServerConfig, Shared, Verdict};
pub use world::{Phase, Target, World};

/// A server from a boot config: socket open, resources found under `<base>/resources` (and
/// `extra_roots`), the cfg's console lines run (ensure...). The caller ticks it.
pub fn boot(b: &Boot, extra_roots: &[std::path::PathBuf]) -> std::io::Result<Server> {
    let mut server = Server::new(b.cfg.clone(), Box::new(NoScripts))?;
    server.rcon_password = b.rcon_password.clone();
    server.public = b.public;
    if let Some(rv) = &b.rendezvous {
        use std::net::ToSocketAddrs;
        match rv.to_socket_addrs().ok().and_then(|mut a| a.find(|a| a.is_ipv4())) {
            Some(a) => server.rendezvous = Some(a),
            None => server.world.borrow_mut().print(format!("sv_rendezvous: cannot resolve {rv}")),
        }
    }
    for w in &b.warnings {
        server.world.borrow_mut().print(format!("server.cfg: {w}"));
    }
    match b.master.active() {
        Some(url) => server.list_on(&url, b.master.key.clone()),
        None if !b.master.key.is_empty() && b.master.listed != Some(false) => {
            server.world.borrow_mut().print(format!("server.cfg: sv_master: not an https address: {:?} (quote it: // starts a comment)", b.master.master));
        }
        None if b.master.listed == Some(true) => {
            server.world.borrow_mut().print("server.cfg: sv_listed 1 needs a listing key: sv_licenseKey \"...\" (see the README's \"Host a public server\")".to_string());
        }
        None => {}
    }
    scripted::set_convar(&server.world, "sv_maxclients", &b.cfg.max_clients.to_string(), true, false);
    scripted::set_convar(&server.world, "sv_hostname", &b.cfg.hostname, true, false);
    let mut scripts = ResourceScripts::new(server.world.clone());
    let mut n = scripts.add_root(&b.base.join("resources"));
    for r in extra_roots {
        n += scripts.add_root(r);
    }
    server.world.borrow_mut().print(format!("found {n} resources"));
    server.set_scripts(Box::new(scripts));
    for l in &b.lines {
        server.console(l);
    }
    Ok(server)
}
