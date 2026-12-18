//! Recompute with small machine integers. Neither modular pass uses binary
//! splitting, big-integer arithmetic or the big-integer decimal converter.
use crate::engine::{Formula, Triple};
use malachite_nz::{natural::Natural, platform::Limb};
use std::ops::{Add, Mul, Neg};

// Both primes exceed all individual factorial factors through 10T places.
// Smaller primes can divide both products at high indices, blinding the audit.
const M: u64 = (1 << 61) - 1;
const N: u64 = (1 << 61) - 31;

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

    pub fn big(x: &Natural) -> Self {
        let radix = 1u128 << Limb::BITS;
        let base = Self((radix % M as u128) as u64, (radix % N as u128) as u64);
        x.limbs().rev().fold(Self::new(0), |acc, limb| {
            acc * base + Self::new(limb as u64)
        })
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
        Self((M - self.0) % M, (N - self.1) % N)
    }
}

type R = Residues;

pub(crate) struct SumCheck {
    q: R,
    t: R,
}

// Evaluate the recurrence from left to right. Constants here come directly
// from the factorial ratios, independently of the leaf implementation.
pub(crate) fn series(f: Formula, n: u64, got: &Triple) -> Result<SumCheck, String> {
    let (a, b, c, step): (u64, u64, u64, u64) = match f {
        Formula::Chudnovsky => (13_591_409, 545_140_134, 640_320u64.pow(3) / 24, 6),
        Formula::Ramanujan => (1103, 26_390, 396u64.pow(4) / 8, 4),
    };
    let (mut p, mut q, mut t) = (R::new(1), R::new(1), R::new(a));
    for k in 1..n {
        let i = R::new(k);
        let pk = R::new(step * (k - 1) + 1) * R::new(2 * k - 1) * R::new(step * k - 1);
        let qk = R::new(c) * i * i * i;
        p = p * pk;
        q = q * qk;
        let term = p * (R::new(a) + R::new(b) * i);
        let negative = f == Formula::Chudnovsky && k % 2 != 0;
        t = t * qk + if negative { -term } else { term };
    }
    if p != R::big(&got.p) || q != R::big(&got.q) || t != R::big(&got.t) {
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
            let radix = R::new(2).pow(64);
            let rest = low
                .iter()
                .rev()
                .fold(R::new(0), |a, &b| a * radix + R::new(b));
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

pub(crate) fn root(f: Formula, w: u64, s: &Natural, rem: &Natural) -> Result<R, String> {
    let factor = match f {
        Formula::Chudnovsky => 10_005,
        Formula::Ramanujan => 200,
    };
    let expected = R::new(factor) * R::new(100).pow(w);
    let v = R::big(s);
    if rem > &(s << 1u64) || v * v + R::big(rem) != expected {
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

pub(crate) fn decimal(bytes: &[u8], expected: R) -> Result<(), String> {
    let mut value = R::new(0);
    for block in bytes.chunks(18) {
        let mut part = 0u64;
        for &byte in block {
            if !byte.is_ascii_digit() {
                return Err("invalid character in decimal conversion".into());
            }
            part = part * 10 + u64::from(byte - b'0');
        }
        value = value * R::new(10u64.pow(block.len() as u32)) + R::new(part);
    }
    if value != expected {
        return Err("decimal conversion failed the modular check".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use malachite_base::num::arithmetic::traits::{DivMod, SqrtRem};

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
