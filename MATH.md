# How PiForge checks the final decimal place

PiForge 4.2.1 computes through decimal position d, including skipped places, with g extra guard digits. At working precision w = d + g it checks whether discarding those digits gives an unambiguous truncation and retries if necessary. The bounds below assume correct integer operations. Independent checks help detect arithmetic, conversion and storage faults.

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
| Checkpoint term count n₀ | ceil((w+2)/14) | ceil((w+1)/7) |
| Tighter candidate n₁ | ceil(1000(w+3)/14181) | ceil(1000(w+2)/7982) |

RAM and hybrid runs use n = min(n₀, n₁). Checkpoints retain n₀ for compatibility with saved intervals and can reuse a longer verified sum. At 10 billion places with 16 guards, the reduced tree uses 705,168,890 Chudnovsky terms or 1,252,818,845 Ramanujan terms.

Set p(0) = q(0) = 1. A leaf has P = p(k), Q = q(k), T = p(k)(A + Bk). Each block stores the magnitude of its signed numerator T. When two adjacent blocks are joined,

```text
P = P_left P_right
Q = Q_left Q_right
T = T_left Q_right ± P_left T_right
```

Subtract only for the alternating series when the left block has odd length. Its terms decrease strictly in magnitude, so a block has the sign of its first term. The root over [0,n) gives S_n = T/Q. Large subtrees and independent products at the top of the tree run in parallel. All calculations of digits use integers.

### Smaller operands in RAM and hybrid mode

PiForge handles k = 0 separately. For positive indices, it can remove a common factor from all three merged integers before multiplying. If C divides both P_left and Q_right, replacing these two values by P_left/C and Q_right/C divides P, Q and both terms of T by C. The ratio T/Q and the factor P/Q applied to the next block stay exact.

To find such divisors without a large greatest-common-divisor calculation at every merge, define O(m) as m! with all powers of 2 removed. Let R(m) equal O(m) for Ramanujan. For Chudnovsky also remove every factor of 3 from O(m). Then

```text
H(m) = O(m) R(m)²
```

divides the original P and Q of any block of at least m positive indices. For a linear factor a k + b, each prime power coprime to a divides the factor once per full period of that length. Counting all such periods in m consecutive indices gives the corresponding prime powers in m!. The factor 2k − 1 supplies O(m). The two factors of slope 6 or 4 each supply R(m). The consecutive cubes in Q supply at least (m!)³.

Each level uses the minimum child length m, including uneven splits. Select 4 ≤ m ≤ 4096. In addition, if there are at least eight nodes on the level, select m with floor(log₂ m) in {14, 17, 20}. This limits the number of expensive exact divisions. At a selected level let F be the common factor already removed from each child. The new cut is C = H(m)/F. This is integral by induction. The parent loses F² C = F H(m), which divides H(m)² and hence H(2m) since (2m)! is divisible by (m!)². A skipped level squares F. The next child length is at least 2m, so divisibility still holds. The engine constructs the shared divisor once per selected level using the exponents of each odd prime p in m!, given by the sum of floor(m/pʲ) for j ≥ 1. The audit tracks all removed factors modulo both primes.

The engine also stores Q with its powers of two factored out. On [l,h) with l ≥ 1, the missing exponent is

```text
v₂(Q) = (h − l) v₂(c) + 3 (v₂((h−1)!) − v₂((l−1)!))
v₂(j!) = j − popcount(j)
```

Here c is the constant multiplying k³ in q(k), with v₂(c) = 15 or 5 respectively for Chudnovsky or Ramanujan. The engine restores the shift on T_left Q_right at each merge and on Q at the root. It then includes k = 0.

The final ratio needs only T and Q. Along the rightmost branch, merges of at least 4,096 terms keep just two residues of P. Each left child still supplies its exact P for the cross product. Multiplying its residues after cancellation by the right child's residues gives the reduced P for the audit. Checkpoint mode retains the full original triple for future extensions.

### Parallel work

Rayon distributes independent subtrees and products across CPU workers. For large merges, PiForge can run products in sequence and release operands after their last use to limit peak scratch space. With multiple workers and 100,000 ≤ w ≤ 150,000,000, RAM and hybrid runs overlap the independent square root with the series. Above 150M and through 1B, this overlap requires at least eight workers and at least 48w bytes of available memory. Beyond 1B the engine shortens the ratio before allocating root scratch. Large splitting jobs with at least eight workers set a subtree limit from available bytes divided by 1024, bounded between 2²³ and 2²⁶ terms. Smaller branches are eligible for work stealing.

The optional x64 GMP backend limits a native product to 2²⁴ combined 64-bit limbs on Windows and 2²⁷ on Linux. The same limits apply to the dividend for native division. A voluntary three-product split is eligible while the number of concurrent large multiplication roots is at most one third of the worker count. The memory budget and size constraints still apply. Rust splits larger products recursively, retaining the final output allocation and restricting each native call to the platform limit. For x = x₀ + B x₁ and y = y₀ + B y₁ with B a power of 2⁶⁴, the middle coefficient is

```text
x₀ y₁ + x₁ y₀ = x₀ y₀ + x₁ y₁ − (x₀ − x₁)(y₀ − y₁).
```

When y₁ = 0, two products suffice. For balanced splits the middle coefficient reuses the difference product. The two outer products write directly to disjoint sections of the final array. In a serial split, the as-yet unused low output stores both differences. With at least eight workers, eligible calls with 2²⁰ to 2²⁷ combined limbs can fork, subject to a shared charge of 2²⁹ limbs. This limits extra concurrent work. It does not cap all allocations. A declined fork continues locally without waiting for another worker. Division by a sufficiently small divisor uses a sequence of native divisions, carrying each exact remainder to the next block. Malachite handles operations outside the backend's limits and supplies the portable path when GMP is unavailable or `PIFORGE_PORTABLE` is set. Both paths use the same arithmetic checks.

### Hybrid storage estimates

On 64-bit Windows and Linux, `--hybrid` supports π through d = 10,000,000,000. It uses temporary file mappings without saving series checkpoints. For A MiB available, the soft heap budget defaults to min(36 × 1024, max(floor(A/2), A − 18 × 1024)) MiB. Unknown availability gives zero. On Windows, availability is the smaller of free physical and free commit memory. `PIFORGE_RAM_MIB` accepts 0 through 1,048,576. Rust heap blocks of at least 64 KiB count against the budget. Eligible blocks from 8 MiB upward can spill to disk when they exceed it. `PIFORGE_MAP_MIB` sets this threshold from 1 through 1,024 MiB.

The allocator can fall back to the heap if mapping fails. Native scratch, smaller allocations and OS caching also affect physical memory use. Peak mapped bytes measure simultaneous reservations. Actual SSD writes depend on paging. For `--hybrid --plan`, allow roughly 16d bytes of scratch, or 24d with `--verify` or `--check`, plus output space. At 10 billion places these estimates are 160 GB and 240 GB. Actual peaks vary.

## A bound for the discarded π tail

For k ≥ 2, the ratio of the linear factors (A+Bk)/(A+B(k−1)) is below k/(k−1). Divide p(k) by its leading monomial, either 72k³ or 32k³. The result is at most

```text
(1 − 3/(4k))(1 − 1/(2k)) ≤ 1 − 1/k.
```

Thus u(k)/u(k−1) < 1/R where R is c divided by the leading coefficient of p. The tests verify R^1000 > 10^h with integer powers.

| Formula | R | h | Upper bound on u(1) | Lower bound on S and S_n | Upper bound on K |
|---|---:|---:|---:|---:|---:|
| Chudnovsky | 151,931,373,056,000 | 14,181 | 3 × 10⁻⁷ | 10⁷ | 5 × 10⁷ |
| Ramanujan | 96,059,601 | 7,982 | 3 × 10⁻⁵ | 1000 | 3500 |

The first omitted term is at most u(1) R^(1−n). This bounds the alternating tail directly. For Ramanujan, multiply by 1/(1−1/R) to bound the positive tail. Substitution into the scaled error E = 10^w K |S−S_n| / (S S_n) gives

```text
Chudnovsky   E < 23 × 10^(w − 14.181n)
Ramanujan    E < 11 × 10^(w −  7.982n).
```

At n₁ these bounds are at most 0.023 and 0.11. For n₀, use the same tail argument with the weaker ratios 10⁻¹⁴ and 10⁻⁷. It gives E < 15 × 10^(w−14n₀) ≤ 0.15 and E < 1.4 × 10^(w−7n₀) ≤ 0.14 respectively. Either count therefore suffices, even at small w.

## Certifying the requested truncation

Write K = a √D / b as in the table. For a decimal scale, used for small results, text prefixes and decimal offsets, the engine computes

```text
s = floor(sqrt(D × 10^(2w)))
y = floor(a s Q' / (b T'))
```

For the final division only, the program may discard the same number of low binary words from Q and T. It checks the high and low parts against the original residues. Let Q′ and T′ denote the retained integers. With no shift this step is exact. Otherwise Q′ has at least ceil(3.322w / 64) + 2 limbs, giving Q′ ≥ 2^64 × 10^w. Because T ≥ Q, T′ ≥ Q′. Write the original ratio as (Q′ + u)/(T′ + v) for 0 ≤ u,v < 1. The relative change is at most 1/Q′ + 1/T′. The scaled approximation before this step is below 4 × 10^w, so shifting contributes at most 8 / 2^64 absolute error.

Replacing the scaled square root by its floor adds an error of less than a/(b S_n). That is below 0.043 for Chudnovsky and 0.25 for Ramanujan. The combined error before the last floor is below 0.15 + 0.25 + 8 / 2^64 < 1. Consequently floor(π × 10^w) belongs to {y−1, y, y+1}.

Dropping g digits yields the same prefix for all three integers unless the guard digits are all zeros or all nines. PiForge starts with 16 guards and retries either ambiguous case with 32, 64, 128 and finally 256. Persistent ambiguity stops the calculation without publishing a result.

### Direct binary calculation of a full prefix

For a full π calculation with 100,000 ≤ w ≤ 10,000,000,256 and no input prefix, the engine keeps the root and quotient in packed 64-bit binary words. Let L be the next power of two at or above ceil(w/384), W = L ceil(w/L), and p the next multiple of 64 at or above ceil(3.322W) + 64. Thus 2^p ≥ 2^64 × 10^W. Extra digits on the right simplify balanced splitting. Only the guards at the requested precision determine acceptance.

```text
s = floor(sqrt(D × 2^(2p)))
y = floor(a s Q′ / (b T′))
```

The ratio retains at least the previous word count. The binary inverse root uses n = p + 64 and proposes floor(V D / 2^64) using the recurrence below. Its error before flooring is below 2D/2^64. Write m = p/64. The near root squared must have top word D−1 at index 2m and all ones from m+1 through 2m−1, because both D are nonsquares and 0 < D 2^(2p) − s² < 2^(p+64). The engine checks those words, then obtains the remainder by negating the lower m+1 words in place. It allows one correction and requires 0 ≤ r ≤ 2s. It checks the root and division identities against both audit primes. A single-use division releases its reciprocal before constructing the trial product.

Remove the integer 3 from y/2^p. At each split of an n = 2k digit fraction Y/2^p write

```text
Y × 5^k = H × 2^(p−k) + R,    0 ≤ R < 2^(p−k).
c = bits(5^k) + k + 32
r = p − k − c
R = Z × 2^r + lost,    0 ≤ lost < 2^r.
```

The child on the left represents H. Center it by adjusting 128 units as in the scaled tree below, using the leading bit of Z to choose the sign. The right child Z/2^c continues the same split. The product can omit bits of Y at positions p−k and higher when computing R. For each audit modulus compute H from the original residue of Y, k, Z and all discarded low bits. Division by 2^(p−k) is multiplication by the corresponding power of the inverse of two. Compare the actual digits of the entire left block against these residues. The last leaf is checked by a direct small integer product and shift.

Only the rightmost path truncates an uncentered fraction. Each truncation loses less than 10^k/2^c ≤ 2⁻³² units at the padded decimal position W. There are at most 25 levels through 10B plus guards. The floor operations for the binary root and quotient contribute less than 1.25 × 2⁻⁶⁴ at position w. Including the series tail and ratio trimming, the total error before the final decimal floor is below 0.151. The same guard rule applies.

**Native speed test.** Workers convert the same digits into temporary blocks of at most 524,288 bytes and combine block residues in positional order. For a cross-check, the engine also sums contributions modulo 2⁶¹−1 through the exact requested position, including the integer part and excluding guards and padding. Selected sizes have a reference residue, from directed MPFR computations at 100K, 1M and 10M or independent π reference runs at 100M and 10B. These checks supplement the two per-run modular audits. The speed test retains the guards and checks the reference prefix but does not return a partial digit file.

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
- The program checks the remainder ranges for square root and division and verifies the corresponding identities modulo both primes. It compares the converted decimal digits with the binary integer using the same primes. Workers audit independent blocks, weighting each by its position in base 10 or base 2⁶⁴. Since 2⁶⁴ reduces to 8 and 248 respectively, a worker can accumulate seven limbs at a time in a 128-bit integer before reducing.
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

For CUDA squares, both factors share the same host input and a device-to-device copy supplies the second operand. When there are at least two workers and 131,072 combined input words, the CPU can compute input residues in parallel with the device operation. Only the transfer branch holds the driver lock. Oversized products can feed eligible subproducts to the device. Each accepted product still requires a modular check.

The device workspace requires 32N bytes, at most 2 GiB. CUDA uses at most half the free memory reported at startup. OpenCL caps the workspace at half the reported global memory and respects the largest single allocation. Calibration compares complete sample products with the CPU and sets a size threshold and queue budget. The budget limits both simultaneous reservations and total transform points. Its depth is the integer CPU-to-GPU time ratio clamped to one through four, capped at two with at least eight CPU workers. For a request of N points, the total reserved points including this request cannot exceed N times the depth. This prevents successively larger products from occupying an unbounded number of workers. Ordinary cutoffs are 8192, 32768 or 131072 words. At 3M places and above, the second test operand has 17 extra words when the larger transform fits. That probe measures the cost of crossing a power-of-two boundary. If the queue fills, workers can compute products on the CPU. With explicit GPU selection, the final Chudnovsky numerator product bypasses the queue and size thresholds when it fits the device.

## Fixed-point root and division

Full prefixes use the binary root above for 100,000 ≤ w ≤ 10,000,000,256. With GMP active, other π jobs in this range use a decimal fixed-point root. Chudnovsky can also use it with an active GPU from w = 100,000. Individual products can run on the CPU when a larger operation exceeds device capacity. Both iterations below use a direct base case at n ≤ 131,072 bits and otherwise recurse at m = ceil(n/2) + 16.

### Root

Let A = 10^w, F = 10005 for Chudnovsky or 200 for Ramanujan, and n = bits(A) + 64. The base estimate of 2^n / √F is the integer square root of floor(2^(2n) / F). At higher precision, let v be the recursive result at m bits. Separating the exact leading part of Newton's update keeps the second product small.

```text
Δ = 2^(2m) − F v²
V = v × 2^(n−m) + floor(v Δ / 2^(3m+1−n))
```

The estimate stays below or equal to the target. If 0 ≤ 2^m / √F − v < 2, expanding the update bounds its error before flooring by 6 √F × 2^(n−2m) < 1. Flooring costs less than one, so the error stays below two by induction.

PiForge proposes s = floor(V F 5^w / 2^(n−w)) and computes r = F (5^w)² 2^(2w) − s². The inverse-root error costs less than 2F / 2^64 before flooring. At most one increment of s is needed, subtracting 2s + 1 from r using the old s. Acceptance requires 0 ≤ r ≤ 2s. The audit also checks the identity modulo both primes.

### Division

For a positive b-bit divisor d with b ≥ 64 and dividend x < 2^(2b), set D = d × 2^64 and n = b + 64. Approximate 2^(2n) / D from below, using integer division at the base case. Let v be the reciprocal computed recursively for the leading m bits of D.

```text
Δ = 2^(n+m) − D v
C = floor(Δ / 2^(m−8))
I = v × 2^(n−m) + floor(v C / 2^(m+8))
```

The correction can be negative. Both floors then round its magnitude upward. Keeping eight additional bits in C limits the error of the first truncation to 2⁻⁷ in I because v ≤ 2^(m+1).

The base case loses less than one unit. Taking the leading m bits of D raises the exact lower-precision reciprocal by less than four units, so by induction v differs from 2^(n+m)/D by at most four. Before truncating, Newton's update undershoots the target by at most 16 × 2^(n−2m). Including both floors, the error is below 16 × 2⁻³² + 2⁻⁷ + 1 < 2.

PiForge proposes q = floor(floor(x / 2^(b−64)) I / 2^(b+128)). The discarded dividend bits and reciprocal error together cost less than 2⁻⁶² before the last floor. Compute r = x − q d and, if r ≥ d, increment q once and subtract d from r. Acceptance requires 0 ≤ r < d. The final π division uses this method for eligible Chudnovsky GPU runs and for large dividends above 2³⁰ bits with GMP, subject to the operand bounds and at least floor(w/2) fractional columns including guards. Other runs use direct integer division.

## Parallel decimal conversion

For at least 100,000 fractional columns including guards, PiForge uses a [scaled remainder tree](https://www.numberworld.org/y-cruncher/internals/radix-conversion.html). For W digit columns, choose the smallest power of two L ≥ ceil(W/384) and give each leaf ceil(W/L) digits. The excess leading positions are virtual zeros.

When starting from a decimal-scaled integer, the first split divides by 10^k, where k is half the padded width. To check the remainder, multiply the quotient by 5^k and shift left by k. The two halves share one reciprocal. Above 500 million columns, the engine normalizes them in sequence. It releases the divisor and reciprocal before allocating the W-byte output buffer.

### Starting with a safe margin

For a block of n digits holding the integer X, set p = bits(10^n) + 32 and represent its decimal fraction by the integer Y with

```text
Y / 2^p = (X + e) / 10^n,    0 < e < 1.
```

Changing Y by one changes the local offset e by δ = 10^n / 2^p, with 2⁻³³ ≤ δ < 2⁻³². For each initial half use Y = floor((2X+1) I / 2^(p+1)). Here I approximates 2^(2p) / 10^n from below. The CPU can obtain its floor directly as floor(2^(2p−n) / 5^n). The Newton method above loses less than two units. Including the floor of Y, the initial e differs from 1/2 by less than 2⁻³⁰.

### Preserving every digit

For n = 2k, write X = A × 10^k + B, with 0 ≤ B < 10^k. Then

```text
Y × 5^k / 2^(p−k) = A + (B + e)/10^k.
```

For the low child, only the fractional part matters. Reducing Y modulo 2^(p−k) before multiplying by 5^k changes the expression by an integer, preserving both the fraction and its leading bit. Truncate the fraction to the child precision. This decreases its offset by less than 2⁻³². The same fractional part is the high child's offset before rounding. Its leading bit tells which side of 1/2 it occupies. Truncate the original Y/2^p to the child precision, then add 128 units for the lower half or subtract 128 for the upper half. This places the high child's offset at least 127 × 2⁻³³ from either boundary. Even 44 successive low-child steps, more than the supported maximum requires, cannot erase that margin. Long runs of zeros and nines therefore stay on the correct side of each boundary.

At leaves of up to 384 digits, the CPU left-aligns the binary fraction on a 64-bit word boundary and multiplies by powers of ten to extract up to 19 digits per pass. Workers write directly to disjoint slices of the output. A leaf overlapping virtual padding checks the omitted digits for zero in a local buffer. Progress counts only requested fractional positions.

For a full wide π result on the decimal-scaled path the buffer starts with `03`, reserving one real column for the decimal point. The extra zero preserves the integer for the modular audit. After checking both residues and the guards, PiForge replaces `03` with `3.` in place. A fractional slice needs no such prefix.
