//! Appearance through the title's own appearance requests, as its scripts dress a ped.
//!
//! Reading (the local player): `_0x21657BA953693A3B(ped)` returns the ped's worn items as a script
//! array the game's scripts; the game's scripts func_00437B wraps it). An element is two
//! cells: +0 the item (u32), +4 its variant (u32) -- together the u64 key that
//! `_0x702229C7017811F7` takes the game's scripts reads it with
//! array_get_u64 and passes it on) -- and +8 the item's slot the game's scripts,
//! compared with hair 0x864B03AE; the game's scripts reads +0, +4, +8).
//! The array object, study at the handler (0x3E85540 -> 0x3EB21E0): u32 count at +8,
//! u32 stride at +0x10, flags at +0x14 (bit 0: an array of references), the data at +0x28. All
//! of it is read through [`parse_worn`] with every byte range checked readable first, and each new
//! list is checked against the game: each element's slot must be `_0xDD880D8F2B9452E2(item)`
//! the game's scripts. Anything else turns reading off with a log line.
//!
//! Dressing (a replica), one ped at a time, the shower script's sequence
//! the game's scripts, the game's scripts:
//!   req = _0xF3C87E2F9F2FF6B1()                        create (low 16 bits 0xFFFF: none free)
//!   _0xC4A66B60B1AB2291(ped, req)                      the replica's own body, no clothes
//!   _0x702229C7017811F7(req, key) for each key          those that have a slot
//!                                                       (_0xDD880D8F2B9452E2(item) != 0) and fit
//!                                                       the body (_0x8822848B713C385E(ped, item),
//!                                                       the game's scripts
//!   finalize, then apply: Larp's look wrappers (script_call 0xFFFFFF05 {req, 0, Task<Look> 0xF80}
//!   and 0xFFFFFF06 {ped, req, 0, 0xF80}), VI Menu's cells; each task awaited at +0x28
//!   (4 s, 8 s at most, as VI Menu)
//!   _0x8D7FC24751107432(req)                           released on every path
//!   then, a moment later, the replica's own worn list (`_0x21657BA953693A3B(replica)`, read as
//!   the local player's) is compared with the keys put on: any item missing (shoes, 2026-12-08)
//!   and the look is put on again, up to [`MAX_PASSES`] passes while each pass helps; one log
//!   line says how it ended.
//!
//! The finalize and apply natives are async and crash when a plugin calls them directly, hence
//! the wrappers (Larp 2026-12-06 or later; an older one answers "unsupported": dressing off).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use vimp_client::GameRef;

use crate::ffi;

/// Larp's look wrappers in the "native" program.
const LOOK_FINALIZE: u32 = 0xFFFF_FF05;
const LOOK_APPLY: u32 = 0xFFFF_FF06;
/// The program's Task<Look> type, the cell the wrappers pass to the native.
const LOOK_TASK_TYPE: u64 = 0xF80;
const MAX_WORN: u32 = 64;
const STRIDE: u32 = 16;
const DATA: u64 = 0x28;
const FINALIZE_WAIT: Duration = Duration::from_secs(4);
const APPLY_WAIT: Duration = Duration::from_secs(8);
const JOB_TIMEOUT: Duration = Duration::from_secs(20);
/// Tries for a free request (each a tick apart).
const CREATE_TRIES: u32 = 100;
/// A look that could not be put on (a body not ready, no free request, too slow) is tried this
/// many times in all, this long apart.
const ATTEMPTS: u32 = 3;
const RETRY_AFTER: Duration = Duration::from_secs(2);
/// A new look waits this long before it is put on (a replica made a moment before can take the
/// look before its body is ready and stay bare).
const BODY_SETTLE: Duration = Duration::from_millis(750);
/// A dressed replica's worn list is read back this long after, and the look put on again while
/// items are missing, up to this many passes in all (and only while a pass helps).
const CHECK_AFTER: Duration = Duration::from_millis(1500);
const MAX_PASSES: u32 = 4;
/// A dressing that cannot be checked is done once more this long after the first.
const BLIND_AGAIN: Duration = Duration::from_millis(2500);
/// Larp's script_call answers that mean it will never work this session: no look wrappers
/// (UNSUPPORTED), arguments it refuses (INVALID), no Larp at all.
const LARP_UNSUPPORTED: i32 = -2;
const LARP_INVALID: i32 = -3;
const NO_LARP: i32 = -100;

/// One worn element: its key (item | variant << 32) and slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Worn {
    pub key: u64,
    pub slot: u32,
}

/// The worn list from the array object at `arr`; `read(addr, buf)` fills `buf` from `addr` and is
/// false when that memory cannot be read. Refuses anything not shaped as found.
pub fn parse_worn(arr: u64, read: &mut dyn FnMut(u64, &mut [u8]) -> bool) -> Result<Vec<Worn>, String> {
    if arr < 0x10000 {
        return Err(format!("no array ({arr:#x})"));
    }
    let mut h = [0u8; DATA as usize];
    if !read(arr, &mut h) {
        return Err(format!("array header at {arr:#x} not readable"));
    }
    let u32_at = |b: &[u8], o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    let (count, stride, flags) = (u32_at(&h, 8), u32_at(&h, 0x10), u32_at(&h, 0x14));
    if count > MAX_WORN {
        return Err(format!("{count} items (more than {MAX_WORN})"));
    }
    if stride != STRIDE {
        return Err(format!("element size {stride}, not {STRIDE}"));
    }
    if flags & 1 != 0 {
        return Err(format!("an array of references (flags {flags:#x})"));
    }
    let mut data = vec![0u8; (count * STRIDE) as usize];
    if !data.is_empty() && !read(arr + DATA, &mut data) {
        return Err(format!("{count} items at {:#x} not readable", arr + DATA));
    }
    Ok(data
        .chunks_exact(STRIDE as usize)
        .map(|e| Worn { key: u64::from_le_bytes(e[..8].try_into().unwrap_or_default()), slot: u32_at(e, 8) })
        .collect())
}

/// Reads `buf.len()` bytes at `addr` if every page of it is committed and readable.
pub fn guarded_read(addr: u64, buf: &mut [u8]) -> bool {
    if buf.is_empty() {
        return true;
    }
    let Some(end) = addr.checked_add(buf.len() as u64) else { return false };
    if !readable(addr, end) {
        return false;
    }
    // SAFETY: the whole range was just found committed and readable.
    unsafe { std::ptr::copy_nonoverlapping(addr as *const u8, buf.as_mut_ptr(), buf.len()) };
    true
}

#[cfg(windows)]
fn readable(mut at: u64, end: u64) -> bool {
    #[repr(C)]
    #[derive(Default)]
    struct Mbi {
        base: usize,
        alloc_base: usize,
        alloc_protect: u32,
        partition: u16,
        size: usize,
        state: u32,
        protect: u32,
        kind: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn VirtualQuery(addr: *const std::ffi::c_void, info: *mut Mbi, len: usize) -> usize;
    }
    const COMMIT: u32 = 0x1000;
    const READ: u32 = 0x02 | 0x04 | 0x08 | 0x20 | 0x40 | 0x80;
    const GUARD: u32 = 0x100;
    while at < end {
        let mut m = Mbi::default();
        // SAFETY: a query about an address; no memory is touched.
        if unsafe { VirtualQuery(at as *const _, &mut m, std::mem::size_of::<Mbi>()) } == 0 {
            return false;
        }
        if m.state != COMMIT || m.protect & READ == 0 || m.protect & GUARD != 0 {
            return false;
        }
        let next = (m.base as u64).saturating_add(m.size as u64);
        if next <= at {
            return false;
        }
        at = next;
    }
    true
}

#[cfg(not(windows))]
fn readable(_at: u64, _end: u64) -> bool {
    false
}

/// A finished look task: its result at +0x28, or its status byte (+0x12) 5.
pub(crate) fn task_done(task: u64) -> bool {
    if task < 0x10000 {
        return true;
    }
    let mut b = [0u8; 0x30];
    if !guarded_read(task, &mut b) {
        return true;
    }
    b[0x28] != 0 || b[0x12] == 5
}

enum Step {
    Create { tries: u32 },
    Finalize,
    FinalizeWait { task: u64, pin: u64, since: Instant },
    Apply,
    ApplyWait { task: u64, pin: u64, since: Instant },
}

struct Job {
    ped: GameRef,
    items: Vec<u64>,
    req: Option<u64>,
    step: Step,
    started: Instant,
    attempts: u32,
    /// Which pass this is (1: the first dressing; more: put on again after a check found items
    /// missing) and how many were missing at the last check.
    pass: u32,
    missing: usize,
    /// The keys that have a slot (what the check expects to find on the ped).
    wanted: Vec<u64>,
}

/// A look waiting: for whom, the keys, tries so far, not before; `check`: the ped is not dressed
/// but its worn list read back and compared.
struct Waiting {
    ped: GameRef,
    items: Vec<u64>,
    attempts: u32,
    at: Instant,
    pass: u32,
    missing: usize,
    wanted: Vec<u64>,
    check: bool,
}

impl Waiting {
    fn new(ped: GameRef, items: Vec<u64>, at: Instant) -> Self {
        Self { ped, items, attempts: 0, at, pass: 1, missing: usize::MAX, wanted: Vec::new(), check: false }
    }
}

/// What dressing needs from the game (natives by name, a ped's existence, Larp's look wrappers,
/// a ped's worn list): `LarpGame`.
pub trait LookNatives {
    fn native(&mut self, name: &'static str, args: &[u64]) -> Option<[u64; 4]>;
    fn ped_exists(&mut self, ped: GameRef) -> bool;
    /// One of Larp's wrappers: the task and its pin, or Larp's status.
    fn wrapper(&mut self, offset: u32, a: &[u64; 13]) -> Result<(u64, u64), i32> {
        task_call(offset, a)
    }
    fn task_done(&mut self, task: u64) -> bool {
        task_done(task)
    }
    fn unpin(&mut self, pin: u64) {
        unpin(pin)
    }
    /// The keys a ped wears now (its worn list, read as the local player's is). None: not
    /// readable now, or reading is off.
    fn worn(&mut self, _ped: GameRef) -> Option<Vec<u64>> {
        None
    }
}

/// The keys of `wanted` whose item is not in `worn`.
pub fn missing_keys(wanted: &[u64], worn: &[u64]) -> Vec<u64> {
    // By item: the game may list an item it put on with another variant.
    wanted.iter().copied().filter(|k| !worn.iter().any(|w| w & 0xFFFF_FFFF == k & 0xFFFF_FFFF)).collect()
}

/// Replicas to dress, one at a time; each dressing is checked by reading the replica's worn list
/// back, and put on again while items are missing and passes help.
#[derive(Default)]
pub struct Dresser {
    queue: VecDeque<Waiting>,
    job: Option<Job>,
    /// Off after Larp said it has no look wrappers (or the natives are missing).
    pub off: bool,
    told_left: bool,
    told_unchecked: bool,
    /// When each ped was last given a look (an apply replaces everything the ped wore, so what is
    /// put on over it afterwards, such as a carried bag, must go on again).
    pub dressed_at: std::collections::HashMap<GameRef, Instant>,
}

impl Dresser {
    /// Whether this ped has a dressing running or waiting (its check included).
    pub fn working_on(&self, ped: GameRef) -> bool {
        self.job.as_ref().is_some_and(|j| j.ped == ped) || self.queue.iter().any(|q| q.ped == ped)
    }

    pub fn push(&mut self, ped: GameRef, items: &[u64]) {
        if self.off {
            return;
        }
        // A newer look for a ped still waiting replaces the older one (and its tries). Not at once:
        // a replica made a moment ago gets its body first.
        let w = Waiting::new(ped, items.to_vec(), Instant::now() + BODY_SETTLE);
        match self.queue.iter_mut().find(|q| q.ped == ped) {
            Some(q) => *q = w,
            None => self.queue.push_back(w),
        }
    }

    pub fn busy(&self) -> bool {
        self.job.is_some() || !self.queue.is_empty()
    }

    /// One step (each tick, from vimp's script fiber). `may_start`: no spawn is in flight.
    pub fn pump(&mut self, g: &mut dyn LookNatives, may_start: bool) {
        if self.job.is_none() {
            if !may_start || self.off {
                return;
            }
            let now = Instant::now();
            let Some(i) = self.queue.iter().position(|q| q.at <= now) else { return };
            let Some(w) = self.queue.remove(i) else { return };
            if w.check {
                return self.check(g, w);
            }
            self.job = Some(Job { ped: w.ped, items: w.items, req: None, step: Step::Create { tries: 0 }, started: now, attempts: w.attempts, pass: w.pass, missing: w.missing, wanted: Vec::new() });
        }
        let Some(mut job) = self.job.take() else { return };
        if job.started.elapsed() > JOB_TIMEOUT {
            return self.fail(g, job, "the game took too long");
        }
        let ped = job.ped;
        job.step = match std::mem::replace(&mut job.step, Step::Finalize) {
            Step::Create { tries } => {
                if !g.ped_exists(ped) {
                    return self.finish(g, job);
                }
                let Some(r) = g.native("_0xF3C87E2F9F2FF6B1", &[]) else {
                    self.turn_off("the appearance natives are not in native-names.txt");
                    return self.finish(g, job);
                };
                let req = r[0] & 0xFFFF_FFFF;
                if req & 0xFFFF == 0xFFFF {
                    // None free (the game's own scripts hold them): later.
                    if tries + 1 >= CREATE_TRIES {
                        return self.fail(g, job, "no free appearance request");
                    }
                    job.step = Step::Create { tries: tries + 1 };
                    self.job = Some(job);
                    return;
                }
                job.req = Some(req);
                let body = g.native("_0xC4A66B60B1AB2291", &[ped[0], ped[1], req]).is_some_and(|r| r[0] & 0xFF != 0);
                if !body {
                    // A replica just made may not have its body yet.
                    return self.fail(g, job, "the game could not read the ped's body");
                }
                let mut left = Vec::new();
                job.wanted.clear();
                for &key in &job.items {
                    let item = key & 0xFFFF_FFFF;
                    let slot = g.native("_0xDD880D8F2B9452E2", &[item]).map_or(0, |r| r[0] as u32);
                    // No fit test: _0x8822848B713C385E(ped, item) answers only for items the ped's model
                    // has loaded (a fresh replica: none, so players showed naked). The key sent
                    // already carries the item's variant for the sender's model, and the replica is
                    // made with that model.
                    if slot != 0 {
                        g.native("_0x702229C7017811F7", &[req, key]);
                        job.wanted.push(key);
                    } else {
                        left.push(format!("{key:#x} (no slot)"));
                    }
                }
                if !left.is_empty() && !self.told_left {
                    // Once a session: which items were left off.
                    self.told_left = true;
                    ffi::log(&format!("vimp: dressing: left off: {}", left.join(", ")));
                }
                if job.wanted.is_empty() && !job.items.is_empty() {
                    // Applied empty, the look would strip the ped bare.
                    return self.fail(g, job, "none of its items has a slot");
                }
                Step::Finalize
            }
            Step::Finalize => {
                let mut a = [0u64; 13];
                a[0] = job.req.unwrap_or(0);
                a[2] = LOOK_TASK_TYPE;
                match g.wrapper(LOOK_FINALIZE, &a) {
                    Ok((task, pin)) => Step::FinalizeWait { task, pin, since: Instant::now() },
                    Err(ffi::SCRIPT_NOT_READY) => Step::Finalize,
                    Err(rc) => return self.refused(g, job, rc),
                }
            }
            Step::FinalizeWait { task, pin, since } => {
                if !g.task_done(task) && since.elapsed() < FINALIZE_WAIT {
                    Step::FinalizeWait { task, pin, since }
                } else {
                    g.unpin(pin);
                    Step::Apply
                }
            }
            Step::Apply => {
                if !g.ped_exists(ped) {
                    return self.finish(g, job);
                }
                let mut a = [0u64; 13];
                a[0] = ped[0];
                a[1] = ped[1];
                a[2] = job.req.unwrap_or(0);
                a[4] = LOOK_TASK_TYPE;
                match g.wrapper(LOOK_APPLY, &a) {
                    Ok((task, pin)) => Step::ApplyWait { task, pin, since: Instant::now() },
                    Err(ffi::SCRIPT_NOT_READY) => Step::Apply,
                    Err(rc) => return self.refused(g, job, rc),
                }
            }
            Step::ApplyWait { task, pin, since } => {
                if !g.task_done(task) && since.elapsed() < APPLY_WAIT {
                    Step::ApplyWait { task, pin, since }
                } else {
                    g.unpin(pin);
                    self.dressed_at.insert(ped, Instant::now());
                    let (items, wanted, pass, missing) = (job.items.clone(), job.wanted.clone(), job.pass, job.missing);
                    self.finish(g, job);
                    if !self.queue.iter().any(|q| q.ped == ped) {
                        // Checked a little later, once the game has put the items on.
                        let mut w = Waiting::new(ped, items, Instant::now() + CHECK_AFTER);
                        (w.pass, w.missing, w.wanted, w.check) = (pass, missing, wanted, true);
                        self.queue.push_back(w);
                    }
                    return;
                }
            }
        };
        self.job = Some(job);
    }

    /// Reads a dressed replica's worn list back: done when every wanted key is on, else dressed
    /// again while passes are left and the last one helped. One log line per outcome.
    fn check(&mut self, g: &mut dyn LookNatives, w: Waiting) {
        if !g.ped_exists(w.ped) {
            return;
        }
        let n = w.wanted.len();
        let Some(worn) = g.worn(w.ped) else {
            // Cannot be checked: dressed once more, blind (a copy made a moment before can take
            // the first dressing before its body is ready), then left.
            if w.pass == 1 {
                let mut again = Waiting::new(w.ped, w.items, Instant::now() + BLIND_AGAIN);
                again.pass = 2;
                self.queue.push_back(again);
                return;
            }
            if !self.told_unchecked {
                self.told_unchecked = true;
                ffi::log(&format!("vimp: dressed a player's ped: {n} items put on, not checked (its worn list cannot be read)"));
            }
            return;
        };
        let missing = missing_keys(&w.wanted, &worn);
        if missing.is_empty() {
            ffi::log(&format!("vimp: dressed a player's ped: {n} of {n} items on (pass {})", w.pass));
            return;
        }
        let progress = missing.len() < w.missing;
        if w.pass < MAX_PASSES && progress {
            let mut again = Waiting::new(w.ped, w.items, Instant::now());
            (again.pass, again.missing) = (w.pass + 1, missing.len());
            self.queue.push_back(again);
            return;
        }
        let list: Vec<String> = missing.iter().map(|k| format!("{:08x}:{:08x}", k & 0xFFFF_FFFF, k >> 32)).collect();
        ffi::log(&format!("vimp: dressed a player's ped: {} of {n} items on after {} passes; missing {}", n - missing.len(), w.pass, list.join(", ")));
    }

    /// Larp's wrapper said no: off for good if it never will, else tried again.
    fn refused(&mut self, g: &mut dyn LookNatives, job: Job, rc: i32) {
        if matches!(rc, LARP_UNSUPPORTED | LARP_INVALID | NO_LARP) {
            self.turn_off(&format!("Larp refused its look wrapper (status {rc}); a Larp from 2026-12-06 or later has it"));
            return self.finish(g, job);
        }
        self.fail(g, job, &format!("the look wrapper failed (status {rc})"));
    }

    /// The job let go; its look tried again a little later, unless tried enough (or a newer look
    /// for that ped is already waiting).
    fn fail(&mut self, g: &mut dyn LookNatives, job: Job, why: &str) {
        let (ped, attempts, pass, missing) = (job.ped, job.attempts + 1, job.pass, job.missing);
        let items = job.items.clone();
        self.finish(g, job);
        if self.off || self.queue.iter().any(|q| q.ped == ped) {
            return;
        }
        if attempts >= ATTEMPTS {
            ffi::log(&format!("vimp: a player's clothes could not be put on their ped ({why}); tried {attempts} times"));
            return;
        }
        let mut w = Waiting::new(ped, items, Instant::now() + RETRY_AFTER);
        (w.attempts, w.pass, w.missing) = (attempts, pass, missing);
        self.queue.push_back(w);
    }

    fn turn_off(&mut self, why: &str) {
        if !self.off {
            ffi::log(&format!("vimp: other players' clothes are not shown: {why}"));
        }
        self.off = true;
        self.queue.clear();
    }

    /// Lets go of the job: its pin and its request.
    fn finish(&mut self, g: &mut dyn LookNatives, job: Job) {
        match job.step {
            Step::FinalizeWait { pin, .. } | Step::ApplyWait { pin, .. } => g.unpin(pin),
            _ => {}
        }
        if let Some(req) = job.req {
            g.native("_0x8D7FC24751107432", &[req]);
        }
    }

    /// vimp unloading or leaving: everything let go.
    pub fn cancel(&mut self, g: &mut dyn LookNatives) {
        self.queue.clear();
        if let Some(job) = self.job.take() {
            self.finish(g, job);
        }
    }
}

/// Larp's script_call into one of its wrappers: the task and its pin.
pub(crate) fn task_call(offset: u32, a: &[u64; 13]) -> Result<(u64, u64), i32> {
    let Some(l) = ffi::larp() else { return Err(-100) };
    let mut ret = [0u64; 1];
    let mut pin = 0u64;
    // SAFETY: Larp's script_call with our buffers (13 cells in, 1 out, a pin out), from vimp's
    // script fiber.
    let rc = unsafe { (l.script_call)(super::game::PROGRAM, offset, a.as_ptr(), 13, ret.as_mut_ptr(), 1, &mut pin) };
    if rc != ffi::SCRIPT_OK || ret[0] == 0 {
        unpin(pin);
        return Err(if rc == ffi::SCRIPT_OK { -101 } else { rc });
    }
    Ok((ret[0], pin))
}

pub(crate) fn unpin(pin: u64) {
    if pin != 0
        && let Some(l) = ffi::larp()
    {
        // SAFETY: a pin from script_call, given back once.
        unsafe { (l.script_unpin)(pin) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn array(count: u32, stride: u32, flags: u32, elems: &[(u64, u32)]) -> Vec<u8> {
        let mut b = vec![0u8; DATA as usize];
        b[8..12].copy_from_slice(&count.to_le_bytes());
        b[0x10..0x14].copy_from_slice(&stride.to_le_bytes());
        b[0x14..0x18].copy_from_slice(&flags.to_le_bytes());
        for (k, s) in elems {
            b.extend_from_slice(&k.to_le_bytes());
            b.extend_from_slice(&s.to_le_bytes());
            b.extend_from_slice(&[0; 4]);
        }
        b
    }

    /// Reads from a buffer placed at 0x10_0000; `limit`: bytes readable from its start.
    fn reader(mem: &[u8], limit: usize) -> impl FnMut(u64, &mut [u8]) -> bool + '_ {
        move |addr, buf| {
            let Some(off) = addr.checked_sub(0x10_0000).map(|o| o as usize) else { return false };
            if off + buf.len() > limit.min(mem.len()) {
                return false;
            }
            buf.copy_from_slice(&mem[off..off + buf.len()]);
            true
        }
    }

    #[test]
    fn worn_lists() {
        let hair = 0x864B_03AE;
        let mem = array(2, 16, 0, &[(0x44E2_1C90_1234_5678, 0x1111), (0x0000_0001_AAAA_BBBB, hair)]);
        let got = parse_worn(0x10_0000, &mut reader(&mem, usize::MAX)).unwrap();
        assert_eq!(got, vec![Worn { key: 0x44E2_1C90_1234_5678, slot: 0x1111 }, Worn { key: 0x0000_0001_AAAA_BBBB, slot: hair }]);
        assert_eq!(parse_worn(0x10_0000, &mut reader(&array(0, 16, 0, &[]), usize::MAX)).unwrap(), vec![], "nothing worn");
        // Hostile or unexpected shapes are refused, not read.
        assert!(parse_worn(0x10_0000, &mut reader(&array(65, 16, 0, &[]), usize::MAX)).is_err(), "65 items");
        assert!(parse_worn(0x10_0000, &mut reader(&array(1, 8, 0, &[(1, 2)]), usize::MAX)).is_err(), "stride 8");
        assert!(parse_worn(0x10_0000, &mut reader(&array(1, 16, 1, &[(1, 2)]), usize::MAX)).is_err(), "references");
        assert!(parse_worn(0, &mut reader(&mem, usize::MAX)).is_err(), "null");
        // The data runs into memory that cannot be read: refused whole.
        assert!(parse_worn(0x10_0000, &mut reader(&mem, DATA as usize + 20)).is_err());
        assert!(parse_worn(0x10_0000, &mut reader(&mem, 0x10)).is_err(), "header unreadable");
    }

    #[test]
    fn guarded_reads() {
        let v = [1u8, 2, 3, 4];
        let mut b = [0u8; 4];
        assert!(guarded_read(v.as_ptr() as u64, &mut b));
        assert_eq!(b, v);
        assert!(!guarded_read(0x10, &mut b), "the null page");
        assert!(!guarded_read(u64::MAX - 1, &mut b), "wraps");
    }

    struct Fake {
        calls: Vec<(&'static str, Vec<u64>)>,
        req: u64,
        fits: bool,
        exists: bool,
        /// Body captures that fail before one works.
        capture_fails: u32,
        /// Larp's look wrappers present (tasks finish at once).
        larp: bool,
        /// The replica's worn list as read back, one answer per read (the last one repeats).
        worn: VecDeque<Option<Vec<u64>>>,
        wrappers: u32,
        pins: i32,
    }

    impl Fake {
        fn new(req: u64) -> Self {
            Self { calls: Vec::new(), req, fits: true, exists: true, capture_fails: 0, larp: false, worn: VecDeque::new(), wrappers: 0, pins: 0 }
        }
    }

    impl LookNatives for Fake {
        fn native(&mut self, name: &'static str, args: &[u64]) -> Option<[u64; 4]> {
            self.calls.push((name, args.to_vec()));
            Some(match name {
                "_0xF3C87E2F9F2FF6B1" => [self.req, 0, 0, 0],
                "_0xDD880D8F2B9452E2" => [if args[0] == 0xDEAD { 0 } else { 0x55 }, 0, 0, 0],
                "_0x8822848B713C385E" => [u64::from(self.fits), 0, 0, 0],
                "_0xC4A66B60B1AB2291" if self.capture_fails > 0 => {
                    self.capture_fails -= 1;
                    [0, 0, 0, 0]
                }
                _ => [1, 0, 0, 0],
            })
        }
        fn ped_exists(&mut self, _ped: GameRef) -> bool {
            self.exists
        }
        fn wrapper(&mut self, _offset: u32, _a: &[u64; 13]) -> Result<(u64, u64), i32> {
            if !self.larp {
                return Err(NO_LARP);
            }
            self.wrappers += 1;
            self.pins += 1;
            Ok((0x1000, 7))
        }
        fn task_done(&mut self, _task: u64) -> bool {
            true
        }
        fn unpin(&mut self, pin: u64) {
            if pin != 0 {
                self.pins -= 1;
            }
        }
        fn worn(&mut self, _ped: GameRef) -> Option<Vec<u64>> {
            if self.worn.len() > 1 { self.worn.pop_front().flatten() } else { self.worn.front().cloned().flatten() }
        }
    }

    /// Everything waiting is due now.
    fn due(d: &mut Dresser) {
        for q in d.queue.iter_mut() {
            q.at = Instant::now();
        }
    }

    /// Pumps until nothing is left (each wait made due), at most `n` times.
    fn run(d: &mut Dresser, f: &mut Fake, n: u32) {
        for _ in 0..n {
            if !d.busy() {
                return;
            }
            due(d);
            d.pump(f, true);
        }
    }

    #[test]
    fn dressing_without_larp_releases_the_request() {
        let mut f = Fake::new(0x6_0043);
        let mut d = Dresser::default();
        d.push([1, 2], &[0x10, 0xDEAD]);
        d.push([1, 2], &[0x10, 0x20]);
        assert_eq!(d.queue.len(), 1, "the newer look replaces the waiting one");
        d.pump(&mut f, true);
        assert!(f.calls.is_empty(), "a new look waits for the replica's body");
        due(&mut d);
        d.pump(&mut f, false);
        assert!(f.calls.is_empty(), "not while a spawn is in flight");
        d.pump(&mut f, true);
        let names: Vec<&str> = f.calls.iter().map(|c| c.0).collect();
        assert_eq!(names[..2], ["_0xF3C87E2F9F2FF6B1", "_0xC4A66B60B1AB2291"]);
        assert_eq!(f.calls[1].1, vec![1, 2, 0x6_0043], "the replica's body into the request");
        let adds: Vec<&Vec<u64>> = f.calls.iter().filter(|c| c.0 == "_0x702229C7017811F7").map(|c| &c.1).collect();
        assert_eq!(adds, vec![&vec![0x6_0043, 0x10], &vec![0x6_0043, 0x20]]);
        // No Larp here: the wrapper is refused, dressing turns off and the request is released.
        d.pump(&mut f, true);
        assert!(d.off && !d.busy());
        assert_eq!(f.calls.last().unwrap(), &("_0x8D7FC24751107432", vec![0x6_0043]));
    }

    #[test]
    fn items_without_a_slot_are_left_out_and_no_free_request_waits() {
        let mut f = Fake::new(0x1_FFFF);
        f.fits = false;
        let mut d = Dresser::default();
        d.push([1, 2], &[0xDEAD]);
        due(&mut d);
        d.pump(&mut f, true);
        assert!(d.busy(), "no free request: tried again");
        assert!(!f.calls.iter().any(|c| c.0 == "_0x8D7FC24751107432"), "nothing to release");
        f.req = 0x7;
        d.pump(&mut f, true);
        assert!(!f.calls.iter().any(|c| c.0 == "_0x702229C7017811F7"), "no slot");
        assert!(!f.calls.iter().any(|c| c.0 == "_0x8822848B713C385E"), "no fit test: it knows only loaded items");
        // The replica went away: the request is released.
        f.exists = false;
        d.cancel(&mut f);
        assert_eq!(f.calls.last().unwrap(), &("_0x8D7FC24751107432", vec![0x7]));
    }

    #[test]
    fn a_body_not_ready_is_tried_again() {
        let mut f = Fake::new(0x9);
        f.capture_fails = 1;
        let mut d = Dresser::default();
        d.push([1, 2], &[0x10]);
        due(&mut d);
        d.pump(&mut f, true);
        assert_eq!(f.calls.last().unwrap(), &("_0x8D7FC24751107432", vec![0x9]), "released");
        assert!(d.busy() && !d.off, "waiting to try again");
        d.pump(&mut f, true);
        assert_eq!(f.calls.iter().filter(|c| c.0 == "_0xF3C87E2F9F2FF6B1").count(), 1, "not before RETRY_AFTER");
        due(&mut d);
        d.pump(&mut f, true);
        assert!(f.calls.iter().any(|c| c.0 == "_0x702229C7017811F7"), "the second try puts the item in");
        // Out of tries: given up, not off.
        d.cancel(&mut f);
        f.capture_fails = 10;
        d.push([1, 2], &[0x10]);
        run(&mut d, &mut f, ATTEMPTS + 2);
        assert!(!d.busy() && !d.off);
    }

    const SHOES: u64 = 0x0000_0002_5000_0001;
    const SHIRT: u64 = 0x0000_0001_5000_0002;
    const HAIR: u64 = 0x0000_0000_5000_0003;

    #[test]
    fn dressed_again_until_every_item_reads_back() {
        let mut f = Fake::new(0x5);
        f.larp = true;
        // First read back: the shoes did not take; second: everything is on (the shoes listed with
        // another variant still count).
        f.worn = VecDeque::from([Some(vec![SHIRT, HAIR]), Some(vec![HAIR, SHIRT, 0x0000_0009_5000_0001])]);
        let mut d = Dresser::default();
        d.push([1, 2], &[SHIRT, SHOES, HAIR]);
        run(&mut d, &mut f, 50);
        assert!(!d.busy() && !d.off);
        assert_eq!(f.wrappers, 4, "finalize and apply, twice: dressed again once");
        assert_eq!(f.pins, 0, "every pin given back");
        let creates = f.calls.iter().filter(|c| c.0 == "_0xF3C87E2F9F2FF6B1").count();
        let releases = f.calls.iter().filter(|c| c.0 == "_0x8D7FC24751107432").count();
        assert_eq!((creates, releases), (2, 2), "each pass's request released");
    }

    #[test]
    fn passes_stop_when_they_do_not_help_or_cannot_be_checked() {
        let mut f = Fake::new(0x5);
        f.larp = true;
        f.worn = VecDeque::from([Some(vec![SHIRT])]);
        let mut d = Dresser::default();
        d.push([1, 2], &[SHIRT, SHOES, HAIR]);
        run(&mut d, &mut f, 100);
        assert!(!d.busy());
        assert_eq!(f.wrappers, 4, "a second pass that changed nothing is the last");

        let mut f = Fake::new(0x5);
        f.larp = true;
        f.worn = VecDeque::from([Some(vec![]), Some(vec![SHIRT]), Some(vec![SHIRT, HAIR]), Some(vec![SHIRT, HAIR])]);
        let mut d = Dresser::default();
        d.push([1, 2], &[SHIRT, SHOES, HAIR]);
        run(&mut d, &mut f, 200);
        assert_eq!(f.wrappers, 2 * MAX_PASSES, "at most MAX_PASSES passes");

        let mut f = Fake::new(0x5);
        f.larp = true;
        let mut d = Dresser::default();
        d.push([1, 2], &[SHIRT]);
        run(&mut d, &mut f, 50);
        assert!(!d.busy() && !d.off, "a worn list that cannot be read: dressed twice, not checked");
        assert_eq!(f.wrappers, 4);
    }

    #[test]
    fn missing_is_by_item() {
        assert_eq!(missing_keys(&[SHIRT, SHOES], &[SHIRT]), vec![SHOES]);
        assert_eq!(missing_keys(&[SHOES], &[0x0000_0007_5000_0001]), Vec::<u64>::new());
    }
}
