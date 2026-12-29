//! Parallel CPU and GPU-assisted fixed-point operations. Keep the integer quotient, remainder
//! and decimal checks independent from the approximations used to find them.
use crate::gpu::{self, Accelerator};
use crate::audit::{self, Residues};

include!("fraction.rs");
use malachite_base::num::arithmetic::traits::{ModPowerOf2Assign, SqrtRem};
use malachite_nz::natural::Natural;

use std::sync::atomic::{AtomicU64, Ordering};

type Device<'a> = Option<&'a Accelerator>;
const BASE_BITS: u64 = 131_072;
const LEAF_DIGITS: usize = 384;
const PARALLEL_DIGITS: usize = 16_384;
pub const MIN_DIGITS: u64 = 100_000;

fn one() -> Natural {
    Natural::from(1u8)
}

fn bits(x: &Natural) -> u64 {
    let a = x.as_limbs_asc();
    a.last().map_or(0, |v| 64 * a.len() as u64 - u64::from(v.leading_zeros()))
}

fn pow5(d: u64, gpu: Device<'_>) -> Natural {
    use malachite_base::num::arithmetic::traits::Pow;
    if d <= 40_000 {
        return Natural::from(5u8).pow(d);
    }
    let half = pow5(d / 2, gpu);
    let square = gpu::multiply(gpu, &half, &half);
    if d % 2 == 0 { square } else { square * Natural::from(5u8) }
}

// Approximate 2^n / sqrt(f) from below. The exact integer remainder is
// checked before this result can be used. The factors 10005 and 200 cover both formulas.
fn inverse_root(f: &Natural, n: u64, gpu: Device<'_>) -> Result<Natural, String> {
    if n <= BASE_BITS {
        return Ok(((one() << (2 * n)) / f).sqrt_rem().0);
    }
    let m = n.div_ceil(2) + 16;
    let v = inverse_root(f, m, gpu)?;
    let square = gpu::multiply(gpu, &v, &v) * f;
    // Newton's update from below stays below the inverse square root.
    // Split off v*2^(n-m), so only the small residual multiplies v.
    let unit = one() << (2 * m);
    if square > unit {
        return Err("inverse square root iteration out of range".into());
    }
    let delta = unit - square;
    let adjustment = gpu::multiply(gpu, &v, &delta) >> (3 * m + 1 - n);
    Ok((v << (n - m)) + adjustment)
}

pub fn root(factor: u32, w: u64, gpu: Device<'_>) -> Result<(Natural, Natural), String> {
    let f = Natural::from(factor);
    // The omitted 2^w factor in 10^w is restored using exact shifts.
    let scale = pow5(w, gpu);
    let n = bits(&scale) + w + 64;
    let prepare = || inverse_root(&f, n, gpu);
    let radicand = || (gpu::multiply(gpu, &scale, &scale) * &f) << (2 * w);
    let estimate = || -> Result<Natural, String> {
        let v = prepare()?;
        Ok((gpu::multiply(gpu, &v, &scale) * &f) >> (n - w))
    };
    let (estimate, radicand) = if (1_000_000..=150_000_000).contains(&w) {
        rayon::join(estimate, radicand)
    } else {
        // Release the inverse and its product before forming the radicand.
        (estimate(), radicand())
    };
    let s = estimate?;
    drop(scale);
    let square = gpu::multiply(gpu, &s, &s);
    if square > radicand {
        return Err("square root estimate too high".into());
    }
    let r = radicand - square;
    correct_root(s, r)
}

fn correct_root(mut s: Natural, mut r: Natural) -> Result<(Natural, Natural), String> {
    let twice = &s << 1u64;
    if r > twice {
        r -= twice + one();
        s += one();
        if r > (&s << 1u64) {
            return Err("square root correction failed".into());
        }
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
    // Separate the exactly representable v*2^(n-m). The signed
    // correction is about half as wide as the unseparated update.
    let unit = one() << (n + m);
    let subtract = dv > unit;
    let delta = if subtract { dv - &unit } else { &unit - dv };
    if delta >= unit {
        return Err("reciprocal iteration out of range".into());
    }
    drop(unit);
    // A negative update must round both its shifts down, i.e. ceil the
    // magnitude twice. For positive a, ceil(a/2^b)=1+((a-1)>>b).
    let shift = |a: Natural, b: u64| {
        if subtract { ((a - one()) >> b) + one() } else { a >> b }
    };
    let correction = shift(delta, m - 8);
    let adjustment = shift(gpu::multiply(gpu, &v, &correction), m + 8);
    let base = v << (n - m);
    if subtract {
        if adjustment > base { return Err("reciprocal underflow".into()); }
        Ok(base - adjustment)
    } else {
        Ok(base + adjustment)
    }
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
    #[cfg(test)]
    fn split(&self, x: Natural, gpu: Device<'_>) -> Result<(Natural, Natural), String> {
        self.split_inner(x, gpu, &self.divisor, 0)
    }

    // For the decimal divisor 10^k, multiply only by 5^k and shift by k.
    fn split_inner(
        &self, x: Natural, gpu: Device<'_>, odd: &Natural, shift: u64,
    ) -> Result<(Natural, Natural), String> {
        let q = self.estimate(&x, gpu)?;
        Self::finish(x, q, &self.divisor, gpu, odd, shift)
    }

    fn estimate(&self, x: &Natural, gpu: Device<'_>) -> Result<Natural, String> {
        if x < &self.divisor {
            return Ok(Natural::from(0u8));
        }
        if bits(x) > self.b * 2 {
            return Err("fixed-point dividend out of range".into());
        }
        let top = x >> (self.b - 64);
        let full = gpu::multiply(gpu, &top, &self.inv);
        drop(top);
        // Borrow the product so only the retained high words are allocated.
        Ok(&full >> (self.b + 128))
    }

    fn finish(x: Natural, mut q: Natural, d: &Natural, gpu: Device<'_>,
              odd: &Natural, shift: u64) -> Result<(Natural, Natural), String> {
        let product = gpu::multiply(gpu, &q, odd) << shift;
        if product > x {
            return Err("quotient estimate too high".into());
        }
        let mut r = x - product;
        if &r >= d {
            r -= d;
            q += one();
        }
        if &r >= d {
            return Err("quotient correction failed".into());
        }
        Ok((q, r))
    }
}

pub fn can_divide(x: &Natural, d: &Natural) -> bool {
    let b = bits(d);
    b >= 64 && bits(x) <= 2 * b
}

pub fn divide(x: Natural, d: Natural, gpu: Device<'_>) -> Result<(Natural, Natural, Natural), String> {
    let div = Divider::new(d, gpu)?;
    let q = div.estimate(&x, gpu)?;
    // For a single quotient the reciprocal is dead before verification.
    // At 10B places this frees roughly four GiB before the product below.
    drop(div.inv);
    let (q, r) = Divider::finish(x, q, &div.divisor, gpu, &div.divisor, 0)?;
    Ok((q, r, div.divisor))
}

// Scaled remainder tree. See https://www.numberworld.org/y-cruncher/internals/radix-conversion.html
// The top integer split supplies a single reciprocal for both halves. After
// normalizing them we only multiply by powers of five and shift. Descendants
// share read-only powers and write disjoint parts of the final digit buffer.
struct Scale {
    five: Natural,
    precision: u64,
}

impl Scale {
    fn new(five: Natural, digits: usize) -> Self {
        let precision = bits(&five) + digits as u64 + 32;
        Self { five, precision }
    }
}

// At n digits, represent a block X by Y / 2^p = (X + e) / 10^n where
// 0 < e < 1. One ulp changes e by delta = 10^n/2^p in [2^-33,2^-32).
// Divider::inv approximates 2^(2p) / 10^n from below to within 2 units:
// the base case floors. At each Newton step the initial v differs from
// 2^(n+m)/D by at most 4 (truncating D changes this by at most 4).
// The new error is < 16*2^(n-2m) + 2^-7 + 1 < 2, including both floors.
// Thus a half-unit bias here leaves e within 2^-30 of 1/2.
fn normalize(x: Natural, div: &Divider, gpu: Device<'_>) -> Result<Natural, String> {
    if x >= div.divisor {
        return Err("decimal block overflow".into());
    }
    let centered = (x << 1u64) + one();
    Ok(gpu::multiply(gpu, &centered, &div.inv) >> (div.b + 33))
}

// One multiply extracts the low half. If n=2k, Y*5^k / 2^(p-k) is
// hi + (lo+e)/10^k. Truncating its fractional part to child precision
// costs the low child < 2^-32 of its margin. For the high child, that
// fraction is the new e. Round away from the nearer boundary by 128
// child ulps, leaving at least 127 * 2^-33 on either side. Even 44
// successive low branches (more than needed at 10T) preserve 0 < e < 1.
// This also covers arbitrarily long runs of zeros or nines.
fn halves(
    mut y: Natural,
    p: u64,
    half: &Scale,
    k: usize,
    gpu: Device<'_>,
) -> (Natural, Natural) {
    let shift = p - half.precision;
    let mut high = &y >> shift;
    // Any multiple of 2^(p-k) contributes a multiple of 2^half.precision
    // after the shift, so it cannot change this low half or its rounding bit.
    y.mod_power_of_2_assign(p - k as u64);
    let mut low = gpu::multiply(gpu, &y, &half.five) >> (shift - k as u64);
    low.mod_power_of_2_assign(half.precision);
    if bits(&low) == half.precision {
        high -= Natural::from(128u8);
    } else {
        high += Natural::from(128u8);
    }
    (high, low)
}

const PAIRS: [[u8; 2]; 100] = {
    let mut pairs = [[0; 2]; 100];
    let mut i = 0;
    while i < 100 {
        pairs[i] = [b'0' + (i / 10) as u8, b'0' + (i % 10) as u8];
        i += 1;
    }
    pairs
};

// Left-align the binary fraction, then shift out up to 19 decimal places
// per pass. The high carry is always less than the multiplier. No decimal
// string allocation, big-integer division or floating point is needed.
fn leaf(y: Natural, p: u64, out: &mut [u8]) -> Result<(), String> {
    let words = p.div_ceil(64);
    let mut limbs = (y << (words * 64 - p)).into_limbs_asc();
    if limbs.len() > words as usize {
        return Err("decimal fraction overflow".into());
    }
    limbs.resize(words as usize, 0);
    for chunk in out.chunks_mut(19) {
        let base = 10u64.pow(chunk.len() as u32) as u128;
        let mut carry = 0u128;
        for word in &mut limbs {
            let product = (*word as u128) * base + carry;
            *word = product as u64;
            carry = product >> 64;
        }
        let mut value = carry as u64;
        // Two decimal places per quotient. Each pair fits in the lookup table.
        let mut pairs = chunk.rchunks_exact_mut(2);
        for pair in pairs.by_ref() {
            pair.copy_from_slice(&PAIRS[(value % 100) as usize]);
            value /= 100;
        }
        if let Some(digit) = pairs.into_remainder().first_mut() {
            *digit = b'0' + value as u8;
        }
    }
    Ok(())
}

struct DecimalCount<'a> {
    leaf: usize,
    done: &'a AtomicU64,
    first: usize,
    end: usize,
}

impl DecimalCount<'_> {
    fn record(&self, pos: usize, len: usize) {
        // Sibling blocks can finish out of order. Exclude integer, padding
        // and guard positions from the running total.
        let n = (pos + len).min(self.end).saturating_sub(pos.max(self.first));
        self.done.fetch_add(n as u64, Ordering::Relaxed);
    }
}

// The scale tree is padded on the left to give equal-sized children.
// Keep that padding virtual so 10B-place jobs never have to move their
// entire output string. Discarded positions must still be exactly zero.
fn emit(
    y: Natural,
    out: &mut [u8],
    precision: u64,
    rest: &[Scale],
    count: &DecimalCount<'_>,
    pos: usize,
    gpu: Device<'_>,
) -> Result<(), String> {
    let Some((half, next)) = rest.split_last() else {
        let width = count.leaf;
        if out.len() < width {
            let mut full = [0u8; LEAF_DIGITS];
            leaf(y, precision, &mut full[..width])?;
            let skip = width - out.len();
            if full[..skip].iter().any(|&b| b != b'0') {
                return Err("nonzero decimal padding".into());
            }
            out.copy_from_slice(&full[skip..width]);
        } else {
            leaf(y, precision, out)?;
        }
        count.record(pos, out.len());
        return Ok(());
    };
    let k = count.leaf << next.len();
    let (q, r) = halves(y, precision, half, k, gpu);
    let visible = out.len().saturating_sub(k);
    let (hi, lo) = out.split_at_mut(visible);
    if k < PARALLEL_DIGITS {
        emit(q, hi, half.precision, next, count, pos, gpu)?;
        emit(r, lo, half.precision, next, count, pos + visible, gpu)
    } else {
        let (a, b) = rayon::join(
            || emit(q, hi, half.precision, next, count, pos, gpu),
            || emit(r, lo, half.precision, next, count, pos + visible, gpu),
        );
        a?;
        b
    }
}

pub fn decimal(
    x: Natural, width: usize, gpu: Device<'_>, done: &AtomicU64,
    guard: usize, places: usize,
) -> Result<String, String> {
    use malachite_base::num::arithmetic::traits::Pow;

    if width == 0 || guard > width || places > width - guard {
        return Err("invalid decimal width".into());
    }
    let leaves = width.div_ceil(LEAF_DIGITS).next_power_of_two();
    let leaf_width = width.div_ceil(leaves);
    let end = width - guard;
    let count = DecimalCount { leaf: leaf_width, done, first: end - places, end };
    let mut buf;
    if leaves == 1 {
        buf = vec![b'0'; width];
        let digits = x.to_string();
        let offset = width.checked_sub(digits.len()).ok_or("decimal block overflow")?;
        buf[offset..].copy_from_slice(digits.as_bytes());
        count.record(0, width);
    } else {
        let levels = leaves.ilog2() as usize;
        let mut tree = Vec::with_capacity(levels);
        let initial = Natural::from(5u8).pow(leaf_width as u64);
        tree.push(Scale::new(initial, leaf_width));
        for i in 1..levels {
            let prev = &tree[i - 1].five;
            let five = gpu::multiply(gpu, prev, prev);
            tree.push(Scale::new(five, leaf_width << i));
        }
        let k = leaf_width * (leaves / 2);
        let half = tree.pop().ok_or("missing decimal scale")?;
        let precision = half.precision;
        let divisor = &half.five << (k as u64);
        let div = if gpu.is_some_and(|card| card.supports_wide(width as u64)) ||
            crate::cpu::needs_wide(2 * precision - k as u64 + 1) {
            Divider::new(divisor, gpu)?
        } else {
            // Full-width Newton steps may exceed GPU capacity, while later
            // subproducts can still fit. Strip the exact power of two here.
            let b = precision - 32;
            let inv = crate::cpu::quotient(one() << (2 * precision - k as u64), &half.five);
            Divider { divisor, inv, b }
        };
        let (q, r) = div.split_inner(x, gpu, &half.five, k as u64)?;
        drop(half);
        let left = || normalize(q, &div, gpu);
        let right = || normalize(r, &div, gpu);
        let (q, r) = if width > 500_000_000 {
            (left()?, right()?)
        } else {
            let (q, r) = rayon::join(left, right);
            (q?, r?)
        };
        // Free the two largest powers and the reciprocal before allocating
        // the final output buffer or starting parallel conversion.
        drop(div);
        buf = vec![0u8; width];
        let (hi, lo) = buf.split_at_mut(width - k);
        let (a, b) = rayon::join(
            || emit(q, hi, precision, &tree, &count, 0, gpu),
            || emit(r, lo, precision, &tree, &count, width - k, gpu),
        );
        a?;
        b?;
    }
    if done.load(Ordering::Relaxed) != places as u64 {
        return Err("decimal block count mismatch".into());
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
            for f in [200u32, 10005] {
                let expected = (Natural::from(10u8).pow(2 * w) * Natural::from(f)).sqrt_rem();
                assert_eq!(root(f, w, None).unwrap(), expected);
            }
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
                assert_eq!(div.split(x.clone(), None).unwrap(), expected);
                let (q, r, divisor) = divide(x, d.clone(), None).unwrap();
                assert_eq!((q, r), expected);
                assert_eq!(divisor, d);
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

    #[test]
    fn scaled_remainders_at_carries_and_halfway_boundaries() {
        for width in [383usize, 384, 385, 768, 769, 12_289, 100_001, 196_609] {
            let mid = Natural::from(10u8).pow((width / 2) as u64);
            let half = &mid >> 1u64;
            let high = Natural::from(10u8).pow(width as u64);
            for x in [
                Natural::from(0u8),
                one(),
                &high - one(),
                &mid - one(),
                &mid + one(),
                &mid + &half - one(),
                &mid + &half,
                &mid + &half + one(),
            ] {
                let expected = x.to_string();
                let done = AtomicU64::new(0);
                let result = decimal(x, width, None, &done, 13, width - 14).unwrap();
                assert_eq!(result.len(), width);
                assert_eq!(done.load(Ordering::Relaxed), (width - 14) as u64);
                assert!(result.ends_with(&expected));
                assert!(result.as_bytes()[..width - expected.len()].iter().all(|&b| b == b'0'));
            }
            assert!(decimal(high, width, None, &AtomicU64::new(0), 0, width).is_err());
        }
    }

    #[test]
    fn scaled_tree_random_decimal_round_trip() {
        let mut seed = 17u64;
        let digits: String = (0..123_457)
            .map(|_| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                (b'0' + ((seed >> 32) % 10) as u8) as char
            })
            .collect();
        let x = digits.parse::<Natural>().unwrap();
        let done = AtomicU64::new(0);
        let result = decimal(x, digits.len(), None, &done, 16, digits.len() - 16).unwrap();
        assert_eq!(result, digits);
    }
}
