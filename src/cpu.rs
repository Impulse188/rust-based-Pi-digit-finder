//! Optional x64 GMP dispatch. Rust retains ownership of every operand/result.
//! We use only synchronous, non-overlapping mpn calls with 64-bit limbs.
//! All native calculations still go through the independent arithmetic audit.
use libloading::Library;
use std::ffi::c_long;
use malachite_base::num::arithmetic::traits::{DivExactAssign, DivMod};
use malachite_nz::natural::Natural;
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

// Bound non-pageable native scratch on jobs with very large disk workspaces.
const MAX_WORDS: usize = 1 << 25;

#[inline]
pub fn mul(a: &Natural, b: &Natural) -> Natural {
    let (mut x, mut y) = (a.as_limbs_asc(), b.as_limbs_asc());
    if x.len() < y.len() {
        std::mem::swap(&mut x, &mut y);
    }
    if y.len() < 8 || x.len() > MAX_WORDS {
        return a * b;
    }
    let Some(g) = api() else { return a * b };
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

pub fn div_rem(x: Natural, d: &Natural) -> (Natural, Natural) {
    let (u, v) = (x.as_limbs_asc(), d.as_limbs_asc());
    if v.len() < 8 || u.len() < v.len() || u.len() > MAX_WORDS {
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
