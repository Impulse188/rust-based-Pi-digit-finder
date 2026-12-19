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
    pub fn open(root: &Path, total: u64, ramanujan: bool, ui: &Progress) -> Result<Self, String> {
        let dir = root.join(".piforge-v2");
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
        let min = minimum(total, ramanujan);
        if let Some(free) = swap::available(&dir) {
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
        let mib = match std::env::var("PIFORGE_MAP_MIB") {
            Ok(v) => v
                .parse::<usize>()
                .ok()
                .filter(|n| (1..=1024).contains(n))
                .ok_or("PIFORGE_MAP_MIB must be 1..1024")?,
            Err(_) => threshold,
        };
        swap::enable(&dir, mib * 1024 * 1024)?;
        ui.note(&format!(
            "Checkpoints active. File-backed allocations from {mib} MiB."
        ));
        Ok(Self { dir, _lock: lock })
    }
}
