// Exercise the exact device arithmetic without a GPU. The independent
// differential oracle is stock bb's safe MSM in --msm-test.
#include <cstdio>
#include "bucket.h"

void sum_buckets(const Affine* bases, size_t, const unsigned* indices, size_t,
                 const Job* jobs, size_t jobs_count, Jacobian* output)
{
    for (size_t i = 0; i < jobs_count; ++i) output[i] = bucket(bases, indices, jobs[i]);
    std::fprintf(stderr, "sparq-msm=reference\n");
}
