//! A terminal reporter, kept off the worker threads. Redirected logs contain
//! only stage changes. The percentage measures series work, not time left.
use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

fn elapsed_label(time: Duration) -> String {
    let ns = time.subsec_nanos();
    match time.as_secs() {
        0 if ns < 1_000 => format!("{ns}ns"),
        0 if ns < 1_000_000 => format!("{}.{:03}µs", ns / 1_000, ns % 1_000),
        0 => format!("{}.{:03}ms", ns / 1_000_000, ns / 1_000 % 1_000),
        secs @ 1..=59 => format!("{secs}.{:03}s", time.subsec_millis()),
        _ => format!("{:.2}s", time.as_secs_f64()),
    }
}

#[derive(Default)]
pub struct DeviceStats {
    products: AtomicU64,
    nanos: AtomicU64,
    service: AtomicU64,
}

impl DeviceStats {
    pub fn record(&self, cuda_ms: Option<f32>, elapsed: Duration) {
        self.service.fetch_add(elapsed.as_nanos() as u64, Relaxed);
        if let Some(ms) = cuda_ms {
            self.nanos.fetch_add((ms as f64 * 1e6) as u64, Relaxed);
        }
        self.products.fetch_add(1, Relaxed);
    }

    fn snapshot(&self) -> (u64, u64) {
        (self.products.load(Relaxed), self.nanos.load(Relaxed))
    }

    pub fn cuda_ms(&self) -> f64 {
        self.nanos.load(Relaxed) as f64 / 1e6
    }
}

pub struct Progress {
    device: OnceLock<Arc<DeviceStats>>,
    start: Instant,
    enabled: bool,
    terminal: bool,
    desktop: bool,
}

impl Progress {
    pub fn new(enabled: bool) -> Self {
        Self {
            start: Instant::now(),
            device: OnceLock::new(),
            enabled,
            terminal: enabled && io::stderr().is_terminal(),
            desktop: enabled && std::env::var("PIFORGE_DESKTOP").as_deref() == Ok("1"),
        }
    }

    pub fn track(&self, device: Arc<DeviceStats>) {
        let _ = self.device.set(device);
    }

    fn snapshot(&self) -> (u64, u64) {
        self.device.get().map_or((0, 0), |s| s.snapshot())
    }

    fn activity(&self, before: (u64, u64)) -> String {
        let (n, ns) = self.snapshot();
        if n <= before.0 {
            return String::new();
        }
        let mut msg = format!("GPU {} products", n - before.0);
        if ns > before.1 {
            msg.push_str(&format!("  CUDA {:.2} ms", (ns - before.1) as f64 / 1e6));
        }
        msg
    }

    fn elapsed(&self) -> String {
        elapsed_label(self.start.elapsed())
    }

    pub fn note(&self, message: &str) {
        if self.enabled {
            let _ = writeln!(io::stderr(), "{:>10}  {message}", self.elapsed());
        }
    }

    // Only the desktop launcher opts into these stable, tab-delimited records.
    // Numeric counters never depend on the user's regional number format.
    pub fn event(&self, stage: &str, state: &str, done: u64, total: u64) {
        if self.desktop {
            let (products, nanos) = self.snapshot();
            let _ = writeln!(io::stderr(), "@PF1\t{stage}\t{state}\t{done}\t{total}\t{products}\t{nanos}");
        }
    }

    fn resources(&self) {
        // Peak live file mappings (bytes), and the sum of successful device
        // calls with transfers (ns). Neither is a utilization percentage.
        let (_, _, peak) = crate::swap::stats();
        let service = self.device.get().map_or(0, |s| s.service.load(Relaxed));
        self.event("resources", "tick", peak, service);
    }

    fn desktop_stage<T>(&self, label: &str, total: u64, work: impl FnOnce(&AtomicU64) -> T) -> T {
        let code = match label {
            "Test dedicated GPU" => "device",
            "Read and verify checkpoint" => "load",
            "Combine saved prefix and new terms" => "merge",
            "Recheck saved series" | "Audit binary splitting" => "audit",
            "Commit verified checkpoint" => "checkpoint",
            "Reduce ratio and compute square root" => "root",
            "Scale, divide and verify" => "divide",
            "Convert and certify digits" => "decimal",
            "Write and read back every byte" => "write",
            _ if label.starts_with("Chudnovsky") || label.starts_with("Ramanujan")
                || label.starts_with("Euler factorial") || label.starts_with("Logarithm") => "series",
            _ => "other",
        };
        self.event(code, "begin", 0, total);
        let counter = AtomicU64::new(0);
        // Time only the stage body. Keep UI events, reporter thread setup
        // and teardown, and separately scheduled I/O out of the measurement.
        let run = || {
            let start = Instant::now();
            let result = work(&counter);
            (result, start.elapsed())
        };
        let pulse = total != 0 || matches!(code, "audit" | "root" | "divide");
        let (result, duration) = if !pulse {
            run()
        } else {
            thread::scope(|scope| {
                let (stop, recv) = mpsc::channel::<()>();
                let done = &counter;
                scope.spawn(move || {
                    while let Err(RecvTimeoutError::Timeout) = recv.recv_timeout(Duration::from_millis(125)) {
                        self.event(code, "tick", done.load(Relaxed), total);
                        self.resources();
                    }
                });
                let output = run();
                drop(stop);
                output
            })
        };
        if matches!(code, "series" | "merge" | "audit" | "root" | "divide" | "decimal") {
            let ns = u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
            self.event("timing", "end", ns, 0);
        }
        self.event(code, "end", counter.load(Relaxed), total);
        self.resources();
        result
    }

    pub fn stage<T>(&self, label: &str, total: u64, work: impl FnOnce(&AtomicU64) -> T) -> T {
        if self.desktop {
            return self.desktop_stage(label, total, work);
        }
        let done = AtomicU64::new(0);
        let before = self.snapshot();
        if !self.terminal {
            self.note(label);
            let result = work(&done);
            let extra = self.activity(before);
            if !extra.is_empty() {
                self.note(&extra);
            }
            return result;
        }
        thread::scope(|scope| {
            let (stop, recv) = mpsc::channel::<()>();
            let counter = &done;
            scope.spawn(move || {
                let mut tick = 0;
                loop {
                    let status = if total > 0 {
                        let pct = (counter.load(Relaxed) * 100 / total).min(99);
                        let width = pct as usize / 5;
                        format!("[{:<20}] {pct:>2}%", "=".repeat(width))
                    } else {
                        ["|", "/", "-", "\\"][tick % 4].to_string()
                    };
                    let _ = write!(
                        io::stderr(),
                        "\r{:>10}  {label}  {status}  {}",
                        self.elapsed(),
                        self.activity(before)
                    );
                    match recv.recv_timeout(Duration::from_millis(125)) {
                        Err(RecvTimeoutError::Timeout) => tick += 1,
                        _ => break,
                    }
                }
                let _ = write!(io::stderr(), "\r{:>10}  {label}  ", self.elapsed());
                let suffix = if total == 0 {
                    ""
                } else {
                    "[====================] 100%"
                };
                let _ = writeln!(io::stderr(), "{suffix}  {}  ", self.activity(before));
            });
            let result = work(&done);
            let _ = stop.send(());
            result
        })
    }
}

#[cfg(test)]
mod timing_tests {
    use super::*;

    #[test]
    fn duration_units_follow_elapsed_time() {
        for (ns, text) in [
            (0, "0ns"), (999, "999ns"), (1_000, "1.000µs"),
            (999_999, "999.999µs"), (1_000_000, "1.000ms"),
            (999_999_999, "999.999ms"), (1_000_000_000, "1.000s"),
            (59_999_999_999, "59.999s"), (60_000_000_000, "60.00s"),
        ] {
            assert_eq!(elapsed_label(Duration::from_nanos(ns)), text);
        }
    }

    #[test]
    fn device_clock_includes_transfers_separately_from_cuda_events() {
        let stats = DeviceStats::default();
        stats.record(Some(1.25), Duration::from_millis(3));
        stats.record(None, Duration::from_millis(7));
        assert_eq!(stats.snapshot(), (2, 1_250_000));
        assert_eq!(stats.service.load(Relaxed), 10_000_000);
    }
}
