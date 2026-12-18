//! Dedicated NVIDIA CUDA and OpenCL acceleration for exact large products. All OpenCL
//! handles are owned by one session. Auto keeps workers busy if the GPU is in use.
use crate::{audit::Residues, progress::Progress};
use malachite_nz::natural::Natural;
use opencl3::command_queue::CommandQueue;
use opencl3::context::Context;
use opencl3::device::{get_all_devices, Device, CL_DEVICE_TYPE_GPU};
use opencl3::kernel::Kernel;
use opencl3::memory::{Buffer, ClMem, CL_MEM_READ_WRITE};
use opencl3::program::Program;
use opencl3::types::CL_BLOCKING;
use std::ptr;
use std::sync::{Arc, Mutex};
use crate::progress::DeviceStats;
use std::time::{Duration, Instant};

const MAX_POINTS: usize = 1 << 26;
const MIN_WORDS: usize = 2048;
const AUTO_DIGITS: u64 = 100_000;

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum Mode {
    Auto,
    Cpu,
    Nvidia,
    Cuda,
}

static FILTER: std::sync::OnceLock<String> = std::sync::OnceLock::new();

pub fn select(name: &str) -> Result<(), String> {
    let value = name.trim().to_ascii_lowercase();
    if value.is_empty() {
        return Err("empty GPU name".into());
    }
    FILTER
        .set(value)
        .map_err(|_| "multiple GPU names supplied".into())
}

pub fn rank(name: &str, bytes: usize) -> Option<(bool, usize)> {
    preference(name, bytes, FILTER.get().map(String::as_str))
}

fn preference(name: &str, bytes: usize, filter: Option<&str>) -> Option<(bool, usize)> {
    let lower = name.to_ascii_lowercase();
    if filter.is_some_and(|part| !lower.contains(part)) {
        return None;
    }
    Some((lower.contains("rtx 5080"), bytes))
}

enum Backend {
    #[cfg(test)]
    Reference,
    Cuda(crate::cuda::Cuda),
    OpenCl(Driver),
}

impl Backend {
    fn multiply(&mut self, a: &Natural, b: &Natural) -> Result<Natural, String> {
        match self {
            #[cfg(test)]
            Self::Reference => Ok(a * b),
            Self::Cuda(d) => d.multiply(a, b),
            Self::OpenCl(d) => d.multiply(a, b),
        }
    }
    fn properties(&self) -> (String, usize) {
        match self {
            #[cfg(test)]
            Self::Reference => ("CPU simulation".into(), MAX_POINTS),
            Self::Cuda(d) => (d.name.clone(), d.max_points),
            Self::OpenCl(d) => (format!("OpenCL / {}", d.name), d.max_points),
        }
    }
}

pub struct Accelerator {
    session: Mutex<Session>,
    threshold: usize,
    required: bool,
    stats: Arc<DeviceStats>,
    max_points: usize,
}

struct Session {
    driver: Backend,
    count: u64,
    failure: Option<String>,
}

impl Accelerator {
    pub fn start(mode: Mode, digits: u64, ui: &Progress) -> Result<Option<Self>, String> {
        if mode == Mode::Cpu || (mode == Mode::Auto && digits < AUTO_DIGITS) {
            ui.note(if mode == Mode::Cpu {
                "CPU selected by request."
            } else {
                "CPU selected for this small calculation."
            });
            return Ok(None);
        }
        let result = ui.stage("Test dedicated NVIDIA device", 0, |_| {
            let native =
                crate::cuda::Cuda::open().and_then(|d| Self::calibrate(Backend::Cuda(d), mode));
            match native {
                Err(e) if mode != Mode::Cuda => Driver::open(false)
                    .and_then(|d| Self::calibrate(Backend::OpenCl(d), mode))
                    .map_err(|fallback| format!("CUDA: {e}. OpenCL: {fallback}")),
                other => other,
            }
        });
        match result {
            Ok((active, report)) => {
                ui.note(&report);
                if let Some(gpu) = &active {
                    ui.track(gpu.stats.clone());
                    ui.note(if gpu.required {
                        "Dedicated GPU selected. Eligible products wait for the device."
                    } else {
                        "Auto selected NVIDIA. Busy workers can also multiply on the CPU."
                    });
                }
                Ok(active)
            }
            Err(e) if mode == Mode::Auto => {
                ui.note(&format!("CPU selected. NVIDIA unavailable ({e})."));
                Ok(None)
            }
            Err(e) => Err(format!("NVIDIA initialization failed ({e}). Try --cpu.")),
        }
    }

    fn calibrate(mut driver: Backend, mode: Mode) -> Result<(Option<Self>, String), String> {
        // The first dispatch includes driver JIT costs. Warm up before timing.
        let warm = Natural::from_owned_limbs_asc(vec![u64::MAX; 256]);
        if driver.multiply(&warm, &warm)? != &warm * &warm {
            return Err("GPU carry-chain test disagreed with CPU".into());
        }
        let mut chosen = None;
        let (name, max_points) = driver.properties();
        let mut report = name.clone();
        for words in [8192, 32_768] {
            if 8 * words > max_points {
                break;
            }
            let a = sample(words, 0xe8f1_239d_a864_27bc);
            let b = sample(words - 17, 0x54cb_a631_b9e8_0001);
            let start = Instant::now();
            let reference = &a * &b;
            let cpu = start.elapsed();
            let mut gpu = Duration::MAX;
            for _ in 0..2 {
                let start = Instant::now();
                let product = driver.multiply(&a, &b)?;
                gpu = gpu.min(start.elapsed());
                if product != reference {
                    return Err("GPU product disagreed with CPU calibration".into());
                }
            }
            report = format!(
                "{}  |  {}-bit test  |  CPU {:.2} ms, GPU {:.2} ms",
                name,
                words * 64,
                cpu.as_secs_f64() * 1000.,
                gpu.as_secs_f64() * 1000.
            );
            if mode != Mode::Auto || gpu < cpu.mul_f64(0.90) {
                chosen = Some(if mode != Mode::Auto { MIN_WORDS } else { words });
                break;
            }
        }
        if let Some(threshold) = chosen {
            let session = Mutex::new(Session {
                driver,
                count: 0,
                failure: None,
            });
            Ok((
                Some(Self {
                    session,
                    threshold,
                    required: mode != Mode::Auto,
                    stats: Arc::new(DeviceStats::default()),
                    max_points,
                }),
                format!("{report}. GPU enabled."),
            ))
        } else if mode != Mode::Auto {
            Err("insufficient memory for the GPU self-test".into())
        } else {
            Ok((None, format!("{report}. Using CPU.")))
        }
    }

    // Keep the additional fixed-point buffers within the transform capacity.
    // The largest operand pair uses at most 2 * ceil(3.322*d/64) + 16 words.
    pub fn supports_wide(&self, digits: u64) -> bool {
        let words = 2 * (digits * 3322).div_ceil(64000) as usize + 16;
        digits >= crate::wide::MIN_DIGITS
            && (self.required || words >= 2 * self.threshold + 16)
            && words.next_power_of_two() <= self.max_points / 4
    }

    fn attempt(&self, a: &Natural, b: &Natural, final_scale: bool) -> Option<Natural> {
        let (x, y) = (a.as_limbs_asc().len(), b.as_limbs_asc().len());
        let force = final_scale && self.required;
        if x.min(y) == 0
            || (x + y).next_power_of_two() > self.max_points / 4
            || (!force && (x.min(y) < self.threshold || x.max(y) > 4 * x.min(y)))
        {
            return None;
        }
        // The device lock is never held across rayon::join. In explicit mode
        // backpressure keeps eligible products on the chosen GPU.
        let mut session = if self.required {
            self.session.lock().ok()?
        } else {
            self.session.try_lock().ok()?
        };
        if session.failure.is_some() {
            return None;
        }
        match session.driver.multiply(a, b) {
            Ok(product) => {
                session.count += 1;
                self.stats.record(match &session.driver {
                    #[cfg(test)]
                    Backend::Reference => None,
                    Backend::Cuda(d) => Some(d.last_ms),
                    Backend::OpenCl(_) => None,
                });
                Some(product)
            }
            Err(e) => {
                session.failure = Some(e);
                None
            }
        }
    }

    pub fn benchmark(&self, digits: u64, ui: &Progress) -> Result<(), String> {
        use crate::engine::{calculate, calculate_with, Formula};

        let before = self
            .session
            .lock()
            .map_err(|_| "lost device session")?
            .count;
        ui.note("Benchmark 1/2  |  CPU");
        let start = Instant::now();
        let baseline = calculate(Formula::Chudnovsky, digits, ui)?;
        let cpu = start.elapsed();
        ui.note("Benchmark 2/2  |  CPU and GPU");
        let start = Instant::now();
        let accelerated = calculate_with(Formula::Chudnovsky, digits, ui, Some(self))?;
        let gpu = start.elapsed();
        if accelerated != baseline {
            return Err("benchmark results disagree".into());
        }
        let state = self.session.lock().map_err(|_| "lost device session")?;
        if let Some(error) = &state.failure {
            return Err(format!("GPU disabled during benchmark: {error}"));
        }
        let used = state.count - before;
        if used == 0 {
            return Err("no products reached the GPU. Try a larger precision".into());
        }
        println!("PASS  All {digits} places agree. {used} accelerated products.");
        println!("CPU alone         {:.3} s", cpu.as_secs_f64());
        println!("CPU with GPU   {:.3} s", gpu.as_secs_f64());
        let speed = cpu.as_secs_f64() / gpu.as_secs_f64();
        if speed >= 1.0 {
            println!("CPU with GPU was {speed:.2}x as fast in this run.");
        } else {
            println!("CPU alone was {:.2}x as fast in this run.", 1.0 / speed);
        }
        println!("Times exclude startup, GPU calibration and file I/O.");
        drop(state);
        self.report(ui);
        Ok(())
    }

    pub fn require_success(&self) -> Result<(), String> {
        let state = self.session.lock().map_err(|_| "device lock lost")?;
        if let Some(e) = &state.failure {
            return Err(format!("required GPU failed: {e}"));
        }
        Ok(())
    }

    pub fn report(&self, ui: &Progress) {
        if let Ok(session) = self.session.lock() {
            ui.note(&format!("{} products completed on NVIDIA", session.count));
            if session.count == 0 {
                ui.note("No eligible computation ran on the GPU. Device self-tests are excluded.");
            } else if matches!(&session.driver, Backend::Cuda(_)) {
                ui.note(&format!(
                    "{:.3} ms CUDA event time for transforms. Excludes self-tests and transfers.",
                    self.stats.cuda_ms()
                ));
            }
            if let Some(reason) = &session.failure {
                ui.note(&format!("GPU disabled. Retried on CPU ({reason})."));
            }
        }
    }
}

pub fn multiply(device: Option<&Accelerator>, a: &Natural, b: &Natural) -> Natural {
    device
        .and_then(|gpu| gpu.attempt(a, b, false))
        .unwrap_or_else(|| a * b)
}

// Include at least the actual numerator product for tiny explicit jobs.
pub fn scale(device: Option<&Accelerator>, a: &Natural, b: &Natural) -> Natural {
    device
        .and_then(|gpu| gpu.attempt(a, b, true))
        .unwrap_or_else(|| a * b)
}

fn sample(words: usize, mut x: u64) -> Natural {
    let limbs = (0..words)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        })
        .collect();
    Natural::from_owned_limbs_asc(limbs)
}

// All buffers belong to this context. Their lengths in u64 words correspond
// to size/2 uint4 roots, size uint4 data vectors and size ulong coefficients.
struct Workspace {
    size: usize,
    roots: Buffer<u64>,
    data: Buffer<u64>,
    io: Buffer<u64>,
}

struct Driver {
    name: String,
    max_points: usize,
    context: Context,
    queue: CommandQueue,
    roots: Kernel,
    unpack: Kernel,
    forward: Kernel,
    pointwise: Kernel,
    inverse: Kernel,
    reconstruct: Kernel,
    workspace: Option<Workspace>,
    host: Vec<u64>,
}

fn message(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl Driver {
    fn open(software_test: bool) -> Result<Self, String> {
        if !cfg!(target_endian = "little") {
            return Err("little-endian host required".into());
        }
        let testing = cfg!(test) && software_test;
        let kind = if testing {
            opencl3::device::CL_DEVICE_TYPE_CPU
        } else {
            CL_DEVICE_TYPE_GPU
        };
        let device = get_all_devices(kind)
            .map_err(message)?
            .into_iter()
            .map(Device::new)
            .filter(|d| testing || d.vendor_id().ok() == Some(0x10de))
            .filter(|d| d.endian_little().unwrap_or(false))
            .filter(|d| testing || !d.host_unified_memory().unwrap_or(true))
            .filter_map(|d| {
                let score = rank(&d.name().ok()?, d.global_mem_size().ok()? as usize)?;
                Some((score, d))
            })
            .max_by_key(|(score, _)| *score)
            .map(|(_, d)| d)
            .ok_or("no compatible OpenCL device")?;
        let name = device.name().map_err(message)?;
        // Each transform point needs 32 bytes. Reserve at most half the
        // reported global memory and respect the largest single allocation.
        let max_points = (MAX_POINTS as u64)
            .min(device.max_mem_alloc_size().map_err(message)? / 16)
            .min(device.global_mem_size().map_err(message)? / 64) as usize;
        if max_points < 2048 {
            return Err("device allocation limit too small".into());
        }
        let context = Context::from_device(&device).map_err(message)?;
        let queue = CommandQueue::create_default(&context, 0).map_err(message)?;
        let program = Program::create_and_build_from_source(
            &context,
            include_str!("ntt.cl"),
            "-cl-std=CL1.2",
        )?;
        let kernel = |name: &str| Kernel::create(&program, name).map_err(message);
        Ok(Self {
            name,
            max_points,
            context,
            queue,
            roots: kernel("make_roots")?,
            unpack: kernel("unpack")?,
            forward: kernel("forward")?,
            pointwise: kernel("pointwise")?,
            inverse: kernel("inverse")?,
            reconstruct: kernel("reconstruct")?,
            workspace: None,
            host: vec![],
        })
    }

    fn reserve(&mut self, n: usize) -> Result<(), String> {
        if self.workspace.as_ref().is_some_and(|space| space.size >= n) {
            return Ok(());
        }
        if !n.is_power_of_two() || n > self.max_points || n < 8 {
            return Err("unsupported transform length".into());
        }
        self.workspace = None;
        // SAFETY: all counts fit size_t, no host pointer is shared. The
        // root kernel writes exactly n/2 uint4 values into n u64 words.
        unsafe {
            let allocate = |len| {
                Buffer::<u64>::create(&self.context, CL_MEM_READ_WRITE, len, ptr::null_mut())
                    .map_err(message)
            };
            let space = Workspace {
                size: n,
                roots: allocate(n)?,
                data: allocate(2 * n)?,
                io: allocate(n)?,
            };
            self.roots.set_arg(0, &space.roots.get()).map_err(message)?;
            self.roots.set_arg(1, &(n as u32)).map_err(message)?;
            launch(&self.queue, &self.roots, n / 2)?;
            self.workspace = Some(space);
        }
        Ok(())
    }

    fn multiply(&mut self, a: &Natural, b: &Natural) -> Result<Natural, String> {
        let x = a.as_limbs_asc();
        let y = b.as_limbs_asc();
        if x.is_empty() || y.is_empty() {
            return Ok(Natural::from(0u8));
        }
        let len = (x.len() + y.len()) * 4;
        let n = len.next_power_of_two();
        self.reserve(n)?;
        let space = self.workspace.as_mut().ok_or("missing GPU buffers")?;
        let io = space.io.get();
        let data = space.data.get();
        let roots = space.roots.get();
        self.host.resize(len, 0);
        // SAFETY: all transfers are blocking and inside the allocated range.
        // Kernel argument types match ntt.cl. The in-order queue separates
        // stages, and the session lock prevents concurrent argument changes.
        // Each butterfly accesses one unique pair of indices below n. The
        // table stride indexes roots computed for the current allocation.
        unsafe {
            self.queue
                .enqueue_write_buffer(&mut space.io, CL_BLOCKING, 0, x, &[])
                .map_err(message)?;
            self.queue
                .enqueue_write_buffer(&mut space.io, CL_BLOCKING, std::mem::size_of_val(x), y, &[])
                .map_err(message)?;
            self.unpack.set_arg(0, &io).map_err(message)?;
            self.unpack.set_arg(1, &data).map_err(message)?;
            self.unpack.set_arg(2, &(x.len() as u32)).map_err(message)?;
            self.unpack.set_arg(3, &(y.len() as u32)).map_err(message)?;
            launch(&self.queue, &self.unpack, n)?;

            self.forward.set_arg(0, &data).map_err(message)?;
            self.forward.set_arg(1, &roots).map_err(message)?;
            let mut h = n / 2;
            while h != 0 {
                let step = space.size / (2 * h);
                self.forward.set_arg(2, &(h as u32)).map_err(message)?;
                self.forward.set_arg(3, &(step as u32)).map_err(message)?;
                launch(&self.queue, &self.forward, n / 2)?;
                h >>= 1;
            }
            self.pointwise.set_arg(0, &data).map_err(message)?;
            self.pointwise.set_arg(1, &io).map_err(message)?;
            launch(&self.queue, &self.pointwise, n)?;

            self.inverse.set_arg(0, &io).map_err(message)?;
            self.inverse.set_arg(1, &roots).map_err(message)?;
            h = 1;
            while h < n {
                let step = space.size / (2 * h);
                self.inverse.set_arg(2, &(h as u32)).map_err(message)?;
                self.inverse.set_arg(3, &(step as u32)).map_err(message)?;
                launch(&self.queue, &self.inverse, n / 2)?;
                h <<= 1;
            }
            self.reconstruct.set_arg(0, &io).map_err(message)?;
            self.reconstruct.set_arg(1, &(n as u32)).map_err(message)?;
            launch(&self.queue, &self.reconstruct, n)?;
            self.queue
                .enqueue_read_buffer(&space.io, CL_BLOCKING, 0, &mut self.host, &[])
                .map_err(message)?;
        }
        finish(&self.host, a, b)
    }
}

// SAFETY: the caller sets all arguments and checks the buffer bounds for
// exactly count work-items. OpenCL selects a compatible local group size.
unsafe fn launch(queue: &CommandQueue, kernel: &Kernel, count: usize) -> Result<(), String> {
    unsafe {
        queue
            .enqueue_nd_range_kernel(kernel.get(), 1, ptr::null(), &count, ptr::null(), &[])
            .map_err(message)?;
    }
    Ok(())
}

pub(crate) fn finish(coeffs: &[u64], a: &Natural, b: &Natural) -> Result<Natural, String> {
    let shorter = a.as_limbs_asc().len().min(b.as_limbs_asc().len());
    let bound = 4 * shorter as u64 * 65535 * 65535;
    let mut carry = 0;
    let mut limbs = Vec::with_capacity(coeffs.len() / 4);
    for chunk in coeffs.chunks_exact(4) {
        let mut word = 0u64;
        for (i, &c) in chunk.iter().enumerate() {
            if c > bound {
                return Err("GPU coefficient outside its exact bound".into());
            }
            let v = c + carry;
            word |= (v & 0xffff) << (16 * i);
            carry = v >> 16;
        }
        limbs.push(word);
    }
    if carry != 0 || coeffs.last() != Some(&0) {
        return Err("GPU carry or zero-padding check failed".into());
    }
    let product = Natural::from_owned_limbs_asc(limbs);
    if Residues::big(&product) != Residues::big(a) * Residues::big(b) {
        return Err("GPU product failed its modular checks".into());
    }
    Ok(product)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{calculate, calculate_with, Formula};

    #[test]
    fn prefer_5080_and_honor_filter() {
        assert!(
            preference("NVIDIA RTX 5080 Laptop GPU", 16, None)
                > preference("NVIDIA RTX A6000", 48, None)
        );
        assert!(preference("NVIDIA RTX 4090", 24, Some("5080")).is_none());
    }

    #[test]
    fn bad_device_results_are_rejected() {
        let x = Natural::from(7u64);
        let y = Natural::from(9u64);
        let mut coeffs = vec![0u64; 8];
        coeffs[0] = 63;
        assert_eq!(finish(&coeffs, &x, &y).unwrap(), Natural::from(63u8));
        coeffs[0] = 64;
        assert!(finish(&coeffs, &x, &y).is_err());
        coeffs[0] = u64::MAX;
        assert!(finish(&coeffs, &x, &y).is_err());
        coeffs[0] = 63;
        coeffs[7] = 1;
        assert!(finish(&coeffs, &x, &y).is_err());
    }

    #[test]
    #[ignore = "ten million places through the wide path with CPU products"]
    fn wide_path_ten_million_mpfr() {
        use sha2::{Digest, Sha256};
        let device = Accelerator::calibrate(Backend::Reference, Mode::Cuda)
            .unwrap().0.unwrap();
        let ui = Progress::new(false);
        let result = calculate_with(Formula::Chudnovsky, 10_000_000, &ui, Some(&device)).unwrap();
        assert_eq!(
            format!("{:x}", Sha256::digest(result.as_bytes())),
            "000ef6ea6a6996252017f7a7698d386bfb5fe9539493c7667cc99a6d6e96b6f1"
        );
        assert!(device.session.lock().unwrap().count > 119);
    }

    #[test]
    fn opencl_end_to_end() {
        // The Linux CI job sets this to "cpu" for PoCL. Developers can
        // request "nvidia" to test the installed vendor GPU explicitly.
        let Ok(target) = std::env::var("PIFORGE_TEST_OPENCL") else {
            return;
        };
        assert!(matches!(target.as_str(), "cpu" | "nvidia"));
        let driver = Driver::open(target == "cpu").unwrap();
        let (device, report) =
            Accelerator::calibrate(Backend::OpenCl(driver), Mode::Nvidia).unwrap();
        eprintln!("{report}");
        let device = device.unwrap();
        {
            let mut session = device.session.lock().unwrap();
            for (n, m) in [(1, 1), (32, 11), (8193, 8192), (127, 9), (16384, 16384)] {
                let a = sample(n, 0xedcc_ee01_7c84_2ab5);
                let b = sample(m, 0x13a1_471e_9c6b_d813);
                let result = session.driver.multiply(&a, &b).unwrap();
                assert_eq!(result, &a * &b, "lengths {n}, {m}");
            }
        }
        let ui = Progress::new(false);
        device.benchmark(100_000, &ui).unwrap();
        let computed = calculate_with(Formula::Chudnovsky, 100_000, &ui, Some(&device)).unwrap();
        let reference = calculate(Formula::Ramanujan, 100_000, &ui).unwrap();
        assert_eq!(computed, reference);
        let count = device.session.lock().unwrap().count;
        let tiny = calculate_with(Formula::Chudnovsky, 12, &ui, Some(&device)).unwrap();
        assert_eq!(tiny, "3.141592653589\n");
        assert_eq!(device.session.lock().unwrap().count, count + 1);
        let state = device.session.lock().unwrap();
        assert!(state.failure.is_none(), "{:?}", state.failure);
        assert!(state.count > 0);
        eprintln!(
            "Validated {} OpenCL products during full calculation",
            state.count
        );
    }
}
