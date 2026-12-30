//! CUDA and vendor-neutral OpenCL acceleration for exact large products. All OpenCL
//! handles are owned by one session. Auto keeps workers busy if the GPU is in use.
use crate::{
    audit::Residues,
    progress::{DeviceStats, Progress},
};
use malachite_nz::natural::Natural;
use opencl3::command_queue::CommandQueue;
use opencl3::context::Context;
use opencl3::device::{Device, CL_DEVICE_TYPE_GPU};
use opencl3::platform::get_platforms;
use opencl3::kernel::Kernel;
use opencl3::memory::{Buffer, ClMem, CL_MEM_READ_WRITE};
use opencl3::program::Program;
use opencl3::types::CL_BLOCKING;
use std::ptr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_POINTS: usize = 1 << 26;
#[cfg(test)]
const MIN_WORDS: usize = 2048;
const AUTO_DIGITS: u64 = 100_000;
// Leave small products on the calling worker. Larger transfers can hide
// an independent scan of both inputs behind work on the device.
const OVERLAP_WORDS: usize = 1 << 17;

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum Mode {
    Auto,
    Cpu,
    Gpu,
    Cuda,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Adapter {
    pub id: String,
    pub name: String,
    pub bytes: u64,
}

impl Adapter {
    pub fn new(api: &str, index: usize, name: &str, bytes: u64) -> Self {
        Self {
            id: format!("{api}:{index}"),
            name: name.split_whitespace().collect::<Vec<_>>().join(" "),
            bytes,
        }
    }

    // Keep this format in sync with the desktop device chooser.
    pub fn record(&self) -> String {
        format!("{}\t{} MiB\t{}", self.id, self.bytes / 1_048_576, self.name)
    }

    fn matches(&self, id: Option<&str>, name: Option<&str>, expected: Option<&str>) -> bool {
        id.is_none_or(|s| self.id == s)
            && name.is_none_or(|s| self.name.to_ascii_lowercase().contains(&s.trim().to_ascii_lowercase()))
            && expected.is_none_or(|s| self.record() == s)
    }
}

pub fn parse_id(text: &str) -> Result<String, String> {
    if let Some((kind, index)) = text.split_once(':') {
        if matches!(kind, "cuda" | "opencl") && index.bytes().all(|x| x.is_ascii_digit()) {
            if let Ok(i) = index.parse::<u32>() {
                return Ok(format!("{kind}:{i}"));
            }
        }
    }
    Err("use a GPU ID from --list-gpus, such as cuda:0 or opencl:0".into())
}

fn ordered(mut entries: Vec<Adapter>) -> Vec<Adapter> {
    // Stable sort preserves driver order when two cards have the same memory.
    entries.sort_by_key(|a| std::cmp::Reverse(a.bytes));
    entries
}

fn candidates(cuda: bool) -> Result<Vec<Adapter>, String> {
    if cuda {
        crate::cuda::devices().map(ordered)
    } else {
        let devices = opencl_devices(false)?;
        Ok(ordered(devices.into_iter().map(|(info, _)| info).collect()))
    }
}

pub fn list() -> Vec<Adapter> {
    let mut all = candidates(true).unwrap_or_default();
    all.extend(candidates(false).unwrap_or_default());
    all
}

enum Backend {
    #[cfg(test)]
    Reference,
    Cuda(crate::cuda::Cuda),
    OpenCl(Driver),
}

impl Backend {
    fn transfer(&mut self, a: &[u64], b: &[u64]) -> Result<Vec<u64>, String> {
        match self {
            #[cfg(test)]
            Self::Reference => {
                let words = a.len() + b.len();
                let product = Natural::from_limbs_asc(a) * Natural::from_limbs_asc(b);
                let mut limbs = product.into_limbs_asc();
                limbs.resize(packed_len(words), 0);
                Ok(limbs)
            }
            Self::Cuda(d) => d.transfer(a, b),
            Self::OpenCl(d) => d.transfer(a, b),
        }
    }
    fn multiply(&mut self, a: &Natural, b: &Natural) -> Result<Natural, String> {
        finish(self.transfer(a.as_limbs_asc(), b.as_limbs_asc())?, a, b)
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
    count: AtomicU64,
    queue: Queue,
    threshold: usize,
    required: bool,
    stats: Arc<DeviceStats>,
    max_points: usize,
}

struct Session {
    driver: Backend,
    failure: Option<String>,
}

// Estimate queue cost in transform points. A faster device may accept a
// short backlog, but never serialize all CPU workers behind a single GPU.
// The atomic is advisory. The mutex protects every device operation.
struct Queue {
    points: AtomicUsize,
    slots: AtomicUsize,
    depth: usize,
}

struct Ticket<'a>(&'a Queue, usize);

impl Queue {
    fn new(cpu: Duration, gpu: Duration) -> Self {
        let depth = (cpu.as_nanos() / gpu.as_nanos().max(1)).clamp(1, 4) as usize;
        Self { points: AtomicUsize::new(0), slots: AtomicUsize::new(0), depth }
    }
    fn claim(counter: &AtomicUsize, amount: usize, limit: usize) -> bool {
        let mut old = counter.load(Relaxed);
        loop {
            let Some(next) = old.checked_add(amount) else { return false };
            if next > limit { return false; }
            match counter.compare_exchange_weak(old, next, Relaxed, Relaxed) {
                Ok(_) => return true,
                Err(now) => old = now,
            }
        }
    }
    fn enter(&self, points: usize, force: bool) -> Option<Ticket<'_>> {
        // A points-only limit permits a long queue of successively larger
        // transforms. Bound the number of workers waiting on the driver too.
        let depth = if force { usize::MAX } else { self.depth };
        if !Self::claim(&self.slots, 1, depth) { return None; }
        if !Self::claim(&self.points, points, depth.saturating_mul(points)) {
            self.slots.fetch_sub(1, Relaxed);
            return None;
        }
        Some(Ticket(self, points))
    }
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        self.0.points.fetch_sub(self.1, Relaxed);
        self.0.slots.fetch_sub(1, Relaxed);
    }
}

impl Accelerator {
    #[cfg(test)]
    pub(crate) fn simulated(max_points: usize) -> Self {
        Self {
            session: Mutex::new(Session { driver: Backend::Reference, failure: None }),
            count: AtomicU64::new(0),
            queue: Queue::new(Duration::from_millis(4), Duration::from_millis(1)),
            threshold: MIN_WORDS,
            required: true,
            stats: Arc::new(DeviceStats::default()),
            max_points,
        }
    }

    pub fn start(
        mode: Mode, digits: u64, ui: &Progress, id: Option<&str>, name: Option<&str>,
    ) -> Result<Option<Self>, String> {
        if mode == Mode::Cpu || (mode == Mode::Auto && digits < AUTO_DIGITS) {
            ui.note(if mode == Mode::Cpu {
                "CPU selected by request."
            } else {
                "CPU selected for this small calculation."
            });
            return Ok(None);
        }
        let expected = id.and_then(|_| std::env::var("PIFORGE_GPU_SIGNATURE").ok());
        let result = ui.stage("Test dedicated GPU", 0, |_| {
            let mut failures = Vec::new();
            let mut slower = None;
            // Probe CUDA first. Avoid loading an additional runtime when it wins.
            for cuda in [true, false] {
                if (!cuda && mode == Mode::Cuda) || id.is_some_and(|s| s.starts_with("cuda:") != cuda) {
                    continue;
                }
                let devices = match candidates(cuda) {
                    Ok(d) => d,
                    Err(e) => {
                        failures.push(e);
                        continue;
                    }
                };
                for info in devices {
                    if !info.matches(id, name, expected.as_deref()) {
                        continue;
                    }
                    let driver = if cuda {
                        crate::cuda::Cuda::open(&info).map(Backend::Cuda)
                    } else {
                        Driver::open(&info, false).map(Backend::OpenCl)
                    };
                    match driver.and_then(|d| Self::calibrate(d, mode, digits)) {
                        Ok((Some(active), report)) => return Ok((Some(active), report)),
                        Ok((None, report)) => slower = Some(report),
                        Err(e) => failures.push(format!("{} {}: {e}", info.id, info.name)),
                    }
                }
            }
            if let Some(report) = slower {
                return Ok((None, report));
            }
            let mut reason = "no usable matching dedicated GPU. Refresh the device list".to_owned();
            if !failures.is_empty() {
                reason.push_str(&format!(" ({})", failures.join(", ")));
            }
            Err(reason)
        });
        match result {
            Ok((active, report)) => {
                ui.note(&report);
                if let Some(gpu) = &active {
                    ui.track(gpu.stats.clone());
                    ui.note(if gpu.required {
                        "Dedicated GPU selected. CPU workers share the load when the GPU queue fills."
                    } else {
                        "Auto selected GPU. Busy workers can also multiply on the CPU."
                    });
                }
                Ok(active)
            }
            Err(e) if mode == Mode::Auto => {
                ui.note(&format!("CPU selected. GPU unavailable ({e})."));
                Ok(None)
            }
            Err(e) => Err(format!("GPU initialization failed ({e}). Try --cpu.")),
        }
    }

    fn calibrate(
        mut driver: Backend, mode: Mode, digits: u64,
    ) -> Result<(Option<Self>, String), String> {
        // The first dispatch includes driver JIT costs. Warm up before timing.
        let warm = Natural::from_owned_limbs_asc(vec![u64::MAX; 256]);
        if driver.multiply(&warm, &warm)? != &warm * &warm {
            return Err("GPU carry-chain test disagreed with CPU".into());
        }
        let mut chosen = None;
        let (name, max_points) = driver.properties();
        let mut report = name.clone();
        for words in [8192, 32_768, 131_072] {
            if words > 32_768 && digits < 3_000_000 {
                break;
            }
            // The old probe ended 17 limbs *below* a radix boundary. Real
            // operands just above that boundary need twice as many points.
            // Test the padded cost at the proposed minimum on large jobs.
            let extra = if digits >= 3_000_000 && 16 * words <= max_points { 17 } else { 0 };
            if 8 * words > max_points {
                break;
            }
            let a = sample(words, 0xe8f1_239d_a864_27bc);
            let b = sample(words + extra, 0x54cb_a631_b9e8_0001);
            let start = Instant::now();
            let reference = crate::cpu::mul(&a, &b);
            let first = start.elapsed();
            let start = Instant::now();
            let repeat = crate::cpu::mul(&a, &b);
            let cpu = first.min(start.elapsed());
            if repeat != reference {
                return Err("CPU calibration inconsistent".into());
            }
            drop(repeat);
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
            let faster = gpu < cpu.mul_f64(0.90);
            if mode != Mode::Auto || faster {
                // A pinned card still has to do actual work. Never extrapolate
                // a win at 8192 down to 2048. On a wide CPU leave at most one
                // worker waiting while another owns the device.
                let mut queue = Queue::new(cpu, gpu);
                if rayon::current_num_threads() >= 8 {
                    queue.depth = queue.depth.min(2);
                }
                chosen = Some((words, queue));
            }
            if faster {
                break;
            }
        }
        if let Some((threshold, queue)) = chosen {
            let depth = queue.depth;
            let session = Mutex::new(Session {
                driver,
                failure: None,
            });
            Ok((
                Some(Self {
                    session,
                    count: AtomicU64::new(0),
                    queue,
                    threshold,
                    required: mode != Mode::Auto,
                    stats: Arc::new(DeviceStats::default()),
                    max_points,
                }),
                format!("{report}. GPU enabled. Threshold {threshold} limbs, queue depth {depth}."),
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
        self.try_product(a.as_limbs_asc(), b.as_limbs_asc(), final_scale && self.required)
    }

    // Native splits can offer their existing slices, including high zero
    // limbs, without allocating two additional large Natural values.
    // The splitter handles a declined request directly on the CPU.
    pub(crate) fn attempt_limbs(&self, a: &[u64], b: &[u64]) -> Option<Natural> {
        self.try_product(a, b, false)
    }

    fn try_product(&self, a: &[u64], b: &[u64], force: bool) -> Option<Natural> {
        let (small, large) = (a.len().min(b.len()), a.len().max(b.len()));
        let words = small + large;
        if small == 0
            || words.next_power_of_two() > self.max_points / 4
            || (!force && (small < self.threshold || large > 4 * small))
        {
            return None;
        }
        let ticket = self.queue.enter(words.next_power_of_two() * 4, force)?;
        let transfer = move || {
            // Both the queue reservation and driver lock end before this
            // branch returns. Never wait for a Rayon join holding either.
            let _ticket = ticket;
            let mut session = self.session.lock().ok()?;
            if session.failure.is_some() {
                return None;
            }
            let started = Instant::now();
            let packed = match session.driver.transfer(a, b) {
                Ok(packed) => packed,
                Err(e) => {
                    session.failure = Some(e);
                    return None;
                }
            };
            let timing = match &session.driver {
                Backend::Cuda(d) => Some(d.last_ms),
                _ => None,
            };
            Some((packed, timing, started.elapsed()))
        };
        let check_inputs = || input_residues(a, b);
        let ((packed, timing, service), expected) =
            if words >= OVERLAP_WORDS && rayon::current_num_threads() > 1 {
                let (result, expected) = rayon::join(transfer, check_inputs);
                (result?, expected)
            } else {
                (transfer()?, check_inputs())
            };
        // Other products may transform while the CPU certifies this one.
        match certify(packed, words, expected) {
            Ok(product) => {
                self.count.fetch_add(1, Relaxed);
                self.stats.record(timing, service);
                Some(product)
            }
            Err(e) => {
                self.session.lock().ok()?.failure.get_or_insert(e);
                None
            }
        }
    }

    pub fn benchmark(&self, digits: u64, ui: &Progress) -> Result<(), String> {
        use crate::engine::{calculate, calculate_with, Formula};

        let before = self.count.load(Relaxed);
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
        let used = self.count.load(Relaxed) - before;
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

    pub fn completed(&self) -> u64 {
        self.count.load(Relaxed)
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
            let count = self.count.load(Relaxed);
            ui.note(&format!("{count} products completed on {}", session.driver.properties().0));
            if count == 0 {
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

fn dispatch(device: Option<&Accelerator>, a: &Natural, b: &Natural, scale: bool) -> Natural {
    let Some(gpu) = device else { return crate::cpu::mul(a, b) };
    let words = a.as_limbs_asc().len() + b.as_limbs_asc().len();
    if words.next_power_of_two() > gpu.max_points / 4 {
        // Only retry on smaller pieces if the whole product cannot fit.
        // A busy queue sends the entire operation to the CPU immediately.
        return crate::cpu::mul_with(a, b, device);
    }
    gpu.attempt(a, b, scale).unwrap_or_else(|| crate::cpu::mul(a, b))
}

pub fn multiply(device: Option<&Accelerator>, a: &Natural, b: &Natural) -> Natural {
    dispatch(device, a, b, false)
}

// Include at least the actual numerator product for tiny explicit jobs.
pub fn scale(device: Option<&Accelerator>, a: &Natural, b: &Natural) -> Natural {
    dispatch(device, a, b, true)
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
    pack: Kernel,
    workspace: Option<Workspace>,
}

fn message(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn opencl_devices(software_test: bool) -> Result<Vec<(Adapter, Device)>, String> {
    if !cfg!(target_endian = "little") {
        return Err("little-endian host required".into());
    }
    let testing = cfg!(test) && software_test;
    let kind = if testing { opencl3::device::CL_DEVICE_TYPE_CPU } else { CL_DEVICE_TYPE_GPU };
    let mut result = Vec::new();
    let mut index = 0;
    for platform in get_platforms().map_err(message)? {
        // One platform without GPU support must not hide other vendors.
        let Ok(ids) = platform.get_devices(kind) else { continue };
        for raw in ids {
            let d = Device::new(raw);
            let slot = index;
            index += 1;
            if !d.endian_little().unwrap_or(false)
                || (!testing && d.host_unified_memory().unwrap_or(true))
                || !d.available().unwrap_or(false)
                || !d.compiler_available().unwrap_or(false)
            {
                continue;
            }
            let (Ok(name), Ok(bytes)) = (d.name(), d.global_mem_size()) else { continue };
            if name.trim().is_empty() || bytes < 65536 * 64
                || d.max_mem_alloc_size().unwrap_or(0) < 65536 * 16
            {
                continue;
            }
            result.push((Adapter::new("opencl", slot, &name, bytes), d));
        }
    }
    Ok(result)
}

impl Driver {
    fn open(wanted: &Adapter, software_test: bool) -> Result<Self, String> {
        let device = opencl_devices(software_test)?.into_iter()
            .find(|(info, _)| info == wanted)
            .map(|(_, d)| d)
            .ok_or("selected OpenCL device is no longer available")?;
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
            pack: kernel("pack_limbs")?,
            workspace: None,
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

    fn transfer(&mut self, x: &[u64], y: &[u64]) -> Result<Vec<u64>, String> {
        if x.is_empty() || y.is_empty() {
            return Err("empty OpenCL input".into());
        }
        let words = x.len() + y.len();
        let n = (words * 4).next_power_of_two().max(32);
        self.reserve(n)?;
        let space = self.workspace.as_mut().ok_or("missing GPU buffers")?;
        let io = space.io.get();
        let data = space.data.get();
        let roots = space.roots.get();
        let mut host = vec![0u64; packed_len(words)];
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
            self.pack.set_arg(0, &io).map_err(message)?;
            self.pack.set_arg(1, &data).map_err(message)?;
            self.pack.set_arg(2, &(words as u32)).map_err(message)?;
            self.pack.set_arg(3, &coefficient_limit(x.len(), y.len())).map_err(message)?;
            launch(&self.queue, &self.pack, n / 4)?;
            self.queue
                .enqueue_read_buffer(&space.data, CL_BLOCKING, 0, &mut host, &[])
                .map_err(message)?;
        }
        Ok(host)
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

pub(crate) fn coefficient_limit(x: usize, y: usize) -> u64 {
    4 * x.min(y) as u64 * 65535 * 65535
}

pub(crate) fn packed_len(words: usize) -> usize {
    words + words.div_ceil(8)
}

// The device adds each raw limb's high part into the next limb. For every
// overflow byte, add the missing unit one limb further up. All-ones runs
// can be arbitrarily long. Most groups of eight have no outstanding carry.
fn carry(packet: &mut [u64], words: usize) -> Result<(), String> {
    if packet.len() != packed_len(words) {
        return Err("incorrect GPU packet size".into());
    }
    let (limbs, flags) = packet.split_at_mut(words);
    for (group, &bits) in flags.iter().enumerate() {
        if bits == 0 {
            continue;
        }
        for (byte, flag) in bits.to_le_bytes().into_iter().enumerate() {
            if flag == 0 {
                continue;
            }
            let i = group * 8 + byte;
            if flag != 1 || i == 0 || i >= words {
                return Err("GPU coefficient, padding or carry flag check failed".into());
            }
            let mut k = i + 1;
            loop {
                let Some(limb) = limbs.get_mut(k) else {
                    return Err("GPU carry outside the product".into());
                };
                *limb = limb.wrapping_add(1);
                if *limb != 0 {
                    break;
                }
                k += 1;
            }
        }
    }
    Ok(())
}

fn input_residues(a: &[u64], b: &[u64]) -> Residues {
    let left = Residues::words(a);
    let right = if ptr::eq(a, b) { left } else { Residues::words(b) };
    left * right
}

pub(crate) fn finish(packet: Vec<u64>, a: &Natural, b: &Natural) -> Result<Natural, String> {
    let (x, y) = (a.as_limbs_asc(), b.as_limbs_asc());
    certify(packet, x.len() + y.len(), input_residues(x, y))
}

fn certify(mut packet: Vec<u64>, words: usize, expected: Residues) -> Result<Natural, String> {
    carry(&mut packet, words)?;
    packet.truncate(words);
    let product = Natural::from_owned_limbs_asc(packet);
    if Residues::big(&product) != expected {
        return Err("GPU product failed its modular checks".into());
    }
    Ok(product)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{calculate, calculate_with, Formula};

    #[test]
    fn supports_multiple_models_and_distinct_slots() {
        let a = Adapter::new("cuda", 0, "NVIDIA GeForce RTX 5080 Laptop GPU", 16 << 30);
        let b = Adapter::new("cuda", 1, "NVIDIA RTX A6000", 48 << 30);
        let twin = Adapter::new("cuda", 2, &b.name, b.bytes);
        let amd = Adapter::new("opencl", 0, " AMD Radeon\tRX 7900 XTX\n", 24 << 30);
        let arc = Adapter::new("opencl", 1, "Intel Arc A770", 16 << 30);
        assert!(a.matches(None, Some("5080"), None));
        assert!(!b.matches(None, Some("5080"), None));
        assert!(!b.matches(Some("cuda:2"), None, None));
        assert!(!b.matches(Some("cuda:1"), None, Some(&a.record())));
        assert_eq!(ordered(vec![a.clone(), b.clone(), twin.clone()]), [b, twin, a]);
        assert_eq!(amd.record(), "opencl:0\t24576 MiB\tAMD Radeon RX 7900 XTX");
        assert!(amd.matches(Some("opencl:0"), Some("rAdEon"), None));
        assert!(arc.matches(None, Some("Arc"), None));
        assert!(!arc.matches(Some("cuda:1"), None, None));
    }

    #[test]
    fn bad_device_results_are_rejected() {
        let x = Natural::from(7u64);
        let y = Natural::from(9u64);
        assert_eq!(finish(vec![63, 0, 0], &x, &y).unwrap(), Natural::from(63u8));
        for packet in [
            vec![63, 0],             // truncated transfer
            vec![64, 0, 0],          // incorrect product
            vec![63, 0, 2],          // coefficient bound or padding error
            vec![63, 0, 1],          // no carry into the first word
            vec![63, 0, 1 << 8],     // carry beyond final limb
            vec![63, 0, 1 << 16],    // uninitialized trailing flags
        ] {
            assert!(finish(packet, &x, &y).is_err());
        }
    }

    #[test]
    fn packed_carries_cross_word_and_flag_boundaries() {
        for words in [8, 9, 15, 16, 17, 1025] {
            let mut packet = vec![0; packed_len(words)];
            packet[2..words - 1].fill(u64::MAX);
            packet[words] = 1 << 8;
            carry(&mut packet, words).unwrap();
            assert!(packet[..words - 1].iter().all(|&x| x == 0));
            assert_eq!(packet[words - 1], 1);
            packet[..words].fill(u64::MAX);
            assert!(carry(&mut packet, words).is_err());
        }
        let mut packet = vec![0; packed_len(18)];
        packet[18] = 1 << 56;
        packet[19] = 1;
        carry(&mut packet, 18).unwrap();
        assert_eq!(&packet[7..11], &[0, 1, 1, 0]);
    }

    #[test]
    fn calibrated_backlog_sends_overflow_work_to_cpu() {
        let fast = Queue::new(Duration::from_millis(10), Duration::from_millis(1));
        let slow = Queue::new(Duration::from_millis(2), Duration::from_millis(3));
        assert_eq!((fast.depth, slow.depth), (4, 1));
        let a = fast.enter(8192, false).unwrap();
        assert!(fast.enter(1024, false).is_none());
        assert!(fast.enter(1024, true).is_some());
        assert!(fast.enter(8192, false).is_some());
        drop(a);
        assert_eq!(fast.points.load(Relaxed), 0);
        let _held = slow.enter(8192, false).unwrap();
        assert!(slow.enter(8192, false).is_none());
    }

    #[test]
    fn growing_transforms_do_not_queue_an_unbounded_number_of_workers() {
        let q = Queue::new(Duration::from_millis(2), Duration::from_millis(1));
        let a = q.enter(2048, false).unwrap();
        let b = q.enter(8192, false).unwrap();
        assert!(q.enter(1 << 20, false).is_none());
        drop((a, b));
        let large = q.enter(1 << 20, false).unwrap();
        assert!(q.enter(1024, false).is_none());
        let other = q.enter(1 << 20, false).unwrap();
        drop((large, other));
        assert_eq!(q.slots.load(Relaxed), 0);
        assert_eq!(q.points.load(Relaxed), 0);
    }

    #[test]
    fn split_limbs_overlap_checks_and_release_queue_slots() {
        // Keep the logical input large enough to use parallel input checks.
        // Native differences can contain arbitrarily many high zero limbs.
        let mut x = vec![0; OVERLAP_WORDS / 2];
        x[..3].copy_from_slice(&[u64::MAX, 23, 451]);
        let mut y = vec![0; x.len()];
        y[2] = 17;
        let a = Natural::from_limbs_asc(&x);
        let b = Natural::from_limbs_asc(&y);
        let points = OVERLAP_WORDS * 4;
        let device = Accelerator::simulated(points);
        let busy = device.queue.enter(points * device.queue.depth, true).unwrap();
        assert!(device.attempt_limbs(&x, &y).is_none());
        drop(busy);
        assert!(device.attempt_limbs(&x, &[]).is_none());
        assert!(device.attempt_limbs(&x, &y[..MIN_WORDS - 1]).is_none());
        for workers in [1, 2] {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(workers).build().unwrap();
            let (prod, square) = pool.install(|| rayon::join(
                || device.attempt_limbs(&x, &y),
                || device.attempt_limbs(&x, &x),
            ));
            assert_eq!(prod.unwrap(), &a * &b);
            assert_eq!(square.unwrap(), &a * &a);
            assert_eq!(device.queue.points.load(Relaxed), 0);
        }
        assert_eq!(device.completed(), 4);
        y.push(0);
        assert!(device.attempt_limbs(&x, &y).is_none());
        device.require_success().unwrap();
    }

    #[test]
    #[ignore = "ten million places through the wide path with CPU products"]
    fn wide_path_ten_million_mpfr() {
        use sha2::{Digest, Sha256};
        let mut device = Accelerator::calibrate(Backend::Reference, Mode::Cuda, 10_000_000)
            .unwrap().0.unwrap();
        // A simulated device is slower than the CPU. Force the low cutoff
        // to keep the integration test independent of calibration timing.
        device.threshold = MIN_WORDS;
        device.queue.depth = 4;
        let ui = Progress::new(false);
        let pool = rayon::ThreadPoolBuilder::new().num_threads(2).build().unwrap();
        let result = pool.install(|| {
            calculate_with(Formula::Chudnovsky, 10_000_000, &ui, Some(&device)).unwrap()
        });
        assert_eq!(
            format!("{:x}", Sha256::digest(result.as_bytes())),
            "000ef6ea6a6996252017f7a7698d386bfb5fe9539493c7667cc99a6d6e96b6f1"
        );
        assert!(device.count.load(Relaxed) > 119);
    }

    #[test]
    fn opencl_end_to_end() {
        // The Linux CI job sets this to "cpu" for PoCL. Developers can
        // request "gpu" to test an installed dedicated GPU explicitly.
        let Ok(target) = std::env::var("PIFORGE_TEST_OPENCL") else {
            return;
        };
        assert!(matches!(target.as_str(), "cpu" | "gpu" | "nvidia"));
        let software = target == "cpu";
        let adapters = opencl_devices(software).unwrap();
        let info = &adapters.first().expect("OpenCL test device").0;
        let driver = Driver::open(info, software).unwrap();
        let (device, report) =
            Accelerator::calibrate(Backend::OpenCl(driver), Mode::Gpu, 100_000).unwrap();
        eprintln!("{report}");
        let mut device = device.unwrap();
        device.threshold = MIN_WORDS;
        // Split operands can have a zero high half or be zero throughout.
        let mut padded = vec![0; MIN_WORDS];
        padded[1] = u64::MAX;
        let zeros = vec![0; MIN_WORDS];
        assert_eq!(device.attempt_limbs(&padded, &zeros).unwrap(), 0u8);
        let operand = Natural::from_limbs_asc(&padded);
        assert_eq!(device.attempt_limbs(&padded, &padded).unwrap(), &operand * &operand);
        for (n, m) in [(1, 1), (3, 5), (4, 5), (32, 11), (8193, 8192), (127, 9), (16384, 16384)] {
            let a = sample(n, 0xedcc_ee01_7c84_2ab5);
            let b = sample(m, 0x13a1_471e_9c6b_d813);
            let result = device.attempt(&a, &b, true).unwrap();
            assert_eq!(result, &a * &b, "lengths {n}, {m}");
        }
        let ui = Progress::new(false);
        device.benchmark(100_000, &ui).unwrap();
        let computed = calculate_with(Formula::Chudnovsky, 100_000, &ui, Some(&device)).unwrap();
        let reference = calculate(Formula::Ramanujan, 100_000, &ui).unwrap();
        assert_eq!(computed, reference);
        let count = device.count.load(Relaxed);
        let tiny = calculate_with(Formula::Chudnovsky, 12, &ui, Some(&device)).unwrap();
        assert_eq!(tiny, "3.141592653589\n");
        assert_eq!(device.count.load(Relaxed), count + 1);
        let state = device.session.lock().unwrap();
        assert!(state.failure.is_none(), "{:?}", state.failure);
        assert!(device.count.load(Relaxed) > 0);
        eprintln!(
            "Validated {} OpenCL products during full calculation",
            device.count.load(Relaxed)
        );
    }
}
