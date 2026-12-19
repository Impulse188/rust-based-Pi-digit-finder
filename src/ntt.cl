// Exact base-65536 convolution, OpenCL C 1.2. The queue is in order.
// The two primes support power-of-two transforms through 2^26.
// Each stage reads and writes disjoint pairs within that stage.
#define P 2013265921u
#define Q 1811939329u

inline uint reduce_once(uint x, uint p) {
    return x >= p ? x - p : x;
}

inline uint add_mod(uint a, uint b, uint p) {
    return reduce_once(a + b, p);
}

inline uint sub_mod(uint a, uint b, uint p) {
    return reduce_once(a + (p - b), p);
}

inline uint mul_mod(uint a, uint b, uint p) {
    return (uint)(((ulong)a * b) % p);
}

inline uint power_mod(uint a, uint e, uint p) {
    uint r = 1u;
    while (e != 0u) {
        if (e & 1u) r = mul_mod(r, a, p);
        a = mul_mod(a, a, p);
        e >>= 1;
    }
    return r;
}

// b_fast = floor(b * 2^32 / p). The quotient estimate is at most
// one too small. The unsigned low word is exact since 2p < 2^32.
inline uint shoup(uint a, uint b, uint b_fast, uint p) {
    return reduce_once(a * b - mul_hi(a, b_fast) * p, p);
}

__kernel void make_roots(__global uint4 *roots, uint size) {
    uint i = (uint)get_global_id(0);
    uint4 w;
    w.x = power_mod(31u, ((P - 1u) / size) * i, P);
    w.y = power_mod(13u, ((Q - 1u) / size) * i, Q);
    w.z = (uint)(((ulong)w.x << 32) / P);
    w.w = (uint)(((ulong)w.y << 32) / Q);
    roots[i] = w;
}

__kernel void unpack(__global const ulong *io, __global uint4 *data,
                     uint len_a, uint len_b) {
    uint i = (uint)get_global_id(0);
    uint word = i >> 2;
    uint shift = (i & 3u) * 16u;
    uint a = word < len_a ? (uint)(io[word] >> shift) & 65535u : 0u;
    uint b = word < len_b ? (uint)(io[len_a + word] >> shift) & 65535u : 0u;
    uint4 v;
    v.x = a; v.y = a; v.z = b; v.w = b;
    data[i] = v;
}

// Decimation in frequency for both inputs and both primes. Leave the
// spectra in bit-reversed order until the inverse restores natural order.
__kernel void forward(__global uint4 *data, __global const uint4 *roots,
                      uint h, uint step) {
    uint t = (uint)get_global_id(0);
    uint j = t & (h - 1u);
    uint i = 2u * t - j;
    uint4 a = data[i], b = data[i + h], w = roots[j * step];
    uint4 u, v;
    u.x = add_mod(a.x, b.x, P);
    u.y = add_mod(a.y, b.y, Q);
    u.z = add_mod(a.z, b.z, P);
    u.w = add_mod(a.w, b.w, Q);
    v.x = shoup(sub_mod(a.x, b.x, P), w.x, w.z, P);
    v.y = shoup(sub_mod(a.y, b.y, Q), w.y, w.w, Q);
    v.z = shoup(sub_mod(a.z, b.z, P), w.x, w.z, P);
    v.w = shoup(sub_mod(a.w, b.w, Q), w.y, w.w, Q);
    data[i] = u;
    data[i + h] = v;
}

__kernel void pointwise(__global const uint4 *data, __global uint2 *io) {
    uint i = (uint)get_global_id(0);
    uint4 a = data[i];
    uint2 v;
    v.x = mul_mod(a.x, a.z, P);
    v.y = mul_mod(a.y, a.w, Q);
    io[i] = v;
}

// Decimation in time. For j > 0, omega^(-j) = -omega^(h-j).
// The Shoup multiplier of p-b is the bitwise complement of that of b
// because the odd prime p does not divide b * 2^32 for 0 < b < p.
__kernel void inverse(__global uint2 *io, __global const uint4 *roots,
                      uint h, uint step) {
    uint t = (uint)get_global_id(0);
    uint j = t & (h - 1u);
    uint i = 2u * t - j;
    uint2 a = io[i], b = io[i + h];
    if (j != 0u) {
        uint4 w = roots[(h - j) * step];
        b.x = shoup(b.x, P - w.x, ~w.z, P);
        b.y = shoup(b.y, Q - w.y, ~w.w, Q);
    }
    uint2 u, v;
    u.x = add_mod(a.x, b.x, P);
    u.y = add_mod(a.y, b.y, Q);
    v.x = sub_mod(a.x, b.x, P);
    v.y = sub_mod(a.y, b.y, Q);
    io[i] = u;
    io[i + h] = v;
}

// n^(-1) = -(p-1)/n mod p. P^(-1) = -9 mod Q. For n <= 2^26,
// each coefficient is <= 2^25 * 65535^2 < P*Q. The CRT representative
// therefore equals the exact coefficient. The host propagates carries.
__kernel void reconstruct(__global uint2 *io, uint n) {
    uint i = (uint)get_global_id(0);
    uint2 v = io[i];
    uint x = mul_mod(v.x, P - (P - 1u) / n, P);
    uint y = mul_mod(v.y, Q - (Q - 1u) / n, Q);
    uint diff = sub_mod(reduce_once(x, Q), y, Q);
    uint k = mul_mod(diff, 9u, Q);
    ulong c = (ulong)x + (ulong)P * k;
    v.x = (uint)c;
    v.y = (uint)(c >> 32);
    io[i] = v;
}

// Pack four base-65536 convolution coefficients into one 64-bit limb.
// Write X_i = c[4i] + 2^16*c[4i+1] + ... = lo_i + 2^64*hi_i.
// Each thread adds hi_{i-1} to lo_i. Only that addition's overflow
// still needs to propagate across limbs. One byte per limb carries the
// overflow bit or an error sentinel; all-zero runs are cheap on the CPU.
// Both src and dst are sized for the full transform. Launch n/4 >= 8
// threads so even the final partial group of eight flags is initialized.
__kernel void pack_limbs(__global const ulong *src, __global ulong *dst,
                         uint words, ulong limit) {
    uint i = (uint)get_global_id(0);
    __global unsigned char *flags = (__global unsigned char *)(dst + words);
    if (i >= words) {
        flags[i] = 0;
        return;
    }
    uint j = i * 4u;
    ulong a = src[j], b = src[j+1], c = src[j+2], d = src[j+3];
    uint bad = (a > limit || b > limit || c > limit || d > limit);
    ulong carry = 0;
    if (i != 0u) {
        carry = src[j-4] >> 16;
        carry = (src[j-3] + carry) >> 16;
        carry = (src[j-2] + carry) >> 16;
        carry = (src[j-1] + carry) >> 16;
    }
    // Coefficients are below 2^57 and their incoming carries below 2^42.
    b += a >> 16;
    c += b >> 16;
    if (i + 1u == words && (d != 0 || (c >> 16) >= 65536u)) bad = 1u;
    d += c >> 16;
    ulong lo = (a & 65535u) | ((b & 65535u) << 16) |
               ((c & 65535u) << 32) | (d << 48);
    ulong value = lo + carry;
    dst[i] = value;
    flags[i] = bad ? 2u : (value < lo);
}
