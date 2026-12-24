//! The cold-page pass (`cold_file_pages`) may only drop pages that the file
//! still holds: never a private copy this process wrote, resident or swapped
//! out, and never a range that was unmapped and reused for other memory.

#![cfg(target_os = "linux")]

use super::{cold_file_pages, register_read_only_file, unmap_read_only_file};
use std::ffi::c_void;
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MADV_PAGEOUT: i32 = 21;

fn page() -> usize {
    // SAFETY: sysconf has no preconditions.
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize }
}

fn scratch_file(tag: &str, bytes: &[u8]) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "rove-cold-pages-{tag}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::write(&path, bytes).unwrap();
    path
}

/// A field of the smaps entry of the mapping that contains `addr`, in kB.
fn smaps_field(addr: usize, field: &str) -> Option<u64> {
    let smaps = std::fs::read_to_string("/proc/self/smaps").ok()?;
    let mut inside = false;
    for line in smaps.lines() {
        let mut parts = line.split_ascii_whitespace();
        let first = parts.next().unwrap_or("");
        if let Some((low, high)) = first.split_once('-').filter(|_| !first.ends_with(':')) {
            let low = usize::from_str_radix(low, 16).unwrap_or(0);
            let high = usize::from_str_radix(high, 16).unwrap_or(0);
            inside = low <= addr && addr < high;
        } else if inside && first.strip_suffix(':') == Some(field) {
            return parts.next()?.parse().ok();
        }
    }
    None
}

/// The main executable's PT_GNU_RELRO range: data the loader relocated and
/// then made read-only (the GOT, vtables, `.init_array`, `.fini_array`).
fn executable_relro() -> Option<(usize, usize)> {
    unsafe extern "C" fn main_program(
        info: *mut libc::dl_phdr_info,
        _size: libc::size_t,
        data: *mut c_void,
    ) -> libc::c_int {
        // SAFETY: a valid loader entry, and `data` is the option below.
        let (info, out) = unsafe { (&*info, &mut *data.cast::<Option<(usize, usize)>>()) };
        for index in 0..usize::from(info.dlpi_phnum) {
            // SAFETY: `dlpi_phdr` points at `dlpi_phnum` headers.
            let header = unsafe { &*info.dlpi_phdr.add(index) };
            if header.p_type == libc::PT_GNU_RELRO {
                let start = info.dlpi_addr as usize + header.p_vaddr as usize;
                *out = Some((start, start + header.p_memsz as usize));
            }
        }
        1
    }
    let mut out = None;
    // SAFETY: the callback writes only `out`, which outlives the call.
    unsafe { libc::dl_iterate_phdr(Some(main_program), (&mut out as *mut Option<(usize, usize)>).cast()) };
    out
}

fn plan() -> Vec<(usize, usize)> {
    let files = cold_file_pages::files();
    cold_file_pages::plan(&files).unwrap()
}

/// A private file mapping with one page this process wrote before it dropped
/// write permission: the layout of a library's relocated read-only data,
/// which the dynamic loader writes and then makes read-only. When the kernel
/// swaps that copy out, smaps reports `Anonymous: 0` and `Swap:` > 0; dropping
/// the mapping then brought back the file's bytes (for libgcc_s, the
/// unrelocated `.fini_array` offset `_dl_fini` called at exit).
#[test]
fn a_swapped_out_private_copy_of_a_read_only_file_page_survives_the_pass() {
    let page = page();
    let path = scratch_file("private-copy", &vec![0xaa; 2 * page]);
    let file = std::fs::File::open(&path).unwrap();
    // SAFETY: a fresh private mapping of an open regular file, written only
    // while it is writable and unmapped before the test returns.
    let base = unsafe {
        let base = libc::mmap(
            std::ptr::null_mut(),
            2 * page,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE,
            file.as_raw_fd(),
            0,
        );
        assert_ne!(base, libc::MAP_FAILED);
        std::ptr::write_bytes(base.cast::<u8>(), 0x55, page);
        assert_eq!(libc::mprotect(base, 2 * page, libc::PROT_READ), 0);
        base
    };
    let addr = base as usize;
    // Push the private copy to swap, as memory pressure would. Without swap
    // the page stays resident, and a pass must skip it all the same. A
    // registered range must not change that either.
    // SAFETY: advice on this test's own mapping; it never discards data.
    let _ = unsafe { libc::madvise(base, 2 * page, MADV_PAGEOUT) };
    let swapped = smaps_field(addr, "Swap").unwrap_or(0) > 0;
    if swapped {
        assert_eq!(smaps_field(addr, "Anonymous"), Some(0), "the copy left memory");
    }
    register_read_only_file(base.cast(), 2 * page);
    let planned = plan();
    cold_file_pages::release().unwrap();
    // SAFETY: the mapping is live and readable.
    let bytes = unsafe { std::slice::from_raw_parts(base.cast::<u8>(), 2 * page) };
    let first_page_kept = bytes[..page].iter().all(|b| *b == 0x55);
    let second_page_kept = bytes[page..].iter().all(|b| *b == 0xaa);
    // SAFETY: exactly the registered mapping, not read afterwards.
    unsafe { unmap_read_only_file(base.cast(), 2 * page) };
    let _ = std::fs::remove_file(&path);
    assert!(
        !planned.iter().any(|&(start, end)| start < addr + 2 * page && addr < end),
        "a mapping holding a private copy was planned (swapped out: {swapped})"
    );
    assert!(first_page_kept, "the pass dropped a private copy (swapped out: {swapped})");
    assert!(second_page_kept);
}

/// The executable's own relocated data is never a candidate, even when the
/// kernel has swapped all of it out; the pass takes only the executable's
/// unwritable segments.
#[test]
fn a_pass_takes_only_the_executables_unwritable_segments_never_its_relocated_data() {
    let page = page();
    let relro = executable_relro().expect("a PIE executable has a RELRO range");
    let segments = cold_file_pages::executable_read_only_segments();
    assert!(segments.len() >= 2, "code and read-only data: {segments:x?}");
    for &(start, end) in &segments {
        assert!(end <= relro.0 || relro.1 <= start, "RELRO inside an unwritable segment");
    }
    let relro_pages = (relro.0 & !(page - 1), (relro.1 + page - 1) & !(page - 1));
    // SAFETY: advice that never discards data (swap out what it can).
    let _ = unsafe {
        libc::madvise(relro_pages.0 as *mut c_void, relro_pages.1 - relro_pages.0, MADV_PAGEOUT)
    };
    let planned = plan();
    assert!(!planned.is_empty(), "the test binary's code is resident");
    for &(start, end) in &planned {
        assert!(end <= relro.0 || relro.1 <= start, "{start:#x}..{end:#x} overlaps RELRO");
        assert!(
            segments.iter().any(|&(low, high)| low <= start && end <= high),
            "{start:#x}..{end:#x} is outside the executable's unwritable segments"
        );
        assert_eq!(start % page, 0);
        assert_eq!(end % page, 0);
    }
    // Relocated pointers keep working after a pass.
    static NAMES: [&str; 3] = ["Workspace", "Players", "Lighting"];
    let call: fn(&str) -> usize = str::len;
    assert!(cold_file_pages::release().unwrap() > 0);
    assert_eq!(std::hint::black_box(&NAMES).iter().map(|n| call(n)).sum::<usize>(), 24);
}

/// A registered font mapping is dropped (its pages leave this process's
/// resident set and read back the same bytes) only while it is registered.
#[test]
fn registered_read_only_files_are_released_only_while_registered() {
    let page = page();
    let len = 8 * page;
    let bytes: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
    let path = scratch_file("font", &bytes);
    let file = std::fs::File::open(&path).unwrap();
    // SAFETY: a fresh read-only private mapping of an open regular file.
    let base = unsafe {
        libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_PRIVATE, file.as_raw_fd(), 0)
    };
    assert_ne!(base, libc::MAP_FAILED);
    let addr = base as usize;
    // SAFETY: the mapping is live and readable until it is unmapped below.
    let view = unsafe { std::slice::from_raw_parts(base.cast::<u8>(), len) };
    assert_eq!(view, &bytes[..]);
    let covered = |planned: &[(usize, usize)]| {
        planned.iter().any(|&(start, end)| start <= addr && addr + len <= end)
    };
    assert!(!covered(&plan()), "an unregistered mapping was planned");
    register_read_only_file(base.cast(), len);
    assert!(covered(&plan()));
    {
        // A VM made by an earlier test starts the background pass, which may
        // drop these pages at any time: hold the registry (a pass waits for
        // it) while the pages are read in and found resident.
        let _paused = cold_file_pages::files();
        assert_eq!(view, &bytes[..]);
        assert!(smaps_field(addr, "Rss").unwrap() > 0);
    }
    cold_file_pages::release().unwrap();
    assert_eq!(smaps_field(addr, "Rss"), Some(0), "the registered pages stayed resident");
    assert_eq!(view, &bytes[..]);
    // SAFETY: exactly the registered mapping; `view` is not used afterwards.
    unsafe { unmap_read_only_file(base.cast(), len) };
    assert!(!cold_file_pages::files().contains(&(addr, len)));
    let _ = std::fs::remove_file(&path);
}

/// A file mapping can be unmapped, and its addresses reused for heap memory,
/// while a pass runs. A pass must never zero memory it did not plan on:
/// registered mappings wait for a running pass before they are unmapped,
/// and unregistered ones are never candidates.
#[test]
fn memory_that_reuses_an_unmapped_file_range_is_never_dropped() {
    let page = page();
    let len = 16 * page;
    let path = scratch_file("reuse", &vec![0x11; len]);
    let stop = Arc::new(AtomicBool::new(false));
    let passes = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let mut passes = 0u32;
            while !stop.load(Ordering::Relaxed) || passes == 0 {
                cold_file_pages::release().unwrap();
                passes += 1;
            }
            passes
        })
    };
    let file = std::fs::File::open(&path).unwrap();
    let mut zeroed = 0;
    let mut rounds = 0u32;
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(800) {
        rounds += 1;
        let registered = rounds % 2 == 0;
        // SAFETY: fresh mappings owned by this loop and unmapped before the
        // next round; the anonymous one is written and read only here.
        unsafe {
            let font = libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_PRIVATE, file.as_raw_fd(), 0);
            assert_ne!(font, libc::MAP_FAILED);
            assert_eq!(*font.cast::<u8>(), 0x11);
            if registered {
                register_read_only_file(font.cast(), len);
                std::thread::yield_now();
                unmap_read_only_file(font.cast(), len);
            } else {
                libc::munmap(font, len);
            }
            let heap = libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            );
            assert_ne!(heap, libc::MAP_FAILED);
            std::ptr::write_bytes(heap.cast::<u8>(), 0x77, len);
            std::thread::yield_now();
            if std::slice::from_raw_parts(heap.cast::<u8>(), len).iter().any(|b| *b != 0x77) {
                zeroed += 1;
            }
            libc::munmap(heap, len);
        }
    }
    stop.store(true, Ordering::Relaxed);
    let passes = passes.join().unwrap();
    let _ = std::fs::remove_file(&path);
    assert_eq!(zeroed, 0, "a pass zeroed live memory {zeroed} times ({rounds} rounds, {passes} passes)");
}
