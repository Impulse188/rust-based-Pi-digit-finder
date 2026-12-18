#![deny(unsafe_code)]

mod audit;
mod cli;
mod engine;
mod files;
#[allow(unsafe_code)]
mod gpu;
mod progress;

use cli::{Options, Target};
use engine::{calculate, Formula};
use progress::Progress;
use std::io::{self, Write};
use std::process::ExitCode;

fn run(options: Options) -> Result<(), String> {
    let Options {
        digits,
        target,
        verify,
        quiet,
        threads,
        mode,
    } = options;
    let ui = Progress::new(!quiet);
    if let Target::Save(path) = &target {
        files::ensure_new(path)?;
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

    if let Target::Check(path) = &target {
        let file = files::open_check(path, digits)?;
        let reference = calculate(Formula::Ramanujan, digits, &ui)?;
        ui.stage("Compare file with Ramanujan", 0, |_| {
            files::compare(file, reference.as_bytes())
        })?;
        ui.note(&format!(
            "PASS  {} matches all {digits} decimal places.",
            path.display()
        ));
        return Ok(());
    }

    let device = gpu::Accelerator::start(mode, digits, &ui)?;
    if matches!(&target, Target::Benchmark) {
        return device
            .as_ref()
            .ok_or("no GPU for the benchmark")?
            .benchmark(digits, &ui);
    }
    let text = engine::calculate_with(Formula::Chudnovsky, digits, &ui, device.as_ref())?;
    if let Some(gpu) = device {
        gpu.report(&ui);
    }
    ui.note("Arithmetic, decimal conversion and reference prefix passed.");
    if verify {
        let other = calculate(Formula::Ramanujan, digits, &ui)?;
        files::compare(other.as_bytes(), text.as_bytes())
            .map_err(|e| format!("the two formulas disagree: {e}"))?;
        ui.note(&format!(
            "PASS  Both formulas agree at all {digits} decimal places."
        ));
    }

    match target {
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
