//! Validate ASCII decimal digits and evaluate both independent audit residues.
use crate::audit::Residues;

const INVALID: &str = "invalid character in decimal conversion";

pub(crate) fn decimal(bytes: &[u8]) -> Result<Residues, String> {
    #[cfg(target_arch = "x86_64")]
    if bytes.len() >= 32 && std::is_x86_feature_detected!("avx2") {
        // SAFETY: runtime detection checks the CPU and OS vector support.
        return unsafe { avx2(bytes) };
    }
    scalar(bytes, Residues::new(0))
}

// Also handles the final zero to 31 bytes after the vector loop.
fn scalar(bytes: &[u8], mut value: Residues) -> Result<Residues, String> {
    for block in bytes.chunks(18) {
        let mut part = 0u64;
        for &byte in block {
            if !byte.is_ascii_digit() {
                return Err(INVALID.into());
            }
            part = part * 10 + u64::from(byte - b'0');
        }
        value = value * Residues::new(10u64.pow(block.len() as u32)) + Residues::new(part);
    }
    Ok(value)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn avx2(bytes: &[u8]) -> Result<Residues, String> {
    use std::arch::x86_64::*;

    let (blocks, tail) = bytes.as_chunks::<32>();
    let radix = Residues::new(10u64.pow(16));
    let step = radix * radix;
    let mut high = Residues::new(0);
    let mut low = Residues::new(0);
    for block in blocks {
        // SAFETY: every block has 32 initialized bytes. No alignment is required.
        let raw = unsafe { _mm256_loadu_si256(block.as_ptr().cast()) };
        let digits = _mm256_sub_epi8(raw, _mm256_set1_epi8(b'0' as i8));
        // Wrapping subtraction maps every non-digit to an unsigned byte > 9.
        // Saturating subtraction leaves a set bit for each such byte.
        let invalid = _mm256_subs_epu8(digits, _mm256_set1_epi8(9));
        if _mm256_testz_si256(invalid, invalid) == 0 {
            return Err(INVALID.into());
        }
        // Multiply adjacent pairs by [10,1], then [100,1], then [10000,1].
        // The respective results are <= 99, 9999 and 99999999. Packing
        // duplicates the four groups within each independent 128-bit lane.
        let pairs = _mm256_maddubs_epi16(digits, _mm256_set1_epi16(0x010a));
        let fours = _mm256_madd_epi16(pairs, _mm256_set1_epi32(0x0001_0064));
        let packed = _mm256_packus_epi32(fours, fours);
        let eights = _mm256_madd_epi16(packed, _mm256_set1_epi32(0x0001_2710));
        let left = _mm256_extract_epi32::<0>(eights) as u64 * 100_000_000
            + _mm256_extract_epi32::<1>(eights) as u64;
        let right = _mm256_extract_epi32::<4>(eights) as u64 * 100_000_000
            + _mm256_extract_epi32::<5>(eights) as u64;
        // Accumulate the two 16-digit halves independently at radix 10^32.
        high = high * step + Residues::new(left);
        low = low * step + Residues::new(right);
    }
    scalar(tail, high * radix + low)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compare(bytes: &[u8]) {
        let expected = scalar(bytes, Residues::new(0));
        assert_eq!(decimal(bytes), expected);
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("avx2") {
            // SAFETY: exercise the vector entry directly, including short inputs.
            assert_eq!(unsafe { avx2(bytes) }, expected);
        }
    }

    #[test]
    fn unaligned_blocks_and_all_tail_lengths() {
        let mut seed = 8623u64;
        let digits: Vec<_> = (0..73_729).map(|_| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            b'0' + ((seed >> 32) % 10) as u8
        }).collect();
        for offset in 0..32 {
            for len in 0..=97 {
                compare(&digits[offset..offset + len]);
            }
        }
        for len in [31, 32, 33, 64, 95, 96, 97, 73_727, 73_728, 73_729] {
            compare(&digits[..len]);
            compare(&vec![b'9'; len]);
            compare(&vec![b'0'; len]);
        }
    }

    #[test]
    fn reject_every_non_digit_in_each_lane_and_tail() {
        let mut bytes = [b'7'; 97];
        for pos in 0..bytes.len() {
            for byte in 0..=u8::MAX {
                bytes[pos] = byte;
                assert_eq!(decimal(&bytes).is_ok(), byte.is_ascii_digit(), "{pos} {byte}");
                compare(&bytes);
            }
            bytes[pos] = b'7';
        }
    }
}
