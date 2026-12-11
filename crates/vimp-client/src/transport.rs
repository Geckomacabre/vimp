use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use vimp_net::Host;

struct Shared {
    host: Mutex<Host>,
    stop: AtomicBool,
    /// When the game thread last used the connection (ms since `epoch`).
    touched_ms: AtomicU64,
    epoch: Instant,
}

impl Shared {
    /// A panic while the lock was held leaves the host usable: carry on with it rather than
    /// panic on every later frame (and on the worker, which would stop all traffic).
    fn host(&self) -> MutexGuard<'_, Host> {
        self.host.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn now_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }
}

/// Keeps UDP reception, acks and heartbeats running through long frames. Decoding messages and
/// touching the game or scripts still belong to the game thread.
///
/// Only through long frames: once the game thread has not used the connection for `stall`, the
/// worker stops too, so the server times out a game that hung (it used to after 10 s; with the
/// worker answering for it, a frozen game would have stayed on every other player's screen) and
/// received messages stop piling up for a game that is not reading them.
pub(crate) struct ClientNet {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

impl ClientNet {
    pub(crate) fn new(host: Host, stall: Duration) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            host: Mutex::new(host),
            stop: AtomicBool::new(false),
            touched_ms: AtomicU64::new(0),
            epoch: Instant::now(),
        });
        let state = Arc::clone(&shared);
        let stall_ms = stall.as_millis() as u64;
        let worker = thread::Builder::new()
            .name("vimp-udp".into())
            .spawn(move || {
                while !state.stop.load(Ordering::Acquire) {
                    let idle = state.now_ms().saturating_sub(state.touched_ms.load(Ordering::Relaxed));
                    if idle < stall_ms {
                        let mut host = state.host();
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
        self.shared.touched_ms.store(self.shared.now_ms(), Ordering::Relaxed);
        f(&mut self.shared.host())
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
