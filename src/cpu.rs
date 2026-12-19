//! Optional x64 GMP dispatch. Rust retains ownership of every operand/result.
//! We use only synchronous, non-overlapping mpn calls with 64-bit limbs.
//! All native calculations still go through the independent arithmetic audit.
use libloading::Library;
use malachite_base::num::arithmetic::traits::{DivExactAssign, DivMod};
use malachite_nz::natural::Natural;
use std::ffi::c_long;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::OnceLock;

type Mul = unsafe extern "C" fn(*mut u64, *const u64, c_long, *const u64, c_long) -> u64;
type Sqr = unsafe extern "C" fn(*mut u64, *const u64, c_long);
type Div = unsafe extern "C" fn(*mut u64, *mut u64, c_long, *const u64, c_long, *const u64, c_long);

struct Api {
    multiply: Mul,
    square: Sqr,
    divide: Div,
    _library: Library,
}

static API: OnceLock<Option<Api>> = OnceLock::new();

fn load() -> Option<Api> {
    if !cfg!(target_arch = "x86_64") || std::env::var_os("PIFORGE_PORTABLE").is_some() {
        return None;
    }
    // SAFETY: On Windows only load the adjacent replaceable GMP DLL,
    // with its system dependencies resolved from System32, never the
    // caller's working directory. Linux uses the system dynamic loader.
    let library: Library = {
        #[cfg(windows)]
        {
            let path = std::env::current_exe().ok()?.with_file_name("libgmp-10.dll");
            unsafe { libloading::os::windows::Library::load_with_flags(path, 0x0800) }.ok()?.into()
        }
        #[cfg(target_os = "linux")]
        { unsafe { Library::new("libgmp.so.10") }.ok()? }
        #[cfg(not(any(windows, target_os = "linux")))]
        { return None }
    };
    // SAFETY: GMP ABI 10 has signed C long mp_size_t on the supported
    // x86_64 targets. The original library handle outlives every function.
    unsafe {
        let bits = *library.get::<*const i32>(b"__gmp_bits_per_limb\0").ok()?;
        if bits.is_null() || *bits != 64 {
            return None;
        }
        Some(Api {
            multiply: *library.get::<Mul>(b"__gmpn_mul\0").ok()?,
            square: *library.get::<Sqr>(b"__gmpn_sqr\0").ok()?,
            divide: *library.get::<Div>(b"__gmpn_tdiv_qr\0").ok()?,
            _library: library,
        })
    }
}

#[inline]
fn api() -> Option<&'static Api> {
    API.get_or_init(load).as_ref()
}

pub fn active() -> bool {
    api().is_some()
}

// GMP 6 uses mp_size_t for FFT lengths, including *bit* counts computed
// from a padded result in mul_fft.c. On Win64 it is a signed 32-bit long.
// Bound the sum of both input lengths and leave room for transform padding.
// Also bound native scratch outside the Rust allocation / SSD policy.
const MAX_NATIVE: usize = if c_long::BITS == 32 { 1 << 24 } else { 1 << 27 };
const MAX_GROUP: usize = 1 << 27;
const PARALLEL: usize = 1 << 20;

// Limit concurrent extra scratch. Never wait for a slot from a Rayon task.
// Even a mandatory split can always proceed using serial child products.
static EXTRA: AtomicUsize = AtomicUsize::new(0);
struct Permit(usize);

impl Permit {
    fn try_get(size: usize) -> Option<Self> {
        if size < PARALLEL || rayon::current_num_threads() < 8 {
            return None;
        }
        let before = EXTRA.fetch_add(size, Relaxed);
        if before + size > MAX_GROUP {
            EXTRA.fetch_sub(size, Relaxed);
            None
        } else {
            Some(Self(size))
        }
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        EXTRA.fetch_sub(self.0, Relaxed);
    }
}

#[inline]
pub fn mul(a: &Natural, b: &Natural) -> Natural {
    let (x, y) = (a.as_limbs_asc(), b.as_limbs_asc());
    let size = x.len() + y.len();
    if x.len().min(y.len()) < 8 || size > MAX_GROUP {
        return a * b;
    }
    let Some(g) = api() else { return a * b };
    // Use one extra parallel level for balanced large operands. There is
    // no advantage in tripling the work of a highly skewed multiplication.
    let eligible = x.len().min(y.len()) * 4 >= x.len().max(y.len()) * 3;
    let permit = if eligible || size > MAX_NATIVE { Permit::try_get(size) } else { None };
    product(g, x, y, MAX_NATIVE, permit.is_some())
}

fn native(g: &Api, x: &[u64], y: &[u64]) -> Natural {
    assert!(!y.is_empty() && x.len() >= y.len() && x.len() + y.len() <= MAX_NATIVE);
    let mut out = vec![0u64; x.len() + y.len()];
    // SAFETY: x.len >= y.len > 0. out is disjoint, exactly m+n limbs.
    // Inputs are immutable; square uses 2*m limbs when m=n.
    unsafe {
        if std::ptr::eq(x, y) {
            (g.square)(out.as_mut_ptr(), x.as_ptr(), x.len() as c_long);
        } else {
            (g.multiply)(out.as_mut_ptr(), x.as_ptr(), x.len() as c_long,
                         y.as_ptr(), y.len() as c_long);
        }
    }
    Natural::from_owned_limbs_asc(out)
}

fn difference(lo: &[u64], hi: &[u64]) -> (Natural, bool) {
    let lo = Natural::from_limbs_asc(lo);
    let hi = Natural::from_limbs_asc(hi);
    if lo < hi { (hi - lo, true) } else { (lo - hi, false) }
}

// Recombine two or three aligned pieces directly in the result. The
// mathematical product fits m+n words; an extra carry signals an error.
fn assemble(size: usize, k: usize, lo: Natural, mid: Natural, hi: Natural) -> Natural {
    let mut out = vec![0u64; size];
    let low = lo.as_limbs_asc();
    out[..low.len()].copy_from_slice(low);
    drop(lo);
    let high = hi.as_limbs_asc();
    if hi != 0u8 {
        out[2*k..2*k + high.len()].copy_from_slice(high);
    }
    drop(hi);
    let mut carry = 0u128;
    let middle = mid.as_limbs_asc();
    let mut tail = out[k..].iter_mut();
    for &word in middle {
        let dst = tail.next().expect("middle product overflow");
        carry += u128::from(*dst) + u128::from(word);
        *dst = carry as u64;
        carry >>= 64;
    }
    while carry != 0 {
        let dst = tail.next().expect("product carry overflow");
        carry += u128::from(*dst);
        *dst = carry as u64;
        carry >>= 64;
    }
    Natural::from_owned_limbs_asc(out)
}

// Above the native size bound split again until every GMP call is safe.
// The optional parallel level uses the same exact recombination as the
// mandatory splits. Its descendants stay serial to bound peak scratch.
fn product(g: &Api, x: &[u64], y: &[u64], limit: usize, parallel: bool) -> Natural {
    let (x, y) = if x.len() >= y.len() { (x, y) } else { (y, x) };
    if y.is_empty() {
        return Natural::from(0u8);
    }
    let size = x.len() + y.len();
    if size <= limit && !parallel {
        return native(g, x, y);
    }
    let k = x.len().div_ceil(2);
    let (xl, xh) = x.split_at(k);
    if y.len() <= k {
        let low = || product(g, xl, y, limit, false);
        let high = || product(g, xh, y, limit, false);
        let (a, b) = if parallel { rayon::join(low, high) } else { (low(), high()) };
        return assemble(size, k, a, b, Natural::from(0u8));
    }
    let (yl, yh) = y.split_at(k);
    let low = || product(g, xl, yl, limit, false);
    let high = || product(g, xh, yh, limit, false);
    let delta = || {
        let (dx, sx) = difference(xl, xh);
        let a = dx.as_limbs_asc();
        if std::ptr::eq(x, y) {
            (product(g, a, a, limit, false), false)
        } else {
            let (dy, sy) = difference(yl, yh);
            (product(g, a, dy.as_limbs_asc(), limit, false), sx != sy)
        }
    };
    let ((lo, hi), (diff, negative)) = if parallel {
        rayon::join(|| rayon::join(low, high), delta)
    } else {
        ((low(), high()), delta())
    };
    // xl*yh + xh*yl = lo + hi - (xl-xh)*(yl-yh).
    let middle = &lo + &hi;
    let middle = if negative { middle + diff } else { middle - diff };
    assemble(size, k, lo, middle, hi)
}

pub fn div_rem(x: Natural, d: &Natural) -> (Natural, Natural) {
    let (u, v) = (x.as_limbs_asc(), d.as_limbs_asc());
    if v.len() < 8 || u.len() < v.len() || u.len() > MAX_NATIVE {
        return x.div_mod(d);
    }
    let Some(g) = api() else { return x.div_mod(d) };
    let mut q = vec![0u64; u.len() - v.len() + 1];
    let mut r = vec![0u64; v.len()];
    // SAFETY: Natural is normalized, hence v.last()!=0. n>=m>0 and
    // mpn_tdiv_qr needs n-m+1 quotient limbs and m remainder limbs.
    // qxn is zero. None of the four operand buffers overlap.
    unsafe {
        (g.divide)(q.as_mut_ptr(), r.as_mut_ptr(), 0, u.as_ptr(), u.len() as c_long,
                   v.as_ptr(), v.len() as c_long);
    }
    (Natural::from_owned_limbs_asc(q), Natural::from_owned_limbs_asc(r))
}

pub fn quotient(x: Natural, d: &Natural) -> Natural {
    div_rem(x, d).0
}

pub fn exact(mut x: Natural, d: &Natural) -> Natural {
    if d.as_limbs_asc().len() < 8 || !active() {
        x.div_exact_assign(d);
        x
    } else {
        let (q, r) = div_rem(x, d);
        assert_eq!(r, 0u8, "non-exact binary splitting cancellation");
        q
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forced_small_limits_and_karatsuba_cross_carries() {
        let Some(g) = api() else { return };
        // Tiny per-call bounds force the same splits as a multi-gigabyte
        // multiplication. Include all-zero sub-blocks and maximal carries.
        let mut seed = 997u64;
        for (m, n) in [(20, 20), (21, 8), (16, 47), (68, 69), (127, 96), (319, 381)] {
            for kind in 0..4 {
                let mut input = |len: usize| {
                    Natural::from_owned_limbs_asc((0..len).map(|i| {
                        seed ^= seed << 13;
                        seed ^= seed >> 7;
                        seed ^= seed << 17;
                        match kind {
                            0 => u64::MAX,
                            1 if i + 1 < len => 0,
                            2 if i % 2 == 0 => 1,
                            _ => seed,
                        }
                    }).collect())
                };
                let x = input(m);
                let y = input(n);
                let a = x.as_limbs_asc();
                for other in [&x, &y] {
                    let b = other.as_limbs_asc();
                    let expected = &x * other;
                    for parallel in [false, true] {
                        let got = product(g, a, b, 32, parallel);
                        assert_eq!(got, expected, "m={m} n={n} parallel={parallel}");
                    }
                }
            }
        }
    }

    #[test]
    fn products_squares_and_quotients_match_portable_arithmetic() {
        if std::env::var_os("PIFORGE_REQUIRE_GMP").is_some() {
            assert!(active(), "native GMP dispatch is unavailable");
        }
        let mut seed = 42u64;
        let mut input = |n| Natural::from_owned_limbs_asc((0..n).map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        }).collect());
        for (m, n) in [(0,1),(1,8),(8,8),(8,9),(35,17),(4100,4097),(4097,1048)] {
            let a = input(m);
            let b = input(n);
            let p = mul(&a, &b);
            assert_eq!(p, &a * &b);
            assert_eq!(mul(&b, &a), p);
            assert_eq!(mul(&a, &a), &a * &a);
            assert_eq!(div_rem(a.clone(), &b), (&a).div_mod(&b));
            assert_eq!(exact(p, &b), a);
        }
    }
}
