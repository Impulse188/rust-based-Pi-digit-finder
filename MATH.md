# How PiForge checks the final decimal place

## Two formulas

PiForge uses the Chudnovsky and Ramanujan identities in [MathWorld, Pi Formulas, equations 92 and 86](https://mathworld.wolfram.com/PiFormulas.html). For both formulas, write

```text
u(k) = (A + B k) product_{i=1..k} (p(i) / q(i))
S    = sum_{k>=0} sign(k) u(k)
pi   = K / S
```

| Quantity | Chudnovsky | Ramanujan |
|---|---|---|
| A | 13,591,409 | 1,103 |
| B | 545,140,134 | 26,390 |
| sign(k) | (-1)^k | 1 |
| p(k), k > 0 | (6k-5)(2k-1)(6k-1) | (4k-3)(2k-1)(4k-1) |
| q(k), k > 0 | (640320³/24) k³ | (396⁴/8) k³ |
| K | 426880 √10005 | 9801 √200 / 40 |
| Terms n at working precision w | ceil((w+2)/14) | ceil((w+1)/7) |

Set p(0) = q(0) = 1. A leaf has P = p(k), Q = q(k), T = p(k)(A + Bk). Each block stores the magnitude of its signed numerator T. When two adjacent blocks are joined,

```text
P = P_left P_right
Q = Q_left Q_right
T = T_left Q_right ± P_left T_right
```

Subtract only for the alternating series when the left block has odd length. Its terms decrease strictly in magnitude, so a block has the sign of its first term. The root over [0,n) gives S_n = T/Q. Large subtrees and independent products at the top of the tree run in parallel. All calculations of digits use integers.

## A bound for the discarded tail

For k ≥ 2, the ratio of the linear factors (A+Bk)/(A+B(k−1)) is below k/(k−1). Divide p(k) by its leading monomial, either 72k³ or 32k³. The result is at most

```text
(1 − 3/(4k))(1 − 1/(2k)) ≤ 1 − 1/k.
```

It follows that u(k)/u(k−1) is below 72/(640320³/24) < 10⁻¹⁴ for Chudnovsky and below 32/(396⁴/8) < 10⁻⁷ for Ramanujan. Direct substitution gives u(1) < 3 × 10⁻⁷ and u(1) < 3 × 10⁻⁵ respectively.

- **Chudnovsky.** By the alternating series bound, |S−S_n| < 3 × 10^(7−14n). Both sums exceed 10⁷ and K < 5 × 10⁷.
- **Ramanujan.** By a geometric tail bound, |S−S_n| < 4 × 10^(2−7n). Both sums exceed 1000 and K < 3500.

In each case the error in K/S from truncating the series is K |S−S_n| / (S S_n). After scaling by 10^w and using the term counts above, the error is below 15 × 10^(w−14n) ≤ 0.15 or 1.4 × 10^(w−7n) ≤ 0.14.

## Certifying the requested truncation

Let d be the requested places, g the guard count and w = d + g. Write K = a √D / b as in the table. The engine computes

```text
s = floor(sqrt(D × 10^(2w)))
y = floor(a s Q' / (b T'))
```

For the final division only, the program may discard the same number of low binary words from Q and T. It checks the high and low parts against the original residues. Let Q′ and T′ denote the retained integers. With no shift this step is exact. Otherwise Q′ has at least ceil(3.322w / 64) + 2 limbs, giving Q′ ≥ 2^64 × 10^w. Because T ≥ Q, T′ ≥ Q′. Write the original ratio as (Q′ + u)/(T′ + v) for 0 ≤ u,v < 1. The relative change is at most 1/Q′ + 1/T′. The scaled approximation before this step is below 4 × 10^w, so shifting contributes at most 8 / 2^64 absolute error.

Replacing the scaled square root by its floor adds an error of less than a/(b S_n). That is below 0.043 for Chudnovsky and 0.25 for Ramanujan. The combined error before the last floor is strictly less than one. Consequently floor(π × 10^w) belongs to {y−1, y, y+1}.

Dropping g digits yields the same prefix for all three integers unless the guard digits are all zeros or all nines. PiForge checks both cases and retries with 16, 32, 64, 128 and finally 256 guard digits. Persistent ambiguity stops the calculation without publishing a result. The bound assumes correct integer arithmetic and correct implementation of the formulas.

## Decimal prefix and exact continuation

Given k known places, read H as the integer containing the leading 3 and those k digits. For numerator N = a s Q′ and denominator V = b T′, subtract V H 10^(w−k) from N. The residual must be nonnegative and its quotient by V must be below 10^(w−k). These inequalities identify the unique high quotient. The division audit reconstructs the complete quotient modulo both primes. The guard test applies to the last g digits of the residual quotient. The program retries an ambiguous boundary. A failed check cannot publish a result.

A binary checkpoint stores the unreduced P, Q and T. Extending it means combining the stored interval [0,n) with the new interval [n,m) using the merge rule above. The original low words remain in the checkpoint for any future increase in working precision.

## Detecting computation and storage errors

- A separate left-to-right recurrence checks P, Q and T modulo both 2⁶¹ − 1 and 2⁶¹ − 31. Both primes exceed the largest individual factorial factor through the input ceiling. It derives denominator constants from the original factorial ratios.
- The program checks the exact remainder ranges for square root and division. It verifies the corresponding identities modulo both primes and checks the decimal conversion against the binary limbs.
- Any overlap with the first 1,000 fractional digits must match the embedded MPFR reference.
- Optional full verification compares the two formulas byte for byte. They share the big-integer library and splitting code. Modular checks can miss errors that leave both residues unchanged. Neither check rules out all software or hardware faults.
- A new file is synchronized and read back before publication. The comparison validates every byte, including the final newline.

The test vectors in `reference/testsums.txt` were generated from separately rounded lower and upper MPFR bounds on π. Converting both bounds downward to the requested decimal precision gave identical digits. The SHA-256 values cover the leading 3, any point and fractional digits, and a single LF. For reproducibility, `reference/generate.py` regenerates the vectors on 64-bit Linux with Python 3 and libmpfr.so.6. Run it from a scratch directory if you want to preserve existing reference files.


## Exact GPU multiplication

The CUDA and OpenCL paths split the two nonnegative integers into base-65,536 coefficients, four per 64-bit limb. Each path zero-pads the two inputs to the same power of two N, at least the sum of their lengths. This makes the cyclic convolution agree with the ordinary product coefficients. The last coefficient before carrying must be zero.

| Prime | Primitive root | Power-of-two factor of prime minus one |
|---|---|---|
| 2,013,265,921 | 31 | 2²⁷ |
| 1,811,939,329 | 13 | 2²⁶ |

The program limits N to 2²⁶. Every coefficient is at most 2²⁵ × 65,535², below the product of the primes and safely within a 64-bit unsigned integer. The two number-theoretic transforms therefore recover the integer convolution exactly via the Chinese remainder theorem, assuming correct execution. The inverse of the first prime modulo the second is −9. Each inverse transform also scales by the modular inverse of N.

The forward transforms leave data in bit-reversed order. The matching inverse restores natural order without an extra permutation. The device caches twiddle factors, and each stage uses disjoint pairs with the in-order command queue separating stages. The CPU propagates carries and checks coefficient bounds, padding, the final carry and both product residues. The modular checks use different primes from the transforms.

The device buffers require 32N bytes, at most 2 GiB. The program also respects the device's reported single-allocation limit and caps total buffer storage at half of reported global memory. Unsupported, highly unbalanced, very small and concurrent products use the CPU. Host memory is also required for returned coefficients and carry propagation.


## GPU-assisted root, division and output conversion

The accelerated path keeps the same truncation bound and the same audits. GPU products use the two-prime convolution and carry checks above. All operations below use integers. In each case an approximation only proposes a candidate. The remainder determines whether it can be used.

### Root

Let A = 10^w, F = 10005 and n be the bit length of A plus 64. Approximate 2^n / √F by Newton iteration. At precision m ≈ n/2 + 16 let v approximate 2^m / √F. The next estimate is

```text
floor(v (3 × 2^(2m) − F v²) / 2^(3m + 1 − n)).
```

At small precision use the integer square root of floor(2^(2m) / F). Multiplying the resulting inverse root by A F and shifting right by n proposes s. Evaluate r = F A² − s² and allow one increment of s with the corresponding subtraction of 2s + 1 from r. The result must satisfy 0 ≤ r ≤ 2s. The root audit then independently checks the identity in both residue fields.

### Division

For a b-bit positive divisor d and x < 2^(2b), let D = d × 2^64 and n = b + 64. Use Newton iteration to approximate 2^(2n) / D from below. With m ≈ n/2 + 16, v is the recursively computed reciprocal of the leading m bits of D. The unrounded update at the higher precision is

```text
v (2^(n+m+1) − D v) / 2^(2m).
```

The code drops m − 8 low bits from the second factor and shifts the product by m + 8 bits. Lower precision uses direct integer division. If the resulting reciprocal is I, the proposed quotient is floor(floor(x / 2^(b−64)) I / 2^(b+128)). Compute r = x − q d, increment q at most once and reduce r accordingly. A negative remainder or one still at least d stops the calculation. The accepted identity x = q d + r with 0 ≤ r < d uniquely determines both values.

### Converting to decimal

Pad the requested width with leading zeros so it splits into equal blocks. Each internal node of width 2k uses d = 10^k. The dividend is less than d², so the division bound holds. All nodes at a level share a divisor and reciprocal. The CPU formats the leaf blocks in parallel. Before dropping the extra padding, PiForge checks that it consists only of zeros. The existing decimal audit compares the assembled digits to the binary integer modulo both independent primes.
