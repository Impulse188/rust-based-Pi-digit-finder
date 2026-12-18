//! GPU-assisted fixed-point operations. Keep the integer quotient, remainder
//! and decimal checks independent from the approximations used to find them.
use crate::gpu::{self, Accelerator};
use malachite_base::num::arithmetic::traits::SqrtRem;
use malachite_nz::natural::Natural;

use std::sync::atomic::{AtomicU64, Ordering};

type Device<'a> = Option<&'a Accelerator>;
const BASE_BITS: u64 = 131_072;
const LEAF_DIGITS: usize = 98_304;
pub const MIN_DIGITS: u64 = 100_000;

fn one() -> Natural {
    Natural::from(1u8)
}

fn bits(x: &Natural) -> u64 {
    let a = x.as_limbs_asc();
    a.last().map_or(0, |v| 64 * a.len() as u64 - u64::from(v.leading_zeros()))
}

fn pow10(d: u64, gpu: Device<'_>) -> Natural {
    use malachite_base::num::arithmetic::traits::Pow;
    if d <= 40_000 {
        return Natural::from(10u8).pow(d);
    }
    let half = pow10(d / 2, gpu);
    let square = gpu::multiply(gpu, &half, &half);
    if d % 2 == 0 { square } else { square * Natural::from(10u8) }
}

// Approximate 2^n / sqrt(f) from below. The exact integer remainder is
// checked before this result can be used. Only f = 10005 is used for pi.
fn inverse_root(f: &Natural, n: u64, gpu: Device<'_>) -> Result<Natural, String> {
    if n <= BASE_BITS {
        return Ok(((one() << (2 * n)) / f).sqrt_rem().0);
    }
    let m = n.div_ceil(2) + 16;
    let v = inverse_root(f, m, gpu)?;
    let square = gpu::multiply(gpu, &v, &v) * f;
    let three = Natural::from(3u8) << (2 * m);
    if square >= three {
        return Err("inverse square root iteration out of range".into());
    }
    Ok(gpu::multiply(gpu, &v, &(three - square)) >> (3 * m + 1 - n))
}

pub fn root(factor: u32, w: u64, gpu: Device<'_>) -> Result<(Natural, Natural), String> {
    let f = Natural::from(factor);
    let scale = pow10(w, gpu);
    let n = bits(&scale) + 64;
    let v = inverse_root(&f, n, gpu)?;
    let mut s = (gpu::multiply(gpu, &v, &scale) * &f) >> n;
    drop(v);
    let radicand = gpu::multiply(gpu, &scale, &scale) * f;
    drop(scale);
    let square = gpu::multiply(gpu, &s, &s);
    if square > radicand {
        return Err("square root estimate too high".into());
    }
    let mut r = radicand - square;
    let step = (&s << 1u64) + one();
    if r >= step {
        r -= step;
        s += one();
    }
    if r > (&s << 1u64) {
        return Err("square root correction failed".into());
    }
    Ok((s, r))
}

// Newton reciprocal at successively doubled precision. D has n bits.
// v approximates 2^(n+m)/D. The update is v(2*2^(n+m)-D*v)/2^(2m).
// Discard m-8 bits before the second product to bound its scratch space.
fn reciprocal(d: &Natural, n: u64, gpu: Device<'_>) -> Result<Natural, String> {
    if n <= BASE_BITS {
        return Ok((one() << (2 * n)) / d);
    }
    let m = n.div_ceil(2) + 16;
    let v = reciprocal(&(d >> (n - m)), m, gpu)?;
    let dv = gpu::multiply(gpu, d, &v);
    let twice = one() << (n + m + 1);
    if dv >= twice {
        return Err("reciprocal iteration out of range".into());
    }
    let correction = (twice - dv) >> (m - 8);
    Ok(gpu::multiply(gpu, &v, &correction) >> (m + 8))
}

struct Divider {
    divisor: Natural,
    inv: Natural,
    b: u64,
}

impl Divider {
    fn new(divisor: Natural, gpu: Device<'_>) -> Result<Self, String> {
        let b = bits(&divisor);
        if b < 64 {
            return Err("short fixed-point divisor".into());
        }
        let inv = reciprocal(&(&divisor << 64u64), b + 64, gpu)?;
        Ok(Self { divisor, inv, b })
    }

    // Dividend < 2^(2b). Truncating to the high b+64 bits keeps 64
    // guard bits. A candidate is accepted only if x = q*d+r and 0 <= r < d.
    fn split(&self, x: Natural, gpu: Device<'_>) -> Result<(Natural, Natural), String> {
        if x < self.divisor {
            return Ok((Natural::from(0u8), x));
        }
        if bits(&x) > self.b * 2 {
            return Err("fixed-point dividend out of range".into());
        }
        let top = &x >> (self.b - 64);
        let mut q = gpu::multiply(gpu, &top, &self.inv) >> (self.b + 128);
        drop(top);
        let product = gpu::multiply(gpu, &q, &self.divisor);
        if product > x {
            return Err("quotient estimate too high".into());
        }
        let mut r = x - product;
        if r >= self.divisor {
            r -= &self.divisor;
            q += one();
        }
        if r >= self.divisor {
            return Err("quotient correction failed".into());
        }
        Ok((q, r))
    }
}

pub fn divide(x: Natural, d: Natural, gpu: Device<'_>) -> Result<(Natural, Natural, Natural), String> {
    let div = Divider::new(d, gpu)?;
    let (q, r) = div.split(x, gpu)?;
    Ok((q, r, div.divisor))
}

// Reuse each power of ten and its reciprocal throughout a level. Leaves
// convert independently on the CPU and write to disjoint output slices.
struct DecimalCount<'a> {
    done: &'a AtomicU64,
    first: usize,
    end: usize,
}

fn emit(
    x: Natural,
    out: &mut [u8],
    tree: &[Divider],
    count: &DecimalCount<'_>,
    pos: usize,
    gpu: Device<'_>,
) -> Result<(), String> {
    let Some((level, rest)) = tree.split_last() else {
        let digits = x.to_string();
        let offset = out.len().checked_sub(digits.len()).ok_or("decimal block overflow")?;
        out[offset..].copy_from_slice(digits.as_bytes());
        // Sibling blocks can finish out of order. Count just the requested
        // fractional positions, excluding padding, integer part and guards.
        let n = (pos + out.len()).min(count.end).saturating_sub(pos.max(count.first));
        count.done.fetch_add(n as u64, Ordering::Relaxed);
        return Ok(());
    };
    let (q, r) = level.split(x, gpu)?;
    let (hi, lo) = out.split_at_mut(out.len() / 2);
    let mid = pos + hi.len();
    let (a, b) = rayon::join(
        || emit(q, hi, rest, count, pos, gpu),
        || emit(r, lo, rest, count, mid, gpu),
    );
    a?;
    b
}

pub fn decimal(
    x: Natural, width: usize, gpu: Device<'_>, done: &AtomicU64,
    guard: usize, places: usize,
) -> Result<String, String> {
    let leaves = width.div_ceil(LEAF_DIGITS).next_power_of_two();
    let leaf = width.div_ceil(leaves);
    let mut tree: Vec<Divider> = Vec::with_capacity(leaves.ilog2() as usize);
    for _ in 0..leaves.ilog2() {
        let p = match tree.last() {
            Some(prev) => gpu::multiply(gpu, &prev.divisor, &prev.divisor),
            None => pow10(leaf as u64, gpu),
        };
        tree.push(Divider::new(p, gpu)?);
    }
    let mut buf = vec![b'0'; leaf * leaves];
    let end = buf.len() - guard;
    let count = DecimalCount { done, first: end - places, end };
    emit(x, &mut buf, &tree, &count, 0, gpu)?;
    if done.load(Ordering::Relaxed) != places as u64 {
        return Err("decimal block count mismatch".into());
    }
    let pad = buf.len() - width;
    if buf[..pad].iter().any(|&b| b != b'0') {
        return Err("nonzero decimal padding".into());
    }
    if pad > 0 {
        buf.copy_within(pad.., 0);
        buf.truncate(width);
    }
    String::from_utf8(buf).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use malachite_base::num::arithmetic::traits::{DivMod, Pow};

    #[test]
    fn inverse_sqrt_matches_exact_integer_root() {
        for w in [11, 40_000, 100_001, 200_003] {
            let expected = (Natural::from(10u8).pow(2 * w) * Natural::from(10005u32)).sqrt_rem();
            assert_eq!(root(10005, w, None).unwrap(), expected);
        }
    }

    #[test]
    fn quotient_and_remainder_across_newton_boundaries() {
        for b in [127u64, BASE_BITS - 64, BASE_BITS + 1, BASE_BITS * 3] {
            let d = (one() << (b - 1)) + Natural::from(173u8);
            let div = Divider::new(d.clone(), None).unwrap();
            let sq = &d * &d;
            for x in [&sq - one(), sq, (one() << (2 * b)) - one(), &d - one()] {
                let expected = (&x).div_mod(&d);
                assert_eq!(div.split(x, None).unwrap(), expected);
            }
        }
    }

    #[test]
    fn odd_width_and_decimal_padding() {
        let width = 400_003usize;
        let x = Natural::from(10u8).pow(300_001u64) + Natural::from(123u8);
        let expected = "0".repeat(width - 300_002) + "1" + &"0".repeat(299_998) + "123";
        let done = AtomicU64::new(0);
        assert_eq!(decimal(x, width, None, &done, 16, width - 17).unwrap(), expected);
        assert_eq!(done.load(Ordering::Relaxed), (width - 17) as u64);
        assert!(decimal(Natural::from(100u8), 2, None, &AtomicU64::new(0), 0, 2).is_err());
    }
}
