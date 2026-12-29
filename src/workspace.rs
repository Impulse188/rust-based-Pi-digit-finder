use crate::{
    cli::{Options, Target},
    progress::Progress,
    swap,
};
use std::{
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
};

pub struct Workspace {
    pub dir: PathBuf,
    _lock: File,
}

// The minimum size of the three exact products in an uncompressed snapshot.
// P >= (k!)^3, Q=C^k (k!)^3, T>=Q, k=n-1; k! >= (k/e)^k.
fn minimum(total: u64, ramanujan: bool) -> u64 {
    let (step, extra, log_c) = if ramanujan { (7, 1, 31) } else { (14, 2, 53) };
    let k = (total + 16 + extra).div_ceil(step) - 1;
    let floor_log = u64::from(k.max(1).ilog2()).saturating_sub(2);
    k * (2 * log_c + 9 * floor_log) / 8
}

const MIB: u64 = 1024 * 1024;
const MAX_HYBRID: u64 = 10_000_000_000;

fn default_ram_mib(available: Option<u64>) -> u64 {
    // Keep half of a small machine available for GMP, drivers and file cache.
    // Once 36 GiB are free, reserve at least 18 GiB for the same consumers
    // and keep more of the upper splitting levels in fast heap memory.
    let free = available.unwrap_or(0) / MIB;
    (free / 2).max(free.saturating_sub(18 * 1024)).min(36 * 1024)
}

fn ram_budget_mib() -> Result<u64, String> {
    match std::env::var("PIFORGE_RAM_MIB") {
        Ok(v) => v.parse::<u64>().ok().filter(|&n| n <= 1_048_576)
            .ok_or_else(|| "PIFORGE_RAM_MIB must be 0..1048576".to_owned()),
        Err(std::env::VarError::NotPresent) => Ok(default_ram_mib(swap::available_ram())),
        Err(_) => Err("PIFORGE_RAM_MIB requires a whole number".to_owned()),
    }
}

fn threshold_mib(default: usize) -> Result<usize, String> {
    match std::env::var("PIFORGE_MAP_MIB") {
        Ok(v) => v.parse::<usize>().ok().filter(|n| (1..=1024).contains(n))
            .ok_or_else(|| "PIFORGE_MAP_MIB must be 1..1024".to_owned()),
        Err(std::env::VarError::NotPresent) => Ok(default),
        Err(_) => Err("PIFORGE_MAP_MIB requires a whole number".to_owned()),
    }
}

fn scratch_estimate(total: u64, ramanujan: bool) -> u64 {
    total * if ramanujan { 24 } else { 16 }
}

pub fn plan(o: &Options) -> Result<(), String> {
    let total = o.digits + o.start;
    let bytes = if o.start > 0 || o.prefix.is_some() {
        o.digits + 1
    } else if total == 0 {
        2
    } else {
        total + 3
    };
    println!("PiForge  |  estimate only");
    println!(
        "Skip {} places, request {} new places, compute through {total}",
        o.start, o.digits
    );
    println!("Output length {bytes} bytes");
    if o.constant != crate::constants::Constant::Pi {
        println!("CPU only, in RAM. Decimal offsets still require full precision.");
        println!("No series checkpoints. Maximum end position 100M.");
        return Ok(());
    }
    let check = matches!(&o.target, Target::Check(_));
    if o.hybrid {
        if total > MAX_HYBRID { return Err("hybrid mode supports up to 10B places".into()); }
        let root = o.work.as_deref().unwrap_or_else(|| Path::new("pi-work"));
        let scratch = scratch_estimate(total, check || o.verify);
        println!("Hybrid RAM and SSD scratch. No resumable series checkpoints.");
        println!("Large Rust heap budget {} MiB, mapping threshold {} MiB.",
            ram_budget_mib()?, threshold_mib(8)?);
        println!("Rough SSD allowance {:.2} GB plus output. Actual peak varies.",
            scratch as f64 / 1e9);
        println!("Native arithmetic scratch and OS caching are outside the heap budget.");
        println!("Workspace: {}", root.join(".piforge-hybrid").display());
        return Ok(());
    }
    let storage = if check {
        minimum(total, true)
    } else {
        minimum(total, false) + if o.verify { minimum(total, true) } else { 0 }
    };
    println!(
        "Minimum final checkpoint storage {:.3} GB (excluding scratch)",
        storage as f64 / 1e9
    );
    let factor = if o.verify || check { 60.0 } else { 36.0 };
    println!(
        "Rough scratch and checkpoint allowance {:.2} GB. Actual peak varies.",
        total as f64 * factor / 1e9
    );
    println!(
        "Workspace: {}",
        o.work
            .as_deref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| if total > 1_000_000_000 {
                "pi-work".into()
            } else {
                "disabled".into()
            })
    );
    if o.start != 0 {
        println!("Only a matching checkpoint skips previously computed series terms. A text prefix supplies the high quotient.")
    }
    Ok(())
}

impl Workspace {
    fn lock(dir: PathBuf) -> Result<Self, String> {
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("job.lock"))
            .map_err(|e| e.to_string())?;
        lock.try_lock()
            .map_err(|e| format!("cannot exclusively lock {}: {e}", dir.display()))?;
        Ok(Self { dir, _lock: lock })
    }

    pub fn hybrid(root: &Path, total: u64, ramanujan: bool, ui: &Progress) -> Result<Self, String> {
        if total > MAX_HYBRID { return Err("hybrid mode supports up to 10B places".into()); }
        let budget = ram_budget_mib()?;
        let threshold = threshold_mib(8)?;
        let workspace = Self::lock(root.join(".piforge-hybrid"))?;
        if let Some(free) = swap::available(&workspace.dir) {
            let estimate = scratch_estimate(total, ramanujan);
            ui.note(&format!("Workspace {}  |  {:.1} GB free", workspace.dir.display(), free as f64 / 1e9));
            // This is an allowance, not a minimum. Some runs fit entirely in RAM.
            if free < estimate {
                ui.note(&format!("Warning: free disk below the rough {:.1} GB hybrid allowance. Scratch exhaustion may stop this run.", estimate as f64 / 1e9));
            }
        }
        swap::enable_hybrid(&workspace.dir, threshold * MIB as usize, budget * MIB)?;
        ui.note(&format!("Hybrid  |  {budget} MiB soft heap budget, SSD spill from {threshold} MiB. No series checkpoints."));
        Ok(workspace)
    }

    pub fn open(root: &Path, total: u64, ramanujan: bool, ui: &Progress) -> Result<Self, String> {
        let workspace = Self::lock(root.join(".piforge-v2"))?;
        let dir = workspace.dir.as_path();
        let min = minimum(total, ramanujan);
        if let Some(free) = swap::available(dir) {
            ui.note(&format!(
                "Workspace {}  |  {:.1} GB free",
                dir.display(),
                free as f64 / 1e9
            ));
            let name = if ramanujan {
                "Ramanujan.pfc"
            } else {
                "Chudnovsky.pfc"
            };
            let old = dir.join(name).metadata().map(|m| m.len()).unwrap_or(0);
            if min > free.saturating_add(old) {
                return Err(format!("insufficient disk space. The checkpoint alone requires at least {:.2} GB. Use --plan",min as f64/1e9));
            }
        }
        let threshold = if total > 1_000_000_000 { 8 } else { 64 };
        let mib = threshold_mib(threshold)?;
        swap::enable(dir, mib * MIB as usize)?;
        ui.note(&format!(
            "Checkpoints active. File-backed allocations from {mib} MiB."
        ));
        Ok(workspace)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hybrid_soft_budget_and_10b_allowance() {
        assert_eq!(default_ram_mib(None), 0);
        assert_eq!(default_ram_mib(Some(MIB)), 0);
        assert_eq!(default_ram_mib(Some(14 * MIB)), 7);
        assert_eq!(default_ram_mib(Some(32 * 1024 * MIB)), 16 * 1024);
        assert_eq!(default_ram_mib(Some(48 * 1024 * MIB)), 30 * 1024);
        assert_eq!(default_ram_mib(Some(64 * 1024 * MIB)), 36 * 1024);
        assert_eq!(scratch_estimate(MAX_HYBRID, false), 160_000_000_000);
        assert_eq!(scratch_estimate(MAX_HYBRID, true), 240_000_000_000);
        let dir = tempfile::tempdir().unwrap();
        assert!(Workspace::hybrid(dir.path(), MAX_HYBRID + 1, false, &Progress::new(false)).is_err());
        assert!(!dir.path().join(".piforge-hybrid").exists());
    }
}
