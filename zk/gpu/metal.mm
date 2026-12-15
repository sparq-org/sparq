#import <Metal/Metal.h>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include "bucket.h"
#include "library.h"

static void fail(NSString* message)
{
    std::fprintf(stderr, "Metal MSM failed: %s\n", message.UTF8String);
    std::exit(1);
}

struct Context {
    id<MTLDevice> device = MTLCreateSystemDefaultDevice();
    id<MTLCommandQueue> queue = [device newCommandQueue];
    id<MTLComputePipelineState> pipeline;

    Context()
    {
        if (!queue) fail(@"no Metal command queue");
        NSError* error = nil;
        auto bytes = dispatch_data_create(bucket_metallib, bucket_metallib_len, nullptr,
                                          DISPATCH_DATA_DESTRUCTOR_DEFAULT);
        auto library = [device newLibraryWithData:bytes error:&error];
        if (!library) fail(error.localizedDescription);
        auto function = [library newFunctionWithName:@"accumulate"];
        if (!function) fail(@"missing accumulate kernel");
        pipeline = [device newComputePipelineStateWithFunction:function error:&error];
        if (!pipeline) fail(error.localizedDescription);
    }
};

void sum_buckets(const Affine* bases, size_t n, const unsigned* indices, size_t count,
                 const Job* jobs, size_t jobs_count, Jacobian* output)
{
    @autoreleasepool {
        static Context ctx;
        auto upload = [&](const void* ptr, size_t length) {
            auto b = [ctx.device newBufferWithBytes:ptr length:length options:MTLResourceStorageModeShared];
            if (!b) fail(@"input allocation");
            return b;
        };
        auto out = [ctx.device newBufferWithLength:jobs_count * sizeof(Jacobian)
                                           options:MTLResourceStorageModeShared];
        auto cmd = [ctx.queue commandBuffer];
        auto encoder = [cmd computeCommandEncoder];
        if (!out || !encoder) fail(@"output allocation or command encoder");
        [encoder setComputePipelineState:ctx.pipeline];
        [encoder setBuffer:upload(bases, n * sizeof(Affine)) offset:0 atIndex:0];
        [encoder setBuffer:upload(indices, count * sizeof(unsigned)) offset:0 atIndex:1];
        [encoder setBuffer:upload(jobs, jobs_count * sizeof(Job)) offset:0 atIndex:2];
        [encoder setBuffer:out offset:0 atIndex:3];
        [encoder dispatchThreads:MTLSizeMake(jobs_count, 1, 1)
           threadsPerThreadgroup:MTLSizeMake(ctx.pipeline.threadExecutionWidth, 1, 1)];
        [encoder endEncoding];
        [cmd commit];
        [cmd waitUntilCompleted];
        if (cmd.status != MTLCommandBufferStatusCompleted) fail(cmd.error.localizedDescription);
        std::memcpy(output, out.contents, jobs_count * sizeof(Jacobian));
        std::fprintf(stderr, "sparq-msm=metal\n");
    }
}
