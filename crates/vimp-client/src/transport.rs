use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use vimp_net::Host;

struct Shared {
    host: Mutex<Host>,
    stop: AtomicBool,
}

/// Keeps UDP reception, acks and heartbeats running through long frames. Decoding messages and
/// touching the game or scripts still belong to the game thread.
pub(crate) struct ClientNet {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

impl ClientNet {
    pub(crate) fn new(host: Host) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            host: Mutex::new(host),
            stop: AtomicBool::new(false),
        });
        let state = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("vimp-udp".into())
            .spawn(move || {
                while !state.stop.load(Ordering::Acquire) {
                    {
                        let mut host = state.host.lock().unwrap();
                        let now = Instant::now();
                        host.update(now);
                        host.flush(now);
                    }
                    thread::park_timeout(Duration::from_millis(5));
                }
            })?;
        Ok(Self {
            shared,
            worker: Some(worker),
        })
    }

    pub(crate) fn with_host<T>(&self, f: impl FnOnce(&mut Host) -> T) -> T {
        f(&mut self.shared.host.lock().unwrap())
    }
}

impl Drop for ClientNet {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}
