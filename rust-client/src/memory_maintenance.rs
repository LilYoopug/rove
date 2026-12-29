//! Return wholly unused allocator pages between batches on their owner thread.
//! Live allocations and VM memory stay intact; this does not evict live pages.

use std::{
    cell::Cell,
    sync::{
        atomic::{AtomicU64, Ordering},
        OnceLock,
    },
    time::{Duration, Instant},
};

const THREAD_COLLECT_INTERVAL: Duration = Duration::from_millis(250);
const PROCESS_RELIEF_INTERVAL: Duration = Duration::from_secs(2);
/// How often each long-lived thread also runs a deep (forced) collect while
/// it is about to wait anyway (see [`before_idle_wait`]).
const FORCED_COLLECT_INTERVAL: Duration = Duration::from_secs(45);
/// A thread that never waits gets its deep collect between batches once it
/// is this much overdue, so a busy thread is not skipped forever.
const FORCED_COLLECT_OVERDUE: Duration = Duration::from_secs(180);
/// The shortest wait a deep collect may take time from. It costs far less:
/// ~40 us of CPU on average, 0.4 ms at most, over a 44-minute Jailbreak
/// session (`forced_collect` in `MEMORY_SAMPLE_THREAD`).
const IDLE_COLLECT_MIN_WAIT: Duration = Duration::from_millis(2);
/// The network thread's maintenance tick (see [`network_tick`]).
pub(crate) const NETWORK_TICK_INTERVAL: Duration = Duration::from_secs(1);

/// Timings of the Luau page discards (diagnostics only).
mod stats {
    use std::sync::atomic::{AtomicU64, Ordering};
    /// Wall time (what the frame waits, page faults and preemption
    /// included) and this thread's CPU time per call.
    pub(super) struct Timing {
        calls: AtomicU64,
        nanos: AtomicU64,
        max_nanos: AtomicU64,
        cpu_nanos: AtomicU64,
        max_cpu_nanos: AtomicU64,
    }
    impl Timing {
        pub(super) const fn new() -> Self {
            Self {
                calls: AtomicU64::new(0),
                nanos: AtomicU64::new(0),
                max_nanos: AtomicU64::new(0),
                cpu_nanos: AtomicU64::new(0),
                max_cpu_nanos: AtomicU64::new(0),
            }
        }
        pub(super) fn observe(&self, took: std::time::Duration, cpu_nanos: u64) {
            let nanos = u64::try_from(took.as_nanos()).unwrap_or(u64::MAX);
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.nanos.fetch_add(nanos, Ordering::Relaxed);
            self.max_nanos.fetch_max(nanos, Ordering::Relaxed);
            self.cpu_nanos.fetch_add(cpu_nanos, Ordering::Relaxed);
            self.max_cpu_nanos.fetch_max(cpu_nanos, Ordering::Relaxed);
        }
        pub(super) fn json(&self) -> serde_json::Value {
            let calls = self.calls.load(Ordering::Relaxed);
            let per_call = |total: u64| if calls == 0 { 0 } else { total / calls / 1000 };
            serde_json::json!({
                "calls": calls,
                "mean_us": per_call(self.nanos.load(Ordering::Relaxed)),
                "max_us": self.max_nanos.load(Ordering::Relaxed) / 1000,
                "cpu_mean_us": per_call(self.cpu_nanos.load(Ordering::Relaxed)),
                "cpu_max_us": self.max_cpu_nanos.load(Ordering::Relaxed) / 1000,
            })
        }
    }
    /// This thread's CPU time in ns (0 where it cannot be read).
    pub(super) fn thread_cpu_nanos() -> u64 {
        #[cfg(unix)]
        {
            let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
            // SAFETY: writes only `t`.
            if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) } == 0 {
                return (t.tv_sec as u64).saturating_mul(1_000_000_000).saturating_add(t.tv_nsec as u64);
            }
        }
        0
    }
    pub(super) static PAGE_DISCARD: Timing = Timing::new();
    /// The deep collects of every thread.
    pub(super) static FORCED_COLLECT: Timing = Timing::new();
}

fn try_claim_thread_interval(
    last: &Cell<Option<Instant>>,
    now: Instant,
    interval: Duration,
) -> bool {
    if last
        .get()
        .is_some_and(|before| now.saturating_duration_since(before) < interval)
    {
        false
    } else {
        last.set(Some(now));
        true
    }
}

struct ProcessIntervalGate {
    epoch: OnceLock<Instant>,
    next_due_ms: AtomicU64,
}

impl ProcessIntervalGate {
    const fn new() -> Self {
        Self {
            epoch: OnceLock::new(),
            next_due_ms: AtomicU64::new(0),
        }
    }

    fn try_claim(&self, now: Instant, interval: Duration) -> bool {
        let base = *self.epoch.get_or_init(|| now);
        let elapsed_ms =
            u64::try_from(now.saturating_duration_since(base).as_millis()).unwrap_or(u64::MAX);
        let interval_ms = u64::try_from(interval.as_millis())
            .unwrap_or(u64::MAX)
            .max(1);
        let mut due = self.next_due_ms.load(Ordering::Relaxed);
        loop {
            if elapsed_ms < due {
                return false;
            }
            let next = elapsed_ms.saturating_add(interval_ms);
            match self.next_due_ms.compare_exchange_weak(
                due,
                next,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return true,
                Err(observed) => due = observed,
            }
        }
    }
}

/// Start dropping cold read-only file pages (see `cold_file_pages`); called
/// when a VM is made, so in live and offline sessions alike. Idempotent.
pub(crate) fn start_cold_page_release() {
    cold_file_pages::start_once();
}

/// Lets the cold-page pass drop the resident pages of a read-only private
/// file mapping (an installed font face) while it stays registered. Unmap it
/// only with [`unmap_read_only_file`], which waits for a running pass, so a
/// pass never acts on addresses that were unmapped and reused.
#[cfg(unix)]
pub(crate) fn register_read_only_file(start: *const u8, len: usize) {
    cold_file_pages::register(start as usize, len);
}

/// Unmaps a mapping given to [`register_read_only_file`].
///
/// # Safety
/// `start..start + len` is exactly a mapping the caller made and owns, and
/// nothing reads it afterwards.
#[cfg(unix)]
pub(crate) unsafe fn unmap_read_only_file(start: *mut u8, len: usize) {
    // SAFETY: forwarded from the caller.
    unsafe { cold_file_pages::unmap(start, len) };
}

thread_local! {
    static LAST_THREAD_COLLECT: Cell<Option<Instant>> = const { Cell::new(None) };
    /// When this thread last ran (or, before its first, started counting
    /// towards) a deep collect.
    static LAST_FORCED_COLLECT: Cell<Option<Instant>> = const { Cell::new(None) };
    /// Set on the thread that runs [`network_tick`] (diagnostics label).
    static NETWORK_THREAD: Cell<bool> = const { Cell::new(false) };
}

/// Whether a deep collect is due on this thread at `now`: `after` since the
/// last one (the first call starts the clock and is never due).
fn forced_collect_due(last: &Cell<Option<Instant>>, now: Instant, after: Duration) -> bool {
    match last.get() {
        None => {
            last.set(Some(now));
            false
        }
        Some(before) => now.saturating_duration_since(before) >= after,
    }
}

pub(crate) fn between_batches() {
    configure_allocator_once();
    let now = Instant::now();
    static PROCESS_RELIEF_GATE: ProcessIntervalGate = ProcessIntervalGate::new();

    if LAST_FORCED_COLLECT.with(|last| forced_collect_due(last, now, FORCED_COLLECT_OVERDUE)) {
        // This thread has not waited long enough for a deep collect in
        // minutes (it is always busy): take one here.
        forced_collect(now);
    } else if LAST_THREAD_COLLECT
        .with(|last| try_claim_thread_interval(last, now, THREAD_COLLECT_INTERVAL))
    {
        collect_thread_allocator();
    }
    if PROCESS_RELIEF_GATE.try_claim(now, PROCESS_RELIEF_INTERVAL) {
        relieve_os_allocator_zones();
    }
}

/// Called by a long-lived thread (VM, world) just before it waits `wait` for
/// work. About every 45 s, and only when that wait is long enough to absorb
/// it, runs a deep collect of this thread's heap: frees from other threads
/// still parked on its full pages, retired pages, abandoned segments and
/// arena purges ([`between_batches`] only does the cheap part). Returns
/// whether it ran, so the caller can shorten the wait by what it took and
/// keep its frame deadline. Not visible to scripts: no Luau memory, count or
/// collector pacing is touched.
pub(crate) fn before_idle_wait(wait: Duration) -> bool {
    if wait < IDLE_COLLECT_MIN_WAIT {
        return false;
    }
    configure_allocator_once();
    let now = Instant::now();
    if !LAST_FORCED_COLLECT.with(|last| forced_collect_due(last, now, FORCED_COLLECT_INTERVAL)) {
        return false;
    }
    forced_collect(now);
    true
}

/// The network (transport) thread's maintenance, once a [`NETWORK_TICK_INTERVAL`]
/// from its own runtime. That thread allocates every received message and
/// the world and VM threads free them. A block freed by another thread goes
/// back to its owner's pages only when the owner collects or takes the
/// allocator's slow path; this thread never ran [`between_batches`], so after
/// a burst of large messages and a quiet spell all of it stayed counted and
/// committed (offline: 24 MB of 100 KB-1 MB messages, kept until a collect).
pub(crate) fn network_tick() {
    NETWORK_THREAD.with(|network| network.set(true));
    // The tick is this thread's interval: collect on every one.
    LAST_THREAD_COLLECT.with(|last| last.set(None));
    between_batches();
    before_idle_wait(NETWORK_TICK_INTERVAL);
}

fn forced_collect(now: Instant) {
    LAST_FORCED_COLLECT.with(|last| last.set(Some(now)));
    LAST_THREAD_COLLECT.with(|last| last.set(Some(now)));
    let sample = crate::memory_diagnostics::enabled().then(heap_sample::take);
    let started = Instant::now();
    let cpu = stats::thread_cpu_nanos();
    collect_thread_allocator_forced();
    let took = started.elapsed();
    stats::FORCED_COLLECT.observe(took, stats::thread_cpu_nanos().saturating_sub(cpu));
    if let Some(before) = sample {
        heap_sample::report(before, heap_sample::take(), took);
    }
}

/// Diagnostics (`ROVE_MEMORY_DIAGNOSTICS`): remembers where a received message
/// of 256 KB or more was allocated (address, length, packet id, channel and
/// when), so the network thread's heap sample can say which of its large
/// blocks still alive are received messages, and how old. Nothing else of
/// the message is read.
pub(crate) fn note_large_receive(payload: &[u8], application: u8, channel: u32) {
    if payload.len() >= heap_sample::LARGE_BLOCK && crate::memory_diagnostics::enabled() {
        heap_sample::note_receive(payload.as_ptr() as usize, payload.len(), payload[0], application, channel);
    }
}

/// Per-thread heap samples around each deep collect (`ROVE_MEMORY_DIAGNOSTICS`):
/// what the thread's heap counts as used and committed before and after, and
/// its blocks of 256 KB and more by size. Used that drops at the collect was
/// memory freed elsewhere and not yet taken back; used that stays and grows
/// is held. One `MEMORY_SAMPLE_THREAD` line per collect (~every 45 s).
mod heap_sample {
    pub(super) struct Sample {
        pub(super) used: usize,
        pub(super) committed: usize,
        large: [(usize, usize); 16],
        /// Addresses of live large blocks (network thread only).
        blocks: Vec<usize>,
    }
    /// Blocks this size and larger are listed by size.
    pub(super) const LARGE_BLOCK: usize = 256 * 1024;
    /// Received large messages remembered (oldest dropped first).
    const RECEIVES_KEPT: usize = 4096;

    struct Receive {
        address: usize,
        len: usize,
        kind: u8,
        application: u8,
        channel: u32,
        at: std::time::Instant,
    }
    /// The large received messages.
    struct Receives {
        list: std::collections::VecDeque<Receive>,
        total: u64,
    }
    static RECEIVES: std::sync::Mutex<Receives> = std::sync::Mutex::new(Receives {
        list: std::collections::VecDeque::new(),
        total: 0,
    });
    fn receives() -> std::sync::MutexGuard<'static, Receives> {
        RECEIVES.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub(super) fn note_receive(address: usize, len: usize, kind: u8, application: u8, channel: u32) {
        let mut receives = receives();
        receives.total += 1;
        // A new block at a remembered address replaces the old entry.
        receives.list.retain(|r| r.address != address);
        if receives.list.len() >= RECEIVES_KEPT {
            receives.list.pop_front();
        }
        receives.list.push_back(Receive { address, len, kind, application, channel, at: std::time::Instant::now() });
    }

    #[cfg(all(feature = "allocator-mimalloc-native", not(feature = "system-allocator")))]
    pub(super) fn take() -> Sample {
        use std::ffi::c_void;
        #[repr(C)]
        struct Area {
            blocks: *mut c_void,
            reserved: usize,
            committed: usize,
            used: usize,
            block_size: usize,
            full_block_size: usize,
            heap_tag: i32,
        }
        type Visitor =
            unsafe extern "C" fn(*const c_void, *const Area, *mut c_void, usize, *mut c_void) -> bool;
        // The same entry points as `memory_diagnostics`, with this module's
        // own (identical) area layout.
        #[allow(clashing_extern_declarations)]
        #[link(name = "mimalloc", kind = "static")]
        unsafe extern "C" {
            fn mi_heap_get_default() -> *mut c_void;
            fn mi_heap_visit_blocks(heap: *const c_void, visit_blocks: bool, visitor: Visitor, arg: *mut c_void) -> bool;
        }
        unsafe extern "C" fn visit(_: *const c_void, area: *const Area, _: *mut c_void, _: usize, arg: *mut c_void) -> bool {
            // Runs synchronously on the owning thread inside the allocator:
            // no allocation, formatting or locking here.
            // SAFETY: mimalloc passes a valid area; `arg` is the sample below.
            let (area, sample) = unsafe { (&*area, &mut *arg.cast::<Sample>()) };
            sample.used += area.used * area.full_block_size;
            sample.committed += area.committed;
            if area.full_block_size >= LARGE_BLOCK && area.used > 0 {
                let size = area.full_block_size;
                if let Some(slot) = sample.large.iter_mut().find(|(s, _)| *s == size || *s == 0) {
                    slot.0 = size;
                    slot.1 += area.used;
                }
            }
            true
        }
        let mut sample = Sample { used: 0, committed: 0, large: [(0, 0); 16], blocks: Vec::new() };
        // SAFETY: visits this thread's own default heap (page areas only, not
        // blocks); the callback borrows `sample` for this call only.
        unsafe { mi_heap_visit_blocks(mi_heap_get_default(), false, visit, (&mut sample as *mut Sample).cast()) };
        sample.large.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        // On the network thread (which allocates received messages): the
        // addresses of its live large blocks (a walk over every block of its
        // heap, a few ms for its ~10-40 MB; only with diagnostics on).
        if super::NETWORK_THREAD.with(std::cell::Cell::get) {
            struct Blocks {
                out: [usize; 256],
                len: usize,
            }
            unsafe extern "C" fn block(_: *const c_void, area: *const Area, block: *mut c_void, _: usize, arg: *mut c_void) -> bool {
                // SAFETY: as in `visit`; no allocation here either.
                let (area, blocks) = unsafe { (&*area, &mut *arg.cast::<Blocks>()) };
                if !block.is_null() && area.full_block_size >= LARGE_BLOCK && blocks.len < blocks.out.len() {
                    blocks.out[blocks.len] = block as usize;
                    blocks.len += 1;
                }
                true
            }
            let mut blocks = Blocks { out: [0; 256], len: 0 };
            // SAFETY: as above; block addresses are only recorded.
            unsafe { mi_heap_visit_blocks(mi_heap_get_default(), true, block, (&mut blocks as *mut Blocks).cast()) };
            sample.blocks = blocks.out[..blocks.len].to_vec();
        }
        sample
    }

    /// The live large blocks that are remembered received messages, as
    /// `[len, packet id, application, channel, age s]`, and how many large
    /// blocks are something else.
    fn held_receives(blocks: &[usize]) -> (Vec<serde_json::Value>, usize) {
        let receives = receives();
        let mut held = Vec::new();
        let mut other = 0;
        for &address in blocks {
            match receives.list.iter().find(|r| r.address == address) {
                Some(r) => held.push(serde_json::json!([r.len, r.kind, r.application, r.channel, r.at.elapsed().as_secs()])),
                None => other += 1,
            }
        }
        (held, other)
    }

    #[cfg(any(not(feature = "allocator-mimalloc-native"), feature = "system-allocator"))]
    pub(super) fn take() -> Sample {
        Sample { used: 0, committed: 0, large: [(0, 0); 16], blocks: Vec::new() }
    }
    pub(super) fn report(before: Sample, after: Sample, took: std::time::Duration) {
        let thread = std::thread::current();
        let large = |s: &Sample| {
            s.large
                .iter()
                .filter(|(size, _)| *size != 0)
                .map(|(size, count)| serde_json::json!([size, count]))
                .collect::<Vec<_>>()
        };
        let (held, other) = held_receives(&after.blocks);
        let received_large = receives().total;
        eprintln!("MEMORY_SAMPLE_THREAD {}", serde_json::json!({
            "thread": if super::NETWORK_THREAD.with(std::cell::Cell::get) { "network" } else { thread.name().unwrap_or("unnamed") },
            "thread_id": format!("{:?}", thread.id()),
            "used_before": before.used,
            "committed_before": before.committed,
            "used_after": after.used,
            "committed_after": after.committed,
            "large_before": large(&before),
            "large_after": large(&after),
            "collect_us": took.as_micros() as u64,
            "large_received_total": received_large,
            "large_blocks_received": held,
            "large_blocks_other": other,
            "rss": rove_client_core::memory::current_process_rss_bytes().ok(),
            "forced_collect": super::stats::FORCED_COLLECT.json(),
        }));
    }
}

/// Return freed pages to the OS right away instead of after mimalloc's
/// default delay, and commit arena memory on demand. In live sessions the
/// delayed purge kept RSS climbing (about 2.6 MB/s in a busy game) with
/// memory that was already free; with immediate purging it stayed flat.
fn configure_allocator_once() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(configure_allocator);
}

#[cfg(all(feature = "allocator-mimalloc", not(feature = "system-allocator")))]
fn configure_allocator() {
    #[link(name = "mimalloc", kind = "static")]
    unsafe extern "C" {
        fn mi_option_set(option: i32, value: std::ffi::c_long);
    }
    // Option numbers from the pinned mimalloc v2 header (`mi_option_e`).
    const ARENA_EAGER_COMMIT: i32 = 4;
    const PURGE_DELAY: i32 = 15;
    // `ROVE_ALLOC_PURGE_DELAY_MS` overrides the purge delay (measurements).
    let purge_delay = std::env::var("ROVE_ALLOC_PURGE_DELAY_MS")
        .ok()
        .and_then(|v| v.trim().parse::<std::ffi::c_long>().ok())
        .filter(|ms| (0..=60_000).contains(ms))
        .unwrap_or(0);
    // SAFETY: plain integer options on the pinned allocator; safe at any time.
    unsafe {
        mi_option_set(PURGE_DELAY, purge_delay);
        mi_option_set(ARENA_EAGER_COMMIT, 0);
    }
}

#[cfg(any(not(feature = "allocator-mimalloc"), feature = "system-allocator"))]
fn configure_allocator() {}

#[cfg(all(feature = "allocator-mimalloc", not(feature = "system-allocator")))]
fn collect_thread_allocator() {
    #[link(name = "mimalloc", kind = "static")]
    unsafe extern "C" {
        fn mi_collect(force: bool);
    }
    // SAFETY: the pinned allocator exposes this no-argument heap operation.
    // It collects the calling thread's delayed frees and only unused pages.
    unsafe { mi_collect(false) };
}

#[cfg(any(not(feature = "allocator-mimalloc"), feature = "system-allocator"))]
fn collect_thread_allocator() {}

#[cfg(all(feature = "allocator-mimalloc", not(feature = "system-allocator")))]
fn collect_thread_allocator_forced() {
    #[link(name = "mimalloc", kind = "static")]
    unsafe extern "C" {
        fn mi_collect(force: bool);
    }
    // SAFETY: as above; the forced form also visits full pages, frees
    // retired pages now, and purges abandoned segments and arenas. Live
    // blocks are never moved or touched.
    unsafe { mi_collect(true) };
}

#[cfg(any(not(feature = "allocator-mimalloc"), feature = "system-allocator"))]
fn collect_thread_allocator_forced() {}

#[cfg(feature = "rust-host")]
unsafe extern "C" {
    fn rove_luau_free_page_slack(state: *mut mlua::ffi::lua_State, pages: *mut usize) -> usize;
    fn rove_luau_cycle_mark(state: *mut mlua::ffi::lua_State) -> u64;
    fn rove_luau_discard_free_pages(
        state: *mut mlua::ffi::lua_State,
        cursor: *mut std::ffi::c_int,
        budget: std::ffi::c_int,
        held: *mut usize,
    ) -> usize;
}

/// The bytes of free blocks in `lua`'s partly used Luau pages, and how many
/// such pages there are (diagnostics).
#[cfg(feature = "rust-host")]
fn free_page_slack(lua: &mlua::Lua) -> (usize, usize) {
    let mut pages = 0;
    // SAFETY: reads this VM's free-page lists on its own thread; raises no
    // Lua error. Called directly, not through `exec_raw`, which would make a
    // closure (Luau garbage scripts would see in gcinfo()) on every call.
    let slack = unsafe { rove_luau_free_page_slack(lua.state(), &mut pages) };
    (slack, pages)
}

/// Runs one step of a discard round (see [`after_vm_frame`]) over about
/// `budget` pages from `cursor` on; returns the bytes handed back and those
/// held back in the pages visited. `cursor` is 0 again once a round is done.
#[cfg(feature = "rust-host")]
fn discard_free_pages(lua: &mlua::Lua, cursor: &mut std::ffi::c_int, budget: std::ffi::c_int) -> (usize, usize) {
    let mut held = 0;
    // SAFETY: on this VM's own thread, outside any allocation of this state
    // (between frames, or between script runs); raises no Lua error and
    // allocates nothing in Luau. Only memory of free blocks is handed back;
    // they leave the free lists first.
    let released = unsafe { rove_luau_discard_free_pages(lua.state(), cursor, budget, &mut held) };
    (released, held)
}

/// Luau page memory between frames, on the VM's own thread (root VM and
/// Actors alike). A page stays allocated while any of its blocks lives, so
/// partly used pages keep the memory of their free blocks resident. Once the
/// VM's collector finished a cycle, a round over its pages with free blocks
/// hands back to the OS every whole OS page inside them that holds only free
/// blocks (`rove_luau_discard_free_pages` in vendor/luau/VM/src/lmem.cpp), a
/// few dozen pages per frame. The blocks stay free and come back as fresh
/// memory when the page needs them. Scripts see no difference: object
/// sizes, `gcinfo()`, `collectgarbage("count")` and the collector's pacing
/// are the same.
#[cfg(feature = "rust-host")]
pub(crate) fn after_vm_frame(lua: &mlua::Lua) {
    /// Pages looked at per frame while a round is under way (a Brookhaven VM
    /// has ~2000 pages with free blocks, so a round takes ~40 frames). Pages
    /// with too few free blocks to free an OS page cost only a header read.
    /// A step also stops after about 250 us (lmem.cpp), so it never takes
    /// more than a small slice of a frame.
    const DISCARD_PAGES_PER_FRAME: std::ffi::c_int = 48;
    #[derive(Default)]
    struct PageMemory {
        mark: u64,
        cycles: u64,
        cursor: Option<std::ffi::c_int>,
        round_held: usize,
        held: usize,
        released: u64,
        last_report: Option<Instant>,
    }
    // SAFETY: reads a field of this VM's own state on its thread.
    let mark = unsafe { rove_luau_cycle_mark(lua.state()) };
    if lua.app_data_ref::<PageMemory>().is_none() {
        lua.set_app_data(PageMemory { mark, ..PageMemory::default() });
    }
    let Some(mut memory) = lua.app_data_mut::<PageMemory>() else { return };
    if memory.mark != mark {
        memory.mark = mark;
        memory.cycles += 1;
        if memory.cursor.is_none() {
            memory.cursor = Some(0);
            memory.round_held = 0;
        }
    }
    if let Some(mut cursor) = memory.cursor {
        let started = Instant::now();
        let cpu = stats::thread_cpu_nanos();
        let (released, held) = discard_free_pages(lua, &mut cursor, DISCARD_PAGES_PER_FRAME);
        stats::PAGE_DISCARD.observe(started.elapsed(), stats::thread_cpu_nanos().saturating_sub(cpu));
        memory.released += released as u64;
        memory.round_held += held;
        if cursor == 0 {
            memory.cursor = None;
            memory.held = memory.round_held;
        } else {
            memory.cursor = Some(cursor);
        }
    }
    if crate::memory_diagnostics::enabled()
        && memory.last_report.is_none_or(|at| at.elapsed() >= Duration::from_secs(15))
    {
        memory.last_report = Some(Instant::now());
        let (cycles, held, released) = (memory.cycles, memory.held, memory.released);
        drop(memory);
        let (slack, pages) = free_page_slack(lua);
        // SAFETY: LUA_GCCOUNT/LUA_GCCOUNTB only read the collector's counters.
        let totalbytes = unsafe {
            let state = lua.state();
            (mlua::ffi::lua_gc(state, mlua::ffi::LUA_GCCOUNT, 0) as usize) * 1024
                + mlua::ffi::lua_gc(state, mlua::ffi::LUA_GCCOUNTB, 0) as usize
        };
        eprintln!("MEMORY_DIAG_ALLOC {}", serde_json::json!({
            "cycles": cycles,
            "vm_bytes": lua.used_memory(),
            "totalbytes": totalbytes,
            "free_page_slack": slack,
            "free_pages": pages,
            "discarded_held": held,
            "discarded_total": released,
            "rss": rove_client_core::memory::current_process_rss_bytes().ok(),
            "page_discard": stats::PAGE_DISCARD.json(),
        }));
    }
}

fn relieve_os_allocator_zones() {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn malloc_zone_pressure_relief(
                zone: *mut libc::c_void,
                goal: libc::size_t,
            ) -> libc::size_t;
        }
        // SAFETY: Passing a null zone pointer with a goal of 0 advises all
        // registered macOS libmalloc zones to release wholly unused cached
        // pages back to the kernel without touching live allocations.
        unsafe {
            let _ = malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
        }
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        // SAFETY: malloc_trim(0) advises glibc to return free top-of-heap pages
        // to the kernel while leaving all live allocations intact.
        unsafe {
            let _ = libc::malloc_trim(0);
        }
    }
}

/// Read-only file pages (the worker's own code and constant data, mapped
/// fonts) stay counted in the process's resident memory once touched, even
/// when nothing uses them again: loading, joining and the first frames run
/// most of the 40 MB binary once, but an in-game client keeps using about a
/// third of it (Crossroads, 60 s AFK: 11 of 26 MB of code and 2 of 7 MB of
/// constants referenced; the kernel maps 64 KB around each fault, so ~25 MB
/// stays mapped). Every 30 s a small thread drops this process's mapping of
/// such pages (`MADV_DONTNEED`); the pages stay in the kernel's page cache,
/// and the ones still in use are mapped again on their next access (a minor
/// fault, no disk read).
///
/// Dropping a page is safe only while the file still holds its bytes, so a
/// pass takes two kinds of range and nothing else:
/// - the executable's read-only and code segments, from its own program
///   headers: never written, and mapped for the whole life of the process.
///   What the loader relocates and then makes read-only (RELRO: the GOT,
///   vtables, `.init_array`/`.fini_array`) lies in a writable segment and is
///   never a candidate;
/// - registered font mappings (`register_read_only_file`), which cannot be
///   unmapped while a pass runs;
///
/// and of those only the parts smaps shows unwritable, unlocked and without
/// a private page (a debugger's breakpoint), resident (`Anonymous:`) or
/// swapped out (`Swap:`).
///
/// Passes used to take every unwritable file mapping with `Anonymous: 0`.
/// A private page the kernel has swapped out is counted under `Swap:`
/// instead, so on a host with swap a shared library's relocated data could
/// be dropped and read back from the file as unrelocated values: the process
/// then crashed at exit when `_dl_fini` called libgcc_s's `.fini_array`
/// entry (`segfault at 4940`), or mid-session when `__cxa_throw` got a bogus
/// pointer from libstdc++'s TLS slot (`segfault at 9`). A range read from
/// smaps could also be unmapped and reused for heap memory before the
/// advice, which then zeroed live data.
/// `ROVE_COLD_PAGES_SECS` sets the interval; 0 turns it off.
mod cold_file_pages {
    #[cfg(target_os = "linux")]
    const DEFAULT_INTERVAL_SECS: u64 = 30;

    /// Registered read-only file mappings as `(start, len)`. A pass holds the
    /// lock from choosing its ranges to its last advice; unmapping takes it.
    #[cfg(target_os = "linux")]
    static FILES: std::sync::Mutex<Vec<(usize, usize)>> = std::sync::Mutex::new(Vec::new());

    #[cfg(target_os = "linux")]
    pub(super) fn files() -> std::sync::MutexGuard<'static, Vec<(usize, usize)>> {
        FILES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[cfg(unix)]
    pub(super) fn register(start: usize, len: usize) {
        #[cfg(target_os = "linux")]
        files().push((start, len));
        #[cfg(not(target_os = "linux"))]
        let _ = (start, len);
    }

    /// # Safety
    /// `start..start + len` is exactly a mapping the caller made and owns.
    #[cfg(unix)]
    pub(super) unsafe fn unmap(start: *mut u8, len: usize) {
        // Wait for a running pass, and unmap before the next one can start.
        #[cfg(target_os = "linux")]
        let mut files = files();
        #[cfg(target_os = "linux")]
        if let Some(at) = files.iter().position(|&entry| entry == (start as usize, len)) {
            files.swap_remove(at);
        }
        // SAFETY: the caller owns exactly this mapping.
        unsafe { libc::munmap(start.cast(), len) };
    }

    pub(super) fn start_once() {
        #[cfg(target_os = "linux")]
        {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| {
                let secs = std::env::var("ROVE_COLD_PAGES_SECS")
                    .ok()
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .unwrap_or(DEFAULT_INTERVAL_SECS);
                if secs == 0 {
                    return;
                }
                let interval = std::time::Duration::from_secs(secs.clamp(5, 3600));
                let _ = std::thread::Builder::new()
                    .name("rove-cold-pages".into())
                    .stack_size(64 * 1024)
                    .spawn(move || loop {
                        std::thread::sleep(interval);
                        let _ = release();
                    });
            });
        }
    }

    /// One pass: returns the bytes released.
    #[cfg(target_os = "linux")]
    pub(super) fn release() -> std::io::Result<usize> {
        let files = files();
        let mut released = 0;
        for (start, end) in plan(&files)? {
            // SAFETY: `start..end` lies in the executable's unwritable
            // segments or in a registered font mapping, both mapped until
            // after this call (the registry stays locked), and smaps showed
            // it unwritable with no private page, resident or swapped out:
            // every page is a clean file page. Dropping one loses nothing;
            // the next access maps it again from the file.
            let rc = unsafe {
                libc::madvise(start as *mut libc::c_void, end - start, libc::MADV_DONTNEED)
            };
            if rc == 0 {
                released += end - start;
            }
        }
        drop(files);
        Ok(released)
    }

    /// The ranges a pass drops; the caller holds the registry lock (`files`).
    #[cfg(target_os = "linux")]
    pub(super) fn plan(files: &[(usize, usize)]) -> std::io::Result<Vec<(usize, usize)>> {
        // SAFETY: sysconf has no preconditions.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        let page = usize::try_from(page).ok().filter(|p| p.is_power_of_two());
        let Some(page) = page else { return Ok(Vec::new()) };
        let whole_pages = |(start, end): (usize, usize)| {
            let start = start.checked_add(page - 1)? & !(page - 1);
            let end = end & !(page - 1);
            (start < end).then_some((start, end))
        };
        let mut candidates: Vec<(usize, usize)> = executable_read_only_segments()
            .into_iter()
            .filter_map(whole_pages)
            .collect();
        candidates.extend(
            files
                .iter()
                .filter_map(|&(start, len)| whole_pages((start, start.checked_add(len)?))),
        );
        let smaps = std::fs::read_to_string("/proc/self/smaps")?;
        Ok(releasable(&smaps, &candidates))
    }

    /// The main executable's `PT_LOAD` segments without write permission.
    #[cfg(target_os = "linux")]
    pub(super) fn executable_read_only_segments() -> Vec<(usize, usize)> {
        unsafe extern "C" fn main_program(
            info: *mut libc::dl_phdr_info,
            _size: libc::size_t,
            data: *mut libc::c_void,
        ) -> libc::c_int {
            // SAFETY: the loader passes a valid entry, and `data` is the
            // vector below.
            let (info, out) = unsafe { (&*info, &mut *data.cast::<Vec<(usize, usize)>>()) };
            let base = info.dlpi_addr as usize;
            for index in 0..usize::from(info.dlpi_phnum) {
                // SAFETY: `dlpi_phdr` points at `dlpi_phnum` program headers.
                let header = unsafe { &*info.dlpi_phdr.add(index) };
                if header.p_type == libc::PT_LOAD && header.p_flags & libc::PF_W == 0 {
                    let start = base.wrapping_add(header.p_vaddr as usize);
                    out.push((start, start.saturating_add(header.p_memsz as usize)));
                }
            }
            // The loader visits the main program first; stop there.
            1
        }
        let mut out: Vec<(usize, usize)> = Vec::new();
        // SAFETY: the callback only reads the entry it is given and writes
        // `out`, which outlives the call.
        unsafe {
            libc::dl_iterate_phdr(Some(main_program), (&mut out as *mut Vec<(usize, usize)>).cast());
        }
        out
    }

    /// The parts of `candidates` inside file mappings in `smaps` text that
    /// are not writable, not locked, and hold no private (copied) page,
    /// resident (`Anonymous:`) or swapped out (`Swap:`). Sorted.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(super) fn releasable(smaps: &str, candidates: &[(usize, usize)]) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for (low, high) in clean_file_mappings(smaps) {
            for &(start, end) in candidates {
                let (start, end) = (start.max(low), end.min(high));
                if start < end {
                    out.push((start, end));
                }
            }
        }
        out.sort_unstable();
        out
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn clean_file_mappings(smaps: &str) -> Vec<(usize, usize)> {
        struct Mapping {
            start: usize,
            end: usize,
            eligible: bool,
            no_resident_copy: bool,
            no_swapped_copy: bool,
        }
        let mut out = Vec::new();
        let mut finish = |current: Option<Mapping>| {
            if let Some(m) = current {
                if m.eligible && m.no_resident_copy && m.no_swapped_copy {
                    out.push((m.start, m.end));
                }
            }
        };
        let mut current: Option<Mapping> = None;
        for line in smaps.lines() {
            let mut fields = line.split_ascii_whitespace();
            let Some(first) = fields.next() else { continue };
            if let Some((low, high)) = first.split_once('-').filter(|_| !first.ends_with(':')) {
                finish(current.take());
                let (Ok(start), Ok(end)) =
                    (usize::from_str_radix(low, 16), usize::from_str_radix(high, 16))
                else {
                    continue;
                };
                let perms = fields.next().unwrap_or("");
                // offset, device, inode, then the path
                let path = fields.nth(3).unwrap_or("");
                current = Some(Mapping {
                    start,
                    end,
                    eligible: perms.len() == 4
                        && !perms.contains('w')
                        && perms.starts_with('r')
                        && path.starts_with('/')
                        && end > start,
                    no_resident_copy: false,
                    no_swapped_copy: false,
                });
            } else if let Some(m) = current.as_mut() {
                let zero = fields.next() == Some("0");
                match first {
                    "Anonymous:" => m.no_resident_copy = zero,
                    "Swap:" => m.no_swapped_copy = zero,
                    "Locked:" if !zero => m.eligible = false,
                    _ => {}
                }
            }
        }
        finish(current.take());
        out
    }
}

#[cfg(test)]
#[path = "memory_maintenance_tests.rs"]
mod cold_page_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// Handing back the memory of free blocks inside partly used Luau pages
    /// changes what stays resident, never the accounting: the same script
    /// reads the same `gcinfo()` and `collectgarbage("count")` at every step,
    /// and every live object keeps its contents.
    #[cfg(all(feature = "rust-host", target_os = "linux"))]
    mod page_memory {
        use super::super::{discard_free_pages, free_page_slack};

        const SCRIPT: &str = r#"
            local trace = {}
            local function note() trace[#trace + 1] = string.format("%d %.6f", gcinfo(), collectgarbage("count")) end
            -- A dense young half and a sparse old half, as after a game loads;
            -- tables (GCO pages) with array parts (non-GCO pages) and strings.
            old = {}
            for i = 1, 60000 do old[i] = { i, i * 2, tostring(i) } end
            note()
            for i = 1, 30000 do if i % 400 ~= 0 then old[i] = false end end
            for i = 30001, 60000 do if i % 10 == 0 then old[i] = false end end
            young = {}
            local function check()
                for i = 1, #old do
                    local t = old[i]
                    if t then assert(t[1] == i and t[2] == i * 2 and t[3] == tostring(i), i) end
                end
                for i = 1, #young do
                    local t = young[i]
                    if type(t) == "table" then assert(t[1] == i and t[2] == i, i) else assert(t == tostring(i - 20000), i) end
                end
            end
            return note, trace, check
        "#;

        /// Discards until a whole round is done, in small steps; returns the
        /// bytes handed back.
        fn discard(lua: &mlua::Lua) -> usize {
            let mut total = 0;
            let mut cursor = 0;
            loop {
                total += discard_free_pages(lua, &mut cursor, 7).0;
                if cursor == 0 {
                    return total;
                }
            }
        }

        /// Runs the workload with the collector stopped (only full
        /// collections run, between the steps), discarding after each one
        /// when `discarded`. Returns the gcinfo trace and the bytes handed back.
        fn run(discarded: bool) -> (Vec<String>, usize) {
            let lua = mlua::Lua::new();
            lua.gc_stop();
            let (note, trace, check): (mlua::Function, mlua::Table, mlua::Function) =
                lua.load(SCRIPT).eval().unwrap();
            let released = std::cell::Cell::new(0);
            let step = |code: &str| {
                lua.load(code).exec().unwrap();
                note.call::<()>(()).unwrap();
                check.call::<()>(()).unwrap();
            };
            let collect = || {
                lua.gc_collect().unwrap();
                note.call::<()>(()).unwrap();
                if discarded {
                    released.set(released.get() + discard(&lua));
                }
                check.call::<()>(()).unwrap();
            };
            collect();
            // New long-lived objects take free blocks back (handed back or
            // not), then more old objects die.
            step("for i = 1, 20000 do young[i] = { i, i } end");
            collect();
            step("for i = 1, 60000 do if i % 3 == 0 then old[i] = false end end");
            collect();
            step("for i = 1, 5000 do young[#young + 1] = tostring(i) end");
            collect();
            step("for i = 1, 60000 do old[i] = false end");
            collect();
            let trace = trace.sequence_values::<String>().collect::<mlua::Result<Vec<_>>>().unwrap();
            (trace, released.get())
        }

        #[test]
        fn handed_back_free_blocks_keep_gcinfo_contents_and_come_back() {
            let (plain, none) = run(false);
            let (trace, released) = run(true);
            assert_eq!(none, 0);
            assert_eq!(plain, trace, "gcinfo/collectgarbage(\"count\") trace changed");
            assert!(released > 256 * 1024, "only {released} bytes handed back");
        }

        /// Random churn across many size classes with discards between steps
        /// (and the collector running incrementally): every live object stays
        /// intact, and the blocks handed back are used again.
        #[test]
        fn handed_back_pages_survive_random_churn() {
            let lua = mlua::Lua::new();
            lua.load(r#"
                seed = 12345
                function rnd(n) seed = (seed * 1103515245 + 12345) % 2147483648 return seed % n + 1 end
                live = {}
                function churn(rounds)
                    for _ = 1, rounds do
                        local k = rnd(4000)
                        local v = table.create(rnd(40), k)
                        v.tag = string.rep("x", rnd(60)) .. k
                        live[k] = v
                        if rnd(3) == 1 then live[rnd(4000)] = nil end
                    end
                    for k, v in live do
                        assert(v[1] == k and v[#v] == k and v.tag:sub(-#tostring(k)) == tostring(k), k)
                    end
                end
            "#).exec().unwrap();
            let churn: mlua::Function = lua.globals().get("churn").unwrap();
            let mut released = 0;
            for _ in 0..40 {
                churn.call::<()>(3000).unwrap();
                released += discard(&lua);
            }
            lua.gc_collect().unwrap();
            churn.call::<()>(1).unwrap();
            assert!(released > 0);
            let (slack, pages) = free_page_slack(&lua);
            assert!(pages > 0 && slack > 0);
        }
    }

    #[test]
    fn cold_file_pages_skip_writable_anonymous_swapped_and_copied_mappings() {
        let smaps = "\
55d0a0000000-55d0a0400000 r--p 00000000 09:00 123 /usr/bin/rove-terminal
Rss:                4096 kB
Anonymous:             0 kB
Swap:                  0 kB
Locked:                0 kB
55d0a0400000-55d0a2000000 r-xp 00400000 09:00 123 /usr/bin/rove-terminal
Anonymous:             0 kB
Swap:                  0 kB
Locked:                0 kB
55d0a2000000-55d0a2100000 r--p 02000000 09:00 123 /usr/bin/rove-terminal
Anonymous:          1024 kB
Swap:                  0 kB
Locked:                0 kB
55d0a2100000-55d0a2200000 rw-p 02100000 09:00 123 /usr/bin/rove-terminal
Anonymous:             0 kB
Swap:                  0 kB
7f0000000000-7f0000100000 rw-p 00000000 00:00 0 [anon:mimalloc]
Anonymous:          1024 kB
Swap:                  0 kB
7f0000200000-7f0000300000 r-xp 00000000 00:00 0
Anonymous:             0 kB
Swap:                  0 kB
7f0000400000-7f0000500000 r--s 00000000 09:00 77 /usr/share/fonts/a.ttf
Anonymous:             0 kB
Swap:                  0 kB
Locked:                0 kB
7f0000600000-7f0000700000 r-xp 00000000 09:00 78 /usr/lib/libc.so.6
Anonymous:             0 kB
Swap:                  0 kB
Locked:                4 kB
7f0000800000-7f0000801000 r--p 0002b000 09:00 79 /usr/lib/libgcc_s.so.1
Rss:                   0 kB
Anonymous:             0 kB
Swap:                  4 kB
Locked:                0 kB
7f0000900000-7f0000a00000 r--p 00000000 09:00 80 /usr/share/fonts/b.ttf
Anonymous:             0 kB
Locked:                0 kB
7ffd00000000-7ffd00001000 r-xp 00000000 00:00 0 [vdso]
Anonymous:             0 kB
Swap:                  0 kB
";
        // Every clean mapping, when the candidates cover the whole space. The
        // libgcc_s page is a relocated private copy the kernel swapped out
        // (`Anonymous: 0` but `Swap: 4 kB`); b.ttf reports no swap at all.
        assert_eq!(
            cold_file_pages::releasable(smaps, &[(0, usize::MAX)]),
            vec![
                (0x55d0a0000000, 0x55d0a0400000),
                (0x55d0a0400000, 0x55d0a2000000),
                (0x7f0000400000, 0x7f0000500000),
            ]
        );
        // Only the parts of the candidates inside clean mappings.
        assert_eq!(
            cold_file_pages::releasable(
                smaps,
                &[
                    (0x55d0a03ff000, 0x55d0a0401000),
                    (0x55d0a2000000, 0x55d0a2200000),
                    (0x7f0000800000, 0x7f0000801000),
                    (0x7f0000480000, 0x7f0000490000),
                ]
            ),
            vec![
                (0x55d0a03ff000, 0x55d0a0400000),
                (0x55d0a0400000, 0x55d0a0401000),
                (0x7f0000480000, 0x7f0000490000),
            ]
        );
        assert!(cold_file_pages::releasable(smaps, &[]).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn releasing_cold_file_pages_keeps_code_and_data_working() {
        static TABLE: [u64; 4096] = {
            let mut t = [0u64; 4096];
            let mut i = 0;
            while i < 4096 {
                t[i] = (i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
                i += 1;
            }
            t
        };
        let before: u64 = TABLE.iter().fold(0, |a, v| a ^ v);
        let mut heap = vec![7u8; 1 << 20];
        let released = cold_file_pages::release().unwrap();
        assert!(released > 0);
        let after: u64 = std::hint::black_box(&TABLE).iter().fold(0, |a, v| a ^ v);
        assert_eq!(before, after);
        assert!(heap.iter().all(|b| *b == 7));
        heap[0] = 1;
        assert_eq!(format!("{}", 12345), "12345");
    }

    #[test]
    fn thread_interval_gate_throttles_until_deadline() {
        let last = Cell::new(None);
        let start = Instant::now();
        assert!(try_claim_thread_interval(
            &last,
            start,
            THREAD_COLLECT_INTERVAL
        ));
        assert!(!try_claim_thread_interval(
            &last,
            start + Duration::from_millis(100),
            THREAD_COLLECT_INTERVAL
        ));
        assert!(try_claim_thread_interval(
            &last,
            start + THREAD_COLLECT_INTERVAL,
            THREAD_COLLECT_INTERVAL
        ));
    }

    #[test]
    fn process_interval_gate_allows_one_claim_per_two_second_window() {
        let gate = ProcessIntervalGate::new();
        let start = Instant::now();
        assert!(gate.try_claim(start, PROCESS_RELIEF_INTERVAL));
        assert!(!gate.try_claim(start, PROCESS_RELIEF_INTERVAL));
        assert!(!gate.try_claim(start + Duration::from_millis(1999), PROCESS_RELIEF_INTERVAL));
        assert!(gate.try_claim(start + PROCESS_RELIEF_INTERVAL, PROCESS_RELIEF_INTERVAL));
        assert!(!gate.try_claim(
            start + PROCESS_RELIEF_INTERVAL + Duration::from_millis(500),
            PROCESS_RELIEF_INTERVAL
        ));
    }

    #[test]
    fn forced_collect_clock_starts_at_first_call_and_runs_once_per_interval() {
        let last = Cell::new(None);
        let start = Instant::now();
        // The first call only starts the clock: a thread's first batch or
        // wait is never slowed by a deep collect.
        assert!(!forced_collect_due(&last, start, FORCED_COLLECT_INTERVAL));
        assert!(!forced_collect_due(&last, start + FORCED_COLLECT_INTERVAL / 2, FORCED_COLLECT_INTERVAL));
        assert!(forced_collect_due(&last, start + FORCED_COLLECT_INTERVAL, FORCED_COLLECT_INTERVAL));
        // A busy thread takes it between batches only once well overdue.
        assert!(!forced_collect_due(&last, start + FORCED_COLLECT_INTERVAL, FORCED_COLLECT_OVERDUE));
        assert!(forced_collect_due(&last, start + FORCED_COLLECT_OVERDUE, FORCED_COLLECT_OVERDUE));
    }

    #[test]
    fn idle_collect_never_takes_a_short_wait_and_runs_once_per_interval() {
        std::thread::spawn(|| {
            // A wait too short to absorb a deep collect never runs one.
            assert!(!before_idle_wait(Duration::from_micros(500)));
            assert!(!before_idle_wait(Duration::ZERO));
            // First long wait starts the clock; the next one is not due yet.
            assert!(!before_idle_wait(Duration::from_millis(10)));
            assert!(!before_idle_wait(Duration::from_millis(10)));
            // Once due, it runs, and the clock restarts.
            LAST_FORCED_COLLECT.with(|last| last.set(Some(Instant::now() - FORCED_COLLECT_INTERVAL)));
            assert!(before_idle_wait(Duration::from_millis(10)));
            assert!(!before_idle_wait(Duration::from_millis(10)));
        })
        .join()
        .unwrap();
    }

    /// The network thread allocates received messages and other threads free
    /// them. Until the allocating thread collects, what they freed stays
    /// counted (and committed) on its heap; when it then sends nothing of
    /// that size for a while, nothing collects it. The network tick does, and
    /// across rounds of differently sized bursts its heap stays at baseline.
    #[cfg(all(feature = "allocator-mimalloc-native", not(feature = "system-allocator")))]
    #[test]
    fn network_tick_takes_back_messages_other_threads_freed() {
        std::thread::spawn(|| {
            const MB: usize = 1 << 20;
            // Starts this thread's collect clocks.
            network_tick();
            let base = heap_sample::take();
            let (to_world, world) = std::sync::mpsc::channel::<Vec<Vec<u8>>>();
            let (freed, wait_freed) = std::sync::mpsc::channel::<()>();
            let world = std::thread::spawn(move || {
                for batch in world {
                    for message in &batch {
                        assert!(message.iter().all(|b| *b == message[0]));
                    }
                    drop(batch);
                    freed.send(()).unwrap();
                }
            });
            for round in 0..6usize {
                // A burst of ~24 MB of large received messages, a different
                // size range each round (as a game streams in new content).
                let size = 96 * 1024 + round * 160 * 1024;
                let batch: Vec<Vec<u8>> =
                    (0..24 * MB / size).map(|i| vec![(round * 31 + i) as u8; size + i * 64]).collect();
                let live: usize = batch.iter().map(Vec::len).sum();
                to_world.send(batch).unwrap();
                wait_freed.recv().unwrap();
                // Nothing allocated here since: the freed messages still count.
                let before = heap_sample::take();
                assert!(
                    before.used >= base.used + live / 2,
                    "round {round}: expected the freed burst to stay counted until a collect ({} -> {})",
                    base.used,
                    before.used
                );
                network_tick();
                let after = heap_sample::take();
                assert!(
                    after.used <= base.used + MB && after.committed <= base.committed + 2 * MB,
                    "round {round}: tick left used {} committed {} (base {} / {})",
                    after.used,
                    after.committed,
                    base.used,
                    base.committed
                );
            }
            drop(to_world);
            world.join().unwrap();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn between_batches_preserves_live_allocations_under_repeated_calls() {
        let mut live: Vec<Vec<u8>> = (0..16).map(|i| vec![i as u8 ^ 0x5a; 4096]).collect();
        let transient: Vec<Vec<u8>> = (0..32).map(|_| vec![0xa5u8; 16 * 1024]).collect();
        drop(transient);
        for _ in 0..8 {
            between_batches();
        }
        for (i, block) in live.iter_mut().enumerate() {
            assert!(block.iter().all(|&b| b == (i as u8 ^ 0x5a)));
            block[0] = i as u8;
        }
    }

    /// See `mlua::luau_pages` (Rove's patch to the vendored mlua allocator).
    #[cfg(all(target_os = "linux", feature = "rust-host"))]
    mod luau_pages {
        use mlua::luau_pages::*;

        #[test]
        fn luau_page_release_takes_only_whole_os_pages_inside_past_the_start() {
            let page = 4096;
            assert_eq!(interior(0x10000, 16 * 1024 - 24, page), Some((0x11000, 0x2000)));
            assert_eq!(interior(0x10000, 32 * 1024 - 24, page), Some((0x11000, 0x6000)));
            assert_eq!(interior(0x10010, 16 * 1024 - 24, page), Some((0x11000, 0x2000)));
            assert_eq!(interior(0x10fd0, 16 * 1024 - 24, page), Some((0x12000, 0x2000)));
            assert_eq!(interior(0x10000, 16 * 1024, page), None, "not a Luau page size");
            assert_eq!(interior(0x10000, 16 * 1024 - 24, 16384), None, "no whole page inside");
            assert_eq!(interior(0x10000, 16 * 1024 - 24, usize::MAX), None, "turned off");
            for start in (0x10000..0x12000).step_by(8) {
                for size in PAGE_SIZES {
                    if let Some((at, len)) = interior(start, size, page) {
                        assert!(at >= start + KEEP && at + len <= start + size && at % page == 0 && len % page == 0);
                    }
                }
            }
        }

        #[test]
        fn a_released_luau_page_is_reusable_and_keeps_its_start() {
            let page = os_page();
            if page == usize::MAX {
                return;
            }
            let layout = std::alloc::Layout::from_size_align(PAGE_SIZES[0], 16).unwrap();
            unsafe {
                let block = std::alloc::alloc(layout);
                std::ptr::write_bytes(block, 0xab, PAGE_SIZES[0]);
                release_interior(block.cast(), PAGE_SIZES[0]);
                let (at, len) = interior(block as usize, PAGE_SIZES[0], page).unwrap();
                assert!((0..KEEP).all(|i| *block.add(i) == 0xab));
                assert!((at..at + len).all(|a| *(a as *const u8) == 0));
                std::ptr::write_bytes(block, 0xcd, PAGE_SIZES[0]);
                assert!((0..PAGE_SIZES[0]).all(|i| *block.add(i) == 0xcd));
                std::alloc::dealloc(block, layout);
            }
        }
    }
}
