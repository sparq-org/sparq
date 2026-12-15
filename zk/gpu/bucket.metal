#include <metal_stdlib>
#include "bucket.h"

kernel void accumulate(device const Affine* bases [[buffer(0)]],
                       device const unsigned* indices [[buffer(1)]],
                       device const Job* jobs [[buffer(2)]],
                       device Jacobian* output [[buffer(3)]],
                       uint i [[thread_position_in_grid]])
{
    output[i] = bucket(bases, indices, jobs[i]);
}
