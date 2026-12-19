//! Certified e, ln(2) and ln(10). All precision decisions use integers.
use crate::{
    audit::{self, Residues as R},
    cpu::{div_rem, mul},
    engine::Job,
    progress::Progress,
    wide,
};
use malachite_base::num::arithmetic::traits::Pow;
use malachite_nz::natural::Natural;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Constant {
    Pi,
    E,
    Ln2,
    Ln10,
}

// Product of ((q+1)/(q-1))^c is exactly 2 or 10. The test below checks both
// integer identities and q^200 >= 10^h. Large q keeps the series short.
const LOGS: [(u64, u64, i64, i64); 4] = [
    //  q    h    c2   c10
    (251, 479, 72, 239),
    (449, 530, 27, 90),
    (4801, 736, -19, -63),
    (8749, 788, 31, 103),
];

#[derive(Clone, Copy)]
struct Series {
    // q=0 denotes e-1, otherwise a weighted 2 atanh(1/q).
    q: u64,
    terms: u64,
    coefficient: i64,
}

fn series(c: Constant, w: u64) -> Vec<Series> {
    if c == Constant::E {
        // n! >= (n/e)^n > (n/3)^n and log10(2) > .301.
        let (mut lo, mut hi) = (6u64, 4 * (w + 1));
        while lo < hi {
            let n = lo + (hi - lo) / 2;
            if n * u64::from((n / 3).ilog2()) * 301 >= 1000 * w {
                hi = n;
            } else {
                lo = n + 1;
            }
        }
        return vec![Series {
            q: 0,
            terms: lo,
            coefficient: 1,
        }];
    }
    LOGS.iter()
        .map(|&(q, h, c2, c10)| Series {
            q,
            terms: (100 * (w + 2)).div_ceil(h),
            coefficient: if c == Constant::Ln2 { c2 } else { c10 },
        })
        .collect()
}

// t/q is the local series. p/q multiplies the following block.
// For e the leaves are (1,k+1,1). For a logarithm each leaf is
// (2k+1,(2k+1)*base,1), base=q^2, so multiplying the result by 2q
// produces 2 sum_{k<n} 1/((2k+1) q^(2k+1)).
struct Block {
    p: Natural,
    q: Natural,
    t: Natural,
}

fn small(base: u64, lo: u64, hi: u64) -> Option<Block> {
    let (mut p, mut q, mut t) = (1u128, 1u128, 0u128);
    for k in lo..hi {
        let f = if base == 0 { 1 } else { 2 * k + 1 };
        let d = if base == 0 {
            u128::from(k + 1)
        } else {
            u128::from(f) * u128::from(base)
        };
        q = q.checked_mul(d)?;
        t = t.checked_mul(d)?.checked_add(p)?;
        p *= u128::from(f); // p <= q, whose product just fit
    }
    Some(Block {
        p: p.into(),
        q: q.into(),
        t: t.into(),
    })
}

fn split(base: u64, lo: u64, hi: u64, done: &AtomicU64) -> Block {
    let len = hi - lo;
    if len <= 8 {
        if let Some(block) = small(base, lo, hi) {
            return block;
        }
    }
    let mid = lo + len / 2;
    let left = || split(base, lo, mid, done);
    let right = || split(base, mid, hi, done);
    let (a, b) = if len >= 2048 {
        rayon::join(left, right)
    } else {
        (left(), right())
    };
    let result = if base == 0 && len >= 64 {
        // p is identically one in the factorial series. Reuse it and
        // the right numerator directly instead of multiplying by one.
        let numerator = || mul(&a.t, &b.q);
        let denominator = || mul(&a.q, &b.q);
        let (mut t, q) = if len >= 8192 {
            rayon::join(numerator, denominator)
        } else {
            (numerator(), denominator())
        };
        t += b.t;
        Block { p: a.p, q, t }
    } else if len >= 8192 {
        let ((mut t, rhs), (p, q)) = rayon::join(
            || rayon::join(|| mul(&a.t, &b.q), || mul(&b.t, &a.p)),
            || rayon::join(|| mul(&a.p, &b.p), || mul(&a.q, &b.q)),
        );
        t += rhs;
        Block { p, q, t }
    } else if len >= 64 {
        let mut t = mul(&a.t, &b.q);
        t += mul(&b.t, &a.p);
        Block {
            p: mul(&a.p, &b.p),
            q: mul(&a.q, &b.q),
            t,
        }
    } else {
        let mut t = a.t * &b.q;
        if base == 0 {
            t += b.t;
        } else {
            t += &a.p * b.t;
        }
        Block {
            p: a.p * b.p,
            q: a.q * b.q,
            t,
        }
    };
    if len > 256 {
        let mut work = len;
        for size in [mid - lo, hi - mid] {
            if size <= 256 {
                work += units(size);
            }
        }
        done.fetch_add(work, Relaxed);
    }
    result
}

fn units(n: u64) -> u64 {
    let cap = n.next_power_of_two();
    n * (u64::from(cap.ilog2()) + 2) - cap
}

// Check both residues using a sequential recurrence independent of the tree.
fn check(s: Series, b: &Block) -> Result<(), String> {
    let one = R::new(1);
    let mut p = one;
    let mut q = one;
    let mut t = R::new(0);
    if s.q == 0 {
        for k in 1..=s.terms {
            let d = R::new(k);
            t = t * d + one;
            q = q * d;
        }
    } else {
        let base = R::new(s.q) * R::new(s.q);
        for k in 0..s.terms {
            let odd = R::new(2 * k + 1);
            t = t * odd * base + p;
            p = p * odd;
        }
        q = p * base.pow(s.terms);
    }
    if p != R::big(&b.p) || q != R::big(&b.q) || t != R::big(&b.t) {
        return Err("constant series failed the modular check".into());
    }
    Ok(())
}

fn scale_sum(s: Series, b: Block, scale: &Natural, w: u64) -> Result<Natural, String> {
    let Block { p, mut q, mut t } = b;
    drop(p);
    if s.q == 0 {
        // The omitted factorial tail is strictly less than 1/n!.
        if &q < scale {
            return Err("insufficient factorial precision".into());
        }
    } else {
        // The omitted weighted log tail is below
        // 2 |c| q/(q^2-1) q^(-2n) < 2 * 10^(-w-2).
        t *= Natural::from(2 * s.coefficient.unsigned_abs() * s.q);
    }
    // Each unscaled summand is below 2. Removing the same low words
    // from numerator and denominator changes the ratio by at most 2/Q,
    // with retained denominator Q >= 2^64 * 10^w (log2(10) < 3.322).
    let mut checks = audit::SumCheck { q: R::big(&q), t: R::big(&t) };
    checks.shorten(&mut q, &mut t, w)?;
    let expected = checks.t * R::new(10).pow(w);
    let (z, rem) = div_rem(mul(&t, scale), &q);
    if rem >= q || R::big(&z) * checks.q + R::big(&rem) != expected {
        return Err("constant division failed the remainder check".into());
    }
    Ok(z)
}

fn compute(c: Constant, w: u64, ui: &Progress) -> Result<Natural, String> {
    use rayon::prelude::*;
    let parts = series(c, w);
    let work = parts.iter().map(|s| units(s.terms)).sum();
    let label = if c == Constant::E { "Euler factorial" } else { "Logarithm series" };
    let sums = ui.stage(label, work, |done| {
        parts.par_iter().map(|s| {
            let b = split(s.q * s.q, 0, s.terms, done);
            if s.terms <= 256 {
                done.fetch_add(units(s.terms), Relaxed);
            }
            b
        }).collect::<Vec<_>>()
    });
    let (audit, scale) = ui.stage("Audit binary splitting", 0, |_| {
        rayon::join(
            || parts.par_iter().zip(&sums).try_for_each(|(&s, b)| check(s, b)),
            || Natural::from(10u8).pow(w),
        )
    });
    audit?;
    ui.stage("Scale, divide and verify", 0, |_| {
        let values = parts.par_iter().zip(sums).map(|(&s, b)| {
            scale_sum(s, b, &scale, w)
        }).collect::<Result<Vec<_>, String>>()?;
        let mut total = if c == Constant::E { scale } else { Natural::from(0u8) };
        let mut expected = R::new(u64::from(c == Constant::E)) * R::new(10).pow(w);
        for (s, v) in parts.iter().zip(values) {
            if s.coefficient < 0 {
                if total < v {
                    return Err("negative partial logarithm".into());
                }
                expected = expected + -R::big(&v);
                total -= v;
            } else {
                expected = expected + R::big(&v);
                total += v;
            }
        }
        if R::big(&total) != expected {
            return Err("constant addition failed the modular check".into());
        }
        Ok(total)
    })
}

fn reference(c: Constant) -> &'static str {
    match c {
        Constant::E => "27182818284590452353602874713526624977572470936999595749669676277240766303535475945713821785251664274",
        Constant::Ln2 => "06931471805599453094172321214581765680755001343602552541206800094933936219696947156058633269964186875",
        Constant::Ln10 => "23025850929940456840179914546843642076011014886287729760333279009675726096773524802359972050895982983",
        Constant::Pi => unreachable!(),
    }
}

pub fn run_job(c: Constant, d: u64, ui: &Progress, job: &Job<'_>) -> Result<String, String> {
    if c == Constant::Pi || job.prefix.is_some() {
        return Err("use the pi engine for pi or prefix input".into());
    }
    if d > 100_000_000 || job.skip > d {
        return Err("precision outside supported range".into());
    }
    let places = d - job.skip;
    for guard in [16u64, 32, 64, 128, 256] {
        let w = d + guard;
        let y = compute(c, w, ui)?;
        let result = ui.stage("Convert and certify digits", places, |done| -> Result<_, String> {
            let digest = R::big(&y);
            let width = w as usize + 1;
            let mut raw = if w >= wide::MIN_DIGITS {
                wide::decimal(y, width, None, done, guard as usize, places as usize)?
            } else {
                let mut digits = y.to_string();
                if digits.len() + 1 == width {
                    digits.insert(0, '0');
                }
                done.store(places, Relaxed);
                digits
            };
            if raw.len() != width {
                return Err("unexpected constant length".into());
            }
            audit::decimal(raw.as_bytes(), digest)?;
            let end = d as usize + 1;
            // Each of at most four summands has <1 unit of omitted tail,
            // <1 unit of ratio trimming and <1 unit of division truncation.
            // Reject everything within 100 units of a decimal boundary.
            let tail = &raw.as_bytes()[end..width - 2];
            if tail.iter().all(|&v| v == b'0') || tail.iter().all(|&v| v == b'9') {
                return Ok(None);
            }
            raw.truncate(end);
            let known = reference(c);
            let n = end.min(known.len());
            if raw[..n] != known[..n] {
                return Err("constant reference mismatch".into());
            }
            if job.skip > 0 {
                raw.drain(..job.skip as usize + 1);
            } else if d > 0 {
                raw.insert(1, '.');
            }
            raw.push('\n');
            Ok(Some(raw))
        })?;
        if let Some(value) = result {
            return Ok(value);
        }
        ui.note("Ambiguous boundary. Retrying with more guard digits.");
    }
    Err("unable to certify the requested decimal boundary".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_log_identities_and_term_bounds() {
        for (c, arg) in [(Constant::Ln2, 2u64), (Constant::Ln10, 10u64)] {
            let mut numerator = Natural::from(1u8);
            let mut denominator = Natural::from(1u8);
            for (q, h, c2, c10) in LOGS {
                assert!(Natural::from(q).pow(200u64) >= Natural::from(10u8).pow(h));
                let a = if c == Constant::Ln2 { c2 } else { c10 };
                let (u, v) = if a > 0 { (q + 1, q - 1) } else { (q - 1, q + 1) };
                numerator *= Natural::from(u).pow(a.unsigned_abs());
                denominator *= Natural::from(v).pow(a.unsigned_abs());
                assert!(a.unsigned_abs() < q);
            }
            assert_eq!(numerator, denominator * Natural::from(arg));
        }
    }

    #[test]
    fn first_digits_truncate_and_keep_leading_zero() {
        let ui = Progress::new(false);
        for c in [Constant::E, Constant::Ln2, Constant::Ln10] {
            for d in [0, 1, 2, 8, 15, 17, 32, 99, 100] {
                let mut expected = reference(c)[..=d as usize].to_string();
                if d > 0 {
                    expected.insert(1, '.');
                }
                expected.push('\n');
                assert_eq!(run_job(c, d, &ui, &Job::default()).unwrap(), expected);
            }
        }
    }

    #[test]
    fn independent_decimal_slices() {
        let job = Job { skip: 4968, ..Job::default() };
        for (c, expected) in [
            (Constant::E, "94310408002968738691170666661468\n"),
            (Constant::Ln2, "30513574397784640802839449964928\n"),
            (Constant::Ln10, "64801289505063856871496797027824\n"),
        ] {
            assert_eq!(run_job(c, 5000, &Progress::new(false), &job).unwrap(), expected);
        }
    }

    #[test]
    fn corrupt_series_rejected_and_work_count_complete() {
        for c in [Constant::E, Constant::Ln2] {
            for s in series(c, 65536) {
                let counter = AtomicU64::new(0);
                let mut b = split(s.q * s.q, 0, s.terms, &counter);
                assert_eq!(counter.load(Relaxed), units(s.terms));
                check(s, &b).unwrap();
                b.t += Natural::from(1u8);
                assert!(check(s, &b).is_err());
            }
        }
    }
}
