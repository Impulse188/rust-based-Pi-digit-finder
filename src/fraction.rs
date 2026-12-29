// Full π outputs use a binary point all the way to the radix tree. This
// avoids constructing 10^w, dividing it back out and normalizing both halves.
// Powers of five are shared by a whole level, including the checked spine.

#[derive(Clone, Copy)]
pub(crate) struct Fraction {
    leaf: usize,
    levels: usize,
    pub(crate) precision: u64,
}

impl Fraction {
    pub(crate) fn new(width: u64) -> Self {
        let leaves = (width as usize).div_ceil(LEAF_DIGITS).next_power_of_two();
        let leaf = (width as usize).div_ceil(leaves);
        let padded = (leaf * leaves) as u64;
        let precision = ((3322 * padded).div_ceil(1000) + 64).next_multiple_of(64);
        Self { leaf, levels: leaves.ilog2() as usize, precision }
    }

    // The binary radicand is f followed by 2m zero words. Avoid constructing
    // that array. For these two nonsquare f, a near root has square
    // f*2^(2p) - r, with 0 < r < 2^(p+64). Check every high word, then
    // two's-complement just the low m+1 words, in place.
    pub(crate) fn sqrt(&self, factor: u32, gpu: Device<'_>) -> Result<(Natural, Natural), String> {
        let p = self.precision;
        let m = (p / 64) as usize;
        let f = Natural::from(factor);
        let inverse = inverse_root(&f, p + 64, gpu)?;
        let s = (inverse * f) >> 64u64;
        let mut sq = gpu::multiply(gpu, &s, &s).into_limbs_asc();
        if sq.len() != 2 * m + 1 || sq[2 * m] != u64::from(factor) - 1
            || sq[m + 1..2 * m].iter().any(|&v| v != u64::MAX)
        {
            return Err("binary square root outside correction range".into());
        }
        sq.truncate(m + 1);
        let mut carry = true;
        for v in &mut sq {
            let (word, overflow) = (!*v).overflowing_add(u64::from(carry));
            *v = word;
            carry = overflow;
        }
        if carry {
            return Err("invalid binary root remainder".into());
        }
        correct_root(s, Natural::from_owned_limbs_asc(sq))
    }

    pub(crate) fn digits(
        self, x: Natural, digest: Residues, gpu: Device<'_>, done: &AtomicU64, places: usize,
    ) -> Result<String, String> {
        let mut bytes = vec![0u8; 2 + (self.leaf << self.levels)];
        bytes[..2].copy_from_slice(b"3.");
        self.convert(x, digest, gpu, done, places, &mut bytes[2..], None)?;
        String::from_utf8(bytes).map_err(|e| e.to_string())
    }

    // Same computation and verification, but release each converted block
    // after checking. Never expose partial output as a completed digit file.
    pub(crate) fn measure(
        self, x: Natural, digest: Residues, gpu: Device<'_>, done: &AtomicU64,
        places: usize, guard: usize, prefix: &str,
    ) -> Result<bool, String> {
        let probe = Probe {
            places, prefix: &prefix.trim_end().as_bytes()[2..],
            result: std::sync::Mutex::new((
                Residues::new(3) * Residues::new(10).pow(places as u64), vec![0; guard]
            )),
        };
        self.convert(x, digest, gpu, done, places, &mut [], Some(&probe))?;
        let (fingerprint, tail) = probe.result.into_inner().map_err(|_| "lost benchmark sample")?;
        if !tail.iter().all(u8::is_ascii_digit) {
            return Err("missing benchmark guard digits".into());
        }
        if tail.iter().all(|&v| v == b'0') || tail.iter().all(|&v| v == b'9') {
            return Ok(false);
        }
        check_fingerprint(places as u64, fingerprint)?;
        Ok(true)
    }

    fn convert(
        self, mut x: Natural, digest: Residues, gpu: Device<'_>, done: &AtomicU64, places: usize,
        out: &mut [u8], probe: Option<&Probe<'_>>,
    ) -> Result<(), String> {
        let padded = self.leaf << self.levels;
        let p = self.precision;
        if places >= padded || (&x >> p) != Natural::from(3u8) {
            return Err("unexpected π binary integer part or precision".into());
        }
        x.mod_power_of_2_assign(p);
        let r = digest + -(Residues::new(3) * Residues::new(2).pow(p));
        let mut tree: Vec<Scale> = Vec::with_capacity(self.levels);
        for i in 0..self.levels {
            let five = match tree.last() {
                None => pow5(self.leaf as u64, gpu),
                Some(prev) => gpu::multiply(gpu, &prev.five, &prev.five),
            };
            tree.push(Scale::new(five, self.leaf << i));
        }
        let count = DecimalCount { leaf: self.leaf, done, first: 0, end: places };
        emit_fraction(x, r, out, p, &tree, &count, 0, gpu, probe)?;
        if done.load(Ordering::Relaxed) != places as u64 {
            return Err("binary decimal count mismatch".into());
        }
        Ok(())
    }
}

// floor(π × 10^digits) mod (2^61 - 1). Cross-engine reference values
// supplement the two per-run arithmetic audits. No validation file is read.
pub(crate) fn check_fingerprint(digits: u64, value: Residues) -> Result<(), String> {
    let expected = match digits {
        100_000 => 1_702_273_192_524_705_022,
        1_000_000 => 404_089_929_205_932_130,
        10_000_000 => 674_276_748_858_972_329,
        100_000_000 => 199_405_406_068_015_690,
        10_000_000_000 => 1_927_858_052_751_593_728,
        _ => return Ok(()),
    };
    if value.first() != expected {
        return Err("π decimal fingerprint mismatch".into());
    }
    Ok(())
}

struct Probe<'a> {
    places: usize,
    prefix: &'a [u8],
    result: std::sync::Mutex<(Residues, Vec<u8>)>,
}

impl Probe<'_> {
    fn record(&self, pos: usize, block: &[u8]) -> Result<Residues, String> {
        let end = pos + block.len();
        let n = self.prefix.len().saturating_sub(pos).min(block.len());
        if n != 0 && block[..n] != self.prefix[pos..pos + n] {
            return Err("MPFR reference mismatch".into());
        }
        let value = audit::decimal_value(block)?;
        let keep = self.places.saturating_sub(pos).min(block.len());
        let part = if keep == block.len() { value } else { audit::decimal_value(&block[..keep])? };
        let weight = Residues::new(10).pow(self.places.saturating_sub(end) as u64);
        let mut result = self.result.lock().map_err(|_| "lost benchmark sample")?;
        result.0 = result.0 + part * weight;
        let a = self.places.max(pos);
        let b = (self.places + result.1.len()).min(end);
        if a < b {
            result.1[a - self.places..b - self.places].copy_from_slice(&block[a - pos..b - pos]);
        }
        Ok(value)
    }

    fn block(
        &self, y: Natural, p: u64, rest: &[Scale], count: &DecimalCount<'_>, pos: usize, gpu: Device<'_>,
    ) -> Result<Residues, String> {
        let size = count.leaf << rest.len();
        if size <= 524_288 {
            let mut buf = vec![0u8; size];
            emit(y, &mut buf, p, rest, count, pos, gpu)?;
            return self.record(pos, &buf);
        }
        let (half, next) = rest.split_last().ok_or("missing scale")?;
        let k = size / 2;
        let (h, l) = halves(y, p, half, k, gpu);
        let (a, b) = rayon::join(
            || self.block(h, half.precision, next, count, pos, gpu),
            || self.block(l, half.precision, next, count, pos + k, gpu),
        );
        Ok(a? * Residues::new(10).pow(k as u64) + b?)
    }
}

// At each split, H*2^(p-k) + R = y*5^k. The high child is centered
// using R's leading bit and converted with the ordinary scaled tree. The
// low child keeps floor(R / 2^discard). Recover H independently modulo
// both primes from y, R and k, including all bits discarded from R.
fn emit_fraction(
    mut y: Natural, residue: Residues, out: &mut [u8], p: u64, rest: &[Scale],
    count: &DecimalCount<'_>, pos: usize, gpu: Device<'_>, probe: Option<&Probe<'_>>,
) -> Result<(), String> {
    let Some((half, next)) = rest.split_last() else {
        let mut temp = [0u8; LEAF_DIGITS];
        let out = if probe.is_some() { &mut temp[..count.leaf] } else { out };
        let n = out.len() as u64;
        if Residues::big(&y) != residue {
            return Err("binary fraction residue mismatch".into());
        }
        let expected = (&y * pow5(n, None)) >> (p - n);
        leaf(y, p, out)?;
        audit::decimal(out, Residues::big(&expected))?;
        if let Some(probe) = probe { probe.record(pos, out)?; }
        count.record(pos, out.len());
        return Ok(());
    };
    let k = count.leaf << next.len();
    let c = half.precision;
    let discard = p - k as u64 - c;
    let mut high = &y >> (p - c);
    y.mod_power_of_2_assign(p - k as u64);
    let prod = gpu::multiply(gpu, &y, &half.five);
    drop(y);
    let low = || {
        // Copy only the relevant window. A shifted whole product can
        // retain several times the child's live data until it is consumed.
        let words = prod.as_limbs_asc();
        let a = (discard / 64) as usize;
        let b = (discard + c).div_ceil(64) as usize;
        let mut z = Natural::from_limbs_asc(&words[a.min(words.len())..b.min(words.len())]);
        z >>= discard % 64;
        z.mod_power_of_2_assign(c);
        let check = Residues::big(&z);
        (z, check)
    };
    let ((low, low_check), lost) = rayon::join(low, || Residues::below(&prod, discard));
    drop(prod);
    let rem = low_check * Residues::new(2).pow(discard) + lost;
    let top = (residue * Residues::new(5).pow(k as u64) + -rem).unshift(p - k as u64);
    if bits(&low) == c {
        high -= Natural::from(128u8);
    } else {
        high += Natural::from(128u8);
    }
    let (left, right) = out.split_at_mut(if probe.is_some() { 0 } else { k });
    let (a, b) = rayon::join(
        || {
            if let Some(probe) = probe {
                if probe.block(high, c, next, count, pos, gpu)? != top {
                    return Err("benchmark decimal conversion failed the modular check".into());
                }
                Ok(())
            } else {
                emit(high, left, c, next, count, pos, gpu)?;
                audit::decimal(left, top)
            }
        },
        || emit_fraction(low, low_check, right, c, next, count, pos + k, gpu, probe),
    );
    a?;
    b
}

#[cfg(test)]
mod fractional_tests {
    use super::*;
    use malachite_base::num::arithmetic::traits::{Pow, SqrtRem};

    #[test]
    fn root_binary_matches_exact_square_root_and_remainders() {
        for width in [1, 383, 384, 385, 39_461, 99_999, 130_001] {
            let layout = Fraction::new(width);
            for f in [200u32, 10_005] {
                let expected = (Natural::from(f) << (2 * layout.precision)).sqrt_rem();
                assert_eq!(layout.sqrt(f, None).unwrap(), expected);
            }
        }
    }

    #[test]
    fn direct_fraction_conversion_and_corrupt_residue() {
        for w in [255, 383, 384, 385, 769, 1024, 12_345, 101_009] {
            let layout = Fraction::new(w);
            let p = layout.precision;
            let one_unit = one() << p;
            let three = Natural::from(3u8) << p;
            for y in [three.clone(), &three + one(), &three + &one_unit - one(),
                      &three + (&one_unit >> 1u64) - one(), &three + &one_unit / Natural::from(7u8)] {
                let check = Residues::big(&y);
                let count = AtomicU64::new(0);
                let raw = layout.digits(y.clone(), check, None, &count, w as usize - 15).unwrap();
                let expected = (&y * Natural::from(10u8).pow(w)) >> p;
                let got = (&raw[2..w as usize + 2]).parse::<Natural>().unwrap()
                    + Natural::from(3u8) * Natural::from(10u8).pow(w);
                assert!(got == expected || got + one() == expected);
                assert_eq!(count.load(Ordering::Relaxed), w - 15);
            }
            let bad = Residues::big(&three) + Residues::new(1);
            assert!(layout.digits(three, bad, None, &AtomicU64::new(0), 100).is_err());
        }
    }
}
