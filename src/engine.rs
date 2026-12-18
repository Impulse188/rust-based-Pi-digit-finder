//! Exact integer binary splitting and decimal certification. See MATH.md.
use crate::{
    audit, checkpoint, wide,
    gpu::{self, Accelerator},
    progress::Progress,
};
use malachite_base::num::arithmetic::traits::{DivMod, Pow, SqrtRem};
use malachite_nz::natural::Natural;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use std::path::{Path, PathBuf};
pub const MAX_DIGITS: u64 = 10_000_000_000_000;
const PREFIX: &str = include_str!("../reference/pi-1000.txt");
const PARALLEL: u64 = 1_024;
const BATCH: u64 = 64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Formula {
    Chudnovsky,
    Ramanujan,
}

impl Formula {
    fn terms(self, w: u64) -> u64 {
        match self {
            Self::Chudnovsky => (w + 2).div_ceil(14),
            Self::Ramanujan => (w + 1).div_ceil(7),
        }
    }

    fn leaf(self, k: u64) -> Triple {
        let j = u128::from(k);
        let (a, b, c, p): (u64, u64, u128, u128) = match self {
            Self::Chudnovsky => (
                13_591_409,
                545_140_134,
                10_939_058_860_032_000u128,
                if k == 0 {
                    1
                } else {
                    (6 * j - 5) * (2 * j - 1) * (6 * j - 1)
                },
            ),
            Self::Ramanujan => (
                1103,
                26_390,
                3_073_907_232u128,
                if k == 0 {
                    1
                } else {
                    (4 * j - 3) * (2 * j - 1) * (4 * j - 1)
                },
            ),
        };
        // At 10T digits p < 32*(1.43e12)^3 for Ramanujan and 72*(7.15e11)^3 for Chudnovsky.
        // Only c*k^3 and p*(a+b*k) can exceed u128. Promote before overflow.
        let cube = if k == 0 { 1 } else { j * j * j };
        let q = if k == 0 {
            Natural::from(1u8)
        } else {
            product(cube, c)
        };
        let t = product(p, u128::from(a) + u128::from(b) * j);
        Triple {
            p: Natural::from(p),
            q,
            t,
        }
    }
}

fn product(x: u128, y: u128) -> Natural {
    match x.checked_mul(y) {
        Some(z) => Natural::from(z),
        None => Natural::from(x) * Natural::from(y),
    }
}

// t stores a magnitude. A finite alternating block has the sign of its
// first term, since each successive term is strictly smaller in magnitude.
pub(crate) struct Triple {
    pub p: Natural,
    pub q: Natural,
    pub t: Natural,
}

fn merge(
    l: Triple,
    r: Triple,
    subtract: bool,
    parallel: bool,
    device: Option<&Accelerator>,
) -> Triple {
    // Avoid four simultaneous large products and their scratch buffers.
    // Drop each input immediately after its last use on the low-memory path.
    if parallel && l.q.as_limbs_asc().len() + r.q.as_limbs_asc().len() >= (1 << 23) {
        let mut t = gpu::multiply(device, &l.t, &r.q);
        drop(l.t);
        let rhs = gpu::multiply(device, &l.p, &r.t);
        drop(r.t);
        if subtract {
            t -= rhs
        } else {
            t += rhs
        }
        let p = gpu::multiply(device, &l.p, &r.p);
        drop((l.p, r.p));
        let q = gpu::multiply(device, &l.q, &r.q);
        return Triple { p, q, t };
    }
    let ((mut t, rhs), (p, q)) = if parallel {
        rayon::join(
            || {
                rayon::join(
                    || gpu::multiply(device, &l.t, &r.q),
                    || gpu::multiply(device, &l.p, &r.t),
                )
            },
            || {
                rayon::join(
                    || gpu::multiply(device, &l.p, &r.p),
                    || gpu::multiply(device, &l.q, &r.q),
                )
            },
        )
    } else {
        ((l.t * &r.q, &l.p * r.t), (l.p * r.p, l.q * r.q))
    };
    if subtract {
        t -= rhs;
    } else {
        t += rhs;
    }
    Triple { p, q, t }
}

// One unit per leaf, plus the block length per merge in this balanced tree.
fn units(n: u64) -> u64 {
    let cap = n.next_power_of_two();
    n * (u64::from(cap.ilog2()) + 2) - cap
}

fn split(
    f: Formula,
    lo: u64,
    hi: u64,
    counter: &AtomicU64,
    device: Option<&Accelerator>,
) -> Triple {
    let len = hi - lo;
    if len == 1 {
        return f.leaf(lo);
    }
    let mid = lo + len / 2;
    let (l, r) = if (PARALLEL..4_194_304).contains(&len) {
        rayon::join(
            || split(f, lo, mid, counter, device),
            || split(f, mid, hi, counter, device),
        )
    } else {
        (
            split(f, lo, mid, counter, device),
            split(f, mid, hi, counter, device),
        )
    };
    let subtract = f == Formula::Chudnovsky && (mid - lo) % 2 == 1;
    let result = merge(l, r, subtract, len >= 4 * PARALLEL, device);
    if len > BATCH {
        // Account for small subtrees here, avoiding a shared write per term.
        let mut completed = len;
        for size in [mid - lo, hi - mid] {
            if size <= BATCH {
                completed += units(size);
            }
        }
        counter.fetch_add(completed, Relaxed);
    }
    result
}

fn scaled_root(f: Formula, w: u64, device: Option<&Accelerator>) -> Result<(Natural, audit::Residues), String> {
    let factor = match f {
        Formula::Chudnovsky => 10_005u32,
        Formula::Ramanujan => 200u32,
    };
    let (s, rem) = if device.is_some() {
        wide::root(factor, w, device)?
    } else {
        let radicand = Natural::from(10u8).pow(2 * w) * Natural::from(factor);
        radicand.sqrt_rem()
    };
    let check = audit::root(f, w, &s, &rem)?;
    Ok((s, check))
}

// Each tile and each completed prefix is an exact interval. A saved prefix
// can be combined with a suffix of any length, including odd boundaries.
struct Tiles<'a> {
    dir: &'a Path,
    f: Formula,
    size: u64,
    device: Option<&'a Accelerator>,
    paths: Vec<PathBuf>,
    hits: usize,
}

impl Tiles<'_> {
    fn compute(&mut self, lo: u64, hi: u64, done: &AtomicU64) -> Result<Triple, String> {
        let len = hi - lo;
        if len > self.size {
            let mid = lo + len / 2;
            let left = self.compute(lo, mid, done)?;
            let right = self.compute(mid, hi, done)?;
            let minus = self.f == Formula::Chudnovsky && (mid - lo) % 2 == 1;
            let result = merge(left, right, minus, len >= 4 * PARALLEL, self.device);
            done.fetch_add(len, Relaxed);
            return Ok(result);
        }
        let path = self.dir.join(format!("{:?}-{lo}-{hi}.part", self.f));
        let sum = if path.try_exists().map_err(|e| e.to_string())? {
            let v = checkpoint::load_range(&path, self.f, lo, hi)?;
            self.hits += 1;
            done.fetch_add(units(len), Relaxed);
            v
        } else {
            let v = split(self.f, lo, hi, done, self.device);
            if len <= BATCH {
                done.fetch_add(units(len), Relaxed);
            }
            checkpoint::save_range(&path, self.f, lo, hi, &v)?;
            v
        };
        self.paths.push(path);
        Ok(sum)
    }
}

#[derive(Default)]
pub struct Job<'a> {
    pub skip: u64,
    pub prefix: Option<&'a Path>,
    pub dir: Option<&'a Path>,
}

fn series(
    f: Formula,
    n: u64,
    dir: Option<&Path>,
    device: Option<&Accelerator>,
    ui: &Progress,
) -> Result<(Triple, audit::SumCheck), String> {
    let Some(dir) = dir else {
        let sum = ui.stage(&format!("{f:?}  {n} terms"), units(n), |done| {
            let out = split(f, 0, n, done, device);
            if n <= BATCH {
                done.store(units(n), Relaxed)
            }
            out
        });
        let checks = ui.stage("Audit binary splitting", 0, |_| audit::series(f, n, &sum))?;
        return Ok((sum, checks));
    };
    let state = dir.join(format!("{f:?}.pfc"));
    let mut lo = 0;
    let mut old = None;
    if state.try_exists().map_err(|e| e.to_string())? {
        let saved = checkpoint::inspect(&state, f)?;
        if saved > f.terms(MAX_DIGITS + 256) || saved > n.saturating_mul(2).max(256) {
            return Err(
                "checkpoint is much larger than this target. Choose another workspace".into(),
            );
        }
        let (count, sum) = ui.stage("Read and verify checkpoint", 0, |_| {
            checkpoint::load(&state, f, saved)
        })?;
        ui.note(&format!(
            "Reusing {count} {f:?} terms. {} new terms.",
            n.saturating_sub(count)
        ));
        if count >= n {
            let checks = ui.stage("Recheck saved series", 0, |_| audit::series(f, count, &sum))?;
            return Ok((sum, checks));
        }
        lo = count;
        old = Some(sum);
    }
    let len = n - lo;
    // At most a few hundred thousand terms per recoverable tile for large runs.
    let mut tiles = Tiles {
        dir,
        f,
        device,
        size: len.div_ceil(8).clamp(8192, 524288),
        paths: vec![],
        hits: 0,
    };
    let tail = ui.stage(&format!("{f:?}  {len} new terms"), units(len), |done| {
        tiles.compute(lo, n, done)
    })?;
    if tiles.hits > 0 {
        ui.note(&format!("Reused {} completed tiles", tiles.hits))
    }
    let sum = if let Some(left) = old {
        ui.stage("Combine saved prefix and new terms", 0, |_| {
            merge(
                left,
                tail,
                f == Formula::Chudnovsky && lo % 2 == 1,
                true,
                device,
            )
        })
    } else {
        tail
    };
    let checks = ui.stage("Audit binary splitting", 0, |_| audit::series(f, n, &sum))?;
    ui.stage("Commit verified checkpoint", 0, |_| {
        checkpoint::save(&state, f, n, &sum)
    })?;
    // Only remove the exact tiles we created or validated, after a durable save.
    for p in tiles.paths {
        if std::fs::remove_file(&p).is_err() {
            ui.note("Unused checkpoint tile retained.");
        }
    }
    Ok((sum, checks))
}

fn pass(
    f: Formula,
    d: u64,
    guard: u64,
    ui: &Progress,
    device: Option<&Accelerator>,
    job: &Job<'_>,
) -> Result<Option<String>, String> {
    let w = d + guard;
    let n = f.terms(w);
    let (sum, mut checks) = series(f, n, job.dir, device, ui)?;
    let Triple { p, mut q, mut t } = sum;
    drop(p);
    let fast = device.filter(|gpu| f == Formula::Chudnovsky && gpu.supports_wide(w));
    let reduce = || checks.shorten(&mut q, &mut t, w);
    let (reduced, root) = ui.stage("Reduce ratio and compute square root", 0, |_| {
        rayon::join(reduce, || scaled_root(f, w, fast))
    });
    reduced?;
    let (root, root_check) = root?;
    let places = d - job.skip;
    let width = places + guard;
    let slice = job.skip != 0 || job.prefix.is_some();
    let division = ui.stage(
        "Scale, divide and verify",
        0,
        |_| -> Result<Option<_>, String> {
            let (num, den) = match f {
                Formula::Chudnovsky => (
                    gpu::scale(device, &(root * Natural::from(426_880u32)), &q),
                    t,
                ),
                Formula::Ramanujan => (root * Natural::from(9801u32) * &q, t * Natural::from(40u8)),
            };
            drop(q);
            let mut num = num;
            let mut known = None;
            if let Some(path) = job.prefix {
                // A known prefix supplies the high quotient. Its exact residual
                // must be nonnegative and the entire missing quotient must fit.
                let mut file = crate::range::Prefix::open(path, Some(job.skip))?;
                let prefix = file.integer()?;
                let scale = Natural::from(10u8).pow(width);
                let high = gpu::multiply(device, &prefix, &scale);
                let part = gpu::multiply(device, &den, &high);
                if part > num {
                    if part - num <= den {
                        return Ok(None);
                    }
                    return Err("prefix mismatch: supplied digits are above pi".into());
                }
                num -= part;
                known = Some((high, scale));
            }
            // A supplied high quotient can leave a very short residual.
            // Keep the native short division in that case.
            let (mut y, rem, den) = if fast.is_some() && width >= w / 2 {
                wide::divide(num, den, fast)?
            } else {
                let (y, r) = num.div_mod(&den);
                (y, r, den)
            };
            let mut digest = if let Some((high, scale)) = known {
                if y >= scale {
                    if y == scale {
                        return Ok(None);
                    }
                    return Err("prefix mismatch: supplied digits are below pi".into());
                }
                let full = high + &y;
                audit::division(f, checks, root_check, &den, &full, &rem)?;
                audit::Residues::big(&y)
            } else {
                audit::division(f, checks, root_check, &den, &y, &rem)?
            };
            drop((den, rem));
            if slice && job.prefix.is_none() {
                let scale = Natural::from(10u8).pow(width);
                let (head, tail) = y.div_mod(&scale);
                let r = audit::Residues::big(&tail);
                if audit::Residues::big(&head) * audit::Residues::new(10).pow(width) + r != digest {
                    return Err("decimal offset check failed".into());
                }
                y = tail;
                digest = r;
            }
            Ok(Some((y, digest)))
        },
    )?;
    let Some((y, digest)) = division else {
        return Ok(None);
    };
    ui.stage("Convert and certify digits", places, |done| {
        let columns = width as usize + usize::from(!slice);
        let mut raw = if fast.is_some() && width >= wide::MIN_DIGITS {
            wide::decimal(y, columns, fast, done, guard as usize, places as usize)?
        } else if slice {
            // Rust formatting widths have a smaller range than our digit counts.
            let mut digits = y.to_string();
            if digits.len() < columns {
                let padding = "0".repeat(columns - digits.len());
                digits.insert_str(0, &padding);
            }
            digits
        } else {
            y.to_string()
        };
        done.store(places, Relaxed);
        let end = places as usize + usize::from(!slice);
        if raw.len() != end + guard as usize || (!slice && !raw.starts_with('3')) {
            return Err("unexpected result length or integer part".into());
        }
        audit::decimal(raw.as_bytes(), digest)?;
        let tail = &raw.as_bytes()[end..];
        if tail.iter().all(|&x| x == b'0') || tail.iter().all(|&x| x == b'9') {
            return Ok(None);
        }
        raw.truncate(end);
        if !slice && d != 0 {
            raw.insert(1, '.')
        }
        let reference = PREFIX.trim_end();
        let pos = if slice { job.skip as usize + 2 } else { 0 };
        if pos < reference.len() {
            let count = raw.len().min(reference.len() - pos);
            if raw[..count] != reference[pos..pos + count] {
                return Err("MPFR reference mismatch".into());
            }
        }
        raw.push('\n');
        Ok(Some(raw))
    })
}

#[cfg(test)]
fn attempt(
    f: Formula,
    d: u64,
    guard: u64,
    ui: &Progress,
    device: Option<&Accelerator>,
) -> Result<Option<String>, String> {
    pass(f, d, guard, ui, device, &Job::default())
}

pub fn calculate(f: Formula, d: u64, ui: &Progress) -> Result<String, String> {
    calculate_with(f, d, ui, None)
}

pub fn calculate_with(
    f: Formula,
    d: u64,
    ui: &Progress,
    device: Option<&Accelerator>,
) -> Result<String, String> {
    run_job(f, d, ui, device, &Job::default())
}

pub fn run_job(
    f: Formula,
    d: u64,
    ui: &Progress,
    device: Option<&Accelerator>,
    job: &Job<'_>,
) -> Result<String, String> {
    if d > MAX_DIGITS || job.skip > d {
        return Err("precision outside supported range".into());
    }
    for guard in [16, 32, 64, 128, 256] {
        if let Some(result) = pass(f, d, guard, ui, device, job)? {
            return Ok(result);
        }
        if guard < 256 {
            ui.note("Ambiguous boundary. Retrying with more guard digits.")
        }
    }
    Err("unable to certify boundary or supplied prefix".into())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambiguous_tails_trigger_a_retry() {
        let ui = Progress::new(false);
        for f in [Formula::Chudnovsky, Formula::Ramanujan] {
            for d in [4, 31] {
                assert_eq!(attempt(f, d, 1, &ui, None).unwrap(), None);
                let result = attempt(f, d, 2, &ui, None).unwrap().unwrap();
                assert_eq!(result, format!("{}\n", &PREFIX[..d as usize + 2]));
            }
        }
    }

    #[test]
    fn all_small_lengths_and_rounding_boundaries() {
        let ui = Progress::new(false);
        for f in [Formula::Chudnovsky, Formula::Ramanujan] {
            for d in 0..=128 {
                let len = if d == 0 { 1 } else { d as usize + 2 };
                assert_eq!(
                    calculate(f, d, &ui).unwrap(),
                    format!("{}\n", &PREFIX[..len])
                );
            }
        }
    }

    #[test]
    fn progress_covers_uneven_subtrees() {
        for n in [65, 99, 127, 128, 129, 2049, 4097] {
            let done = AtomicU64::new(0);
            let sum = split(Formula::Chudnovsky, 0, n, &done, None);
            assert_eq!(done.load(Relaxed), units(n));
            audit::series(Formula::Chudnovsky, n, &sum).unwrap();
        }
    }

    #[test]
    fn large_leaf_uses_big_integers_before_overflow() {
        let k = 71_428_590u64;
        let v = Formula::Chudnovsky.leaf(k);
        let cube = Natural::from(k).pow(3u64);
        assert_eq!(v.q, cube * Natural::from(10_939_058_860_032_000u64));
        assert_eq!(v.t, v.p * Natural::from(13_591_409 + 545_140_134 * k));
    }
}
