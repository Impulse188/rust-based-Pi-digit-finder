#![deny(unsafe_code)]

mod audit;
#[allow(unsafe_code)]
mod digit_scan;
mod constants;
#[allow(unsafe_code)]
mod cpu;
mod checkpoint;
#[allow(unsafe_code)]
mod cuda;
mod range;
#[allow(unsafe_code)]
mod swap;
mod wide;
mod workspace;

// NVIDIA Optimus high-performance preference. Compute selection also checks
// vendor, hardware integration status, name and availability directly.
#[cfg(windows)]
#[allow(unsafe_code)]
#[no_mangle]
pub static NvOptimusEnablement: u32 = 1;
mod cli;
mod engine;
mod files;
#[allow(unsafe_code)]
mod gpu;
mod progress;

use cli::{Options, Target};
use engine::Formula;
use constants::Constant;
use progress::Progress;
use std::io::{self, Write};
use std::process::ExitCode;

fn run(options: Options) -> Result<(), String> {
    if options.plan {
        return workspace::plan(&options);
    }
    let Options {
        constant,
        digits,
        start,
        prefix,
        mut work,
        hybrid,
        plan: _,
        gpu_name,
        gpu_device,
        target,
        verify,
        quiet,
        threads,
        mode,
    } = options;
    let ui = Progress::new(!quiet);
    let total = digits + start;
    if let Some(id) = &gpu_device {
        ui.note(&format!("Requiring dedicated GPU {id}"));
    }
    if let Some(name) = &gpu_name {
        ui.note(&format!("Requiring a dedicated GPU matching {name}"));
    }
    if total > 1_000_000_000 && work.is_none() {
        if matches!(target, Target::Benchmark) {
            return Err("choose a benchmark of at most 1B places".into());
        }
        work = Some("pi-work".into());
    }
    if (start > 0 || prefix.is_some()) && digits == 0 {
        return Err("request at least one new digit".into());
    }
    if let Target::Save(path) = &target {
        files::ensure_new(path)?;
    }
    let workspace = work
        .as_deref()
        .map(|dir| {
            let open = if hybrid { workspace::Workspace::hybrid } else { workspace::Workspace::open };
            open(
                dir,
                total,
                verify || matches!(&target, Target::Check(_)),
                &ui,
            )
        })
        .transpose()?;
    let job = engine::Job {
        skip: start,
        speed_only: matches!(target, Target::Speed),
        prefix: prefix.as_deref(),
        dir: workspace.as_ref().filter(|_| !hybrid).map(|w| w.dir.as_path()),
    };
    if start > 0 {
        ui.note(&format!("After {start} places. Work precision {total}."));
    }
    let mut builder = rayon::ThreadPoolBuilder::new();
    if threads != 0 {
        builder = builder.num_threads(threads);
    }
    builder
        .build_global()
        .map_err(|e| format!("cannot start worker threads: {e}"))?;
    ui.note(&format!(
        "{digits} decimal places  |  {} workers",
        rayon::current_num_threads()
    ));

    if total >= 100_000 {
        let backend = if !cpu::active() {
            "CPU arithmetic: portable Rust"
        } else if cfg!(target_arch = "aarch64") {
            "CPU arithmetic: GMP arm64"
        } else {
            "CPU arithmetic: GMP x64"
        };
        ui.note(backend);
        ui.event("arithmetic", "begin", rayon::current_num_threads() as u64, u64::from(cpu::active()));
    }
    if let Target::Check(path) = &target {
        let file = files::open_check(path, digits)?;
        let reference = engine::run_job(Formula::Ramanujan, total, &ui, None, &job)?;
        ui.stage("Compare file with Ramanujan", 0, |_| {
            files::compare(file, reference.as_bytes())
        })?;
        ui.note(&format!(
            "PASS  {} matches all {digits} decimal places.",
            path.display()
        ));
        return Ok(());
    }

    let device = gpu::Accelerator::start(mode, total, &ui, gpu_device.as_deref(), gpu_name.as_deref())?;
    if matches!(&target, Target::Benchmark) {
        return device
            .as_ref()
            .ok_or("no GPU for the benchmark")?
            .benchmark(digits, &ui);
    }
    let start_time = std::time::Instant::now();
    let text = if constant == Constant::Pi {
        engine::run_job(Formula::Chudnovsky, total, &ui, device.as_ref(), &job)?
    } else {
        constants::run_job(constant, total, &ui, &job)?
    };
    let seconds = start_time.elapsed().as_secs_f64();
    ui.note(&format!("Primary calculation through decimal checks: {seconds:.6} s"));
    let products = device.as_ref().map_or(0, gpu::Accelerator::completed);
    if let Some(gpu) = device {
        gpu.report(&ui);
        if mode != gpu::Mode::Auto {
            gpu.require_success()?;
        }
    }
    ui.note("Arithmetic and decimal checks passed.");
    ui.event("computed", "end", digits, digits);
    if verify {
        ui.event("second", "begin", 0, digits);
        let independent = engine::Job {
            skip: start,
            speed_only: false,
            prefix: None,
            dir: job.dir,
        };
        let other = engine::run_job(
            Formula::Ramanujan,
            total,
            &ui,
            None,
            if start == 0 && prefix.is_some() {
                &job
            } else {
                &independent
            },
        )?;
        files::compare(other.as_bytes(), text.as_bytes())
            .map_err(|e| format!("the two formulas disagree: {e}"))?;
        ui.note(&format!(
            "PASS  Both formulas agree at all {digits} decimal places."
        ));
    }

    if workspace.is_some() {
        let (count, _, peak) = swap::stats();
        ui.note(&format!(
            "SSD mappings {count}, peak mapped {:.1} MiB, heap fallbacks {}",
            peak as f64 / 1048576.,
            swap::fallbacks()
        ));
    }
    match target {
        Target::Speed => {
            if matches!(mode, gpu::Mode::Gpu | gpu::Mode::Cuda) && products == 0 {
                return Err("No products reached the required GPU. Try a larger run.".into());
            }
            if !text.is_empty() || seconds <= 0.0 {
                return Err("invalid native benchmark result".into());
            }
            let rate = digits as f64 / seconds;
            println!("PASS  Native π  |  {digits} places  |  {seconds:.6} s  |  {rate:.0} digits/s  |  {products} GPU products");
        }
        Target::Stdout => {
            let mut out = io::stdout().lock();
            out.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
            out.flush().map_err(|e| e.to_string())?;
            ui.note("Done.");
        }
        Target::Save(path) => {
            ui.stage("Write and read back every byte", 0, |_| {
                files::save(&path, &text)
            })?;
            ui.event("published", "end", digits, digits);
            if !quiet {
                let value = text.trim_end();
                if value.len() <= 102 {
                    ui.note(value);
                } else {
                    ui.note(&format!(
                        "{} ... {}",
                        &value[..42],
                        &value[value.len() - 20..]
                    ));
                }
                ui.note(&format!("Saved and checked {}", path.display()));
            }
        }
        Target::Check(_) | Target::Benchmark => unreachable!(),
    }
    Ok(())
}

fn main() -> ExitCode {
    let result = match cli::read() {
        Ok(Some(opts)) => run(opts),
        Ok(None) => Ok(()),
        Err(e) => Err(e),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("PiForge error: {e}");
            ExitCode::FAILURE
        }
    }
}
