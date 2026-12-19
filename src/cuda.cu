// Native CUDA entry points for the same exact integer NTT used by OpenCL.
// ntt.cl is compiled as inlined device functions. Local selects block-relative
// indexing for the fused stages in shared memory.
typedef unsigned int uint;
typedef unsigned long long Word;
static_assert(sizeof(Word) == 8 && sizeof(uint2) == 8 && sizeof(uint4) == 16, "unexpected CUDA ABI");

namespace exact {
#define ulong Word
#define mul_hi(a,b) __umulhi((a), (b))
#define __kernel template <bool Local = false> __device__ __forceinline__
#define __global
#define inline __device__ __forceinline__
#define get_global_id(dim) (threadIdx.x + (Local ? 0u : blockIdx.x * blockDim.x))
#include "ntt.cl"
#undef get_global_id
#undef inline
#undef __global
#undef __kernel
#undef mul_hi
#undef ulong
} // namespace exact

// All launches are exact powers of two, with no partially populated blocks.
extern "C" __global__ void make_roots(uint4 *roots, uint size) {
    exact::make_roots<>(roots, size);
}

extern "C" __global__ void unpack(const Word *io, uint4 *data, uint a, uint b) {
    exact::unpack<>(io, data, a, b);
}

extern "C" __global__ void forward(uint4 *data, const uint4 *roots, uint h, uint step) {
    exact::forward<>(data, roots, h, step);
}

extern "C" __global__ void pointwise(const uint4 *data, uint2 *io) {
    exact::pointwise<>(data, io);
}

extern "C" __global__ void inverse(uint2 *io, const uint4 *roots, uint h, uint step) {
    exact::inverse<>(io, roots, h, step);
}

extern "C" __global__ void reconstruct(uint2 *io, uint size) {
    exact::reconstruct<>(io, size);
}

// One block processes 512 points. The inner nine stages of each transform
// have no dependencies outside that tile. Fusing them with the product
// eliminates 18 kernel launches and their round trips through global memory.
extern "C" __global__ void fused(const uint4 *data, uint2 *io, const uint4 *roots, uint capacity) {
    __shared__ uint4 inputs[512];
    __shared__ uint2 outputs[512];
    const uint t = threadIdx.x;
    const uint i = blockIdx.x * 512u + t;
    inputs[t] = data[i];
    inputs[t + 256u] = data[i + 256u];
    __syncthreads();
    #pragma unroll 1
    for (uint h = 256u; h > 0u; h >>= 1) {
        exact::forward<true>(inputs, roots, h, capacity / (2u*h));
        __syncthreads();
    }
    exact::pointwise<true>(inputs, outputs);
    exact::pointwise<true>(inputs + 256, outputs + 256);
    __syncthreads();
    #pragma unroll 1
    for (uint h = 1u; h <= 256u; h <<= 1) {
        exact::inverse<true>(outputs, roots, h, capacity / (2u*h));
        __syncthreads();
    }
    io[i] = outputs[t];
    io[i + 256u] = outputs[t + 256u];
}

// Transfer packed results and byte flags instead of four coefficients per limb.
extern "C" __global__ void pack_limbs(const Word *src, Word *dst, uint words, Word limit) {
    exact::pack_limbs<>(src, dst, words, limit);
}
