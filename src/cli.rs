use crate::{engine::MAX_DIGITS, gpu::Mode};
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;

const HELP: &str = "\
PiForge 1.0  |  Calculate and check the decimal digits of pi

  piforge                               Interactive mode
  piforge DIGITS [-o FILE | --stdout] [--verify] [--gpu | --cpu] [--threads N] [--quiet]
  piforge DIGITS --check FILE [--threads N] [--quiet]
  piforge DIGITS --benchmark [--threads N]

DIGITS counts places after the decimal point. Examples: 50, 100_000, 500k, 1m
The result is truncated. The default file is pi-DIGITS.txt in this folder.

  -o, --output FILE   Write a new file and read it back. Never overwrite.
      --stdout        Send just the digits and one newline to standard output.
      --verify        Also recompute every digit with Ramanujan's formula.
      --check FILE    Check an existing file with Ramanujan's formula.
      --benchmark     Compare CPU and NVIDIA runs without writing a file.
      --gpu           Require NVIDIA OpenCL and try eligible large products.
      --cpu           Disable automatic NVIDIA testing at 1m places and up.
  -j, --threads N     Use 1 to 256 workers. The default uses available CPUs.
  -q, --quiet         Hide progress and success messages.
  -h, --help          Show this help.
  -V, --version       Show the version.

  piforge 1m --verify
  piforge 1m --check pi-1000000.txt
  piforge 50 --stdout --quiet";

#[derive(Debug)]
pub enum Target {
    Save(PathBuf),
    Stdout,
    Check(PathBuf),
    Benchmark,
}

#[derive(Debug)]
pub struct Options {
    pub digits: u64,
    pub target: Target,
    pub verify: bool,
    pub quiet: bool,
    pub threads: usize,
    pub mode: Mode,
}

fn precision(input: &str) -> Result<u64, String> {
    let value = input.trim();
    let (core, factor) = match value.as_bytes().last() {
        Some(b'k' | b'K') => (&value[..value.len() - 1], 1_000),
        Some(b'm' | b'M') => (&value[..value.len() - 1], 1_000_000),
        _ => (value, 1),
    };
    if core.is_empty()
        || core.starts_with('_')
        || core.ends_with('_')
        || core.contains("__")
        || !core.bytes().all(|b| b.is_ascii_digit() || b == b'_')
    {
        return Err("use a whole number of decimal places, such as 1000, 250k or 1m".into());
    }
    let d = core
        .replace('_', "")
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(factor))
        .filter(|&n| n <= MAX_DIGITS);
    d.ok_or_else(|| format!("decimal count must be between 0 and {MAX_DIGITS}"))
}

fn default_path(d: u64) -> PathBuf {
    PathBuf::from(format!("pi-{d}.txt"))
}

fn ask(prompt: &str) -> Result<String, String> {
    eprint!("{prompt}");
    io::stderr().flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    if io::stdin()
        .read_line(&mut line)
        .map_err(|e| e.to_string())?
        == 0
    {
        return Err("input ended".into());
    }
    Ok(line.trim().to_owned())
}

fn interactive() -> Result<Options, String> {
    eprintln!("PiForge   |   Decimal digits of pi\n");
    let digits = loop {
        let input = ask("Decimal places (1000, 100k, 1m) [100000]: ")?;
        match precision(if input.is_empty() { "100000" } else { &input }) {
            Ok(d) => break d,
            Err(e) => eprintln!("{e}"),
        }
    };
    let mut path = default_path(digits);
    let mut check = false;
    while path.try_exists().map_err(|e| e.to_string())? {
        eprintln!("{} already exists.", path.display());
        let input = ask("Press Enter to verify it, or type a new filename: ")?;
        if input.is_empty() {
            check = true;
            break;
        }
        path = PathBuf::from(input);
    }
    let mut verify = false;
    if !check {
        loop {
            let input = ask("Also recompute with a second formula? Slower [y/N]: ")?;
            match input.to_ascii_lowercase().as_str() {
                "y" | "yes" => {
                    verify = true;
                    break;
                }
                "" | "n" | "no" => break,
                _ => eprintln!("Enter y or n."),
            }
        }
    }
    let target = if check {
        Target::Check(path)
    } else {
        Target::Save(path)
    };
    Ok(Options {
        digits,
        target,
        verify,
        quiet: false,
        threads: 0,
        mode: Mode::Auto,
    })
}

fn parse(args: impl Iterator<Item = String>) -> Result<Option<Options>, String> {
    let mut args = args;
    let mut count = None;
    let mut mode = Mode::Auto;
    let mut target = None;
    let (mut verify, mut quiet, mut threads) = (false, false, 0);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("PiForge {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--verify" => verify = true,
            "--gpu" | "--cpu" => {
                if mode != Mode::Auto {
                    return Err("supply only one of --gpu and --cpu".into());
                }
                mode = if arg == "--gpu" {
                    Mode::Nvidia
                } else {
                    Mode::Cpu
                };
            }
            "-q" | "--quiet" => quiet = true,
            "-j" | "--threads" => {
                if threads != 0 {
                    return Err("supply the thread count only once".into());
                }
                threads = args
                    .next()
                    .and_then(|s| s.parse::<usize>().ok())
                    .filter(|n| (1..=256).contains(n))
                    .ok_or("use --threads with a number from 1 to 256")?;
            }
            "-o" | "--output" | "--check" | "--stdout" | "--benchmark" => {
                if target.is_some() {
                    return Err("choose just one output, check or benchmark mode".into());
                }
                let dest = if arg == "--benchmark" {
                    Target::Benchmark
                } else if arg == "--stdout" {
                    Target::Stdout
                } else {
                    let path = args
                        .next()
                        .filter(|s| !s.is_empty() && !s.starts_with('-'))
                        .ok_or_else(|| format!("{arg} requires a filename"))?;
                    if arg == "--check" {
                        Target::Check(path.into())
                    } else {
                        Target::Save(path.into())
                    }
                };
                target = Some(dest);
            }
            _ if arg.starts_with('-') => return Err(format!("unknown option {arg}. See --help")),
            _ if count.is_some() => return Err("supply the decimal count only once".into()),
            _ => count = Some(precision(&arg)?),
        }
    }
    let digits = count.ok_or("supply the number of decimal places. See --help")?;
    let target = target.unwrap_or_else(|| Target::Save(default_path(digits)));
    if matches!(&target, Target::Benchmark) {
        if mode != Mode::Auto || verify {
            return Err("use --benchmark without --cpu, --gpu or --verify".into());
        }
        mode = Mode::Nvidia;
    }
    if mode == Mode::Nvidia && matches!(&target, Target::Check(_)) {
        return Err("--check always uses the CPU. Omit --gpu".into());
    }
    if verify && matches!(&target, Target::Check(_)) {
        return Err("--check already uses the second formula. Omit --verify".into());
    }
    Ok(Some(Options {
        digits,
        target,
        verify,
        quiet,
        threads,
        mode,
    }))
}

pub fn read() -> Result<Option<Options>, String> {
    let args = std::env::args_os()
        .skip(1)
        .map(|s| {
            s.into_string()
                .map_err(|_| "arguments must be valid Unicode")
        })
        .collect::<Result<Vec<_>, _>>()?;
    if args.is_empty() {
        if io::stdin().is_terminal() {
            return interactive().map(Some);
        }
        println!("{HELP}");
        return Ok(None);
    }
    parse(args.into_iter())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_shorthand_and_rejects_bad_precision() {
        for (s, expected) in [("0", 0), ("1_024", 1024), ("8K", 8000), ("1m", 1_000_000)] {
            assert_eq!(precision(s), Ok(expected));
        }
        for s in [
            "",
            "k",
            "-3",
            "+3",
            "1.5m",
            "1e6",
            "_9",
            "1__2",
            "99_",
            "1,5m",
            "1001m",
            "18446744073709551616",
            "18446744073709551615k",
        ] {
            assert!(precision(s).is_err(), "{s}");
        }
    }

    #[test]
    fn rejects_conflicts_and_missing_values() {
        for s in [
            "10 --benchmark --cpu",
            "10 --benchmark -o bad",
            "10 --gpu --cpu",
            "10 --gpu --check x",
            "12 --stdout -o x",
            "2 --check x --verify",
            "--quiet",
            "10 20",
            "1 -j 0",
            "1 --threads 257",
            "1 -o",
            "1 --check --quiet",
            "4 --bogus",
        ] {
            assert!(
                parse(s.split_whitespace().map(String::from)).is_err(),
                "{s}"
            );
        }
    }
}
