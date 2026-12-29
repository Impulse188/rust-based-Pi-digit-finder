//! Exact integer binary splitting and decimal certification. See MATH.md.
use crate::{
    audit, checkpoint, wide,
    gpu::{self, Accelerator},
    progress::Progress,
};
use malachite_base::num::arithmetic::traits::{DivExactAssign, Pow, SqrtRem};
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

    // Exact lower bounds for -1000*log10(maximum term ratio).
    // Keep the original counts for disk checkpoints, whose stored term
    // boundaries must remain reusable across releases.
    fn ram_terms(self, w: u64) -> u64 {
        let (extra, milli_digits) = match self {
            Self::Chudnovsky => (3, 14_181),
            Self::Ramanujan => (2, 7_982),
        };
        self.terms(w).min(((w + extra) * 1000).div_ceil(milli_digits))
    }

    fn leaf(self, k: u64) -> Triple {
        self.term(k, false)
    }

    fn term(self, k: u64, odd: bool) -> Triple {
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
        } else if odd {
            product(cube >> cube.trailing_zeros(), c >> c.trailing_zeros())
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
    combine(l, r, subtract, parallel, device, 0, true)
}

fn combine(
    l: Triple,
    r: Triple,
    subtract: bool,
    parallel: bool,
    device: Option<&Accelerator>,
    right_twos: u64,
    use_cpu: bool,
) -> Triple {
    // Avoid four simultaneous large products and their scratch buffers.
    // Drop each input immediately after its last use on the low-memory path.
    let limit = if cfg!(test) && device.is_none() {
        // Exercise both memory schedules on ordinary CPU test vectors.
        8_192
    } else if right_twos > 0 {
        1 << 24
    } else {
        1 << 23
    };
    // A terminal right subtree contains only the residues of P. It
    // never contributes to T or Q, so no P product is needed here.
    let product_p = |a: &Natural, b: &Natural| {
        if b.as_limbs_asc().is_empty() { Natural::from(0u8) } else { gpu::multiply(device, a, b) }
    };
    if parallel && l.q.as_limbs_asc().len() + r.q.as_limbs_asc().len() >= limit {
        let (mut t, rhs, factors) = if r.p.as_limbs_asc().is_empty() {
            // The right product uses two buffers whose lifetimes end
            // here. Release them before allocating the larger left one.
            let rhs = gpu::multiply(device, &l.p, &r.t);
            drop((l.p, r.p, r.t));
            let t = gpu::multiply(device, &l.t, &r.q);
            drop(l.t);
            (t, rhs, None)
        } else {
            let t = gpu::multiply(device, &l.t, &r.q);
            drop(l.t);
            let rhs = gpu::multiply(device, &l.p, &r.t);
            drop(r.t);
            (t, rhs, Some((l.p, r.p)))
        };
        if right_twos > 0 {
            t <<= right_twos;
        }
        if subtract {
            t -= rhs
        } else {
            t += rhs
        }
        let p = factors.map_or_else(|| Natural::from(0u8), |(a, b)| gpu::multiply(device, &a, &b));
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
                    || product_p(&l.p, &r.p),
                    || gpu::multiply(device, &l.q, &r.q),
                )
            },
        )
    } else if use_cpu && crate::cpu::active() {
        use crate::cpu::mul;
        ((mul(&l.t, &r.q), mul(&l.p, &r.t)), (mul(&l.p, &r.p), mul(&l.q, &r.q)))
    } else {
        ((l.t * &r.q, &l.p * r.t), (l.p * r.p, l.q * r.q))
    };
    if right_twos > 0 {
        t <<= right_twos;
    }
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

// RAM-only reductions. For any m consecutive *positive* indices both
// P and Q are divisible by H(m) = odd(m!) * stripped(m!)^2, where
// stripped removes 2 and (for Chudnovsky) 3. For each prime power coprime
// to a linear factor's slope, that factor hits a multiple at least once
// every prime-power period. The same bound holds for k in the Q product.
struct Cuts {
    levels: Vec<Option<Natural>>,
    factor: audit::Residues,
}

impl Cuts {
    fn new(f: Formula, len: u64) -> Self {
        let depth = len.next_power_of_two().ilog2();
        let mut levels = vec![None; depth as usize];
        let mut removed = Natural::from(1u8);
        let mut factor = audit::Residues::new(1);
        let mut h = Natural::from(1u8);
        let mut last = 0;
        for level in (0..depth).rev() {
            // Every child at this depth has at least m terms. Use the
            // same divisor at every node, even for uneven tree shapes.
            let m = len >> (level + 1);
            factor = factor * factor;
            if m < 4 {
                continue;
            }
            // Avoid large divisions and temporary buffers high in the tree.
            if m > 4096 {
                continue;
            }
            for k in last + 1..=m {
                let odd = k >> k.trailing_zeros();
                let mut rest = odd;
                if f == Formula::Chudnovsky {
                    while rest % 3 == 0 {
                        rest /= 3;
                    }
                }
                h *= Natural::from(odd * rest * rest);
            }
            last = m;
            // Each child has already lost 'removed', a divisor of H(m).
            // H(2m) is divisible by H(m)^2, so this remains true above.
            let mut cut = h.clone();
            cut.div_exact_assign(&removed);
            removed *= &h;
            factor = factor * audit::Residues::big(&cut);
            levels[level as usize] = Some(cut);
        }
        Self { levels, factor }
    }
}

// Q is kept odd in RAM. Restore its exact power of two by a shift only
// where Q enters T, and at the root. v2(k!) = k - popcount(k).
fn twos(f: Formula, lo: u64, hi: u64) -> u64 {
    let c = if f == Formula::Chudnovsky { 15 } else { 5 };
    let ones = |k: u64| u64::from((k - 1).count_ones());
    c * (hi - lo) + 3 * ((hi - lo) + ones(lo) - ones(hi))
}

fn split(
    f: Formula,
    lo: u64,
    hi: u64,
    counter: &AtomicU64,
    device: Option<&Accelerator>,
) -> Triple {
    split_inner(f, lo, hi, counter, device, None)
}

fn split_inner(
    f: Formula,
    lo: u64,
    hi: u64,
    counter: &AtomicU64,
    device: Option<&Accelerator>,
    cuts: Option<&[Option<Natural>]>,
) -> Triple {
    let len = hi - lo;
    if len == 1 {
        return f.term(lo, cuts.is_some());
    }
    let mid = lo + len / 2;
    let next = cuts.map(|levels| &levels[1..]);
    let left = || split_inner(f, lo, mid, counter, device, next);
    let right = || split_inner(f, mid, hi, counter, device, next);
    let cap = if cuts.is_some() { 8_388_608 } else { 4_194_304 };
    let (mut l, mut r) = if (PARALLEL..cap).contains(&len) {
        rayon::join(left, right)
    } else {
        (left(), right())
    };
    let mut shift = 0;
    if let Some(levels) = cuts {
        if let Some(cut) = &levels[0] {
            // Both summands of T and both merged products contain this
            // factor. Removing it before multiplying shrinks all three.
            l.p = crate::cpu::exact(l.p, cut);
            r.q = crate::cpu::exact(r.q, cut);
        }
        shift = twos(f, mid, hi);
    }
    let subtract = f == Formula::Chudnovsky && (mid - lo) % 2 == 1;
    let result = combine(
        l, r, subtract, len >= 4 * PARALLEL, device, shift, len >= 64,
    );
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

// A completed, non-resumable series only needs T and Q. Descend
// through the right children of this tree carrying two residues in
// place of each large P. Every left child still has an exact P for
// multiplication by T_right. A zero P marks only a terminal subtree,
// never a saved range or the left operand of a merge.
fn terminal(
    f: Formula,
    lo: u64,
    hi: u64,
    counter: &AtomicU64,
    device: Option<&Accelerator>,
    levels: &[Option<Natural>],
) -> (Triple, audit::Residues) {
    let len = hi - lo;
    if len < 4 * PARALLEL {
        let mut block = split_inner(f, lo, hi, counter, device, Some(levels));
        let p = audit::Residues::big(&block.p);
        block.p = Natural::from(0u8);
        return (block, p);
    }
    let mid = lo + len / 2;
    let next = &levels[1..];
    let left = || split_inner(f, lo, mid, counter, device, Some(next));
    let right = || terminal(f, mid, hi, counter, device, next);
    let (mut l, (mut r, p_right)) = if len < 8_388_608 {
        rayon::join(left, right)
    } else {
        (left(), right())
    };
    if let Some(cut) = &levels[0] {
        l.p = crate::cpu::exact(l.p, cut);
        r.q = crate::cpu::exact(r.q, cut);
    }
    // P_left is already divided by this node's cancellation factor.
    let p = audit::Residues::big(&l.p) * p_right;
    let subtract = f == Formula::Chudnovsky && (mid - lo) % 2 == 1;
    let block = combine(l, r, subtract, true, device, twos(f, mid, hi), true);
    counter.fetch_add(len, Relaxed);
    (block, p)
}

fn scaled_root(
    f: Formula,
    w: u64,
    device: Option<&Accelerator>,
    cpu_wide: bool,
) -> Result<(Natural, audit::Residues), String> {
    let factor = match f {
        Formula::Chudnovsky => 10_005u32,
        Formula::Ramanujan => 200u32,
    };
    let (s, rem) = if device.is_some() || cpu_wide {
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

// Leave k=0 outside the tree so every node satisfies the positive-index
// divisibility bounds. P(0)=Q(0)=1 and T(0) is the linear constant.
fn ram_split(
    f: Formula,
    n: u64,
    done: &AtomicU64,
    device: Option<&Accelerator>,
) -> (Triple, audit::Residues, audit::Residues) {
    if n == 1 {
        done.store(1, Relaxed);
        return (f.leaf(0), audit::Residues::new(1), audit::Residues::new(1));
    }
    let len = n - 1;
    let cuts = Cuts::new(f, len);
    let (mut sum, p) = terminal(f, 1, n, done, device, &cuts.levels);
    sum.q <<= twos(f, 1, n);
    let head = f.leaf(0).t * &sum.q;
    sum.t = if f == Formula::Chudnovsky { head - sum.t } else { head + sum.t };
    done.store(units(n), Relaxed);
    (sum, cuts.factor, p)
}

fn disk_series(
    f: Formula,
    n: u64,
    dir: &Path,
    device: Option<&Accelerator>,
    ui: &Progress,
) -> Result<(Triple, audit::SumCheck), String> {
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
    let n = if job.dir.is_none() { f.ram_terms(w) } else { f.terms(w) };
    let fast = device.filter(|gpu| f == Formula::Chudnovsky && gpu.supports_wide(w));
    // Even when the final division exceeds GPU capacity, smaller
    // inverse-root and radix conversion products can still fit.
    let root_device = device.filter(|_| f == Formula::Chudnovsky && w >= wide::MIN_DIGITS);
    let cpu_wide = w >= wide::MIN_DIGITS && w <= 10_000_000_256 && crate::cpu::active();
    let (sum, mut checks, ready_root) = if let Some(dir) = job.dir {
        let (sum, checks) = disk_series(f, n, dir, device, ui)?;
        (sum, checks, None)
    } else {
        // The root is independent of binary splitting. Overlap them on
        // multi-core machines, limiting peak memory on very large jobs.
        let overlap = (100_000..=150_000_000).contains(&w) && rayon::current_num_threads() > 1;
        let ((sum, factor, p), root) = ui.stage(&format!("{f:?}  {n} terms"), units(n), |done| {
            let tree = || ram_split(f, n, done, device);
            if overlap {
                rayon::join(tree, || scaled_root(f, w, root_device, cpu_wide).map(Some))
            } else {
                (tree(), Ok(None))
            }
        });
        let checks = ui.stage("Audit binary splitting", 0, |_| {
            audit::scaled_terminal(f, n, &sum, factor, p)
        })?;
        (sum, checks, root?)
    };
    let Triple { p, mut q, mut t } = sum;
    drop(p);
    let (reduced, root) = ui.stage("Reduce ratio and compute square root", 0, |_| {
        let mut reduce = || checks.shorten(&mut q, &mut t, w);
        let sqrt = || ready_root.map_or_else(|| scaled_root(f, w, root_device, cpu_wide), Ok);
        if w > 1_000_000_000 {
            // Release discarded series words before allocating root
            // scratch. These buffers can each exceed several GiB.
            (reduce(), sqrt())
        } else {
            rayon::join(reduce, sqrt)
        }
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
                Formula::Ramanujan => (
                    crate::cpu::mul(&(root * Natural::from(9801u32)), &q),
                    t * Natural::from(40u8),
                ),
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
                let (y, r) = crate::cpu::div_rem(num, &den);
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
                let (head, tail) = crate::cpu::div_rem(y, &scale);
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
        // A leading zero preserves the quotient and reserves space for
        // the decimal point without shifting the entire wide output.
        let use_wide = width >= wide::MIN_DIGITS;
        let lead = if slice { "" } else if use_wide { "03" } else { "3" };
        let columns = width as usize + lead.len();
        let mut raw = if use_wide {
            wide::decimal(y, columns, device, done, guard as usize, places as usize)?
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
        let end = places as usize + lead.len();
        if raw.len() != columns || !raw.starts_with(lead) {
            return Err("unexpected result length or integer part".into());
        }
        audit::decimal(raw.as_bytes(), digest)?;
        let tail = &raw.as_bytes()[end..];
        if tail.iter().all(|&x| x == b'0') || tail.iter().all(|&x| x == b'9') {
            return Ok(None);
        }
        raw.truncate(end);
        if !slice && use_wide {
            raw.replace_range(..2, "3.");
        } else if !slice && d != 0 {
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
    use malachite_base::num::arithmetic::traits::DivMod;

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
    fn wide_decimal_point_matches_small_conversion_at_threshold() {
        let ui = Progress::new(false);
        let d = wide::MIN_DIGITS - 17;
        let f = Formula::Chudnovsky;
        let small = attempt(f, d, 16, &ui, None).unwrap().unwrap();
        let wide = attempt(f, d, 17, &ui, None).unwrap().unwrap();
        assert_eq!(wide.len(), d as usize + 3);
        assert_eq!(wide, small);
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
    fn tighter_ram_term_bounds_are_exact() {
        for (f, c, leading, bound) in [
            (Formula::Chudnovsky, 640_320u64.pow(3) / 24, 72u64, 14_181u64),
            (Formula::Ramanujan, 396u64.pow(4) / 8, 32u64, 7_982u64),
        ] {
            assert_eq!(c % leading, 0);
            assert!(Natural::from(c / leading).pow(1_000u64) > Natural::from(10u8).pow(bound));
            for w in [1_000, 100_000_016, 10_000_000_016, MAX_DIGITS + 256] {
                let n = f.ram_terms(w);
                let extra = if f == Formula::Chudnovsky { 3 } else { 2 };
                assert!(n < f.terms(w));
                assert!(n * bound >= 1000 * (w + extra));
            }
        }
    }

    #[test]
    fn reduced_tree_restores_every_exact_component() {
        for f in [Formula::Chudnovsky, Formula::Ramanujan] {
            for n in [1u64, 2, 8, 9, 10, 14, 32, 33, 64, 65, 129, 991, 2049, 4096, 4097, 4098, 8193, 8195, 16387] {
                let done = AtomicU64::new(0);
                let (short, scale, p) = ram_split(f, n, &done, None);
                assert_eq!(done.load(Relaxed), units(n));
                audit::scaled_terminal(f, n, &short, scale, p).unwrap();
                assert!(audit::scaled_terminal(f, n, &short, scale, p + audit::Residues::new(1)).is_err());
                if n > 1 { assert_eq!(short.p, Natural::from(0u8)); }
                let full = split(f, 0, n, &AtomicU64::new(0), None);
                let (factor, remainder) = (&full.q).div_mod(&short.q);
                assert_eq!(audit::Residues::big(&full.p), p * scale);
                assert_eq!(remainder, Natural::from(0u8));
                assert_eq!(audit::Residues::big(&factor), scale);
                assert_eq!(short.q * &factor, full.q);
                assert_eq!(short.t * &factor, full.t);
                if n > 32 {
                    assert!(factor > Natural::from(1u8));
                }
            }
        }
    }

    #[test]
    fn odd_denominators_restore_at_large_indices() {
        for f in [Formula::Chudnovsky, Formula::Ramanujan] {
            for k in [1u64, 2, 6, 8, 31, 1 << 37, f.terms(MAX_DIGITS + 256)] {
                assert_eq!(f.term(k, true).q << twos(f, k, k + 1), f.leaf(k).q);
            }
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
