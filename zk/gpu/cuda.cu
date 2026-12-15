#include <cuda_runtime.h>
#include <cstdio>
#include <cstdlib>
#include "bucket.h"

static void check(cudaError_t result)
{
    if (result != cudaSuccess) {
        std::fprintf(stderr, "CUDA MSM failed: %s\n", cudaGetErrorString(result));
        std::exit(1);
    }
}

template <class T> static T* upload(const T* source, size_t count)
{
    T* buffer;
    check(cudaMalloc(&buffer, count * sizeof(T)));
    check(cudaMemcpy(buffer, source, count * sizeof(T), cudaMemcpyHostToDevice));
    return buffer;
}

__global__ void accumulate(const Affine* bases, const unsigned* indices, const Job* jobs,
                           size_t count, Jacobian* output)
{
    size_t i = blockIdx.x * blockDim.x + threadIdx.x;
    if (i < count) output[i] = bucket(bases, indices, jobs[i]);
}

void sum_buckets(const Affine* bases, size_t n, const unsigned* indices, size_t count,
                 const Job* jobs, size_t jobs_count, Jacobian* output)
{
    auto b = upload(bases, n);
    auto s = upload(indices, count);
    auto j = upload(jobs, jobs_count);
    Jacobian* out;
    check(cudaMalloc(&out, jobs_count * sizeof(Jacobian)));
    accumulate<<<(jobs_count + 127) / 128, 128>>>(b, s, j, jobs_count, out);
    check(cudaGetLastError());
    check(cudaMemcpy(output, out, jobs_count * sizeof(Jacobian), cudaMemcpyDeviceToHost));
    check(cudaFree(out));
    check(cudaFree(j));
    check(cudaFree(s));
    check(cudaFree(b));
    std::fprintf(stderr, "sparq-msm=cuda\n");
}
