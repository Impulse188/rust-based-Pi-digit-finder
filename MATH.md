# How PiForge checks the final decimal place

PiForge 4.0 works at extra precision, checks whether discarding the extra digits gives an unambiguous truncation and retries if necessary. The bounds below assume correct integer operations. Independent checks help detect arithmetic, conversion and storage faults.

## Two formulas for π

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

### Smaller operands in RAM

In RAM mode, PiForge handles k = 0 separately. For positive indices, it can remove a common factor from all three merged integers before multiplying. If C divides both P_left and Q_right, replacing these two values by P_left/C and Q_right/C divides P, Q and both terms of T by C. The ratio T/Q and the factor P/Q applied to the next block stay exact.

To find such divisors without a large greatest-common-divisor calculation at every merge, define O(m) as m! with all powers of 2 removed. Let R(m) equal O(m) for Ramanujan. For Chudnovsky also remove every factor of 3 from O(m). Then

```text
H(m) = O(m) R(m)²
```

divides the original P and Q of any block of at least m positive indices. For a linear factor a k + b, each prime power coprime to a divides the factor once per full period of that length. Counting all such periods in m consecutive indices gives the corresponding prime powers in m!. The factor 2k − 1 supplies O(m). The two factors of slope 6 or 4 each supply R(m). The consecutive cubes in Q supply at least (m!)³.

Each level uses the minimum child length m, including uneven splits. For 4 ≤ m ≤ 4096, let F be the common factor already removed from each child. The new cut is C = H(m)/F. This is integral by induction. The parent loses F² C = F H(m), which divides H(m)² and hence H(2m) since (2m)! is divisible by (m!)². Above the cutoff, the engine stops doing these divisions and still tracks the product of all removed factors modulo both audit primes.

The engine also stores Q with its powers of two factored out. On [l,h) with l ≥ 1, the missing exponent is

```text
v₂(Q) = (h − l) v₂(c) + 3 (v₂((h−1)!) − v₂((l−1)!))
v₂(j!) = j − popcount(j)
```

Here c is the constant multiplying k³ in q(k), with v₂(c) = 15 or 5 respectively for Chudnovsky or Ramanujan. The engine restores the shift on T_left Q_right at each merge and on Q at the root. It then includes k = 0. Checkpoint mode retains the full original triple for exact future extensions.

### Parallel work

Rayon distributes independent subtrees and products across CPU workers. For large merges, PiForge can run products in sequence and release operands after their last use to limit peak scratch space. On multiple workers at working precisions from 100,000 through 150,000,000 places, the RAM path overlaps the independent square root with the series. That root time then falls within the series stage.

An optional x64 backend uses GMP for eligible limb products, squares and divisions. Rust owns the buffers. Malachite handles operations outside the backend's size limits and supplies the portable path when GMP is unavailable or `PIFORGE_PORTABLE` is set. Both paths feed the same arithmetic checks.

## A bound for the discarded π tail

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

## Decimal prefix and exact continuation for π

Given k known places, read H as the integer containing the leading 3 and those k digits. For numerator N = a s Q′ and denominator V = b T′, subtract V H 10^(w−k) from N. The residual must be nonnegative and its quotient by V must be below 10^(w−k). These inequalities identify the unique high quotient. The division audit reconstructs the complete quotient modulo both primes. The guard test applies to the last g digits of the residual quotient. The program retries an ambiguous boundary. A failed check cannot publish a result.

A binary checkpoint stores the unreduced P, Q and T. Extending it means combining the stored interval [0,n) with the new interval [n,m) using the merge rule above. The original low words remain in the checkpoint for any future increase in working precision.

## Euler's number and natural logarithms

These constants use parallel CPU binary splitting. Each block represents a local sum T/Q followed by a multiplier P/Q for the next block. They use the addition version of the merge rule. The engine works through the requested end position d, including skipped places, and sets w = d + g. It verifies the entire converted prefix before returning the requested slice.

### Euler's number

For k = 0 through n − 1, the leaves are (P,Q,T) = (1,k+1,1). The merged sum is 1/1! + … + 1/n!. PiForge adds the integer part 1 separately. It estimates n using n! > (n/3)^n and log₁₀(2) > 0.301, then checks that the exact denominator n! is at least 10^w. The omitted sum is bounded by

```text
sum_{j≥1} 1/(n+j)! ≤ (1/n!) sum_{j≥1} (1/(n+1))^j = 1/(n n!).
```

The scaled tail is therefore smaller than one unit.

### ln(2) and ln(10)

For each target a, the coefficients c below satisfy the exact rational identity

```text
product_q ((q+1)/(q−1))^c = a.
```

| q | h | c for ln(2) | c for ln(10) |
|---:|---:|---:|---:|
| 251 | 479 | 72 | 239 |
| 449 | 530 | 27 | 90 |
| 4,801 | 736 | −19 | −63 |
| 8,749 | 788 | 31 | 103 |

Taking natural logarithms gives four independent series. Each uses the expansion

```text
ln((q+1)/(q−1)) = 2 atanh(1/q) = 2 sum_{k≥0} 1/((2k+1) q^(2k+1)).
```

The leaves are (2k+1, (2k+1) q², 1). Multiplying the final ratio by 2 |c| q gives the magnitude of the weighted partial sum. The engine applies each sign after scaling and dividing. The unit tests check the product identities by exact cross multiplication and verify q^200 ≥ 10^h. With n = ceil(100(w+2)/h) terms, q^(2n) ≥ 10^(w+2). Dropping the odd denominator gives the conservative tail bound

```text
2 |c| q/(q²−1) × q^(−2n) < 2 × 10^(−w−2).
```

### Certifying these constants

Each positive partial sum, including the magnitude of its weight, is below 2. For e this follows from the factorial bound. For the logarithms it follows from 2 |c| q/(q²−1) < 2. As for π, the engine may trim the same number of low words from numerator and denominator. If the original ratio is x = (T′+u)/(Q′+v), where 0 ≤ u,v < 1, the change is |xv−u|/Q′ < 2/Q′. When trimming, Q′ ≥ 2^64 × 10^w.

Each summand contributes less than one scaled unit each from the omitted tail, trimming and integer division. Even with four terms the total error is below 12 units. PiForge discards a result if the first g − 2 guard digits are all zero or all nine. Otherwise the scaled integer is at least 100 units from either boundary. It uses the same guard counts as π and stops on persistent ambiguity.

## Detecting computation and storage errors

- A separate recurrence checks P, Q and T modulo both 2⁶¹ − 1 and 2⁶¹ − 31. Both primes exceed the largest individual factorial factor through the input ceiling. For π, each worker advances the cubic coefficients by finite differences and checks consecutive terms from left to right using their global signs. PiForge combines the summaries in order. It restores cancelled factors modulo both primes before comparing to the unreduced recurrence. Each extra constant has its own recurrence check.
- The program checks the remainder ranges for square root and division and verifies the corresponding identities modulo both primes. It compares the converted decimal digits with the binary integer using the same primes. Workers audit independent blocks, weighting each by its position in base 10 or base 2⁶⁴.
- For π, any overlap with the first 1,000 fractional digits must match the embedded MPFR reference. For e and the logarithms, PiForge compares up to the first 100 fractional digits and the integer part with the corresponding built-in reference.
- Optional full verification of π compares the two formulas byte for byte. They share the big-integer library and splitting code. Modular checks can miss errors that leave both residues unchanged. Neither check rules out all software or hardware faults.
- A new file is synchronized and read back before publication. The comparison validates every byte, including the final newline.

The test vectors in `reference/testsums.txt` were generated from separately rounded lower and upper MPFR bounds on π. Converting both bounds downward to the requested decimal precision gave identical digits. The SHA-256 values cover the leading 3, any point and fractional digits, and a single LF. For reproducibility, `reference/generate.py` regenerates the vectors on 64-bit Linux with Python 3 and libmpfr.so.6. Run it from a scratch directory if you want to preserve existing reference files.


## Exact GPU multiplication

The CUDA and OpenCL paths split the two nonnegative integers into base-65,536 coefficients, four per 64-bit limb. Each path zero-pads the two inputs to the same power of two N, at least the sum of their lengths. This makes the cyclic convolution agree with the ordinary product coefficients. The last coefficient before carrying must be zero.

| Prime | Primitive root | Power-of-two factor of prime minus one |
|---|---|---|
| 2,013,265,921 | 31 | 2²⁷ |
| 1,811,939,329 | 13 | 2²⁶ |

The program limits N to 2²⁶. Every coefficient is at most 2²⁵ × 65,535², below the product of the primes and safely within a 64-bit unsigned integer. The two number-theoretic transforms therefore recover the integer convolution exactly via the Chinese remainder theorem, assuming correct execution. The inverse of the first prime modulo the second is −9. Each inverse transform also scales by the modular inverse of N.

The forward transforms leave data in bit-reversed order. The matching inverse restores natural order without an extra permutation. The device caches twiddle factors. CUDA transforms of at least 512 points process the innermost nine forward stages, the pointwise products and the first nine inverse stages in one kernel. Each block handles 512 points in shared memory, with a barrier between stages. OpenCL uses separate kernel launches for those stages.

Both paths group four reconstructed coefficients into one raw limb X_i. Write X_i = L_i + 2⁶⁴ H_i with 0 ≤ L_i < 2⁶⁴. The device adds H_(i−1) to L_i, treating H_(−1) as zero. It stores the low word and a byte indicating overflow or a failed coefficient or padding check. Each overflow contributes one unit to the next limb. The CPU propagates these units through any run of all-one words, rejects invalid flags or carries beyond the product, and checks the product against both audit primes. For W output words, the transfer requires W + ceil(W/8) 64-bit words. The next transform can run while the CPU checks the previous result.

The device workspace requires 32N bytes, at most 2 GiB. CUDA uses at most half the free memory reported at startup. OpenCL caps the workspace at half the reported global memory and respects the largest single allocation. Calibration compares complete sample products with the CPU and sets a size threshold and queue budget. The budget counts transform points, allowing the equivalent of one to four transforms of the incoming size depending on measured speed. If the queue fills, workers can compute products on the CPU. With explicit GPU selection, the final Chudnovsky numerator product bypasses the queue and size thresholds when it fits the device.

## Fixed-point root and division

Eligible Chudnovsky calculations use fixed-point iterations with CPU or GPU multiplication. Both paths keep the same truncation bound and audits. All operations below use integers. In each case an approximation proposes a candidate. The remainder determines whether it can be used.

### Root

Let A = 10^w, F = 10005 and n be the bit length of A plus 64. Approximate 2^n / √F by Newton iteration. At precision m ≈ n/2 + 16 let v approximate 2^m / √F. The next estimate is

```text
floor(v (3 × 2^(2m) − F v²) / 2^(3m + 1 − n)).
```

At small precision use the integer square root of floor(2^(2m) / F). Multiplying the resulting inverse root by A F and shifting right by n proposes s. In the implementation, the product uses 5^w and the shift is n − w, cancelling 2^w exactly. The radicand is reconstructed by shifting F × (5^w)² left by 2w bits. Evaluate r = F A² − s² and allow one increment of s with the corresponding subtraction of 2s + 1 from r. The result must satisfy 0 ≤ r ≤ 2s. The root audit then independently checks the identity in both residue fields.

### Division

For a b-bit positive divisor d and x < 2^(2b), let D = d × 2^64 and n = b + 64. Use Newton iteration to approximate 2^(2n) / D from below. With m ≈ n/2 + 16, v is the recursively computed reciprocal of the leading m bits of D. The unrounded update at the higher precision is

```text
v (2^(n+m+1) − D v) / 2^(2m).
```

The code drops m − 8 low bits from the second factor and shifts the product by m + 8 bits. Lower precision uses direct integer division. If the resulting reciprocal is I, the proposed quotient is floor(floor(x / 2^(b−64)) I / 2^(b+128)). Compute r = x − q d, increment q at most once and reduce r accordingly. A negative remainder or one still at least d stops the calculation. The accepted identity x = q d + r with 0 ≤ r < d uniquely determines both values.

## Parallel decimal conversion

For widths of at least 100,000 fractional places including guards, the CPU and GPU paths use a [scaled remainder tree](https://www.numberworld.org/y-cruncher/internals/radix-conversion.html). PiForge pads the integer on the left so it can split into equal blocks. The first split uses an integer division by 10^k where k is half this padded width. Both halves reuse one reciprocal. Further splits each take one multiplication by a shared power of five, shifts and a small rounding adjustment.

### Starting with a safe margin

For a block of n digits holding the integer X, set p = bits(10^n) + 32 and represent its decimal fraction by the integer Y with

```text
Y / 2^p = (X + e) / 10^n,    0 < e < 1.
```

Here e denotes a local offset. Changing Y by one changes e by δ = 10^n / 2^p, with 2⁻³³ ≤ δ < 2⁻³². For each initial half use Y = floor((2X+1) I / 2^(p+1)), with I approximating 2^(2p) / 10^n from below. The CPU can compute the floor of I directly by cancelling the powers of two. With the Newton method above, I is less than two units below the exact reciprocal.

To see this last bound, use the division notation D, n and m from the previous section. At the base case the floor loses less than one. Replacing D by its leading m bits raises the exact lower-precision estimate by less than four units. By induction the recursive value v differs from 2^(n+m)/D by at most four. The unrounded Newton update undershoots the target by at most 16 × 2^(n−2m). Truncating the correction adds at most 2⁻⁷, and flooring adds less than one. Their sum is below two. Thus the initial e differs from 1/2 by less than 2⁻³⁰, including the floor of Y.

### Preserving every digit

For n = 2k, write X = A × 10^k + B, with 0 ≤ B < 10^k. Then

```text
Y × 5^k / 2^(p−k) = A + (B + e)/10^k.
```

Truncate the fractional part to the child precision to obtain the low child. This decreases its offset by less than 2⁻³². The same fractional part is the high child's offset before rounding. Its leading bit tells which side of 1/2 it occupies. Truncate the original Y/2^p to the child precision, then add 128 units for the lower half or subtract 128 for the upper half. This places the high child's offset at least 127 × 2⁻³³ from either boundary. Even 44 successive low-child steps, more than the supported maximum requires, cannot erase that margin. Long runs of zeros and nines therefore stay on the correct side of each boundary.

At leaves of up to 384 digits, the CPU left-aligns the binary fraction on a 64-bit word boundary and multiplies by powers of ten to extract up to 19 digits per pass. Each worker writes to its own part of the output buffer. PiForge checks all padding digits before removing them, verifies the count of requested fractional positions and audits the assembled digits against the binary integer modulo both primes.
