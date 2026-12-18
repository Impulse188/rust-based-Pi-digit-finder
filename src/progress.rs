//! A terminal reporter, kept off the worker threads. Redirected logs contain
//! only stage changes. The percentage measures series work, not time left.
use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

pub struct Progress {
    start: Instant,
    enabled: bool,
    terminal: bool,
}

impl Progress {
    pub fn new(enabled: bool) -> Self {
        Self {
            start: Instant::now(),
            enabled,
            terminal: enabled && io::stderr().is_terminal(),
        }
    }

    pub fn elapsed(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    pub fn note(&self, message: &str) {
        if self.enabled {
            let _ = writeln!(io::stderr(), "{:>8.2}s  {message}", self.elapsed());
        }
    }

    pub fn stage<T>(&self, label: &str, total: u64, work: impl FnOnce(&AtomicU64) -> T) -> T {
        let done = AtomicU64::new(0);
        if !self.terminal {
            self.note(label);
            return work(&done);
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
                        "\r{:>8.2}s  {label}  {status}",
                        self.elapsed()
                    );
                    match recv.recv_timeout(Duration::from_millis(125)) {
                        Err(RecvTimeoutError::Timeout) => tick += 1,
                        _ => break,
                    }
                }
                let _ = write!(io::stderr(), "\r{:>8.2}s  {label}  ", self.elapsed());
                let suffix = if total == 0 {
                    ""
                } else {
                    "[====================] 100%"
                };
                let _ = writeln!(io::stderr(), "{suffix} ");
            });
            let result = work(&done);
            let _ = stop.send(());
            result
        })
    }
}
