//! Optional x64 and Apple Silicon GMP dispatch. Rust retains ownership of every operand/result.
//! Synchronous mpn calls with 64-bit limbs. Only the add/subtract kernels
//! use in-place operands, as permitted by GMP.
//! All native calculations still go through the independent arithmetic audit.
use libloading::Library;
use malachite_base::num::arithmetic::traits::{DivExactAssign, DivMod};
use malachite_nz::natural::Natural;
use std::ffi::c_long;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::OnceLock;

type Mul = unsafe extern "C" fn(*mut u64, *const u64, c_long, *const u64, c_long) -> u64;
type Binary = unsafe extern "C" fn(*mut u64, *const u64, *const u64, c_long) -> u64;
type Sqr = unsafe extern "C" fn(*mut u64, *const u64, c_long);
type Div = unsafe extern "C" fn(*mut u64, *mut u64, c_long, *const u64, c_long, *const u64, c_long);

struct Api {
    multiply: Mul,
    add: Binary,
    sub: Binary,
    square: Sqr,
    divide: Div,
    _library: Library,
}

static API: OnceLock<Option<Api>> = OnceLock::new();

fn load() -> Option<Api> {
    if !cfg!(any(target_arch = "x86_64", all(target_os = "macos", target_arch = "aarch64")))
        || std::env::var_os("PIFORGE_PORTABLE").is_some() {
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
        #[cfg(target_os = "macos")]
        {
            // Resolve the replaceable dylib relative to our executable, even
            // when Finder has launched the app from a translocated location.
            let exe = std::env::current_exe().ok()?;
            let dir = exe.parent()?;
            let lib = if dir.ends_with("Contents/MacOS") {
                dir.parent()?.join("Frameworks")
            } else {
                dir.to_path_buf()
            };
            unsafe { Library::new(lib.join("libgmp.10.dylib")) }.ok()?
        }
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        { return None }
    };
    // SAFETY: GMP ABI 10 has signed C long mp_size_t on the supported
    // 64-bit targets. The original library handle outlives every function.
    unsafe {
        let bits = *library.get::<*const i32>(b"__gmp_bits_per_limb\0").ok()?;
        if bits.is_null() || *bits != 64 {
            return None;
        }
        Some(Api {
            multiply: *library.get::<Mul>(b"__gmpn_mul\0").ok()?,
            add: *library.get::<Binary>(b"__gmpn_add_n\0").ok()?,
            sub: *library.get::<Binary>(b"__gmpn_sub_n\0").ok()?,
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
// Bound the work exposed to Rayon independently of the problem size. A
// very large serial split still lets descendants use all the workers.
const LINEAR_CHUNK: usize = if cfg!(test) { 32 } else { MAX_NATIVE };
const PARALLEL: usize = 1 << 20;
const MAX_FORK: usize = 1 << 27;
const FORK_BUDGET: usize = 1 << 29;
static EXTRA: AtomicUsize = AtomicUsize::new(0);
struct Permit(usize);

// A voluntary Karatsuba split adds work to expose three independent
// products. Count concurrent large roots to avoid doing that repeatedly
// when the outer series tree already exposes plenty of work.
static ROOTS: AtomicUsize = AtomicUsize::new(0);
struct LargeRoot(usize);

impl LargeRoot {
    fn start() -> Self {
        Self(ROOTS.fetch_add(1, Relaxed) + 1)
    }

    fn room(active: usize, threads: usize) -> bool {
        active <= threads / 3
    }
}

impl Drop for LargeRoot {
    fn drop(&mut self) {
        ROOTS.fetch_sub(1, Relaxed);
    }
}

impl Permit {
    fn try_get(size: usize) -> Option<Self> {
        if !(PARALLEL..=MAX_FORK).contains(&size) || rayon::current_num_threads() < 8 {
            return None;
        }
        let mut used = EXTRA.load(Relaxed);
        loop {
            if used + size > FORK_BUDGET { return None; }
            match EXTRA.compare_exchange_weak(used, used + size, Relaxed, Relaxed) {
                Ok(_) => break,
                Err(now) => used = now,
            }
        }
        Some(Self(size))
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        EXTRA.fetch_sub(self.0, Relaxed);
    }
}

pub fn needs_wide(dividend_bits: u64) -> bool {
    dividend_bits > (1u64 << 30) && active()
}

#[inline]
pub fn mul(a: &Natural, b: &Natural) -> Natural {
    mul_with(a, b, None)
}

#[inline]
pub fn mul_with(a: &Natural, b: &Natural, gpu: Option<&crate::gpu::Accelerator>) -> Natural {
    let (x, y) = (a.as_limbs_asc(), b.as_limbs_asc());
    if x.len().min(y.len()) < 8 {
        return a * b;
    }
    let Some(g) = api() else { return a * b };
    let size = x.len() + y.len();
    // On LP64 machines GMP accepts larger buffers. Keep several cores
    // busy on huge products and bound each worker's private FFT scratch.
    let limit = if gpu.is_some() || (size > MAX_FORK && rayon::current_num_threads() >= 8) {
        1 << 24
    } else {
        MAX_NATIVE
    };
    let plan = Plan { g, gpu, limit, force_fork: false };
    let mut out = vec![0u64; size];
    plan.product(&mut out, x, y, true);
    Natural::from_owned_limbs_asc(out)
}

fn native(g: &Api, out: &mut [u64], x: &[u64], y: &[u64]) {
    assert!(!y.is_empty() && x.len() >= y.len());
    assert!(out.len() == x.len() + y.len() && out.len() <= MAX_NATIVE);
    // SAFETY: the slices are disjoint except for the read-only inputs.
    // mpn_mul writes exactly m+n limbs. A square writes 2*m limbs.
    unsafe {
        if std::ptr::eq(x, y) {
            (g.square)(out.as_mut_ptr(), x.as_ptr(), x.len() as c_long);
        } else {
            (g.multiply)(out.as_mut_ptr(), x.as_ptr(), x.len() as c_long,
                         y.as_ptr(), y.len() as c_long);
        }
    }
}

// Propagate a small carry or borrow through the least significant end.
fn propagate(dst: &mut [u64], mut carry: u64, subtract: bool) -> u64 {
    for word in dst {
        if carry == 0 { break; }
        let (value, next) = if subtract {
            word.overflowing_sub(carry)
        } else {
            word.overflowing_add(carry)
        };
        *word = value;
        carry = u64::from(next);
    }
    carry
}

#[derive(Clone, Copy, PartialEq)]
enum Op { Add, ReverseSub }

// Use the tuned x64 carry chains. Even multi-billion-word buffers are
// processed in bounded slices. The returned bit is a carry or borrow.
fn combine(g: &Api, dst: &mut [u64], src: &[u64], op: Op) -> u64 {
    assert!(dst.len() >= src.len() && (op != Op::ReverseSub || dst.len() == src.len()));
    let (common, rest) = dst.split_at_mut(src.len());
    let mut carry = 0;
    for (d, s) in common.chunks_mut(LINEAR_CHUNK).zip(src.chunks(LINEAR_CHUNK)) {
        let p = d.as_mut_ptr();
        let n = d.len() as c_long;
        // SAFETY: each nonempty block has matching lengths, within the
        // native bound. mpn_add_n and mpn_sub_n allow exact aliasing with
        // either source. No partially overlapping ranges are passed.
        let next = unsafe {
            match op {
                Op::Add => (g.add)(p, p, s.as_ptr(), n),
                Op::ReverseSub => (g.sub)(p, s.as_ptr(), p, n),
            }
        };
        carry = next + propagate(d, carry, op != Op::Add);
    }
    propagate(rest, carry, op != Op::Add)
}

fn difference(g: &Api, out: &mut [u64], lo: &[u64], hi: &[u64]) -> bool {
    assert_eq!(out.len(), lo.len());
    let (low, tail) = lo.split_at(hi.len());
    let negative = tail.iter().all(|&word| word == 0)
        && low.iter().rev().cmp(hi.iter().rev()).is_lt();
    let (a, b) = if negative { (hi, low) } else { (low, hi) };
    let (common, upper) = out.split_at_mut(hi.len());
    let mut borrow = 0;
    for ((d, a), b) in common.chunks_mut(LINEAR_CHUNK)
        .zip(a.chunks(LINEAR_CHUNK)).zip(b.chunks(LINEAR_CHUNK))
    {
        // SAFETY: separate destination, equal nonzero input lengths
        // bounded by LINEAR_CHUNK. Compute the magnitude in one pass.
        let next = unsafe {
            (g.sub)(d.as_mut_ptr(), a.as_ptr(), b.as_ptr(), d.len() as c_long)
        };
        borrow = next + propagate(d, borrow, true);
    }
    upper.copy_from_slice(tail);
    assert_eq!(propagate(upper, borrow, true), 0);
    negative
}

struct Plan<'a> {
    g: &'a Api,
    gpu: Option<&'a crate::gpu::Accelerator>,
    limit: usize,
    force_fork: bool,
}

impl Plan<'_> {
    // Split to the native limit at any problem size. Descendants of an
    // optional fork stop as soon as they fit, avoiding extra arithmetic.
    fn product(&self, out: &mut [u64], x: &[u64], y: &[u64], root: bool) {
        assert_eq!(out.len(), x.len() + y.len());
        let (x, y) = if x.len() >= y.len() { (x, y) } else { (y, x) };
        if y.is_empty() {
            out.fill(0);
            return;
        }
        let size = out.len();
        if !root && size <= (1 << 24) && y.len() >= 8192 {
            if let Some(value) = self.gpu.and_then(|card| card.attempt_limbs(x, y)) {
                let words = value.as_limbs_asc();
                out[..words.len()].copy_from_slice(words);
                out[words.len()..].fill(0);
                return;
            }
        }
        let required = size > self.limit;
        let active = (root && size >= PARALLEL).then(LargeRoot::start);
        let candidate = required || (root && y.len() * 4 >= x.len() * 3 &&
            (self.force_fork || active.as_ref().is_some_and(|r| LargeRoot::room(r.0, rayon::current_num_threads()))));
        // Never block a worker waiting for another worker's scratch.
        let _permit = if candidate { Permit::try_get(size) } else { None };
        let parallel = _permit.is_some() || (candidate && self.force_fork);
        if !required && !parallel {
            native(self.g, out, x, y);
            return;
        }
        let k = x.len().div_ceil(2);
        let (xl, xh) = x.split_at(k);
        if y.len() <= k {
            // The shorter operand fits in one half. Only y.len() words
            // overlap when the two products are placed k words apart.
            let mut upper = vec![0u64; xh.len() + y.len()];
            let (low, tail) = out.split_at_mut(k + y.len());
            let mut a = || self.product(low, xl, y, false);
            let mut b = || self.product(&mut upper, xh, y, false);
            if parallel { rayon::join(a, b); } else { a(); b(); }
            tail.copy_from_slice(&upper[y.len()..]);
            assert_eq!(combine(self.g, &mut out[k..], &upper[..y.len()], Op::Add), 0);
            return;
        }

        let (yl, yh) = y.split_at(k);
        let (lo, hi) = out.split_at_mut(2 * k);
        let mut mid = vec![0u64; 2 * k];
        let mut delta = |scratch: &mut [u64]| {
            let (dx, dy) = scratch.split_at_mut(k);
            let sx = difference(self.g, dx, xl, xh);
            if std::ptr::eq(x, y) {
                self.product(&mut mid, dx, dx, false);
                false
            } else {
                let sy = difference(self.g, dy, yl, yh);
                self.product(&mut mid, dx, dy, false);
                sx != sy
            }
        };
        let negative = if parallel {
            let (_, sign) = rayon::join(
                || rayon::join(
                    || self.product(lo, xl, yl, false),
                    || self.product(hi, xh, yh, false),
                ),
                || delta(&mut vec![0u64; 2 * k]),
            );
            sign
        } else {
            // Both differences fit in the still-unused low output. The
            // only other large allocation here is the middle product.
            let sign = delta(lo);
            self.product(lo, xl, yl, false);
            self.product(hi, xh, yh, false);
            sign
        };

        // Cross term = lo + hi - (xl-xh)*(yl-yh). Reuse the difference
        // product in place. A borrow from lo is canceled by adding hi.
        let first = if negative {
            combine(self.g, &mut mid, lo, Op::Add) as i8
        } else {
            -(combine(self.g, &mut mid, lo, Op::ReverseSub) as i8)
        };
        let extra = first + combine(self.g, &mut mid, hi, Op::Add) as i8;
        assert!((0..=1).contains(&extra));
        let carry = combine(self.g, &mut out[k..3 * k], &mid, Op::Add);
        assert_eq!(propagate(&mut out[3 * k..], carry + extra as u64, false), 0);
    }
}

fn divide_native(g: &Api, q: &mut [u64], r: &mut [u64], u: &[u64], v: &[u64]) {
    assert!(!v.is_empty() && v.last() != Some(&0) && u.len() >= v.len() && u.len() <= MAX_NATIVE);
    assert!(q.len() == u.len() - v.len() + 1 && r.len() == v.len());
    // SAFETY: normalized nonzero divisor, n>=m>0, qxn zero, disjoint
    // operands, with n-m+1 quotient limbs and m remainder limbs.
    unsafe {
        (g.divide)(q.as_mut_ptr(), r.as_mut_ptr(), 0, u.as_ptr(), u.len() as c_long,
                   v.as_ptr(), v.len() as c_long);
    }
}

fn blocked_division(g: &Api, x: Natural, v: &[u64], limit: usize) -> (Natural, Natural) {
    assert!(v.len() < limit && limit <= MAX_NATIVE);
    let mut u = x.into_limbs_asc();
    let mut q = vec![0u64; limit - v.len() + 1];
    let mut r = vec![0u64; v.len()];
    let mut high = 0;
    let mut end = u.len();
    loop {
        let start = end.saturating_sub(limit);
        let next = start + v.len();
        let width = end - next;
        divide_native(g, &mut q[..=width], &mut r, &u[start..end], v);
        // Only the first block has an extra quotient word. Each following
        // block is prefixed by a remainder smaller than v.
        if end == u.len() {
            high = q[width];
        } else {
            assert_eq!(q[width], 0);
        }
        // Reuse the consumed numerator for high quotient words.
        u[next..end].copy_from_slice(&q[..width]);
        if start == 0 { break; }
        u[start..next].copy_from_slice(&r);
        end = next;
    }
    u.copy_within(v.len().., 0);
    u.truncate(u.len() - v.len());
    u.push(high);
    (Natural::from_owned_limbs_asc(u), Natural::from_owned_limbs_asc(r))
}

pub fn div_rem(x: Natural, d: &Natural) -> (Natural, Natural) {
    let (u, v) = (x.as_limbs_asc(), d.as_limbs_asc());
    if v.len() < 8 || u.len() < v.len() {
        return x.div_mod(d);
    }
    let Some(g) = api() else { return x.div_mod(d) };
    if u.len() > MAX_NATIVE {
        if v.len() <= MAX_NATIVE / 2 {
            return blocked_division(g, x, v, MAX_NATIVE);
        }
        return x.div_mod(d);
    }
    let mut q = vec![0u64; u.len() - v.len() + 1];
    let mut r = vec![0u64; v.len()];
    divide_native(g, &mut q, &mut r, u, v);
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
    fn large_product_budget_reserves_room_for_other_roots() {
        assert!(LargeRoot::room(8, 24));
        assert!(!LargeRoot::room(9, 24));
        assert!(!LargeRoot::room(3, 8));
    }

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
                        let plan = Plan { g, gpu: None, limit: 32, force_fork: parallel };
                        let mut out = vec![u64::MAX; a.len() + b.len()];
                        plan.product(&mut out, a, b, true);
                        let got = Natural::from_owned_limbs_asc(out);
                        assert_eq!(got, expected, "m={m} n={n} parallel={parallel}");
                    }
                }
            }
        }
    }

    #[test]
    fn oversized_product_can_offload_smaller_subproducts() {
        let Some(g) = api() else { return };
        let card = crate::gpu::Accelerator::simulated(1 << 16);
        let plan = Plan { g, gpu: Some(&card), limit: 1 << 14, force_fork: true };
        let x = Natural::from_owned_limbs_asc(vec![u64::MAX; 1 << 14]);
        let mut out = vec![0u64; 1 << 15];
        plan.product(&mut out, x.as_limbs_asc(), x.as_limbs_asc(), true);
        assert_eq!(Natural::from_owned_limbs_asc(out), &x * &x);
        assert!(card.completed() > 0);
        card.require_success().unwrap();
    }

    #[test]
    fn blocked_division_preserves_quotient_boundaries() {
        let Some(g) = api() else { return };
        for size in [9usize, 16, 17, 18, 31, 32, 33, 65, 513] {
            for width in [1usize, 5, 8, 9] {
                for last in [1u64, 0x8000_0000_0000_0000, u64::MAX] {
                    let mut words = vec![u64::MAX; width];
                    words[width - 1] = last;
                    let d = Natural::from_owned_limbs_asc(words);
                    let ones = Natural::from_owned_limbs_asc(vec![u64::MAX; size]);
                    let power = Natural::from(1u8) << ((size - 1) as u64 * 64);
                    for x in [&d * &ones, ones, power] {
                        let expected = (&x).div_mod(&d);
                        let actual = blocked_division(g, x, d.as_limbs_asc(), 17);
                        assert_eq!(actual, expected, "size={size} width={width}");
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
