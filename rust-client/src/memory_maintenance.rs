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

pub(crate) fn between_batches() {
    configure_allocator_once();
    let now = Instant::now();
    thread_local! {
        static LAST_THREAD_COLLECT: Cell<Option<Instant>> = const { Cell::new(None) };
    }
    static PROCESS_RELIEF_GATE: ProcessIntervalGate = ProcessIntervalGate::new();

    if LAST_THREAD_COLLECT.with(|last| try_claim_thread_interval(last, now, THREAD_COLLECT_INTERVAL))
    {
        collect_thread_allocator();
    }
    if PROCESS_RELIEF_GATE.try_claim(now, PROCESS_RELIEF_INTERVAL) {
        relieve_os_allocator_zones();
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
