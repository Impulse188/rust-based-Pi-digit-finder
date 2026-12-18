use crate::{
    engine::MAX_DIGITS,
    gpu::Mode,
    range::{parse_count, Prefix},
};
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;

const HELP: &str = "\
PiForge  |  Calculate and check the decimal digits of pi

  piforge                               Interactive mode
  piforge DIGITS [-o FILE | --stdout] [--verify] [--cuda | --gpu | --cpu] [--threads N] [--quiet]
  piforge DIGITS [--start COUNT] [--prefix FILE] [--work-dir DIR] [--plan]
  piforge DIGITS --check FILE [--threads N] [--quiet]
  piforge DIGITS --benchmark [--threads N]

DIGITS counts new decimal places. Examples: 50, 100_000, 500k, 1m, 1B, 3.14T
The result is truncated. The default file is pi-DIGITS.txt in this folder.

      --start COUNT   Skip COUNT fractional digits. Write only new digits and LF.
      --prefix FILE   Check existing digits (3. followed by digits). Infer start.
      --work-dir DIR  Keep disk state here and resume reusable work automatically.
      --resume DIR    Alias for --work-dir.
      --plan          Estimate resources without computing digits.
  -o, --output FILE   Write a new file and read it back. Never overwrite.
      --stdout        Send just the digits and one newline to standard output.
      --verify        Also recompute every digit with Ramanujan's formula.
      --check FILE    Check an existing file with Ramanujan's formula.
      --benchmark     Compare CPU and NVIDIA runs without writing a file.
      --gpu           Require NVIDIA acceleration. Prefer CUDA, then OpenCL.
      --cuda          Require a dedicated NVIDIA GPU through native CUDA.
      --gpu-name 5080 Require a matching dedicated GPU, for instance RTX 5080.
      --cpu           Use the CPU alone.
  -j, --threads N     Use 1 to 256 workers. The default uses available CPUs.
  -q, --quiet         Hide progress and success messages.
  -h, --help          Show this help.
  -V, --version       Show the version.

  piforge 100 --start 1B --work-dir pi-work --plan
  piforge 100 --prefix pi-1000000.txt --resume pi-work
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
    pub start: u64,
    pub prefix: Option<PathBuf>,
    pub work: Option<PathBuf>,
    pub plan: bool,
    pub target: Target,
    pub verify: bool,
    pub quiet: bool,
    pub threads: usize,
    pub mode: Mode,
    pub gpu_name: Option<String>,
}

fn precision(input: &str) -> Result<u64, String> {
    let count = parse_count(input)?;
    if count > MAX_DIGITS {
        return Err(format!("decimal count exceeds {MAX_DIGITS}"));
    }
    Ok(count)
}

fn default_path(d: u64, start: u64, has_prefix: bool) -> PathBuf {
    if start != 0 || has_prefix {
        PathBuf::from(format!("pi-after-{start}-next-{d}.txt"))
    } else {
        PathBuf::from(format!("pi-{d}.txt"))
    }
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
        let input = ask("New decimal places (1000, 1m, 1B) [100000]: ")?;
        match precision(if input.is_empty() { "100000" } else { &input }) {
            Ok(d) => break d,
            Err(e) => eprintln!("{e}"),
        }
    };
    let mut args = vec![digits.to_string()];
    let start = ask("Skip how many decimal places? Enter for none or infer from a file: ")?;
    if !start.is_empty() {
        args.extend(["--start".to_owned(), start]);
    }
    let prefix = ask("Existing prefix file to verify [none]: ")?;
    if !prefix.is_empty() {
        args.extend(["--prefix".to_owned(), prefix.trim_matches('"').to_owned()]);
    }
    let mut options = parse(args.into_iter())?.ok_or("missing calculation options")?;
    let total = options.start + digits;
    let work = ask(if total > 1_000_000_000 {
        "Disk workspace to create or resume [pi-work]: "
    } else {
        "Disk workspace to create or resume [none]: "
    })?;
    if !work.is_empty() {
        options.work = Some(PathBuf::from(work.trim_matches('"')));
    } else if total > 1_000_000_000 {
        options.work = Some(PathBuf::from("pi-work"));
    }
    let planning = ask("Only estimate resources without computing? [y/N]: ")?;
    if matches!(planning.to_ascii_lowercase().as_str(), "y" | "yes") {
        options.plan = true;
        return Ok(options);
    }
    let mut path = default_path(digits, options.start, options.prefix.is_some());
    let mut check = false;
    while path.try_exists().map_err(|e| e.to_string())? {
        eprintln!("{} already exists.", path.display());
        if options.start != 0 || options.prefix.is_some() {
            let input = ask("Enter a new output filename: ")?;
            if input.is_empty() {
                return Err("a new filename is required".into());
            }
            path = PathBuf::from(input);
            continue;
        }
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
    if !check {
        let choice = ask("Compute device [Enter = auto, 1 = RTX 5080 CUDA priority, 2 = CPU]: ")?;
        match choice.trim() {
            "" | "0" => {}
            "1" => {
                options.mode = Mode::Cuda;
                options.gpu_name = Some("5080".into())
            }
            "2" => options.mode = Mode::Cpu,
            _ => return Err("invalid device choice".into()),
        }
    }
    options.target = target;
    options.verify = verify;
    Ok(options)
}

fn parse(args: impl Iterator<Item = String>) -> Result<Option<Options>, String> {
    let mut args = args;
    let mut count = None;
    let mut offset = None;
    let mut prefix: Option<PathBuf> = None;
    let mut work: Option<PathBuf> = None;
    let mut plan = false;
    let mut mode = Mode::Auto;
    let mut gpu_name = None;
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
            "--plan" => plan = true,
            "--start" => {
                if offset.is_some() {
                    return Err("supply --start only once".into());
                }
                offset = Some(precision(&args.next().ok_or("--start requires a count")?)?);
            }
            "--prefix" | "--work-dir" | "--resume" => {
                let dest = if arg == "--prefix" {
                    &mut prefix
                } else {
                    &mut work
                };
                if dest.is_some() {
                    return Err(format!("duplicate path option {arg}"));
                }
                let path = args
                    .next()
                    .filter(|s| !s.is_empty() && !s.starts_with('-'))
                    .ok_or_else(|| format!("{arg} requires a path"))?;
                *dest = Some(path.into());
            }
            "--gpu-name" => {
                if gpu_name.is_some() {
                    return Err("duplicate GPU name".into());
                }
                gpu_name = Some(
                    args.next()
                        .filter(|x| !x.trim().is_empty() && !x.starts_with('-'))
                        .ok_or("give a GPU model after --gpu-name")?,
                );
            }
            "--gpu" | "--cuda" | "--cpu" => {
                if mode != Mode::Auto {
                    return Err("use just one of --cuda, --gpu and --cpu".into());
                }
                mode = if arg == "--cuda" {
                    Mode::Cuda
                } else if arg == "--gpu" {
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
    if matches!(&target, Some(Target::Benchmark)) && (work.is_some() || plan) {
        return Err("--benchmark cannot use a disk workspace or --plan".into());
    }
    if matches!(&target, Some(Target::Check(_) | Target::Benchmark))
        && (prefix.is_some() || offset.is_some())
    {
        return Err("--start and --prefix are for calculating new digits only".into());
    }
    let start = match &prefix {
        Some(path) => Prefix::open(path, offset)?.digits(),
        None => offset.unwrap_or(0),
    };
    if start > MAX_DIGITS - digits {
        return Err(format!("the offset plus new digits exceeds {MAX_DIGITS}"));
    }
    let target =
        target.unwrap_or_else(|| Target::Save(default_path(digits, start, prefix.is_some())));
    if matches!(&target, Target::Benchmark) {
        if mode == Mode::Cpu || verify {
            return Err("use --benchmark without --cpu or --verify".into());
        }
        if mode == Mode::Auto {
            mode = Mode::Nvidia;
        }
    }
    if gpu_name.is_some() {
        if mode == Mode::Cpu {
            return Err("--gpu-name conflicts with --cpu".into());
        }
        if mode == Mode::Auto {
            mode = Mode::Nvidia
        }
    }
    if matches!(mode, Mode::Nvidia | Mode::Cuda) && matches!(&target, Target::Check(_)) {
        return Err("--check always uses the CPU. Omit --gpu".into());
    }
    if verify && matches!(&target, Target::Check(_)) {
        return Err("--check already uses the second formula. Omit --verify".into());
    }
    Ok(Some(Options {
        digits,
        start,
        prefix,
        work,
        plan,
        target,
        verify,
        quiet,
        threads,
        mode,
        gpu_name,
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
            "1.0000001m",
            "1e6",
            "_9",
            "1__2",
            "99_",
            "1,5m",
            "10.1T",
            "18446744073709551616",
            "18446744073709551615k",
        ] {
            assert!(precision(s).is_err(), "{s}");
        }
    }

    #[test]
    fn offsets_workspaces_and_plans() {
        let args = "1m --start 3.14T --resume disk --plan";
        let opts = parse(args.split_whitespace().map(String::from))
            .unwrap()
            .unwrap();
        assert_eq!(opts.start, 3_140_000_000_000);
        assert_eq!(opts.digits, 1_000_000);
        assert_eq!(opts.work, Some(PathBuf::from("disk")));
        assert!(opts.plan);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("known.txt");
        std::fs::write(&file, b"3.14159\n").unwrap();
        let path = file.to_str().unwrap();
        let args = ["1", "--prefix", path].into_iter().map(String::from);
        let opts = parse(args).unwrap().unwrap();
        assert_eq!(opts.start, 5);
        assert_eq!(opts.prefix.as_ref(), Some(&file));
        let args = ["1", "--prefix", path, "--start", "6"]
            .into_iter()
            .map(String::from);
        assert!(parse(args).is_err());
    }

    #[test]
    fn rejects_conflicts_and_missing_values() {
        for s in [
            "10 --benchmark --work-dir dir",
            "1 --benchmark --start 0",
            "1 --start 2 --check known",
            "1 --start 10T",
            "1 --start 1 --start 2",
            "1 --work-dir x --resume y",
            "1 --prefix --plan",
            "1 --start",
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
