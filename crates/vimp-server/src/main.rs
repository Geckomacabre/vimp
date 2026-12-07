//! `vimp-server`: the dedicated server.
//!
//! `vimp-server [+exec server.cfg] [+set name value]...` (FiveM's style) or
//! `vimp-server path/to/server.cfg`. Console commands are read from standard input
//! (`quit` stops the server).

use std::path::PathBuf;
use std::sync::mpsc;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut cfg_path = PathBuf::from("server.cfg");
    let mut extra: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "+exec" if i + 1 < args.len() => {
                cfg_path = PathBuf::from(&args[i + 1]);
                i += 1;
            }
            a if a.starts_with('+') => {
                // +set name value / +ensure res: the rest up to the next '+' is one command.
                let mut line = vec![a[1..].to_string()];
                while i + 1 < args.len() && !args[i + 1].starts_with('+') {
                    i += 1;
                    line.push(vimp_server::config::quote(&args[i]));
                }
                extra.push(line.join(" "));
            }
            "-h" | "--help" => {
                println!("usage: vimp-server [+exec server.cfg] [+<command> args]...\n       vimp-server <server.cfg>
       vimp-server --rendezvous <bind addr, e.g. 0.0.0.0:30199>");
                return;
            }
            "--rendezvous" if i + 1 < args.len() => {
                rendezvous(&args[i + 1]);
                return;
            }
            a => cfg_path = PathBuf::from(a),
        }
        i += 1;
    }
    let boot = if cfg_path.is_file() {
        match vimp_server::Boot::load(&cfg_path) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    } else {
        eprintln!("{} not found: starting with defaults (no resources)", cfg_path.display());
        vimp_server::Boot { base: PathBuf::from("."), ..Default::default() }
    };
    let mut server = match vimp_server::boot(&boot, &[]) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cannot open {}: {e}", boot.cfg.endpoint);
            std::process::exit(1);
        }
    };
    for l in &extra {
        server.console(l);
    }
    println!("vimp server \"{}\" on udp {}", server.world.borrow().hostname, server.local_addr());
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut line = String::new();
        while let Ok(n) = stdin.read_line(&mut line) {
            if n == 0 || tx.send(std::mem::take(&mut line)).is_err() {
                break;
            }
        }
    });
    let mut quit = false;
    server.run(|s| {
        while let Ok(l) = rx.try_recv() {
            let l = l.trim();
            if l.eq_ignore_ascii_case("quit") || l.eq_ignore_ascii_case("exit") {
                quit = true;
            } else if !l.is_empty() {
                s.console(l);
            }
        }
        for l in s.take_log() {
            println!("{l}");
        }
        quit
    });
    for l in server.take_log() {
        println!("{l}");
    }
}

/// Runs the rendezvous service (room codes and hole punching) until killed.
fn rendezvous(bind: &str) {
    let addr = match bind.parse() {
        Ok(a) => a,
        Err(_) => {
            eprintln!("bad address: {bind}");
            std::process::exit(1);
        }
    };
    let mut host = match vimp_net::Host::server(addr, 0) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("cannot open {addr}: {e}");
            std::process::exit(1);
        }
    };
    println!("vimp rendezvous service on udp {addr}");
    vimp_net::punch::Rendezvous::default().serve(&mut host, || false);
}
