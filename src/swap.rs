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
}

static CONFIG: OnceLock<Config> = OnceLock::new();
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

// SAFETY: a mapping is returned only when it has the requested size and
// alignment and its address is registered. A live address cannot simultaneously
// belong to the heap and to a distinct mapping. The caller must synchronize
// deallocation with its allocation as required by GlobalAlloc. The atomics
// publish no associated non-atomic data, so relaxed operations suffice.
unsafe impl GlobalAlloc for Scratch {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if let Some(cfg) = config(layout) {
            let p = reserve(cfg, layout);
            if !p.is_null() {
                return p;
            }
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if let Some(cfg) = config(layout) {
            let p = reserve(cfg, layout);
            if !p.is_null() {
                // Fresh Linux fallocate extents read as zero. Windows makes
                // no equivalent guarantee for a file extended when mapping.
                #[cfg(not(all(target_os = "linux", target_pointer_width = "64")))]
                unsafe {
                    p.write_bytes(0, layout.size());
                }
                return p;
            }
        }
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        if config(layout).is_some() {
            for slot in &VIEWS {
                if slot.load(Relaxed) == p
                    && slot
                        .compare_exchange(p, ptr::null_mut(), Relaxed, Relaxed)
                        .is_ok()
                {
                    // Remove the entry before the OS may reuse its address.
                    unsafe { platform::unmap(p, layout.size()) };
                    LIVE.fetch_sub(layout.size() as u64, Relaxed);
                    return;
                }
            }
        }
        unsafe { System.dealloc(p, layout) };
    }

    unsafe fn realloc(&self, p: *mut u8, old: Layout, new_size: usize) -> *mut u8 {
        let Ok(new) = Layout::from_size_align(new_size, old.align()) else {
            return ptr::null_mut();
        };
        if config(old).is_none() && config(new).is_none() {
            return unsafe { System.realloc(p, old, new_size) };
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

#[cfg(not(all(any(windows, target_os = "linux"), target_pointer_width = "64")))]
mod platform {
    use std::path::Path;
    pub type Directory = ();
    pub fn open(_: &Path) -> Result<Directory, String> {
        Err("file-backed scratch requires 64-bit Windows or Linux".into())
    }
    pub fn map(_: &Directory, _: usize) -> *mut u8 {
        std::ptr::null_mut()
    }
    pub unsafe fn unmap(_: *mut u8, _: usize) {}
}

#[cfg(all(test, any(windows, target_os = "linux"), target_pointer_width = "64"))]
mod tests {
    use super::*;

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

#[cfg(target_os = "linux")]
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
#[cfg(not(any(windows, target_os = "linux")))]
pub fn available(_: &Path) -> Option<u64> {
    None
}
