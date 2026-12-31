//! File-backed storage for large allocations in the big-integer library.
//!
//! The OS can evict dirty pages to a local scratch file. This is a paging
//! policy, not a hard RSS limit. A mapping is disposable and is never a
//! checkpoint. Small allocations always go straight to the system heap.
//!
//! Allocator paths use only atomic operations, stack storage and native OS
//! calls. Do not add formatting, heap allocations, Rust file/path operations,
//! logging, panics or mutexes to those paths.
use std::alloc::{GlobalAlloc, Layout, System};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering::Relaxed};
use std::sync::OnceLock;

const MIN_THRESHOLD: usize = 64 * 1024;
const MAX_ALIGN: usize = 4096;

struct Config {
    directory: platform::Directory,
    threshold: usize,
    heap_budget: u64,
}

static CONFIG: OnceLock<Config> = OnceLock::new();
// Account large System allocations from process startup. Enabling scratch
// after e.g. reading an argument cannot cause a pre-existing allocation
// to be debited from a counter that never saw its original allocation.
static HEAP: AtomicU64 = AtomicU64::new(0);
static COUNT: AtomicU64 = AtomicU64::new(0);
static TOTAL: AtomicU64 = AtomicU64::new(0);
static LIVE: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);
static FALLBACKS: AtomicU64 = AtomicU64::new(0);

// Track only active mappings. This lets the system heap keep its own layout
// and alignment, even for allocations made before enable() or after a failed
// disk reservation. No in-band headers or dynamically allocated bookkeeping.
static VIEWS: [AtomicPtr<u8>; 4096] = [const { AtomicPtr::new(ptr::null_mut()) }; 4096];

pub fn enable(dir: &Path, threshold_bytes: usize) -> Result<(), String> {
    enable_hybrid(dir, threshold_bytes, 0)
}

pub fn enable_hybrid(dir: &Path, threshold_bytes: usize, heap_budget: u64) -> Result<(), String> {
    if threshold_bytes < MIN_THRESHOLD {
        return Err("scratch threshold must be at least 64 KiB".into());
    }
    let directory = platform::open(dir)?;
    let probe = platform::map(&directory, MIN_THRESHOLD);
    if probe.is_null() {
        return Err(format!(
            "cannot reserve a scratch mapping in {}. Use a writable local drive with free space",
            dir.display()
        ));
    }
    // SAFETY: this probe is a new private mapping of exactly MIN_THRESHOLD
    // bytes. It has never been published to another thread or the allocator.
    unsafe { platform::unmap(probe, MIN_THRESHOLD) };
    CONFIG
        .set(Config {
            directory,
            threshold: threshold_bytes,
            heap_budget,
        })
        .map_err(|_| "scratch allocator already enabled".to_owned())
}

/// Successful reservations, cumulative bytes reserved and peak live bytes.
/// These are mapping sizes, not measurements of physical SSD writes or RSS.
pub fn stats() -> (u64, u64, u64) {
    (COUNT.load(Relaxed), TOTAL.load(Relaxed), PEAK.load(Relaxed))
}

pub fn fallbacks() -> u64 {
    FALLBACKS.load(Relaxed)
}

#[global_allocator]
static ALLOCATOR: Scratch = Scratch;

struct Scratch;

#[inline]
fn config(layout: Layout) -> Option<&'static Config> {
    if layout.size() < MIN_THRESHOLD || layout.align() > MAX_ALIGN {
        return None;
    }
    CONFIG.get().filter(|cfg| layout.size() >= cfg.threshold)
}

#[cold]
fn reserve(cfg: &Config, layout: Layout) -> *mut u8 {
    let address = platform::map(&cfg.directory, layout.size());
    if !address.is_null() {
        if address.addr() & (layout.align() - 1) == 0 {
            for slot in &VIEWS {
                if slot.load(Relaxed).is_null()
                    && slot
                        .compare_exchange(ptr::null_mut(), address, Relaxed, Relaxed)
                        .is_ok()
                {
                    let bytes = layout.size() as u64;
                    COUNT.fetch_add(1, Relaxed);
                    TOTAL.fetch_add(bytes, Relaxed);
                    let size = LIVE.fetch_add(bytes, Relaxed).wrapping_add(bytes);
                    PEAK.fetch_max(size, Relaxed);
                    return address;
                }
            }
        }
        // SAFETY: this mapping was never registered or shared.
        unsafe { platform::unmap(address, layout.size()) };
    }
    FALLBACKS.fetch_add(1, Relaxed);
    ptr::null_mut()
}

#[inline]
fn tracked(layout: Layout) -> u64 {
    if layout.size() < MIN_THRESHOLD { 0 } else { layout.size() as u64 }
}

#[inline]
fn credit(bytes: u64) {
    if bytes != 0 { HEAP.fetch_sub(bytes, Relaxed); }
}

// Reserve before allocating so two workers cannot both claim the last room.
// Include blocks below the mapping threshold, but never force them onto disk.
// This is a soft limit: GMP's own scratch and the OS cache are independent.
#[inline]
fn charge(bytes: u64, cfg: Option<&Config>) -> bool {
    if bytes == 0 { return true; }
    let old = HEAP.fetch_add(bytes, Relaxed);
    if let Some(c) = cfg {
        if bytes > c.heap_budget.saturating_sub(old) {
            credit(bytes);
            return false;
        }
    }
    true
}

#[inline]
fn is_mapped(p: *mut u8, layout: Layout, remove: bool) -> bool {
    if config(layout).is_none() || LIVE.load(Relaxed) == 0 {
        return false;
    }
    let next = if remove { ptr::null_mut() } else { p };
    // A heap block may reuse the address of a previously unmapped view.
    // An RMW confirms the current slot contents even after a stale load.
    VIEWS.iter().any(|slot| slot.load(Relaxed) == p
        && slot.compare_exchange(p, next, Relaxed, Relaxed).is_ok())
}

#[inline]
unsafe fn allocate(layout: Layout, zeroed: bool) -> *mut u8 {
    let cfg = config(layout);
    let bytes = tracked(layout);
    let heap_first = charge(bytes, cfg);
    if !heap_first {
        if let Some(c) = cfg {
            let p = reserve(c, layout);
            if !p.is_null() {
                // Windows file extensions are not guaranteed to be zeroed.
                #[cfg(not(all(target_os = "linux", target_pointer_width = "64")))]
                if zeroed { unsafe { p.write_bytes(0, layout.size()) }; }
                return p;
            }
        }
        // Failed mapping. Keep accounting for the fallback heap block.
        charge(bytes, None);
    }
    // SAFETY: caller supplied a nonzero, valid GlobalAlloc layout.
    let p = unsafe {
        if zeroed { System.alloc_zeroed(layout) } else { System.alloc(layout) }
    };
    if p.is_null() {
        credit(bytes);
        if heap_first {
            if let Some(c) = cfg {
                let replacement = reserve(c, layout);
                #[cfg(not(all(target_os = "linux", target_pointer_width = "64")))]
                if zeroed && !replacement.is_null() {
                    unsafe { replacement.write_bytes(0, layout.size()) };
                }
                return replacement;
            }
        }
    }
    p
}

// SAFETY: a mapping is returned only when it has the requested size and
// alignment and its address is registered. A live address cannot simultaneously
// belong to the heap and to a distinct mapping. The caller must synchronize
// deallocation with its allocation as required by GlobalAlloc. The atomics
// publish no associated non-atomic data, so relaxed operations suffice.
unsafe impl GlobalAlloc for Scratch {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe { allocate(layout, false) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        unsafe { allocate(layout, true) }
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        if is_mapped(p, layout, true) {
            // The slot is removed before the operating system can reuse p.
            unsafe { platform::unmap(p, layout.size()) };
            LIVE.fetch_sub(layout.size() as u64, Relaxed);
            return;
        }
        unsafe { System.dealloc(p, layout) };
        credit(tracked(layout));
    }

    unsafe fn realloc(&self, p: *mut u8, old: Layout, new_size: usize) -> *mut u8 {
        let Ok(new) = Layout::from_size_align(new_size, old.align()) else {
            return ptr::null_mut();
        };
        // Charge only the difference for in-heap growth. In particular, a
        // final newline must not by itself double the entire output budget.
        let increase = tracked(new).saturating_sub(tracked(old));
        if !is_mapped(p, old, false) && charge(increase, config(new)) {
            let replacement = unsafe { System.realloc(p, old, new_size) };
            if !replacement.is_null() {
                credit(tracked(old).saturating_sub(tracked(new)));
                return replacement;
            }
            credit(increase);
            if config(new).is_none() { return ptr::null_mut(); }
        }
        // SAFETY: the original allocation remains live if the new reservation
        // fails. The two allocations are disjoint and the copy fits in both.
        unsafe {
            let replacement = self.alloc(new);
            if !replacement.is_null() {
                ptr::copy_nonoverlapping(p, replacement, old.size().min(new_size));
                self.dealloc(p, old);
            }
            replacement
        }
    }
}

#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
mod platform {
    use std::fs::File;
    use std::os::fd::AsRawFd;
    use std::path::Path;
    use std::ptr;

    pub type Directory = File;

    pub fn open(path: &Path) -> Result<Directory, String> {
        File::open(path).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn map(dir: &Directory, size: usize) -> *mut u8 {
        // SAFETY: "." is a fixed, terminated path relative to an open directory.
        // O_TMPFILE + O_EXCL creates a private inode that cannot be linked.
        // fallocate reserves space and extends the file before mmap, avoiding
        // sparse-file writes past EOF. Reject unsupported filesystems.
        unsafe {
            let fd = libc::openat(
                dir.as_raw_fd(),
                c".".as_ptr(),
                libc::O_TMPFILE | libc::O_EXCL | libc::O_RDWR | libc::O_CLOEXEC,
                0o600 as libc::mode_t,
            );
            if fd < 0 {
                return ptr::null_mut();
            }
            let address = if libc::fallocate(fd, 0, 0, size as libc::off_t) == 0 {
                libc::mmap(
                    ptr::null_mut(),
                    size,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    fd,
                    0,
                )
            } else {
                libc::MAP_FAILED
            };
            libc::close(fd);
            if address == libc::MAP_FAILED {
                return ptr::null_mut();
            }
            if address.is_null() {
                libc::munmap(address, size);
                return ptr::null_mut();
            }
            address.cast()
        }
    }

    pub unsafe fn unmap(p: *mut u8, size: usize) {
        // SAFETY: caller owns this live view. Dropping the final mapping
        // releases the anonymous inode and all space reserved for it.
        unsafe { libc::munmap(p.cast(), size) };
    }
}

#[cfg(all(target_os = "macos", target_pointer_width = "64"))]
mod platform {
    use std::fs::File;
    use std::os::fd::AsRawFd;
    use std::path::Path;
    use std::ptr;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    pub type Directory = File;
    static SERIAL: AtomicU64 = AtomicU64::new(0);

    pub fn open(path: &Path) -> Result<Directory, String> {
        File::open(path).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn map(dir: &Directory, size: usize) -> *mut u8 {
        // Use a stack-only, exclusive filename relative to the open directory.
        // Unlink immediately so cancellation cannot leave a large scratch file.
        let mut name = *b".piforge-000000000000000000000000\0";
        let mut id = (std::process::id() as u128) << 64 | SERIAL.fetch_add(1, Relaxed) as u128;
        for byte in &mut name[9..33] {
            *byte = b'a' + (id & 15) as u8;
            id >>= 4;
        }
        // SAFETY: openat takes a promoted C int for the mode on Darwin.
        // The file is private, positioned at zero and preallocated in full
        // before extending it and exposing its pages to the allocator.
        unsafe {
            let path = name.as_ptr().cast::<libc::c_char>();
            let fd = libc::openat(dir.as_raw_fd(), path,
                libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC | libc::O_RDWR,
                0o600 as libc::c_int);
            if fd < 0 { return ptr::null_mut(); }
            let len = size as libc::off_t;
            let mut store = libc::fstore_t {
                fst_flags: libc::F_ALLOCATEALL as _,
                fst_posmode: libc::F_PEOFPOSMODE as _,
                fst_offset: 0, fst_length: len, fst_bytesalloc: 0,
            };
            let address = if libc::unlinkat(dir.as_raw_fd(), path, 0) == 0
                && libc::fcntl(fd, libc::F_PREALLOCATE, &mut store as *mut libc::fstore_t) == 0
                && libc::ftruncate(fd, len) == 0
            {
                libc::mmap(ptr::null_mut(), size, libc::PROT_READ | libc::PROT_WRITE,
                           libc::MAP_SHARED, fd, 0)
            } else { libc::MAP_FAILED };
            libc::close(fd);
            if address == libc::MAP_FAILED { return ptr::null_mut(); }
            if address.is_null() { libc::munmap(address, size); }
            address.cast()
        }
    }

    pub unsafe fn unmap(p: *mut u8, size: usize) {
        // SAFETY: the caller has removed this exclusive mapping from VIEWS.
        unsafe { libc::munmap(p.cast(), size) };
    }
}

#[cfg(all(windows, target_pointer_width = "64"))]
mod platform {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE},
        Storage::FileSystem::{
            CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_TEMPORARY, FILE_FLAG_DELETE_ON_CLOSE,
        },
        System::Memory::{
            CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_WRITE,
            MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
        },
    };

    pub type Directory = Vec<u16>;
    const MAX_PATH_UNITS: usize = 4096;
    static SERIAL: AtomicU64 = AtomicU64::new(0);

    pub fn open(path: &Path) -> Result<Directory, String> {
        let dir = path
            .canonicalize()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let prefix = dir.join(format!(".piforge-{}-", std::process::id()));
        let units: Vec<_> = prefix.as_os_str().encode_wide().collect();
        if units.len() > MAX_PATH_UNITS - 17 || units.contains(&0) {
            return Err("choose a shorter local scratch directory path".into());
        }
        Ok(units)
    }

    pub fn map(dir: &Directory, size: usize) -> *mut u8 {
        // Build a NUL-terminated path entirely on the stack. CREATE_NEW and
        // no sharing protect both existing files and data inside active views.
        let mut path = [0u16; MAX_PATH_UNITS];
        let mut serial = SERIAL.fetch_add(1, Relaxed);
        for (dest, &src) in path.iter_mut().zip(dir) {
            *dest = src;
        }
        for dest in path.iter_mut().skip(dir.len()).take(16) {
            *dest = b'a' as u16 + (serial & 15) as u16;
            serial >>= 4;
        }
        // SAFETY: the path and null optional pointers are valid through the
        // calls. A normal, newly created non-sparse file is extended to the
        // requested size by CreateFileMappingW, which can report disk full.
        // The view retains the underlying mapping until UnmapViewOfFile.
        unsafe {
            let file = CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null(),
                CREATE_NEW,
                FILE_ATTRIBUTE_TEMPORARY | FILE_FLAG_DELETE_ON_CLOSE,
                ptr::null_mut(),
            );
            if file == INVALID_HANDLE_VALUE {
                return ptr::null_mut();
            }
            let section = CreateFileMappingW(
                file,
                ptr::null(),
                PAGE_READWRITE,
                (size >> 32) as u32,
                size as u32,
                ptr::null(),
            );
            CloseHandle(file);
            if section.is_null() {
                return ptr::null_mut();
            }
            let view = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, size);
            CloseHandle(section);
            view.Value.cast()
        }
    }

    pub unsafe fn unmap(p: *mut u8, _: usize) {
        // SAFETY: the caller has exclusive ownership of this mapping.
        unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: p.cast() }) };
    }
}

#[cfg(not(all(any(windows, target_os = "linux", target_os = "macos"), target_pointer_width = "64")))]
mod platform {
    use std::path::Path;
    pub type Directory = ();
    pub fn open(_: &Path) -> Result<Directory, String> {
        Err("file-backed scratch requires 64-bit Windows, macOS or Linux".into())
    }
    pub fn map(_: &Directory, _: usize) -> *mut u8 {
        std::ptr::null_mut()
    }
    pub unsafe fn unmap(_: *mut u8, _: usize) {}
}

#[cfg(all(test, any(windows, target_os = "linux", target_os = "macos"), target_pointer_width = "64"))]
mod tests {
    use super::*;

    #[test]
    fn hybrid_budget_reuses_freed_heap_and_spills_only_when_needed() {
        const FLAG: &str = "PIFORGE_HYBRID_TEST_CHILD";
        if std::env::var_os(FLAG).is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "swap::tests::hybrid_budget_reuses_freed_heap_and_spills_only_when_needed"])
                .env(FLAG, "1")
                .status()
                .unwrap();
            assert!(result.success());
            return;
        }
        let scratch = tempfile::tempdir().unwrap();
        let block = Layout::from_size_align(4 * MIN_THRESHOLD, 4096).unwrap();
        let bigger = Layout::from_size_align(6 * MIN_THRESHOLD, 4096).unwrap();
        let before = HEAP.load(Relaxed);
        // SAFETY: match every system and mapped allocation with its layout.
        unsafe {
            let first = ALLOCATOR.alloc(block);
            assert!(!first.is_null());
            enable_hybrid(scratch.path(), MIN_THRESHOLD, before + tracked(bigger)).unwrap();
            first.write_bytes(45, block.size());
            let first = ALLOCATOR.realloc(first, block, bigger.size());
            assert!(!first.is_null() && !is_mapped(first, bigger, false));
            assert_eq!(*first.add(block.size() - 1), 45);
            let second = ALLOCATOR.alloc_zeroed(block);
            assert!(!second.is_null() && is_mapped(second, block, false));
            assert_eq!(*second.add(block.size() - 1), 0);
            assert_eq!(HEAP.load(Relaxed), before + tracked(bigger));
            ALLOCATOR.dealloc(first, bigger);
            let third = ALLOCATOR.realloc(second, block, bigger.size());
            assert!(!third.is_null() && !is_mapped(third, bigger, false));
            assert_eq!(*third.add(block.size() - 1), 0);
            ALLOCATOR.dealloc(third, bigger);
        }
        assert_eq!(HEAP.load(Relaxed), before);
        assert_eq!(stats().0, 1);
        assert_eq!(LIVE.load(Relaxed), 0);
        assert_eq!(fallbacks(), 0);
    }

    #[test]
    fn scratch_lifecycle() {
        // Isolate the process-wide allocator switch from the other tests.
        const FLAG: &str = "PIFORGE_ALLOCATOR_TEST_CHILD";
        if std::env::var_os(FLAG).is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "swap::tests::scratch_lifecycle", "--nocapture"])
                .env(FLAG, "1")
                .status()
                .unwrap();
            assert!(result.success());
            return;
        }
        let scratch = tempfile::tempdir().unwrap();
        let dir = scratch.path();
        let sentinel = dir.join("keep.txt");
        std::fs::write(&sentinel, "untouched").unwrap();
        let big = Layout::from_size_align(MIN_THRESHOLD * 2, 4096).unwrap();
        let small = Layout::from_size_align(MIN_THRESHOLD / 2, 4096).unwrap();

        // SAFETY: test all heap/mapping transitions with matching sizes and
        // alignment. Deliberately keep one system allocation across activation.
        unsafe {
            let old = ALLOCATOR.alloc(big);
            assert!(!old.is_null());
            assert!(enable(dir, 0).is_err());
            enable(dir, MIN_THRESHOLD).unwrap();
            ALLOCATOR.dealloc(old, big);
            let mut p = ALLOCATOR.alloc_zeroed(big);
            assert!(!p.is_null());
            assert_eq!(p.addr() % big.align(), 0);
            assert!(std::slice::from_raw_parts(p, big.size())
                .iter()
                .all(|v| *v == 0));
            p.write_bytes(0xa5, big.size());
            p = ALLOCATOR.realloc(p, big, small.size());
            assert!(!p.is_null());
            assert_eq!(*p.add(small.size() - 1), 0xa5);
            p = ALLOCATOR.realloc(p, small, big.size());
            assert!(!p.is_null());
            assert_eq!(*p.add(small.size() - 1), 0xa5);
            ALLOCATOR.dealloc(p, big);
        }
        let mut threads = Vec::new();
        for i in 0..4u8 {
            threads.push(std::thread::spawn(move || {
                let mut data = vec![i; MIN_THRESHOLD * 3];
                data.resize(MIN_THRESHOLD * 5, 0xfe);
                assert_eq!(data[MIN_THRESHOLD], i);
                assert_eq!(data.last(), Some(&0xfe));
                data
            }));
        }
        for thread in threads {
            drop(thread.join().unwrap());
        }
        let (count, total, peak) = stats();
        assert!(count >= 2 && total >= 2 * big.size() as u64 && peak >= big.size() as u64);
        assert_eq!(fallbacks(), 0);
        assert_eq!(LIVE.load(Relaxed), 0);
        assert_eq!(std::fs::read_to_string(sentinel).unwrap(), "untouched");
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn available(path: &Path) -> Option<u64> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: the input path is terminated. Success initializes the output.
    unsafe {
        if libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) != 0 {
            return None;
        }
        let s = stats.assume_init();
        Some((s.f_bavail as u64).saturating_mul(s.f_frsize as u64))
    }
}

#[cfg(windows)]
pub fn available(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut bytes = 0u64;
    // SAFETY: a valid terminated path and an output pointer to one ULARGE_INTEGER.
    let result = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            name.as_ptr(),
            &mut bytes,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    (result != 0).then_some(bytes)
}
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub fn available(_: &Path) -> Option<u64> {
    None
}

// Called before selecting the hybrid budget, never from allocator code.
#[cfg(windows)]
pub fn available_ram() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: a fully initialized structure with the required byte size.
    let mut info: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    info.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    let valid = unsafe { GlobalMemoryStatusEx(&mut info) };
    (valid != 0).then_some(info.ullAvailPhys.min(info.ullAvailPageFile))
}

#[cfg(target_os = "linux")]
pub fn available_ram() -> Option<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = info.lines().find_map(|l| l.strip_prefix("MemAvailable:"))?;
    let kib = line.split_whitespace().next()?.parse::<u64>().ok()?;
    let mut available = kib.checked_mul(1024)?;
    let number = |path| std::fs::read_to_string(path).ok()?.trim().parse::<u64>().ok();
    if let (Some(limit), Some(used)) = (
        number("/sys/fs/cgroup/memory.max"), number("/sys/fs/cgroup/memory.current")
    ) {
        available = available.min(limit.saturating_sub(used));
    }
    Some(available)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub fn available_ram() -> Option<u64> { None }


// macOS shares physical memory with the GPU. Use a conservative planning
// allowance rather than treating installed RAM as free application memory.
#[cfg(target_os = "macos")]
pub fn available_ram() -> Option<u64> {
    let mut bytes = 0u64;
    let mut len = std::mem::size_of_val(&bytes);
    // SAFETY: read the 64-bit hw.memsize field into a matching output buffer.
    let ok = unsafe { libc::sysctlbyname(c"hw.memsize".as_ptr(),
        std::ptr::addr_of_mut!(bytes).cast(), &mut len, std::ptr::null_mut(), 0) };
    (ok == 0 && len == 8 && bytes > 0).then_some(bytes - bytes / 3)
}
