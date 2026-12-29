use crate::{
    constants::Constant,
    engine::MAX_DIGITS,
    gpu::Mode,
    range::{parse_count, Prefix},
};
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;

const HELP: &str = "\
PiForge  |  Calculate and check decimal digits of pi, e, ln(2) and ln(10)

  piforge                               Interactive mode
  piforge DIGITS [-o FILE | --stdout] [--verify] [--cuda | --gpu | --cpu] [--threads N] [--quiet]
  piforge DIGITS [--start COUNT] [--prefix FILE] [--work-dir DIR] [--plan]
  piforge DIGITS --check FILE [--threads N] [--quiet]
  piforge DIGITS --benchmark [--threads N]
  piforge DIGITS --speed-test [--cuda | --gpu | --cpu] [--threads N]

DIGITS counts new decimal places. Examples: 50, 100_000, 500k, 1m, 1B, 3.14T
The result is truncated. The default file is NAME-DIGITS.txt in this folder.

      --constant NAME pi (default), e, ln2, ln10. The latter three run in RAM
                      on the CPU through 100M places with built-in checks.
                      Prefix files, checkpoints, --verify, --check and GPU
                      options apply to pi only.

      --start COUNT   Skip COUNT fractional digits. Write only new digits and LF.
      --prefix FILE   Check existing digits (3. followed by digits). Infer start.
      --work-dir DIR  Keep disk state here and resume reusable work automatically.
      --resume DIR    Alias for --work-dir.
      --hybrid        Use RAM with temporary SSD spill for pi through 10B.
                      No checkpoints. Optional --work-dir locates scratch.
      --plan          Estimate resources without computing digits.
  -o, --output FILE   Write a new file and read it back. Never overwrite.
      --stdout        Send just the digits and one newline to standard output.
      --verify        Also recompute every digit with Ramanujan's formula.
      --check FILE    Check an existing file with Ramanujan's formula.
      --speed-test    Time one checked native pi run (100k through 10B).
                      No output file. Above 1B use temporary SSD scratch.
      --benchmark     Compare CPU and GPU runs without writing a file.
      --gpu           Require a dedicated GPU. Prefer CUDA, then OpenCL.
      --cuda          Require a dedicated NVIDIA GPU through native CUDA.
      --list-gpus     List detected dedicated GPU backends, memory and names.
      --gpu-device ID Require a listed device, such as cuda:0 or opencl:1.
      --gpu-name NAME Require a GPU model matching this text.
      --cpu           Use the CPU alone.
  -j, --threads N     Use 1 to 256 workers. The default uses available CPUs.
  -q, --quiet         Hide progress and success messages.
  -h, --help          Show this help.
  -V, --version       Show the version.

  piforge 100 --start 1B --work-dir pi-work --plan
  piforge 100 --prefix pi-1000000.txt --resume pi-work
  piforge 1m --constant ln2
  piforge 1m --verify
  piforge 1m --check pi-1000000.txt
  piforge 50 --stdout --quiet";

#[derive(Debug)]
pub enum Target {
    Save(PathBuf),
    Stdout,
    Check(PathBuf),
    Benchmark,
    Speed,
}

#[derive(Debug)]
pub struct Options {
    pub constant: Constant,
    pub digits: u64,
    pub start: u64,
    pub prefix: Option<PathBuf>,
    pub work: Option<PathBuf>,
    pub plan: bool,
    pub hybrid: bool,
    pub target: Target,
    pub verify: bool,
    pub quiet: bool,
    pub threads: usize,
    pub mode: Mode,
    pub gpu_name: Option<String>,
    pub gpu_device: Option<String>,
}

fn precision(input: &str) -> Result<u64, String> {
    let count = parse_count(input)?;
    if count > MAX_DIGITS {
        return Err(format!("decimal count exceeds {MAX_DIGITS}"));
    }
    Ok(count)
}

impl Constant {
    fn id(self) -> &'static str {
        match self {
            Self::Pi => "pi",
            Self::E => "e",
            Self::Ln2 => "ln2",
            Self::Ln10 => "ln10",
        }
    }
}

fn default_path(constant: Constant, d: u64, start: u64, has_prefix: bool) -> PathBuf {
    let name = constant.id();
    if start != 0 || has_prefix {
        PathBuf::from(format!("{name}-after-{start}-next-{d}.txt"))
    } else {
        PathBuf::from(format!("{name}-{d}.txt"))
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
    eprintln!("PiForge   |   Mathematical constants\n");
    let name = ask("Constant [pi, e, ln2, ln10] (Enter for pi): ")?.to_ascii_lowercase();
    let digits = loop {
        let input = ask("New decimal places (1000, 1m, 1B) [100000]: ")?;
        match precision(if input.is_empty() { "100000" } else { &input }) {
            Ok(d) => break d,
            Err(e) => eprintln!("{e}"),
        }
    };
    let mut args = vec![digits.to_string()];
    if !name.is_empty() {
        args.extend(["--constant".to_owned(), name.clone()]);
    }
    let start = ask("Skip how many decimal places? Enter for none or infer from a file: ")?;
    if !start.is_empty() {
        args.extend(["--start".to_owned(), start]);
    }
    let pi = name.is_empty() || name == "pi";
    let prefix = if pi { ask("Existing prefix file to verify [none]: ")? } else { String::new() };
    if !prefix.is_empty() {
        args.extend(["--prefix".to_owned(), prefix.trim_matches('"').to_owned()]);
    }
    let mut options = parse(args.into_iter())?.ok_or("missing calculation options")?;
    let total = options.start + digits;
    let work = if pi { ask(if total > 1_000_000_000 {
        "Disk workspace to create or resume [pi-work]: "
    } else {
        "Disk workspace to create or resume [none]: "
    })? } else { String::new() };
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
    let mut path = default_path(options.constant, digits, options.start, options.prefix.is_some());
    let mut check = false;
    while path.try_exists().map_err(|e| e.to_string())? {
        eprintln!("{} already exists.", path.display());
        if !pi || options.start != 0 || options.prefix.is_some() {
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
    if pi && !check {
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
    if pi && !check {
        let choice = ask("Compute device [Enter = auto, 1 = choose GPU, 2 = CPU]: ")?;
        match choice.trim() {
            "" | "0" => {}
            "1" => {
                let cards = crate::gpu::list();
                if cards.is_empty() { return Err("no dedicated GPU detected".into()); }
                for card in &cards {
                    eprintln!("{}", card.record());
                }
                let id = ask("GPU ID (Enter for first listed): ")?;
                let pick = cards.iter().find(|d| id.is_empty() || d.id == id)
                    .ok_or("choose a listed GPU ID")?;
                options.mode = Mode::Gpu;
                options.gpu_device = Some(pick.id.clone());
                options.gpu_name = Some(pick.name.clone());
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
    let mut constant = None;
    let mut offset = None;
    let mut prefix: Option<PathBuf> = None;
    let mut work: Option<PathBuf> = None;
    let mut plan = false;
    let mut hybrid = false;
    let mut resume = false;
    let mut mode = Mode::Auto;
    let mut gpu_name = None;
    let mut gpu_device = None;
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
            "--constant" => {
                if constant.is_some() { return Err("supply --constant only once".into()); }
                let name = args.next().ok_or("--constant requires pi, e, ln2 or ln10")?;
                constant = Some(match name.to_ascii_lowercase().as_str() {
                    "pi" => Constant::Pi,
                    "e" => Constant::E,
                    "ln2" => Constant::Ln2,
                    "ln10" => Constant::Ln10,
                    _ => return Err("choose --constant pi, e, ln2 or ln10".into()),
                });
            }
            "--verify" => verify = true,
            "--plan" => plan = true,
            "--hybrid" => {
                if hybrid { return Err("supply --hybrid only once".into()); }
                hybrid = true;
            }
            "--start" => {
                if offset.is_some() {
                    return Err("supply --start only once".into());
                }
                offset = Some(precision(&args.next().ok_or("--start requires a count")?)?);
            }
            "--prefix" | "--work-dir" | "--resume" => {
                resume |= arg == "--resume";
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
            "--gpu-device" => {
                if gpu_device.is_some() { return Err("duplicate GPU ID".into()); }
                gpu_device = Some(crate::gpu::parse_id(&args.next().ok_or("--gpu-device needs an ID")?)?);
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
                    Mode::Gpu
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
            "-o" | "--output" | "--check" | "--stdout" | "--benchmark" | "--speed-test" => {
                if target.is_some() {
                    return Err("choose just one output, check or benchmark mode".into());
                }
                let dest = if arg == "--benchmark" {
                    Target::Benchmark
                } else if arg == "--speed-test" {
                    Target::Speed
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
    if matches!(&target, Some(Target::Speed)) {
        if !(100_000..=10_000_000_000).contains(&digits) {
            return Err("--speed-test supports 100k through 10B decimal places".into());
        }
        if offset.is_some() || prefix.is_some() || verify || plan || resume
            || constant.is_some_and(|c| c != Constant::Pi) {
            return Err("--speed-test requires a fresh pi run without --start, --prefix, --resume, --verify or --plan".into());
        }
        hybrid |= digits > 1_000_000_000 || work.is_some();
    }
    if hybrid {
        if resume { return Err("--hybrid cannot resume a checkpoint. Use --work-dir for scratch".into()); }
        work.get_or_insert_with(|| PathBuf::from("pi-work"));
    }
    if matches!(&target, Some(Target::Benchmark)) && (work.is_some() || plan) {
        return Err("--benchmark cannot use a disk workspace or --plan".into());
    }
    if matches!(&target, Some(Target::Check(_) | Target::Benchmark))
        && (prefix.is_some() || offset.is_some())
    {
        return Err("--start and --prefix are for calculating new digits only".into());
    }
    let constant = constant.unwrap_or(Constant::Pi);
    if constant != Constant::Pi {
        if prefix.is_some() || work.is_some() || verify
            || matches!(&target, Some(Target::Check(_) | Target::Benchmark))
            || matches!(mode, Mode::Gpu | Mode::Cuda)
            || gpu_name.is_some() || gpu_device.is_some()
        {
            return Err("GPU, checkpoints, prefix files and second-formula options require pi".into());
        }
        if digits + offset.unwrap_or(0) > 100_000_000 {
            return Err("e, ln2 and ln10 support up to 100M places including skipped digits".into());
        }
        mode = Mode::Cpu;
    }
    let start = match &prefix {
        Some(path) => Prefix::open(path, offset)?.digits(),
        None => offset.unwrap_or(0),
    };
    if hybrid && start + digits > 10_000_000_000 {
        return Err("--hybrid supports up to 10B places including skipped digits".into());
    }
    if start > MAX_DIGITS - digits {
        return Err(format!("the offset plus new digits exceeds {MAX_DIGITS}"));
    }
    let target =
        target.unwrap_or_else(|| Target::Save(default_path(constant, digits, start, prefix.is_some())));
    if matches!(&target, Target::Benchmark) {
        if mode == Mode::Cpu || verify {
            return Err("use --benchmark without --cpu or --verify".into());
        }
        if mode == Mode::Auto {
            mode = Mode::Gpu;
        }
    }
    if mode == Mode::Cuda && gpu_device.as_deref().is_some_and(|id| id.starts_with("opencl:")) {
        return Err("an OpenCL device conflicts with --cuda".into());
    }
    if gpu_name.is_some() || gpu_device.is_some() {
        if mode == Mode::Cpu {
            return Err("GPU selection conflicts with --cpu".into());
        }
        if mode == Mode::Auto {
            mode = Mode::Gpu
        }
    }
    if matches!(mode, Mode::Gpu | Mode::Cuda) && matches!(&target, Target::Check(_)) {
        return Err("--check always uses the CPU. Omit --gpu".into());
    }
    if verify && matches!(&target, Target::Check(_)) {
        return Err("--check already uses the second formula. Omit --verify".into());
    }
    Ok(Some(Options {
        constant,
        digits,
        start,
        prefix,
        work,
        hybrid,
        plan,
        target,
        verify,
        quiet,
        threads,
        mode,
        gpu_name,
        gpu_device,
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
    if args.len() == 1 && args[0] == "--list-gpus" {
        let cards = crate::gpu::list();
        if cards.is_empty() {
            eprintln!("No compatible dedicated GPUs detected. Auto can still use the CPU.");
        }
        for card in cards { println!("{}", card.record()); }
        return Ok(None);
    }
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
    fn gpu_selectors() {
        for id in ["cuda:0", "cuda:2", "opencl:1"] {
            let options = parse(["1m", "--gpu-device", id].into_iter().map(String::from)).unwrap().unwrap();
            assert_eq!(options.mode, Mode::Gpu);
            assert_eq!(options.gpu_device.as_deref(), Some(id));
        }
    }

    #[test]
    fn rejects_conflicts_and_missing_values() {
        for s in [
            "10 --benchmark --work-dir dir",
            "1 --speed-test",
            "10000000001 --speed-test",
            "1M --speed-test --verify",
            "1M --speed-test --plan",
            "1M --speed-test --constant e",
            "1M --speed-test --resume disk",
            "1M --speed-test --start 1",
            "1M --speed-test --benchmark",
            "1M --speed-test -o pi.txt",
            "1 --hybrid --resume disk",
            "1 --hybrid --constant e",
            "1 --hybrid --start 10B",
            "1 --hybrid --hybrid",
            "1 --hybrid --benchmark",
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
            "10 --cpu --gpu-device cuda:0",
            "10 --cuda --gpu-device opencl:0",
            "10 --gpu-device cuda:0 --gpu-device cuda:1",
            "10 --gpu-device notgpu:0",
            "10 --gpu-device cuda:-1",
            "10 --gpu-device cuda:",
            "10 --gpu-device",
            "10 --list-gpus",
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
