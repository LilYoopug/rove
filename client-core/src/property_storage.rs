//! cold property bytes can live in a temp file to save some ram.
//! Rust hosts use a 1 MiB read cache; other consumers keep bytes in memory.
//! ROVE_PROPERTY_CACHE_MIB=0..16 overrides the cache (0 disables paging).
//! The private temporary backing file is unlinked right away on unix.
//! the bytes stay lossless. no credentials or network traffic go through here.
//! Each backing page counts the live values that touch it. A page whose count
//! reaches zero is hole-punched (Linux), so the file's disk use follows the
//! live values instead of everything ever written, and written pages are
//! dropped from the page cache (which the kernel charges to our cgroup).
use std::{
    borrow::Cow,
    sync::{Arc, OnceLock},
};

pub fn statistics() -> serde_json::Value {
    #[cfg(any(unix, windows))]
    {
        paged::statistics()
    }
    #[cfg(not(any(unix, windows)))]
    {
        serde_json::json!({"supported":false,"stores":0})
    }
}

#[derive(Debug)]
pub(crate) enum StoredBytes {
    Memory(Arc<[u8]>),
    #[cfg(any(unix, windows))]
    Paged {
        store: Arc<paged::Store>,
        offset: u32,
        length: u32,
    },
}

impl Clone for StoredBytes {
    fn clone(&self) -> Self {
        match self {
            Self::Memory(bytes) => Self::Memory(Arc::clone(bytes)),
            #[cfg(any(unix, windows))]
            Self::Paged {
                store,
                offset,
                length,
            } => {
                // Every live copy holds its own count on the pages it covers.
                store.retain(*offset, *length);
                Self::Paged {
                    store: Arc::clone(store),
                    offset: *offset,
                    length: *length,
                }
            }
        }
    }
}

impl Drop for StoredBytes {
    fn drop(&mut self) {
        #[cfg(any(unix, windows))]
        if let Self::Paged {
            store,
            offset,
            length,
        } = self
        {
            store.release(*offset, *length);
        }
    }
}

impl StoredBytes {
    pub fn new(bytes: Vec<u8>) -> Self {
        if bytes.is_empty() {
            static EMPTY: OnceLock<Arc<[u8]>> = OnceLock::new();
            return Self::Memory(Arc::clone(EMPTY.get_or_init(|| Arc::from([] as [u8; 0]))));
        }
        #[cfg(any(unix, windows))]
        if bytes.len() >= 64 {
            if let Some(store) = paged::current() {
                match store.append(&bytes) {
                    Ok(offset) => {
                        return Self::Paged {
                            store,
                            offset,
                            length: bytes.len() as u32,
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::StorageFull => {
                        if let Some(fresh) = paged::rotate() {
                            if let Ok(offset) = fresh.append(&bytes) {
                                return Self::Paged {
                                    store: fresh,
                                    offset,
                                    length: bytes.len() as u32,
                                };
                            }
                        }
                        paged::record_memory_fallback(bytes.len());
                    }
                    Err(_) => paged::record_memory_fallback(bytes.len()),
                }
            }
        }
        Self::Memory(bytes.into())
    }
    pub fn len(&self) -> usize {
        match self {
            Self::Memory(bytes) => bytes.len(),
            #[cfg(any(unix, windows))]
            Self::Paged { length, .. } => *length as usize,
        }
    }
    pub fn read(&self) -> Cow<'_, [u8]> {
        match self {
            Self::Memory(bytes) => Cow::Borrowed(bytes),
            #[cfg(any(unix, windows))]
            Self::Paged {
                store,
                offset,
                length,
            } => Cow::Owned(
                store
                    .read(*offset, *length)
                    .expect("private property storage read failed"),
            ),
        }
    }
    #[cfg(test)]
    pub fn shares_backing(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Memory(a), Self::Memory(b)) => Arc::ptr_eq(a, b),
            #[cfg(any(unix, windows))]
            (
                Self::Paged {
                    store: a,
                    offset: ao,
                    length: al,
                },
                Self::Paged {
                    store: b,
                    offset: bo,
                    length: bl,
                },
            ) => Arc::ptr_eq(a, b) && ao == bo && al == bl,
            #[allow(unreachable_patterns)]
            _ => false,
        }
    }
}

/// Bytes kept for the session but read rarely (a script's bytecode is read
/// when the script loads): in the private backing file when paging is on,
/// otherwise in memory. Reads bypass the read cache, so reading one does not
/// pull neighbouring pages into memory and keep them there.
#[derive(Clone, Debug)]
pub struct ColdBytes(StoredBytes);

impl ColdBytes {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(StoredBytes::new(bytes))
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.len() == 0
    }
    /// Whether the bytes are in the backing file (not in memory).
    pub fn is_paged(&self) -> bool {
        #[cfg(any(unix, windows))]
        if let StoredBytes::Paged { .. } = self.0 {
            return true;
        }
        false
    }
    pub fn read(&self) -> Cow<'_, [u8]> {
        match &self.0 {
            StoredBytes::Memory(bytes) => Cow::Borrowed(bytes),
            #[cfg(any(unix, windows))]
            StoredBytes::Paged { store, offset, length } => Cow::Owned(
                store
                    .read_uncached(*offset, *length)
                    .expect("private property storage read failed"),
            ),
        }
    }
}

#[cfg(any(unix, windows))]
mod paged {
    #[cfg(unix)]
    use std::os::{
        fd::FromRawFd,
        unix::{ffi::OsStrExt, fs::FileExt},
    };
    use std::{
        cell::RefCell,
        collections::VecDeque,
        fs::File,
        io,
        sync::{
            atomic::{AtomicU64, Ordering},
            Arc, Mutex, OnceLock, Weak,
        },
    };

    #[cfg(windows)]
    #[derive(Debug)]
    struct TemporaryDirectory(std::path::PathBuf);
    #[cfg(windows)]
    impl Drop for TemporaryDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir(&self.0);
        }
    }
    #[cfg(windows)]
    fn write_all_at(mut file: &File, bytes: &[u8], offset: u64) -> io::Result<()> {
        use std::io::{Seek, SeekFrom, Write};
        // Every operation is inside Store's mutex, including the file cursor.
        file.seek(SeekFrom::Start(offset))?;
        file.write_all(bytes)
    }
    #[cfg(unix)]
    fn write_all_at(file: &File, bytes: &[u8], offset: u64) -> io::Result<()> {
        file.write_all_at(bytes, offset)
    }
    #[cfg(windows)]
    fn read_exact_at(mut file: &File, bytes: &mut [u8], offset: u64) -> io::Result<()> {
        use std::io::{Read, Seek, SeekFrom};
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(bytes)
    }
    #[cfg(unix)]
    fn read_exact_at(file: &File, bytes: &mut [u8], offset: u64) -> io::Result<()> {
        file.read_exact_at(bytes, offset)
    }
    // Smaller pages mean a cold read maps only the bytes it needs instead of
    // pulling 64 KiB into the read cache at a time.
    const PAGE: usize = 16 * 1024;
    const MAX_FILE: usize = 100 * 1024 * 1024;
    thread_local! { static CURRENT: RefCell<Weak<Store>> = const { RefCell::new(Weak::new()) }; }
    static STORES: OnceLock<Mutex<Vec<Weak<Store>>>> = OnceLock::new();
    static MEMORY_FALLBACKS: AtomicU64 = AtomicU64::new(0);
    static MEMORY_FALLBACK_BYTES: AtomicU64 = AtomicU64::new(0);
    static CREATE_FAILURES: AtomicU64 = AtomicU64::new(0);
    static PUNCHED_PAGES: AtomicU64 = AtomicU64::new(0);
    static PUNCH_FAILURES: AtomicU64 = AtomicU64::new(0);
    static SKIPPED_PAGES: AtomicU64 = AtomicU64::new(0);
    // A written page is dirty until the kernel writes it back, and the kernel
    // only drops clean pages. Each commit starts the new page's writeback and
    // drops the page written `CACHE_LAG` pages earlier (clean by then); every
    // `CACHE_SWEEP` commits the whole written range is dropped once more for
    // pages that were still under writeback the first time.
    const CACHE_LAG: u64 = 64 * PAGE as u64;
    const CACHE_SWEEP: u64 = 1024;

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn drop_cached(file: &File, offset: u64, length: u64) {
        use std::os::fd::AsRawFd;
        if length == 0 {
            return;
        }
        // Advice only: on failure the pages stay cached, as before.
        unsafe {
            libc::posix_fadvise(
                file.as_raw_fd(),
                offset as libc::off_t,
                length as libc::off_t,
                libc::POSIX_FADV_DONTNEED,
            );
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    fn drop_cached(_file: &File, _offset: u64, _length: u64) {}

    /// Free the disk blocks (and page cache) of one page nothing reads again.
    /// The file keeps its size, so offsets after the page are unchanged.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn punch(file: &File, offset: u64) -> bool {
        use std::os::fd::AsRawFd;
        unsafe {
            libc::fallocate(
                file.as_raw_fd(),
                libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE,
                offset as libc::off_t,
                PAGE as libc::off_t,
            ) == 0
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    fn punch(_file: &File, _offset: u64) -> bool {
        false
    }

    const PUNCH_SUPPORTED: bool = cfg!(any(target_os = "linux", target_os = "android"));

    fn page_span(offset: u32, length: u32) -> std::ops::Range<usize> {
        let first = offset as usize / PAGE;
        let last = (offset as usize + (length as usize).max(1) - 1) / PAGE;
        first..last + 1
    }

    pub(super) fn record_memory_fallback(bytes: usize) {
        MEMORY_FALLBACKS.fetch_add(1, Ordering::Relaxed);
        MEMORY_FALLBACK_BYTES.fetch_add(bytes as u64, Ordering::Relaxed);
    }

    pub(super) fn statistics() -> serde_json::Value {
        let mut stores = 0usize;
        let mut backing = 0u64;
        let mut cached = 0usize;
        let mut active = 0usize;
        let mut live_pages = 0usize;
        let mut allocated = 0u64;
        if let Some(registry) = STORES.get() {
            let mut registry = registry.lock().unwrap_or_else(|e| e.into_inner());
            registry.retain(|entry| entry.strong_count() > 0);
            for store in registry.iter().filter_map(Weak::upgrade) {
                let inner = store.inner.lock().unwrap_or_else(|e| e.into_inner());
                stores += 1;
                backing += inner.committed;
                active += inner.active.capacity();
                live_pages += inner.live.iter().filter(|count| **count > 0).count();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    allocated += inner.file.metadata().map_or(0, |m| m.blocks() * 512);
                }
                cached += inner
                    .cache
                    .iter()
                    .map(|(_, page)| page.len())
                    .sum::<usize>();
            }
        }
        serde_json::json!({"supported":true,"stores":stores,"disk_backing_bytes":backing,
            "read_cache_bytes":cached,"write_buffer_bytes":active,
            "live_backing_pages":live_pages,"disk_allocated_bytes":allocated,
            "punched_bytes":PUNCHED_PAGES.load(Ordering::Relaxed) * PAGE as u64,
            "punch_failures":PUNCH_FAILURES.load(Ordering::Relaxed),
            "dead_before_write_bytes":SKIPPED_PAGES.load(Ordering::Relaxed) * PAGE as u64,
            "memory_fallback_events":MEMORY_FALLBACKS.load(Ordering::Relaxed),
            "memory_fallback_bytes":MEMORY_FALLBACK_BYTES.load(Ordering::Relaxed),
            "backing_create_failures":CREATE_FAILURES.load(Ordering::Relaxed)})
    }

    #[derive(Debug)]
    pub(crate) struct Store {
        inner: Mutex<Inner>,
        capacity: usize,
    }
    #[derive(Debug)]
    struct Inner {
        file: File,
        committed: u64,
        active: Vec<u8>,
        cache: VecDeque<(u64, Box<[u8]>)>,
        // Live values touching each page (copies count separately). A page
        // at zero is never read again: it is punched once written, or never
        // written at all if it dies in the write buffer.
        live: Vec<u32>,
        commits: u64,
        // File is declared first: its delete-on-close handle closes before the
        // directory is removed. A killed process still loses the backing file.
        #[cfg(windows)]
        _directory: TemporaryDirectory,
    }

    impl Inner {
        fn commit_active(&mut self) -> io::Result<()> {
            let page = self.committed;
            if self.live[page as usize / PAGE] == 0 {
                // Every value in it died while it was buffered: leave a hole.
                SKIPPED_PAGES.fetch_add(1, Ordering::Relaxed);
            } else {
                write_all_at(&self.file, &self.active, page)?;
                drop_cached(&self.file, page, PAGE as u64);
            }
            self.committed += PAGE as u64;
            self.active.clear();
            self.commits += 1;
            if self.commits % CACHE_SWEEP == 0 {
                drop_cached(&self.file, 0, self.committed.saturating_sub(CACHE_LAG));
            } else if page >= CACHE_LAG {
                drop_cached(&self.file, page - CACHE_LAG, PAGE as u64);
            }
            Ok(())
        }

        fn release_span(&mut self, span: std::ops::Range<usize>) {
            let written = (self.committed / PAGE as u64) as usize;
            for page in span {
                let count = &mut self.live[page];
                debug_assert!(*count > 0, "property page released more than retained");
                *count = count.saturating_sub(1);
                if *count == 0 && page < written {
                    let at = (page * PAGE) as u64;
                    if let Some(index) = self.cache.iter().position(|(key, _)| *key == at) {
                        self.cache.remove(index);
                    }
                    if PUNCH_SUPPORTED {
                        let counter = if punch(&self.file, at) {
                            &PUNCHED_PAGES
                        } else {
                            &PUNCH_FAILURES
                        };
                        counter.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
    }

    fn cache_limit() -> usize {
        static LIMIT: OnceLock<usize> = OnceLock::new();
        *LIMIT.get_or_init(|| {
            std::env::var("ROVE_PROPERTY_CACHE_MIB")
                .ok()
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|v| (0..=16).contains(v))
                .unwrap_or(if cfg!(feature = "paged-properties") { 1 } else { 0 })
                * 1024
                * 1024
        })
    }

    fn create_and_register(limit: usize) -> Option<Arc<Store>> {
        let store = match Store::new(limit) {
            Ok(store) => Arc::new(store),
            Err(_) => {
                CREATE_FAILURES.fetch_add(1, Ordering::Relaxed);
                return None;
            }
        };
        let mut registry = STORES
            .get_or_init(|| Mutex::new(Vec::new()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        registry.retain(|entry| entry.strong_count() > 0);
        registry.push(Arc::downgrade(&store));
        Some(store)
    }

    pub(super) fn current() -> Option<Arc<Store>> {
        let limit = cache_limit();
        if limit == 0 {
            return None;
        }
        CURRENT.with(|slot| {
            if let Some(store) = slot.borrow().upgrade() {
                return Some(store);
            }
            let store = create_and_register(limit)?;
            *slot.borrow_mut() = Arc::downgrade(&store);
            Some(store)
        })
    }

    /// Replace the thread's active backing store when the current one hits
    /// `MAX_FILE`. Existing `StoredBytes` keep their old `Arc<Store>` until
    /// dropped, so long-lived sessions don't permanently fall back to RAM.
    pub(super) fn rotate() -> Option<Arc<Store>> {
        let limit = cache_limit();
        if limit == 0 {
            return None;
        }
        CURRENT.with(|slot| {
            let store = create_and_register(limit)?;
            *slot.borrow_mut() = Arc::downgrade(&store);
            Some(store)
        })
    }

    impl Store {
        pub(super) fn new(capacity: usize) -> io::Result<Self> {
            #[cfg(unix)]
            let file = {
                // mkstemp creates mode 0600; unlink before exposing the descriptor.
                // The OS reclaims it even if the client crashes or is terminated.
                let path = std::env::temp_dir().join("rove-properties-XXXXXX");
                let mut name = path.as_os_str().as_bytes().to_vec();
                name.push(0);
                let descriptor = unsafe { libc::mkstemp(name.as_mut_ptr().cast()) };
                if descriptor < 0 {
                    return Err(io::Error::last_os_error());
                }
                let file = unsafe { File::from_raw_fd(descriptor) };
                if unsafe { libc::unlink(name.as_ptr().cast()) } != 0 {
                    return Err(io::Error::last_os_error());
                }
                // The backing must not be inherited by child tools.
                if unsafe { libc::fcntl(descriptor, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
                    return Err(io::Error::last_os_error());
                }
                file
            };
            #[cfg(windows)]
            let (file, directory) = {
                let mut bytes = [0; 16];
                crate::entropy::fill(&mut bytes)?;
                let name: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
                let path = std::env::temp_dir().join(format!("rove-properties-{name}"));
                drop(crate::windows_private::create_directory(&path)?);
                let directory = TemporaryDirectory(path);
                let file = crate::windows_private::create_file(&directory.0.join("data"), true)?;
                (file, directory)
            };
            Ok(Self {
                inner: Mutex::new(Inner {
                    file,
                    committed: 0,
                    active: Vec::with_capacity(PAGE),
                    cache: VecDeque::new(),
                    live: Vec::new(),
                    commits: 0,
                    #[cfg(windows)]
                    _directory: directory,
                }),
                capacity: (capacity / PAGE).max(1) * PAGE,
            })
        }

        pub(super) fn append(&self, bytes: &[u8]) -> io::Result<u32> {
            let mut inner = self
                .inner
                .lock()
                .map_err(|_| io::Error::other("property storage lock poisoned"))?;
            let offset = inner.committed as usize + inner.active.len();
            if bytes.len() > MAX_FILE.saturating_sub(offset) {
                return Err(io::Error::new(
                    io::ErrorKind::StorageFull,
                    "property backing limit exceeded",
                ));
            }
            // Count the new value before any of its pages can be committed,
            // so a page it fills is never taken for dead.
            let span = page_span(offset as u32, bytes.len() as u32);
            if inner.live.len() < span.end {
                inner.live.resize(span.end, 0);
            }
            for page in span.clone() {
                inner.live[page] += 1;
            }
            let mut remaining = bytes;
            while !remaining.is_empty() {
                if inner.active.len() == PAGE {
                    if let Err(error) = inner.commit_active() {
                        inner.release_span(span);
                        return Err(error);
                    }
                }
                let take = (PAGE - inner.active.len()).min(remaining.len());
                inner.active.extend_from_slice(&remaining[..take]);
                remaining = &remaining[take..];
            }
            Ok(offset as u32)
        }

        /// Another live copy of the value at `offset` (StoredBytes::clone).
        pub(super) fn retain(&self, offset: u32, length: u32) {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            for page in page_span(offset, length) {
                inner.live[page] += 1;
            }
        }

        /// A copy of the value at `offset` was dropped.
        pub(super) fn release(&self, offset: u32, length: u32) {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.release_span(page_span(offset, length));
        }

        #[cfg(test)]
        fn live_counts(&self) -> Vec<u32> {
            self.inner.lock().unwrap().live.clone()
        }

        /// `read` without the read cache: the bytes come straight from the
        /// file (or the write buffer) and no page is kept afterwards.
        pub(super) fn read_uncached(&self, offset: u32, length: u32) -> io::Result<Vec<u8>> {
            let inner = self
                .inner
                .lock()
                .map_err(|_| io::Error::other("property storage lock poisoned"))?;
            let start = u64::from(offset);
            let end = start + u64::from(length);
            if end > inner.committed + inner.active.len() as u64 {
                return Err(io::Error::other(
                    "property storage read exceeds committed range",
                ));
            }
            let mut output = vec![0; length as usize];
            let in_file = end.min(inner.committed).saturating_sub(start) as usize;
            if in_file > 0 {
                read_exact_at(&inner.file, &mut output[..in_file], start)?;
                let from = start / PAGE as u64 * PAGE as u64;
                let to = (start + in_file as u64).div_ceil(PAGE as u64) * PAGE as u64;
                drop_cached(&inner.file, from, to.min(inner.committed) - from);
            }
            if in_file < output.len() {
                let from = (start + in_file as u64 - inner.committed) as usize;
                let rest = output.len() - in_file;
                output[in_file..].copy_from_slice(&inner.active[from..from + rest]);
            }
            Ok(output)
        }

        pub(super) fn read(&self, offset: u32, length: u32) -> io::Result<Vec<u8>> {
            let mut inner = self
                .inner
                .lock()
                .map_err(|_| io::Error::other("property storage lock poisoned"))?;
            let end = u64::from(offset) + u64::from(length);
            if end > inner.committed + inner.active.len() as u64 {
                return Err(io::Error::other(
                    "property storage read exceeds committed range",
                ));
            }
            let mut output = Vec::with_capacity(length as usize);
            let mut position = u64::from(offset);
            while position < end {
                if position >= inner.committed {
                    let start = (position - inner.committed) as usize;
                    output
                        .extend_from_slice(&inner.active[start..start + (end - position) as usize]);
                    break;
                }
                let page = position / PAGE as u64 * PAGE as u64;
                let entry =
                    if let Some(index) = inner.cache.iter().position(|(key, _)| *key == page) {
                        inner
                            .cache
                            .remove(index)
                            .expect("existing property cache page")
                    } else {
                        // Evict before reading so a miss never retains capacity+1 pages.
                        while inner.cache.len() * PAGE >= self.capacity {
                            inner.cache.pop_front();
                        }
                        let mut data = vec![0; PAGE].into_boxed_slice();
                        read_exact_at(&inner.file, &mut data, page)?;
                        // The read cache keeps its own copy of the page.
                        drop_cached(&inner.file, page, PAGE as u64);
                        (page, data)
                    };
                let start = (position - page) as usize;
                let take = (PAGE - start).min((end - position) as usize);
                output.extend_from_slice(&entry.1[start..start + take]);
                position += take as u64;
                inner.cache.push_back(entry);
            }
            Ok(output)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::property_storage::StoredBytes;

        fn stored(store: &Arc<Store>, bytes: &[u8]) -> StoredBytes {
            let offset = store.append(bytes).unwrap();
            StoredBytes::Paged {
                store: Arc::clone(store),
                offset,
                length: bytes.len() as u32,
            }
        }

        struct Rng(u64);
        impl Rng {
            fn next(&mut self) -> u64 {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                self.0
            }
            fn below(&mut self, n: usize) -> usize {
                (self.next() % n as u64) as usize
            }
        }

        #[cfg(unix)]
        fn allocated(store: &Store) -> u64 {
            use std::os::unix::fs::MetadataExt;
            store.inner.lock().unwrap().file.metadata().unwrap().blocks() * 512
        }

        /// Page-cache pages the kernel holds for the backing file.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        fn resident(store: &Store) -> u64 {
            use std::os::fd::AsRawFd;
            let inner = store.inner.lock().unwrap();
            let length = inner.committed as usize;
            if length == 0 {
                return 0;
            }
            let size = inner.file.metadata().unwrap().len() as usize;
            let length = length.min(size);
            let os_page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
            unsafe {
                let map = libc::mmap(
                    std::ptr::null_mut(),
                    length,
                    libc::PROT_READ,
                    libc::MAP_SHARED,
                    inner.file.as_raw_fd(),
                    0,
                );
                assert_ne!(map, libc::MAP_FAILED);
                let mut vector = vec![0u8; length.div_ceil(os_page)];
                assert_eq!(libc::mincore(map, length, vector.as_mut_ptr()), 0);
                libc::munmap(map, length);
                vector.iter().filter(|b| **b & 1 != 0).count() as u64 * os_page as u64
            }
        }

        const METADATA_SLACK: usize = 64 * 1024;

        fn punching_works() -> bool {
            PUNCH_SUPPORTED && {
                let probe = Store::new(PAGE).unwrap();
                let inner = probe.inner.lock().unwrap();
                write_all_at(&inner.file, &[1; PAGE], 0).unwrap();
                punch(&inner.file, 0)
            }
        }

        #[test]
        fn random_frees_punch_exactly_the_dead_pages() {
            let store = Arc::new(Store::new(PAGE * 4).unwrap());
            let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
            let mut live: Vec<(StoredBytes, Vec<u8>)> = Vec::new();
            let punches = punching_works();
            for step in 0..6000 {
                match rng.below(10) {
                    0..=4 => {
                        let limit = if rng.below(8) == 0 { 50_000 } else { 3000 };
                        let length = 64 + rng.below(limit);
                        let seed = rng.next() as u8;
                        let bytes = (0..length)
                            .map(|n| (n as u8).wrapping_mul(31).wrapping_add(seed))
                            .collect::<Vec<_>>();
                        live.push((stored(&store, &bytes), bytes));
                    }
                    5 if !live.is_empty() => {
                        let index = rng.below(live.len());
                        let copy = (live[index].0.clone(), live[index].1.clone());
                        live.push(copy);
                    }
                    _ if !live.is_empty() => {
                        let index = rng.below(live.len());
                        live.swap_remove(index);
                    }
                    _ => {}
                }
                if step % 500 == 499 {
                    // Counts are exactly the live copies on each page.
                    let mut expected = vec![0u32; store.live_counts().len()];
                    for (value, _) in &live {
                        let StoredBytes::Paged { offset, length, .. } = value else {
                            unreachable!()
                        };
                        for page in page_span(*offset, *length) {
                            expected[page] += 1;
                        }
                    }
                    assert_eq!(store.live_counts(), expected, "step {step}");
                    for (value, bytes) in &live {
                        assert_eq!(value.read().as_ref(), bytes.as_slice());
                        let StoredBytes::Paged { offset, length, .. } = value else {
                            unreachable!()
                        };
                        assert_eq!(&store.read_uncached(*offset, *length).unwrap(), bytes);
                    }
                    #[cfg(unix)]
                    if punches {
                        let written = (store.inner.lock().unwrap().committed / PAGE as u64) as usize;
                        let live_written = expected[..written].iter().filter(|c| **c > 0).count();
                        // Slack: ext4 counts its extent-tree blocks too.
                        assert!(
                            allocated(&store) <= (live_written * PAGE + METADATA_SLACK) as u64,
                            "step {step}: {} allocated, {live_written} live pages",
                            allocated(&store)
                        );
                    }
                }
            }
            assert!(store.inner.lock().unwrap().committed > 20 * PAGE as u64);
            live.clear();
            assert!(store.live_counts().iter().all(|count| *count == 0));
            assert!(store.inner.lock().unwrap().cache.is_empty());
            #[cfg(unix)]
            if punches {
                assert!(allocated(&store) <= METADATA_SLACK as u64);
            }
        }

        /// Property churn as in a busy game: a bounded set of live values is
        /// rewritten again and again. The file's length grows with every
        /// write; its disk blocks and page cache must stay with the live set.
        #[test]
        fn churn_keeps_disk_and_page_cache_bounded_by_live_values() {
            let store = Arc::new(Store::new(PAGE * 64).unwrap());
            let mut rng = Rng(42);
            let mut window: VecDeque<StoredBytes> = VecDeque::new();
            let mut window_bytes = 0usize;
            let mut pinned = Vec::new();
            const LIVE: usize = 2 * 1024 * 1024;
            const TOTAL: u64 = 48 * 1024 * 1024;
            let mut peak_allocated = 0u64;
            while store.inner.lock().unwrap().committed < TOTAL {
                let length = 64 + rng.below(6000);
                let value = stored(&store, &vec![rng.next() as u8; length]);
                window_bytes += length;
                // Most values are replaced soon; a few stay for long.
                if rng.below(200) == 0 {
                    pinned.push(value.clone());
                }
                window.push_back(value);
                while window_bytes > LIVE {
                    let old = window.pop_front().unwrap();
                    window_bytes -= old.len();
                }
                #[cfg(unix)]
                {
                    peak_allocated = peak_allocated.max(allocated(&store));
                }
            }
            let committed = store.inner.lock().unwrap().committed;
            assert!(!pinned.is_empty());
            let live_pages = store.live_counts().iter().filter(|c| **c > 0).count() as u64;
            #[cfg(any(target_os = "linux", target_os = "android"))]
            let cached = resident(&store);
            #[cfg(not(any(target_os = "linux", target_os = "android")))]
            let cached = 0;
            eprintln!(
                "PROPERTY_SOAK written={committed} live_pages_bytes={} allocated_end={} \
                 allocated_peak={peak_allocated} page_cache={cached}",
                live_pages * PAGE as u64,
                {
                    #[cfg(unix)]
                    {
                        allocated(&store)
                    }
                    #[cfg(not(unix))]
                    {
                        0
                    }
                }
            );
            #[cfg(unix)]
            if punching_works() {
                // Before: allocated == committed (48 MiB). Now: the live set
                // (about 2 MiB plus the pages the long-lived copies pin).
                assert!(allocated(&store) <= live_pages * PAGE as u64 + METADATA_SLACK as u64);
                assert!(peak_allocated < committed / 4, "{peak_allocated} of {committed}");
                assert!(cached <= allocated(&store) + CACHE_LAG + PAGE as u64);
            }
        }
        #[test]
        fn uncached_reads_match_cached_reads_and_keep_no_pages() {
            let store = Store::new(PAGE * 4).unwrap();
            let mut rows = Vec::new();
            // Rows that start in the file and end in the write buffer, wholly
            // in the file, and wholly in the buffer.
            for index in 0..9 {
                let bytes = (0..5000 + index * 1000)
                    .map(|n| ((n * 31 + index) % 253) as u8)
                    .collect::<Vec<_>>();
                rows.push((store.append(&bytes).unwrap(), bytes));
            }
            assert!(store.inner.lock().unwrap().committed > 0);
            for (offset, bytes) in &rows {
                assert_eq!(store.read_uncached(*offset, bytes.len() as u32).unwrap(), *bytes);
            }
            assert!(store.inner.lock().unwrap().cache.is_empty());
            for (offset, bytes) in &rows {
                assert_eq!(store.read(*offset, bytes.len() as u32).unwrap(), *bytes);
            }
            let end = {
                let inner = store.inner.lock().unwrap();
                inner.committed as u32 + inner.active.len() as u32
            };
            assert!(store.read_uncached(end, 1).is_err());
        }

        #[test]
        fn bounded_cache_preserves_cross_page_reads_and_concurrent_appends() {
            let store = Arc::new(Store::new(PAGE * 2).unwrap());
            let mut rows = Vec::new();
            for index in 0..80 {
                let bytes = (0..4097)
                    .map(|n| ((n * 29 + index) % 251) as u8)
                    .collect::<Vec<_>>();
                rows.push((store.append(&bytes).unwrap(), bytes));
            }
            let reader = store.clone();
            let worker = std::thread::spawn(move || {
                for (offset, bytes) in rows.iter().rev() {
                    assert_eq!(reader.read(*offset, bytes.len() as u32).unwrap(), *bytes);
                    assert!(reader.inner.lock().unwrap().cache.len() * PAGE <= PAGE * 2);
                }
            });
            for _ in 0..20 {
                store.append(&vec![254; 9000]).unwrap();
            }
            worker.join().unwrap();
            assert!(store.read(u32::MAX, 1).is_err());
            assert!(store.read(0, u32::MAX).is_err());
        }

        #[cfg(windows)]
        #[test]
        fn backing_is_private_and_removed_with_last_owner() {
            let store = Arc::new(Store::new(PAGE).unwrap());
            let directory = store.inner.lock().unwrap()._directory.0.clone();
            assert!(
                crate::windows_private::open_read(&directory.join("data"), MAX_FILE as u64).is_ok()
            );
            let owner = store.clone();
            drop(store);
            assert!(directory.join("data").exists());
            drop(owner);
            assert!(!directory.exists());
        }

        #[test]
        #[cfg(unix)]
        fn backing_is_private_unlinked_and_closes_with_last_owner() {
            use std::os::fd::AsRawFd;
            use std::os::unix::fs::MetadataExt;
            let store = Store::new(PAGE).unwrap();
            let inner = store.inner.lock().unwrap();
            let metadata = inner.file.metadata().unwrap();
            assert_eq!(metadata.nlink(), 0);
            assert_eq!(metadata.mode() & 0o777, 0o600);
            assert_ne!(
                unsafe { libc::fcntl(inner.file.as_raw_fd(), libc::F_GETFD) } & libc::FD_CLOEXEC,
                0
            );
        }
    }
}
