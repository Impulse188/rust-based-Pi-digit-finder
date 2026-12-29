//! Recompute with small machine integers. Neither modular pass uses binary
//! splitting, big-integer arithmetic or the big-integer decimal converter.
use crate::engine::{Formula, Triple};
use malachite_nz::natural::Natural;
use rayon::prelude::*;
use std::ops::{Add, Mul, Neg};

// Both primes exceed all individual factorial factors through 10T places.
// Smaller primes can divide both products at high indices, blinding the audit.
const M: u64 = (1 << 61) - 1;
const N: u64 = (1 << 61) - 31;
const LIMB_BLOCK: usize = 16_384;
const DECIMAL_BLOCK: usize = 18 * 4096;
const SERIES_BLOCK: u64 = 8192;

#[inline]
fn normalize(x: u64, prime: u64) -> u64 {
    if x >= prime {
        x - prime
    } else {
        x
    }
}

// For p = 2^61 - c, fold the high bits using 2^61 = c (mod p).
// For x < 2^122 and c <= 31 the first fold is < 32 * 2^61.
// The second is at most 2^61 - 1 + 31^2, so one subtraction suffices.
#[inline]
fn reduce(x: u128, prime: u64) -> u64 {
    let c = (1 << 61) - prime;
    let folded = (x & M as u128) + (x >> 61) * c as u128;
    normalize((folded as u64 & M) + (folded >> 61) as u64 * c, prime)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Residues(u64, u64);

impl Residues {
    pub(crate) fn new(v: u64) -> Self {
        Self(v % M, v % N)
    }

    pub(crate) fn first(self) -> u64 { self.0 }

    pub fn big(x: &Natural) -> Self {
        Self::words(x.as_limbs_asc())
    }

    pub(crate) fn words(words: &[u64]) -> Self {
        if words.len() <= LIMB_BLOCK {
            return Self::word_block(words);
        }
        // Little endian. Weight each block by its position before summing,
        // so the order in which workers finish is irrelevant.
        let step = Self::new(2).pow(64 * LIMB_BLOCK as u64);
        words
            .par_chunks(LIMB_BLOCK)
            .enumerate()
            .map(|(i, block)| Self::word_block(block) * step.pow(i as u64))
            .reduce(|| Self::new(0), |a, b| a + b)
    }

    // Read low bits in place. Truncating a product may discard gigabytes.
    pub(crate) fn below(x: &Natural, count: u64) -> Self {
        let words = x.as_limbs_asc();
        let n = (count / 64) as usize;
        if n >= words.len() { return Self::words(words); }
        let mask = (1u64 << (count % 64)) - 1;
        Self::words(&words[..n]) + Self::new(words[n] & mask) * Self::new(2).pow(n as u64 * 64)
    }

    pub(crate) fn unshift(self, count: u64) -> Self {
        self * Self(M.div_ceil(2), N.div_ceil(2)).pow(count)
    }

    fn word_block(words: &[u64]) -> Self {
        // 2^64 is 8 modulo M and 248 modulo N. Accumulate seven limbs
        // before reducing. Even with radix 248, the running value is below
        // 2^61 * 248^7 + 2^64 * (248^7 - 1) / 247 < 2^118.
        const POWERS: [u64; 7] = [
            1, 248, 248u64.pow(2), 248u64.pow(3), 248u64.pow(4),
            248u64.pow(5), 248u64.pow(6),
        ];
        let (blocks, high) = words.as_chunks::<7>();
        let mut r = Self::new(0);
        for &v in high.iter().rev() {
            r = Self(
                reduce(r.0 as u128 * 8 + v as u128, M),
                reduce(r.1 as u128 * 248 + v as u128, N),
            );
        }
        for block in blocks.iter().rev() {
            let mut a = (r.0 as u128) << 21;
            let mut b = r.1 as u128 * 248u128.pow(7);
            for (i, &v) in block.iter().enumerate() {
                a += (v as u128) << (3 * i);
                b += v as u128 * POWERS[i] as u128;
            }
            r = Self(reduce(a, M), reduce(b, N));
        }
        r
    }

    pub(crate) fn pow(mut self, mut exp: u64) -> Self {
        let mut result = Self::new(1);
        while exp > 0 {
            if exp & 1 == 1 {
                result = result * self;
            }
            self = self * self;
            exp >>= 1;
        }
        result
    }
}

impl Add for Residues {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self(normalize(self.0 + rhs.0, M), normalize(self.1 + rhs.1, N))
    }
}

impl Mul for Residues {
    type Output = Self;
    fn mul(self, rhs: Self) -> Self {
        Self(
            reduce(self.0 as u128 * rhs.0 as u128, M),
            reduce(self.1 as u128 * rhs.1 as u128, N),
        )
    }
}

impl Neg for Residues {
    type Output = Self;
    fn neg(self) -> Self {
        Self(normalize(M - self.0, M), normalize(N - self.1, N))
    }
}

type R = Residues;

pub(crate) struct SumCheck {
    pub(crate) q: R,
    pub(crate) t: R,
}

// A cubic is determined by four samples. Its third forward difference
// is constant, so subsequent coefficients need only three additions.
struct Cubic {
    value: R,
    first: R,
    second: R,
    third: R,
}

impl Cubic {
    fn new([a, b, c, d]: [R; 4]) -> Self {
        let first = b + -a;
        let next = c + -b;
        let second = next + -first;
        let third = (d + -c) + -next + -second;
        Self { value: a, first, second, third }
    }

    fn take(&mut self) -> R {
        let v = self.value;
        self.value = v + self.first;
        self.first = self.first + self.second;
        self.second = self.second + self.third;
        v
    }
}

// Evaluate a signed recurrence from left to right. Constants come directly
// from the factorial ratios, independently of the engine's leaves. Even the
// last three extra samples fit the same machine bounds through 10T places.
fn recurrence(f: Formula, lo: u64, hi: u64) -> (R, R, R) {
    let (a, b, c, step): (u64, u64, u64, u64) = match f {
        Formula::Chudnovsky => (13_591_409, 545_140_134, 640_320u64.pow(3) / 24, 6),
        Formula::Ramanujan => (1103, 26_390, 396u64.pow(4) / 8, 4),
    };
    let first = lo.max(1);
    let indices = [first, first + 1, first + 2, first + 3];
    let mut numer = Cubic::new(indices.map(|k| {
        R::new(step * (k - 1) + 1) * R::new(2 * k - 1) * R::new(step * k - 1)
    }));
    let mut denom = Cubic::new(indices.map(|k| {
        let i = R::new(k);
        R::new(c) * i * i * i
    }));
    let mut linear = R::new(a) + R::new(b) * R::new(first);
    let (mut p, mut q) = (R::new(1), R::new(1));
    let mut t = R::new(if lo == 0 { a } else { 0 });
    for k in first..hi {
        let qk = denom.take();
        p = p * numer.take();
        q = q * qk;
        let term = p * linear;
        linear = linear + R::new(b);
        let negative = f == Formula::Chudnovsky && k % 2 != 0;
        t = t * qk + if negative { -term } else { term };
    }
    (p, q, t)
}

fn expected_series(f: Formula, n: u64) -> (R, R, R) {
    if n <= SERIES_BLOCK || rayon::current_num_threads() == 1 {
        return recurrence(f, 0, n);
    }
    // Preserve the order and global signs of the terms. Only one small
    // summary per block is retained, at most four per worker.
    let span = n.div_ceil(4 * rayon::current_num_threads() as u64).max(SERIES_BLOCK);
    let blocks: Vec<_> = (0..n.div_ceil(span) as usize)
        .into_par_iter()
        .map(|i| {
            let lo = i as u64 * span;
            recurrence(f, lo, (lo + span).min(n))
        })
        .collect();
    let (mut p, mut q, mut t) = blocks[0];
    for &(dp, dq, dt) in &blocks[1..] {
        t = t * dq + p * dt;
        p = p * dp;
        q = q * dq;
    }
    (p, q, t)
}

pub(crate) fn series(f: Formula, n: u64, got: &Triple) -> Result<SumCheck, String> {
    scaled_series(f, n, got, R::new(1))
}

// If the engine cancelled a common factor, reconstruct each original
// residue before comparing. Retain residues of the actual inputs to division.
pub(crate) fn scaled_series(
    f: Formula,
    n: u64,
    got: &Triple,
    factor: R,
) -> Result<SumCheck, String> {
    scaled_terminal(f, n, got, factor, R::big(&got.p))
}

// The terminal spine can keep the multiplier modulo both audit primes.
// The exact quotient only needs Q and T. Validate all three independently.
pub(crate) fn scaled_terminal(
    f: Formula, n: u64, got: &Triple, factor: R, p: R,
) -> Result<SumCheck, String> {
    if n == 0 || factor.0 == 0 || factor.1 == 0 {
        return Err("invalid series length or cancellation factor".into());
    }
    let read = || (p, R::big(&got.q), R::big(&got.t));
    let (expected, (p, q, t)) = if n <= SERIES_BLOCK {
        (expected_series(f, n), read())
    } else {
        rayon::join(|| expected_series(f, n), read)
    };
    if expected != (p * factor, q * factor, t * factor) {
        return Err("series failed the modular check".into());
    }
    Ok(SumCheck { q, t })
}

// After discarding low words for the final ratio, independently verify
// that each original integer is exactly high * 2^bits + low.
impl SumCheck {
    pub fn shorten(&mut self, q: &mut Natural, t: &mut Natural, w: u64) -> Result<(), String> {
        let keep = (w * 3322).div_ceil(64000) as usize + 2;
        let drop_words = q.as_limbs_asc().len().saturating_sub(keep);
        if drop_words == 0 {
            return Ok(());
        }
        let base = R::new(2).pow(64 * drop_words as u64);
        let trim = |v: &mut Natural, expected: &mut R| -> Result<(), String> {
            if v.as_limbs_asc().len() <= drop_words {
                return Err("short denominator".into());
            }
            let (low, high) = v.as_limbs_asc().split_at(drop_words);
            let rest = R::words(low);
            let top = Natural::from_limbs_asc(high);
            let check = R::big(&top);
            if check * base + rest != *expected {
                return Err("precision reduction failed".into());
            }
            *v = top;
            *expected = check;
            Ok(())
        };
        trim(q, &mut self.q)?;
        trim(t, &mut self.t)
    }
}

// Compare from the most significant limb, including the carry from the
// adjacent lower limb. Avoid allocating a second copy of the whole root.
fn exceeds_twice(rem: &Natural, s: &Natural) -> bool {
    let a = rem.as_limbs_asc();
    let b = s.as_limbs_asc();
    let len = b.len() + (b.last().copied().unwrap_or(0) >> 63) as usize;
    if a.len() != len {
        return a.len() > len;
    }
    for i in (0..len).rev() {
        let carry = if i == 0 { 0 } else { b[i - 1] >> 63 };
        let limb = (b.get(i).copied().unwrap_or(0) << 1) | carry;
        if a[i] != limb {
            return a[i] > limb;
        }
    }
    false
}

pub(crate) fn root(f: Formula, w: u64, s: &Natural, rem: &Natural) -> Result<R, String> {
    let factor = match f {
        Formula::Chudnovsky => 10_005,
        Formula::Ramanujan => 200,
    };
    let expected = R::new(factor) * R::new(100).pow(w);
    root_identity(s, rem, expected)
}

pub(crate) fn binary_root(f: Formula, p: u64, s: &Natural, rem: &Natural) -> Result<R, String> {
    let factor = match f { Formula::Chudnovsky => 10_005, Formula::Ramanujan => 200 };
    root_identity(s, rem, R::new(factor) * R::new(2).pow(2 * p))
}

fn root_identity(s: &Natural, rem: &Natural, expected: R) -> Result<R, String> {
    let v = R::big(s);
    if exceeds_twice(rem, s) || v * v + R::big(rem) != expected {
        return Err("square root failed the remainder check".into());
    }
    Ok(v)
}

pub(crate) fn division(
    f: Formula,
    sum: SumCheck,
    s: R,
    divisor: &Natural,
    y: &Natural,
    rem: &Natural,
) -> Result<R, String> {
    let (a, b) = match f {
        Formula::Chudnovsky => (426_880, 1),
        Formula::Ramanujan => (9801, 40),
    };
    let v = R::big(y);
    let rhs = v * R::new(b) * sum.t + R::big(rem);
    if rem >= divisor || rhs != R::new(a) * s * sum.q {
        return Err("division failed the remainder check".into());
    }
    Ok(v)
}

fn decimal_block(bytes: &[u8]) -> Result<R, String> {
    crate::digit_scan::decimal(bytes)
}

pub(crate) fn decimal_value(bytes: &[u8]) -> Result<R, String> {
    if bytes.len() <= DECIMAL_BLOCK {
        decimal_block(bytes)
    } else {
        // Most significant digit first. A short final block changes the
        // positional weight of every block before it.
        bytes
            .par_chunks(DECIMAL_BLOCK)
            .enumerate()
            .map(|(i, block)| {
                let right = bytes.len() - i * DECIMAL_BLOCK - block.len();
                decimal_block(block).map(|v| v * R::new(10).pow(right as u64))
            })
            .try_reduce(|| R::new(0), |a, b| Ok(a + b))
    }
}

pub(crate) fn decimal(bytes: &[u8], expected: R) -> Result<(), String> {
    if decimal_value(bytes)? != expected {
        return Err("decimal conversion failed the modular check".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use malachite_base::num::arithmetic::traits::{DivMod, SqrtRem};

    #[test]
    fn word_groups_match_direct_wide_remainders() {
        let mut seed = 7u64;
        let words: Vec<_> = (0..2 * LIMB_BLOCK + 17)
            .map(|i| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                if i < 64 { u64::MAX } else { seed }
            })
            .collect();
        for n in (0..=64).chain([LIMB_BLOCK - 1, LIMB_BLOCK, LIMB_BLOCK + 1, words.len()]) {
            let direct = |prime: u64| {
                words[..n].iter().rev().fold(0u128, |a, &x| {
                    ((a << 64) | x as u128) % prime as u128
                }) as u64
            };
            assert_eq!(R::words(&words[..n]), Residues(direct(M), direct(N)));
        }
    }

    #[test]
    fn parallel_decimal_includes_short_tail_and_rejects_internal_faults() {
        let mut digits: Vec<u8> = (0..2 * DECIMAL_BLOCK + 7)
            .map(|i| b'0' + (i % 10) as u8)
            .collect();
        let expected = digits.iter().fold(R::new(0), |v, &b| {
            v * R::new(10) + R::new((b - b'0') as u64)
        });
        decimal(&digits, expected).unwrap();
        digits[DECIMAL_BLOCK] ^= 1;
        assert!(decimal(&digits, expected).is_err());
        digits[DECIMAL_BLOCK] = b'x';
        assert!(decimal(&digits, expected).is_err());
    }

    #[test]
    fn compare_doubled_root_across_word_carries() {
        for bits in [0u64, 1, 62, 63, 64, 126, 127, 128, 191] {
            let one = Natural::from(1u64);
            let x = &one << bits;
            for s in [&x - &one, x.clone(), &x + &one] {
                let twice = &s << 1u64;
                assert!(!exceeds_twice(&twice, &s));
                assert!(exceeds_twice(&(&twice + &one), &s));
                if twice >= one {
                    assert!(!exceeds_twice(&(&twice - &one), &s));
                }
            }
        }
    }

    #[test]
    fn verify_reduced_triple_against_unreduced_series() {
        // Three Chudnovsky terms, divided exactly by five. The last
        // positive term has p(2) = 231 and q(2) = 8c.
        let (a, b, c) = (13_591_409u64, 545_140_134u64, 10_939_058_860_032_000u64);
        let reduced = Triple {
            p: Natural::from(231u64),
            q: Natural::from(c / 5) * Natural::from(8 * c),
            t: (Natural::from(c / 5) * Natural::from(a) - Natural::from(a + b))
                * Natural::from(8 * c) + Natural::from(231 * (a + 2 * b)),
        };
        let f = Formula::Chudnovsky;
        let check = scaled_series(f, 3, &reduced, R::new(5)).unwrap();
        assert_eq!((check.q, check.t), (R::big(&reduced.q), R::big(&reduced.t)));
        for factor in [0, 1, 4, 6, M, N] {
            assert!(scaled_series(f, 3, &reduced, R::new(factor)).is_err());
        }
    }

    #[test]
    fn parallel_and_high_offset_recurrences_match_direct_terms() {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(2).build().unwrap();
        for f in [Formula::Chudnovsky, Formula::Ramanujan] {
            let (a, b, c, step): (u64, u64, u64, u64) = match f {
                Formula::Chudnovsky => (13_591_409, 545_140_134, 10_939_058_860_032_000, 6),
                Formula::Ramanujan => (1103, 26_390, 3_073_907_232, 4),
            };
            for lo in [0, 1_428_571_409_003u64] {
                // Force an odd block width with two workers, so half of
                // the Chudnovsky blocks begin with a negative term.
                let end = lo + 8 * SERIES_BLOCK + 7;
                let (mut p, mut q) = (R::new(1), R::new(1));
                let mut t = R::new(if lo == 0 { a } else { 0 });
                for k in lo.max(1)..end {
                    let i = R::new(k);
                    let pk = R::new(step * (k - 1) + 1) * R::new(2 * k - 1) * R::new(step * k - 1);
                    let qk = R::new(c) * i * i * i;
                    p = p * pk;
                    q = q * qk;
                    let u = p * (R::new(a) + R::new(b) * i);
                    t = t * qk + if f == Formula::Chudnovsky && k % 2 == 1 { -u } else { u };
                }
                assert_eq!(recurrence(f, lo, end), (p, q, t));
                if lo == 0 {
                    assert_eq!(pool.install(|| expected_series(f, end)), (p, q, t));
                }
            }
        }
    }

    #[test]
    fn folded_products_match_wide_remainders() {
        let mut seed = 17u64;
        for prime in [M, N] {
            for x in [0, 1, prime - 1, prime, prime + 1, u64::MAX] {
                for y in [0, 1, prime - 1, prime, prime + 1, u64::MAX] {
                    let v = (x % prime) as u128 * (y % prime) as u128;
                    assert_eq!(reduce(v, prime), (v % prime as u128) as u64);
                }
            }
            for _ in 0..10_000 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let v = (seed & M) as u128 * (seed.rotate_left(23) & M) as u128;
                assert_eq!(reduce(v, prime), (v % prime as u128) as u64);
            }
        }
    }

    #[test]
    fn partial_limb_residues_and_inverse_shifts() {
        let x = Natural::from_owned_limbs_asc(vec![u64::MAX, 123, 0, 0xdeadcafe]);
        for n in 0..321u64 {
            let hi = &x >> n;
            let lo = &x - (&hi << n);
            assert_eq!(R::below(&x, n), R::big(&lo));
            assert_eq!((R::big(&x) + -R::below(&x, n)).unshift(n), R::big(&hi));
        }
    }

    #[test]
    fn reject_injected_faults() {
        for f in [Formula::Chudnovsky, Formula::Ramanujan] {
            let (a, factor, multiplier, denominator): (u64, u64, u64, u64) = match f {
                Formula::Chudnovsky => (13_591_409, 10_005, 426_880, 1),
                Formula::Ramanujan => (1103, 200, 9801, 40),
            };
            let z = |v: u64| Natural::from(v);
            let good = || Triple {
                p: z(1u64),
                q: z(1),
                t: z(a),
            };
            let sum = || series(f, 1, &good()).unwrap();
            for i in 0..3 {
                let mut bad = good();
                match i {
                    0 => bad.p += z(1),
                    1 => bad.q += z(1),
                    _ => bad.t += z(1),
                }
                assert!(series(f, 1, &bad).is_err());
            }
            let (s, r) = z(factor * 100_000_000).sqrt_rem();
            let sr = root(f, 4, &s, &r).unwrap();
            assert!(root(f, 4, &(&s + z(1)), &r).is_err());
            assert!(root(f, 4, &s, &(r + z(1))).is_err());

            let den = z(a * denominator);
            let (y, rem) = (z(multiplier) * s).div_mod(&den);
            let digest = division(f, sum(), sr, &den, &y, &rem).unwrap();
            assert!(division(f, sum(), sr, &den, &(&y + z(1)), &rem).is_err());
            assert!(division(f, sum(), sr, &den, &y, &(rem + z(1))).is_err());
            decimal(y.to_string().as_bytes(), digest).unwrap();
            assert!(decimal((y + z(1)).to_string().as_bytes(), digest).is_err());
        }
    }
}
