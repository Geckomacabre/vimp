//! The master list (see `master/` and `vimp_proto::master`): the Internet tab's servers are read
//! from `GET /servers`, then asked for their status by the launcher itself (ping and
//! confirmation, as FiveM's launcher does); `vimp://join/<id>` links and pasted
//! `https://<master>/join/<id>` links are looked up on `GET /join/<id>`. The HTTP runs on threads
//! of its own; the window takes the results from channels.
//!
//! The `vimp://` URL scheme is registered for the current user (HKCU, no admin) so a join link in
//! a browser opens the launcher.

use std::net::SocketAddrV4;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use vimp_proto::master::{self as m, Listed};

/// Pages read at most (200 servers a page).
pub const MAX_PAGES: u32 = 10;
pub const PER_PAGE: u32 = 200;
/// The list is read again at most this often (the master's own limit is 30 a minute).
pub const LIST_EVERY: Duration = Duration::from_secs(60);
/// Largest answer read (a full page is about 100 KB).
const MAX_BODY: u64 = 512 * 1024;

/// The master to use: the setting, else vimp's.
pub fn master_url(setting: &str) -> Result<String, String> {
    let s = if setting.trim().is_empty() { m::DEFAULT_MASTER } else { setting };
    m::normalise_master(s).ok_or_else(|| format!("the master list address is not https: {}", s.trim()))
}

fn agent() -> ureq::Agent {
    #[allow(deprecated)] // ring: plain TLS 1.3/1.2 is all a Worker needs.
    let provider = rustls::crypto::ring::default_provider();
    let tls = ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::Rustls).unversioned_rustls_crypto_provider(Arc::new(provider)).build();
    let config = ureq::Agent::config_builder()
        .tls_config(tls)
        .http_status_as_error(false)
        .max_redirects(0)
        .user_agent(concat!("vimp-launcher/", env!("CARGO_PKG_VERSION")))
        .timeout_global(Some(Duration::from_secs(15)))
        .build();
    ureq::Agent::new_with_config(config)
}

fn get(agent: &ureq::Agent, url: &str) -> Result<String, String> {
    let mut resp = agent.get(url).header("Accept", "application/json").call().map_err(|e| match e {
        ureq::Error::Timeout(_) => "the master list did not answer in time".to_string(),
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed | ureq::Error::Io(_) => "could not reach the master list: check that you are online".to_string(),
        other => format!("could not read the master list ({other})"),
    })?;
    let status = resp.status().as_u16();
    let text = resp.body_mut().with_config().limit(MAX_BODY).read_to_string().map_err(|_| "the master list's answer could not be read".to_string())?;
    if (200..300).contains(&status) || text.trim_start().starts_with('{') { Ok(text) } else { Err(format!("the master list answered HTTP {status}")) }
}

/// Every page of the list (up to [`MAX_PAGES`]); one server per address.
pub fn fetch_list(master: &str) -> Result<Vec<Listed>, String> {
    let agent = agent();
    let mut out: Vec<Listed> = Vec::new();
    let mut page = 0;
    loop {
        let p = m::parse_list(&get(&agent, &m::servers_url(master, page, PER_PAGE))?)?;
        for s in p.servers {
            if !out.iter().any(|o| o.addr == s.addr) {
                out.push(s);
            }
        }
        page += 1;
        if page >= p.pages || page >= MAX_PAGES {
            return Ok(out);
        }
    }
}

/// A join id's server address.
pub fn resolve_join(master: &str, id: &str) -> Result<SocketAddrV4, String> {
    if !m::is_join_id(id) {
        return Err("not a join link".into());
    }
    m::parse_join(&get(&agent(), &m::join_url(master, id))?)
}

/// [`fetch_list`] on a thread.
pub fn spawn_list(master: String) -> mpsc::Receiver<Result<Vec<Listed>, String>> {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new().name("vimp-master-list".into()).spawn(move || {
        let _ = tx.send(fetch_list(&master));
    });
    rx
}

/// [`resolve_join`] on a thread.
pub fn spawn_join(master: String, id: String) -> mpsc::Receiver<Result<SocketAddrV4, String>> {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new().name("vimp-join-link".into()).spawn(move || {
        let _ = tx.send(resolve_join(&master, &id));
    });
    rx
}

/// The join link on a command line (`vimp-launcher.exe "vimp://join/<id>"`, as Windows starts it).
pub fn link_arg(args: &[String]) -> Option<String> {
    args.iter().find(|a| a.trim().trim_matches('"').to_ascii_lowercase().starts_with("vimp:")).map(|a| a.trim().trim_matches('"').to_string())
}

/// The registry values that make `vimp://` links open `exe`: (key under HKCU, value name ("" is
/// the default value), data).
pub fn url_scheme_entries(exe: &Path) -> Vec<(String, String, String)> {
    let k = r"Software\Classes\vimp".to_string();
    let exe = exe.display().to_string();
    vec![
        (k.clone(), String::new(), "URL:vimp join link".into()),
        (k.clone(), "URL Protocol".into(), String::new()),
        (format!(r"{k}\DefaultIcon"), String::new(), format!("\"{exe}\",0")),
        (format!(r"{k}\shell\open\command"), String::new(), format!("\"{exe}\" \"%1\"")),
    ]
}

/// Registers the `vimp://` scheme for the current user (no admin), through reg.exe with no window.
#[cfg(windows)]
pub fn register_url_scheme(exe: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    for (key, name, data) in url_scheme_entries(exe) {
        let mut c = std::process::Command::new("reg.exe");
        c.args(["add", &format!(r"HKCU\{key}")]);
        if name.is_empty() {
            c.arg("/ve");
        } else {
            c.args(["/v", &name]);
        }
        c.args(["/t", "REG_SZ", "/d", &data, "/f"]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        c.creation_flags(CREATE_NO_WINDOW);
        let ok = c.status().map_err(|e| format!("reg.exe: {e}"))?.success();
        if !ok {
            return Err(format!("could not register vimp:// links ({key})"));
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn register_url_scheme(_exe: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masters_and_links() {
        assert_eq!(master_url("").unwrap(), m::DEFAULT_MASTER);
        assert_eq!(master_url(" https://m.example.dev/ ").unwrap(), "https://m.example.dev");
        assert!(master_url("http://m.example.dev").is_err());
        let args = vec!["--demo".to_string(), "\"vimp://join/5ar4hhx\"".into()];
        assert_eq!(link_arg(&args).as_deref(), Some("vimp://join/5ar4hhx"));
        assert_eq!(link_arg(&["--page".into(), "home".into()]), None);
    }

    #[test]
    fn url_scheme_values() {
        let e = url_scheme_entries(Path::new(r"D:\Games\vimp pack\vimp-launcher.exe"));
        assert_eq!(e[0], (r"Software\Classes\vimp".into(), String::new(), "URL:vimp join link".into()));
        assert_eq!(e[1].1, "URL Protocol");
        assert_eq!(e[3], (r"Software\Classes\vimp\shell\open\command".into(), String::new(), "\"D:\\Games\\vimp pack\\vimp-launcher.exe\" \"%1\"".into()));
    }

    /// A fake master on this PC: two pages, then a join lookup.
    #[test]
    fn reads_every_page_and_resolves_links() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let server = std::thread::spawn(move || {
            let mut paths = Vec::new();
            for _ in 0..4 {
                let (mut s, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = req.split_whitespace().nth(1).unwrap_or("").to_string();
                let (status, body) = if path.starts_with("/servers?page=0") {
                    ("200 OK", r#"{"page":0,"pages":2,"total":3,"servers":[{"id":"5ar4hhx","address":"203.0.113.10:30120","name":"A","clients":2,"maxClients":8,"protocol":7},{"id":"6bs5jjy","address":"203.0.113.11:30120","name":"B","maxClients":8}]}"#)
                } else if path.starts_with("/servers?page=1") {
                    ("200 OK", r#"{"page":1,"pages":2,"total":3,"servers":[{"id":"7ct6kkz","address":"203.0.113.10:30120","name":"A again"},{"id":"8du7mmq","address":"198.51.100.4:30121","name":"C"}]}"#)
                } else if path == "/join/5ar4hhx" {
                    ("200 OK", r#"{"id":"5ar4hhx","address":"203.0.113.10:30120"}"#)
                } else {
                    ("404 Not Found", r#"{"error":"offline: the server is not running right now"}"#)
                };
                write!(s, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                paths.push(path);
            }
            paths
        });
        let list = fetch_list(&url).unwrap();
        assert_eq!(list.iter().map(|s| s.info.hostname.as_str()).collect::<Vec<_>>(), ["A", "B", "C"], "one server per address");
        assert_eq!(resolve_join(&url, "5ar4hhx"), Ok("203.0.113.10:30120".parse().unwrap()));
        assert!(resolve_join(&url, "9ev8nnr").unwrap_err().contains("offline"));
        assert!(resolve_join(&url, "../keys").is_err(), "not asked");
        let paths = server.join().unwrap();
        assert_eq!(paths[0], format!("/servers?page=0&per={PER_PAGE}"));
    }
}
