//! Native NVIDIA driver backend. The release contains PTX, so neither CUDA
//! Toolkit nor NVRTC is needed at runtime. See compile_cuda.py for rebuilding it.
use crate::gpu::{coefficient_limit, packed_len, Adapter};
use libloading::Library;
use std::ffi::{c_char, c_void, CStr};
use std::mem::size_of_val;
use std::ptr;

type Handle = *mut c_void;
type Address = u64;
const PTX: &str = concat!(include_str!("cuda.ptx"), "\0");
const MAX_POINTS: usize = 1 << 26;
const TILE: usize = 512;
const BLOCK: usize = TILE / 2;

fn driver_library() -> Result<Library, String> {
    // SAFETY: load the installed CUDA driver. On Windows restrict the loader
    // to the system directory, even when the current directory is writable.
    #[cfg(windows)]
    unsafe {
        libloading::os::windows::Library::load_with_flags("nvcuda.dll", 0x0000_0800)
            .map(Library::from)
            .map_err(|e| e.to_string())
    }
    #[cfg(target_os = "linux")]
    unsafe {
        Library::new("libcuda.so.1").map_err(|e| e.to_string())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    Err("CUDA requires Windows or Linux".into())
}

// Use the versioned ABI for pointer-size-sensitive CUDA calls. Every symbol
// has the matching CUDAAPI calling convention. The library outlives the table.
macro_rules! driver_api {
    ($($field:ident($($arg:ty),*) => $name:literal;)+) => {
        struct Api {
            $($field: unsafe extern "system" fn($($arg),*) -> i32,)+
            _library: Library,
        }
        impl Api {
            fn load() -> Result<Self, String> {
                let lib = driver_library()?;
                // SAFETY: types below are the CUDA Driver API declarations for
                // 64-bit hosts. No symbol is used after unloading its library.
                unsafe {
                    Ok(Self {
                        $($field: *lib.get::<unsafe extern "system" fn($($arg),*) -> i32>(
                            concat!($name, "\0").as_bytes()
                        ).map_err(|e| e.to_string())?,)+
                        _library: lib,
                    })
                }
            }
        }
    };
}

driver_api! {
    init(u32) => "cuInit";
    error_name(i32, *mut *const c_char) => "cuGetErrorName";
    count(*mut i32) => "cuDeviceGetCount";
    device(*mut i32, i32) => "cuDeviceGet";
    name(*mut c_char, i32, i32) => "cuDeviceGetName";
    total(*mut usize, i32) => "cuDeviceTotalMem_v2";
    attribute(*mut i32, i32, i32) => "cuDeviceGetAttribute";
    retain(*mut Handle, i32) => "cuDevicePrimaryCtxRetain";
    release(i32) => "cuDevicePrimaryCtxRelease_v2";
    push(Handle) => "cuCtxPushCurrent_v2";
    pop(*mut Handle) => "cuCtxPopCurrent_v2";
    memory(*mut usize, *mut usize) => "cuMemGetInfo_v2";
    load_module(*mut Handle, *const c_void) => "cuModuleLoadData";
    unload_module(Handle) => "cuModuleUnload";
    function(*mut Handle, Handle, *const c_char) => "cuModuleGetFunction";
    allocate(*mut Address, usize) => "cuMemAlloc_v2";
    free(Address) => "cuMemFree_v2";
    upload(Address, *const c_void, usize) => "cuMemcpyHtoD_v2";
    copy_device(Address, Address, usize) => "cuMemcpyDtoD_v2";
    download(*mut c_void, Address, usize) => "cuMemcpyDtoH_v2";
    event_new(*mut Handle, u32) => "cuEventCreate";
    event_drop(Handle) => "cuEventDestroy_v2";
    record(Handle, Handle) => "cuEventRecord";
    elapsed(*mut f32, Handle, Handle) => "cuEventElapsedTime";
    launch(Handle, u32, u32, u32, u32, u32, u32, u32, Handle, *mut Handle, *mut Handle) => "cuLaunchKernel";
}

impl Api {
    fn check(&self, code: i32, op: &str) -> Result<(), String> {
        if code == 0 {
            return Ok(());
        }
        let mut name = ptr::null();
        // SAFETY: on success cuGetErrorName returns a driver-owned C string.
        let error = unsafe {
            if (self.error_name)(code, &mut name) == 0 && !name.is_null() {
                CStr::from_ptr(name).to_string_lossy().into_owned()
            } else {
                format!("CUDA error {code}")
            }
        };
        Err(format!("{op}: {error}"))
    }

    fn devices(&self) -> Result<Vec<(Adapter, i32)>, String> {
        let mut count = 0;
        let mut entries = Vec::new();
        // SAFETY: enumeration starts after cuInit. Every out parameter refers
        // to a writable scalar of the size specified by the driver ABI.
        unsafe {
            self.check((self.init)(0), "cuInit")?;
            self.check((self.count)(&mut count), "cuDeviceGetCount")?;
            for ordinal in 0..count {
                let (mut dev, mut major, mut minor, mut bytes) = (0, 0, 0, 0);
                let mut integrated = 1;
                let mut name = [0u8; 256];
                // CUDA device attributes 75 and 76 are compute capability.
                if (self.device)(&mut dev, ordinal) == 0
                    && (self.attribute)(&mut integrated, 18, dev) == 0
                    && integrated == 0
                    && (self.name)(name.as_mut_ptr().cast(), 255, dev) == 0
                    && (self.attribute)(&mut major, 75, dev) == 0
                    && (self.attribute)(&mut minor, 76, dev) == 0
                    && (major, minor) >= (7, 5)
                    && (self.total)(&mut bytes, dev) == 0
                {
                    let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
                    let name = String::from_utf8_lossy(&name[..end]);
                    if !name.trim().is_empty() {
                        let info = Adapter::new("cuda", ordinal as usize, &name, bytes as u64);
                        entries.push((info, dev));
                    }
                }
            }
        }
        Ok(entries)
    }

    fn enter(&self, ctx: Handle) -> Result<Current<'_>, String> {
        // SAFETY: ctx is the primary context retained by this session.
        unsafe { self.check((self.push)(ctx), "cuCtxPushCurrent")? };
        Ok(Current(self))
    }
}

// A worker can change between calls. Restore its previous context even on
// early return. This guard is only used inside one synchronous driver call.
struct Current<'a>(&'a Api);

impl Drop for Current<'_> {
    fn drop(&mut self) {
        let mut previous = ptr::null_mut();
        // SAFETY: exactly one successful push precedes this guard.
        unsafe { (self.0.pop)(&mut previous) };
    }
}

const ENTRIES: [&CStr; 8] = [
    c"make_roots",
    c"unpack",
    c"forward",
    c"pointwise",
    c"inverse",
    c"reconstruct",
    c"fused",
    c"pack_limbs",
];

pub struct Cuda {
    pub name: String,
    pub max_points: usize,
    api: Api,
    dev: i32,
    ctx: Handle,
    module: Handle,
    kernels: [Handle; 8],
    memory: Address,
    size: usize,
    events: [Handle; 2],
    pub last_ms: f32,
}

// SAFETY: CUDA primary contexts may move between host threads. Every operation
// enters that context before accessing its handles. All device work uses the
// same ordered stream and requires exclusive access through &mut self.
unsafe impl Send for Cuda {}

pub fn devices() -> Result<Vec<Adapter>, String> {
    Ok(Api::load()?.devices()?.into_iter().map(|(info, _)| info).collect())
}

impl Cuda {
    pub fn open(wanted: &Adapter) -> Result<Self, String> {
        if !cfg!(all(target_endian = "little", target_pointer_width = "64")) {
            return Err("native CUDA requires a 64-bit little-endian target".into());
        }
        let api = Api::load()?;
        let dev = api.devices()?.into_iter()
            .find(|(info, _)| info == wanted)
            .map(|(_, dev)| dev)
            .ok_or("selected CUDA device is no longer available")?;
        let mut ctx = ptr::null_mut();
        // SAFETY: dev is a valid enumerated device. The owner below releases
        // the retained context even if module loading or symbol lookup fails.
        unsafe { api.check((api.retain)(&mut ctx, dev), "cuDevicePrimaryCtxRetain")? };
        let mut state = Self {
            name: String::new(),
            max_points: 0,
            api,
            dev,
            ctx,
            module: ptr::null_mut(),
            kernels: [ptr::null_mut(); 8],
            memory: 0,
            size: 0,
            events: [ptr::null_mut(); 2],
            last_ms: 0.0,
        };
        let api = &state.api;
        let current = api.enter(ctx)?;
        let mut name = [0u8; 256];
        let (mut free, mut total) = (0, 0);
        // SAFETY: the fixed output slices are sized for the driver, and the
        // module image and symbol names are nul-terminated static strings.
        unsafe {
            api.check(
                (api.name)(name.as_mut_ptr().cast(), 255, dev),
                "cuDeviceGetName",
            )?;
            let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
            state.name = format!("CUDA / {}", String::from_utf8_lossy(&name[..end]));
            let mut module = ptr::null_mut();
            api.check(
                (api.load_module)(&mut module, PTX.as_ptr().cast()),
                "cuModuleLoadData",
            )?;
            state.module = module;
            for (function, label) in state.kernels.iter_mut().zip(ENTRIES) {
                api.check(
                    (api.function)(function, module, label.as_ptr()),
                    "cuModuleGetFunction",
                )?;
            }
            for event in &mut state.events {
                let mut created = ptr::null_mut();
                api.check((api.event_new)(&mut created, 0), "cuEventCreate")?;
                *event = created;
            }
            api.check((api.memory)(&mut free, &mut total), "cuMemGetInfo")?;
        }
        // Each point consumes 32 bytes. Leave at least half the free memory
        // for the display and other applications, subject to concurrent use.
        state.max_points = MAX_POINTS.min(free / 64);
        if state.max_points < 2048 {
            return Err("insufficient free CUDA memory".into());
        }
        drop(current);
        Ok(state)
    }

    pub fn transfer(&mut self, x: &[u64], y: &[u64]) -> Result<Vec<u64>, String> {
        if x.is_empty() || y.is_empty() {
            return Err("empty CUDA input".into());
        }
        let words = x.len().checked_add(y.len()).ok_or("CUDA input overflow")?;
        if words > self.max_points / 4 {
            return Err("CUDA input exceeds transform limit".into());
        }
        let len = 4 * words;
        let n = len.next_power_of_two().max(32);
        if n > self.max_points {
            return Err("CUDA transform too large".into());
        }
        let api = &self.api;
        let current = api.enter(self.ctx)?;
        let [roots_fn, unpack, forward, pointwise, inverse, reconstruct, fused, pack] = self.kernels;
        let count = packed_len(words);
        let mut host = Vec::<u64>::with_capacity(count);
        // SAFETY: scalar arguments match the declarations in cuda.cu and
        // remain live until cuLaunchKernel copies them. Global sizes divide
        // exactly by their block sizes. The fused kernel always uses 256
        // threads per block. Each stage stays within its power-of-two span.
        // The synchronous download completes before the host buffer is read.
        unsafe {
            if self.size < n {
                if self.memory != 0 {
                    let old = std::mem::take(&mut self.memory);
                    self.size = 0;
                    api.check((api.free)(old), "cuMemFree")?;
                }
                let mut base = 0;
                api.check((api.allocate)(&mut base, n * 32), "cuMemAlloc")?;
                self.memory = base;
                launch(api, roots_fn, n / 2, &mut [arg(&base), arg(&(n as u32))])?;
                self.size = n;
            }
            // Layout: n/2 uint4 roots, n uint4 data, n uint2 coefficients.
            let roots = self.memory;
            let data = roots + 8 * self.size as u64;
            let io = data + 16 * self.size as u64;
            api.check(
                (api.upload)(io, x.as_ptr().cast(), size_of_val(x)),
                "upload A",
            )?;
            let second = io + size_of_val(x) as u64;
            if ptr::eq(x, y) {
                // Squaring needs only one host upload. The default stream
                // copies A to the adjacent, disjoint B slot before unpack.
                api.check(
                    (api.copy_device)(second, io, size_of_val(x)),
                    "copy square operand",
                )?;
            } else {
                api.check(
                    (api.upload)(second, y.as_ptr().cast(), size_of_val(y)),
                    "upload B",
                )?;
            }
            // Time the transform on the same CUDA stream as the kernels.
            // Exclude input/output transfers, calibration and CPU validation.
            let [begin, end] = self.events;
            api.check((api.record)(begin, ptr::null_mut()), "cuEventRecord(begin)")?;
            launch(
                api,
                unpack,
                n,
                &mut [
                    arg(&io),
                    arg(&data),
                    arg(&(x.len() as u32)),
                    arg(&(y.len() as u32)),
                ],
            )?;
            let mut h = n / 2;
            let cutoff = if n >= TILE { TILE } else { 1 };
            while h >= cutoff {
                let step = self.size / (2 * h);
                launch(
                    api,
                    forward,
                    n / 2,
                    &mut [
                        arg(&data),
                        arg(&roots),
                        arg(&(h as u32)),
                        arg(&(step as u32)),
                    ],
                )?;
                h >>= 1;
            }
            if n >= TILE {
                launch(
                    api,
                    fused,
                    n / 2,
                    &mut [arg(&data), arg(&io), arg(&roots), arg(&(self.size as u32))],
                )?;
            } else {
                launch(api, pointwise, n, &mut [arg(&data), arg(&io)])?;
            }
            h = cutoff;
            while h < n {
                let step = self.size / (2 * h);
                launch(
                    api,
                    inverse,
                    n / 2,
                    &mut [arg(&io), arg(&roots), arg(&(h as u32)), arg(&(step as u32))],
                )?;
                h <<= 1;
            }
            launch(api, reconstruct, n, &mut [arg(&io), arg(&(n as u32))])?;
            // Forward spectra are dead. Reuse their storage for packed limbs
            // and one flag per thread, including padding to an eight-byte group.
            let limit = coefficient_limit(x.len(), y.len());
            launch(
                api,
                pack,
                n / 4,
                &mut [arg(&io), arg(&data), arg(&(words as u32)), arg(&limit)],
            )?;
            api.check((api.record)(end, ptr::null_mut()), "cuEventRecord(end)")?;
            api.check(
                (api.download)(host.as_mut_ptr().cast(), data, count * size_of::<u64>()),
                "download product",
            )?;
            // The synchronous call initialized exactly count u64s. An error
            // above discards the empty Vec without exposing its allocation.
            host.set_len(count);
            // The blocking download has completed all preceding stream work.
            api.check((api.elapsed)(&mut self.last_ms, begin, end), "cuEventElapsedTime")?;
        }
        drop(current);
        Ok(host)
    }
}

fn arg<T>(value: &T) -> Handle {
    ptr::from_ref(value).cast_mut().cast()
}

// SAFETY: caller must provide the exact argument list and launch geometry
// for this kernel. The default stream orders all launches and transfers.
unsafe fn launch(
    api: &Api,
    function: Handle,
    work: usize,
    args: &mut [Handle],
) -> Result<(), String> {
    debug_assert!(work.is_power_of_two() && work <= MAX_POINTS);
    let block = BLOCK.min(work);
    let grid = work / block;
    let code = unsafe {
        (api.launch)(
            function,
            grid as u32,
            1,
            1,
            block as u32,
            1,
            1,
            0,
            ptr::null_mut(),
            args.as_mut_ptr(),
            ptr::null_mut(),
        )
    };
    api.check(code, "cuLaunchKernel")
}

impl Drop for Cuda {
    fn drop(&mut self) {
        if let Ok(_current) = self.api.enter(self.ctx) {
            // SAFETY: handles are initialized only after successful driver
            // calls. No work references host memory after multiply returns.
            unsafe {
                for event in self.events {
                    if !event.is_null() {
                        (self.api.event_drop)(event);
                    }
                }
                if self.memory != 0 {
                    (self.api.free)(self.memory);
                }
                if !self.module.is_null() {
                    (self.api.unload_module)(self.module);
                }
            }
        }
        // SAFETY: the push guard above has restored the worker's context.
        unsafe { (self.api.release)(self.dev) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use malachite_nz::natural::Natural;

    #[test]
    fn cuda_entry_points_and_optional_hardware() {
        for entry in ENTRIES {
            let name = entry.to_str().unwrap();
            assert!(
                PTX.contains(&format!(".entry {name}(")),
                "missing CUDA kernel {name}"
            );
        }
        if std::env::var_os("PIFORGE_TEST_CUDA").is_none() {
            return;
        }
        let mut driver = Cuda::open(&devices().unwrap()[0]).unwrap();
        // Exercise sizes immediately below and above the shared-memory
        // boundary, nonuniform limbs, cached root tables and thread migration.
        for (nx, ny) in [
            (1, 1),
            (32, 32),
            (63, 65),
            (65, 64),
            (16384, 9001),
            (137, 10),
        ] {
            let a = Natural::from_owned_limbs_asc(vec![u64::MAX; nx]);
            let b = Natural::from_owned_limbs_asc((1..=ny).map(|i| i * 9173).collect());
            std::thread::scope(|s| {
                s.spawn(|| {
                    for rhs in [&b, &a] {
                        let packed = driver.transfer(a.as_limbs_asc(), rhs.as_limbs_asc()).unwrap();
                        let value = crate::gpu::finish(packed, &a, rhs).unwrap();
                        assert_eq!(value, &a * rhs);
                    }
                });
            });
        }
    }
}
