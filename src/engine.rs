//! Exact integer binary splitting and decimal certification. See MATH.md.
use crate::{
    audit,
    gpu::{self, Accelerator},
    progress::Progress,
};
use malachite_base::num::arithmetic::traits::{DivMod, Pow, SqrtRem};
use malachite_nz::natural::Natural;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub const MAX_DIGITS: u64 = 1_000_000_000;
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
        // MAX_DIGITS bounds k below 144 million even on the final retry.
        // Only c*k^3 and p*(a+b*k) can exceed u128. Promote before overflow.
        let cube = if k == 0 { 1 } else { j * j * j };
        let q = if k == 0 {
            Natural::from(1u8)
        } else {
            product(cube, c)
        };
        let t = product(p, u128::from(a + b * k));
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
    let (l, r) = if len >= PARALLEL {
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

fn scaled_root(f: Formula, w: u64) -> Result<(Natural, audit::Residues), String> {
    let factor = match f {
        Formula::Chudnovsky => 10_005u32,
        Formula::Ramanujan => 200u32,
    };
    let radicand = Natural::from(10u8).pow(2 * w) * Natural::from(factor);
    let (s, rem) = radicand.sqrt_rem();
    let check = audit::root(f, w, &s, &rem)?;
    Ok((s, check))
}

fn attempt(
    f: Formula,
    d: u64,
    guard: u64,
    ui: &Progress,
    device: Option<&Accelerator>,
) -> Result<Option<String>, String> {
    let w = d + guard;
    let n = f.terms(w);
    let label = format!("{f:?}  {n} terms");
    let sum = ui.stage(&label, units(n), |counter| {
        let sum = split(f, 0, n, counter, device);
        if n <= BATCH {
            counter.store(units(n), Relaxed);
        }
        sum
    });

    let (checks, root) = ui.stage("Check series and compute square root", 0, |_| {
        rayon::join(|| audit::series(f, n, &sum), || scaled_root(f, w))
    });
    let checks = checks?;
    let (root, root_check) = root?;
    let Triple { p, q, t } = sum;
    drop(p);
    let (y, digest) = ui.stage("Scale, divide and check remainders", 0, |_| {
        let (num, den) = match f {
            Formula::Chudnovsky => (
                gpu::multiply(device, &(root * Natural::from(426_880u32)), &q),
                t,
            ),
            Formula::Ramanujan => (root * Natural::from(9801u32) * q, t * Natural::from(40u8)),
        };
        let (y, rem) = num.div_mod(&den);
        let digest = audit::division(f, checks, root_check, &den, &y, &rem)?;
        Ok::<_, String>((y, digest))
    })?;

    ui.stage("Convert and certify decimal digits", 0, |_| {
        let mut raw = y.to_string();
        drop(y);
        if raw.len() != w as usize + 1 || !raw.starts_with('3') {
            return Err("unexpected length or integer part".into());
        }
        audit::decimal(raw.as_bytes(), digest)?;
        let end = d as usize + 1;
        let tail = &raw.as_bytes()[end..];
        // The exact floor at scale 10^w is in [y - 1, y + 1]. Discard
        // guards only when all three possibilities have the same prefix.
        if tail.iter().all(|&x| x == b'0') || tail.iter().all(|&x| x == b'9') {
            return Ok(None);
        }
        raw.truncate(end);
        if d != 0 {
            raw.insert(1, '.');
        }
        let prefix = PREFIX.trim_end();
        let count = raw.len().min(prefix.len());
        if raw[..count] != prefix[..count] {
            return Err("result disagrees with the MPFR reference prefix".into());
        }
        raw.push('\n');
        Ok(Some(raw))
    })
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
    if d > MAX_DIGITS {
        return Err(format!("maximum supported decimal count is {MAX_DIGITS}"));
    }
    for guard in [16, 32, 64, 128, 256] {
        if let Some(text) = attempt(f, d, guard, ui, device)? {
            return Ok(text);
        }
        if guard < 256 {
            ui.note("Uncertain last digit. Retrying with more guard digits.");
        }
    }
    Err("could not certify the last digit after five attempts".into())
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
