//! Listing on the master list (`sv_master`, `sv_licenseKey`, `sv_listed`; see `master/` and
//! `vimp_proto::master`): a heartbeat over HTTPS every minute from a thread of its own, so the
//! server's 60 Hz tick never waits on the network. The master records the heartbeat's own source
//! address (so it is sent over IPv4 only) and the port; players' launchers then ask the server
//! for its status themselves.

use std::sync::Arc;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use vimp_proto::master::{self as m, Heartbeat, HeartbeatReply};

/// A listing key: never printed (Debug shows whether there is one).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct LicenseKey(String);

impl LicenseKey {
    pub fn new(s: &str) -> Self {
        Self(s.trim().to_string())
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// The key, for the heartbeat's body only.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for LicenseKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_empty() { "LicenseKey(none)" } else { "LicenseKey(<hidden>)" })
    }
}

/// What the lister tells the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    Listed { id: String, join_url: String, interval_s: u64 },
    Unlisted,
    Failed(String),
}

enum Job {
    Beat(Heartbeat),
    Bye(u16, mpsc::Sender<()>),
}

/// The heartbeat thread and its schedule.
pub struct Lister {
    jobs: mpsc::Sender<Job>,
    notes: mpsc::Receiver<Note>,
    thread: Option<JoinHandle<()>>,
    busy: bool,
    next: Option<Instant>,
    interval: Duration,
    /// The join id the master gave, and the last error said (each is printed once).
    pub id: Option<String>,
    last_error: Option<String>,
    port: Option<u16>,
}

fn agent() -> ureq::Agent {
    #[allow(deprecated)] // ring: plain TLS 1.3/1.2 is all a Worker needs.
    let provider = rustls::crypto::ring::default_provider();
    let tls = ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::Rustls).unversioned_rustls_crypto_provider(Arc::new(provider)).build();
    let config = ureq::Agent::config_builder()
        .tls_config(tls)
        .http_status_as_error(false)
        .max_redirects(0)
        // The master lists the address the heartbeat comes from; vimp is joined over IPv4.
        .ip_family(ureq::config::IpFamily::Ipv4Only)
        .user_agent(concat!("vimp-server/", env!("CARGO_PKG_VERSION")))
        .timeout_global(Some(Duration::from_secs(15)))
        .build();
    ureq::Agent::new_with_config(config)
}

fn post(agent: &ureq::Agent, url: &str, body: &str) -> Result<String, String> {
    let mut resp = agent.post(url).header("Content-Type", "application/json").header("Accept", "application/json").send(body).map_err(|e| match e {
        ureq::Error::Timeout(_) => "the master did not answer in time".to_string(),
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed | ureq::Error::Io(_) => "could not reach the master (offline, or no IPv4 route)".to_string(),
        other => format!("could not talk to the master ({other})"),
    })?;
    let status = resp.status().as_u16();
    let text = resp.body_mut().with_config().limit(16 * 1024).read_to_string().map_err(|_| "the master's answer could not be read".to_string())?;
    if (200..300).contains(&status) || text.trim_start().starts_with('{') {
        Ok(text)
    } else {
        Err(format!("the master answered HTTP {status}"))
    }
}

fn work(url: String, key: LicenseKey, jobs: mpsc::Receiver<Job>, notes: mpsc::Sender<Note>) {
    let agent = agent();
    let hb_url = m::heartbeat_url(&url);
    while let Ok(job) = jobs.recv() {
        match job {
            Job::Beat(hb) => {
                let note = match post(&agent, &hb_url, &hb.to_json(key.expose())).and_then(|t| m::parse_heartbeat_reply(&t)) {
                    Ok(HeartbeatReply::Listed { id, join_url, interval_s }) => Note::Listed { id, join_url, interval_s },
                    Ok(HeartbeatReply::Unlisted) => Note::Unlisted,
                    Err(e) => Note::Failed(e),
                };
                if notes.send(note).is_err() {
                    return;
                }
            }
            Job::Bye(port, done) => {
                let _ = post(&agent, &hb_url, &Heartbeat::bye_json(key.expose(), port));
                let _ = done.send(());
                return;
            }
        }
    }
}

impl Lister {
    /// A lister for `url` (checked by the caller with `normalise_master`) with `key`.
    pub fn start(url: &str, key: LicenseKey) -> std::io::Result<Self> {
        let (jobs, jobs_rx) = mpsc::channel();
        let (notes_tx, notes) = mpsc::channel();
        let url = url.to_string();
        let thread = std::thread::Builder::new().name("vimp-master".into()).spawn(move || work(url, key, jobs_rx, notes_tx))?;
        Ok(Self { jobs, notes, thread: Some(thread), busy: false, next: None, interval: Duration::from_secs(m::HEARTBEAT_S), id: None, last_error: None, port: None })
    }

    /// Is a heartbeat due? (None in flight, and the interval since the last one has passed.)
    pub fn due(&self, now: Instant) -> bool {
        !self.busy && self.next.is_none_or(|t| now >= t)
    }

    pub fn send(&mut self, hb: Heartbeat, now: Instant) {
        self.port = Some(hb.port);
        self.busy = true;
        self.next = Some(now + self.interval);
        let _ = self.jobs.send(Job::Beat(hb));
    }

    /// Answers that came in, as lines for the server's log (each change said once).
    pub fn poll(&mut self, master: &str) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(n) = self.notes.try_recv() {
            self.busy = false;
            match n {
                Note::Listed { id, join_url, interval_s } => {
                    self.interval = Duration::from_secs(interval_s);
                    if self.id.as_deref() != Some(id.as_str()) || self.last_error.is_some() {
                        let link = if join_url.is_empty() { m::join_url(master, &id) } else { join_url };
                        out.push(format!("listed on the master list: join link {link} (vimp://join/{id})"));
                    }
                    self.id = Some(id);
                    self.last_error = None;
                }
                Note::Unlisted => {}
                Note::Failed(e) => {
                    if self.last_error.as_deref() != Some(e.as_str()) {
                        out.push(format!("master list: {e} (trying again every {} s)", self.interval.as_secs()));
                    }
                    self.last_error = Some(e);
                }
            }
        }
        out
    }

    /// Unlists the server now (shutting down); waits at most a few seconds.
    pub fn bye(&mut self) {
        let Some(port) = self.port else { return };
        let (tx, rx) = mpsc::channel();
        if self.jobs.send(Job::Bye(port, tx)).is_ok() {
            let _ = rx.recv_timeout(Duration::from_secs(4));
        }
        self.port = None;
    }
}

impl Drop for Lister {
    fn drop(&mut self) {
        // The thread ends when the channel closes (after any request in flight); not waited for.
        self.thread.take();
    }
}

/// What server.cfg says about listing, and whether it is on: a key is needed (listing makes the
/// host's IP public), and `sv_listed 0` keeps a keyed server off the list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MasterListing {
    pub master: String,
    pub key: LicenseKey,
    /// `sv_listed`: None (not set: listed when there is a key), Some(on).
    pub listed: Option<bool>,
}

impl MasterListing {
    /// The master to list on, if listing is on.
    pub fn active(&self) -> Option<String> {
        if self.key.is_empty() || self.listed == Some(false) {
            return None;
        }
        m::normalise_master(if self.master.trim().is_empty() { m::DEFAULT_MASTER } else { &self.master })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_needs_a_key() {
        let mut l = MasterListing::default();
        assert_eq!(l.active(), None, "no key: never listed");
        l.listed = Some(true);
        assert_eq!(l.active(), None, "sv_listed 1 without a key: not listed");
        l.key = LicenseKey::new(" vimp_k ");
        assert_eq!(l.active().as_deref(), Some(m::DEFAULT_MASTER));
        l.listed = None;
        assert_eq!(l.active().as_deref(), Some(m::DEFAULT_MASTER), "a key lists unless sv_listed 0");
        l.listed = Some(false);
        assert_eq!(l.active(), None);
        l.listed = None;
        l.master = "http://127.0.0.1:8787/".into();
        assert_eq!(l.active().as_deref(), Some("http://127.0.0.1:8787"));
        l.master = "http://evil.example".into();
        assert_eq!(l.active(), None, "plain http only to this PC");
        assert_eq!(format!("{:?}", l.key), "LicenseKey(<hidden>)");
        assert!(!format!("{l:?}").contains("vimp_k"));
    }

    /// A fake master on this PC: one heartbeat, its answer in the log, then the bye.
    #[test]
    fn heartbeats_reach_a_master() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let server = std::thread::spawn(move || {
            let mut bodies = Vec::new();
            for _ in 0..2 {
                let (mut s, _) = listener.accept().unwrap();
                s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let n = s.read(&mut chunk).unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(i) = text.find("\r\n\r\n") {
                        let len: usize = text.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
                        if buf.len() >= i + 4 + len {
                            bodies.push(text[i + 4..].to_string());
                            break;
                        }
                    }
                    if n == 0 {
                        break;
                    }
                }
                let answer = r#"{"listed":true,"id":"5ar4hhx","joinUrl":"http://127.0.0.1/join/5ar4hhx","interval":45}"#;
                write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len()).unwrap();
            }
            bodies
        });
        let mut l = Lister::start(&url, LicenseKey::new("vimp_secret")).unwrap();
        let t = Instant::now();
        assert!(l.due(t));
        l.send(Heartbeat { port: 30125, name: "Unit".into(), max_clients: 8, protocol: 7, ..Default::default() }, t);
        assert!(!l.due(t), "one in flight");
        let mut log = Vec::new();
        while l.id.is_none() && t.elapsed() < Duration::from_secs(10) {
            log.extend(l.poll(&url));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(l.id.as_deref(), Some("5ar4hhx"));
        assert_eq!(log, ["listed on the master list: join link http://127.0.0.1/join/5ar4hhx (vimp://join/5ar4hhx)"]);
        assert_eq!(l.interval, Duration::from_secs(45), "the master's interval");
        assert!(!l.due(Instant::now()) && l.due(t + Duration::from_secs(61)));
        l.bye();
        let bodies = server.join().unwrap();
        let first: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
        assert_eq!((first["key"].as_str(), first["port"].as_u64(), first["name"].as_str()), (Some("vimp_secret"), Some(30125), Some("Unit")));
        let bye: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
        assert_eq!(bye["bye"].as_bool(), Some(true));
    }

    #[test]
    fn errors_are_said_once() {
        // Nothing listens on port 9 here: the heartbeat fails, once in the log.
        let mut l = Lister::start("http://127.0.0.1:9", LicenseKey::new("k")).unwrap();
        let mut log = Vec::new();
        for _ in 0..2 {
            let t = Instant::now();
            l.send(Heartbeat { port: 1, name: "x".into(), max_clients: 1, ..Default::default() }, t);
            while l.busy && t.elapsed() < Duration::from_secs(20) {
                log.extend(l.poll("http://127.0.0.1:9"));
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        assert_eq!(log.len(), 1, "{log:?}");
        assert!(log[0].starts_with("master list: "), "{log:?}");
    }
}
