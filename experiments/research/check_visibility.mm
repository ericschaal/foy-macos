// Standalone GPU Instancer visibility fixture for build 26728037.
// Args: archived SPIR-V and MetalPort probe directories, each with programs.json.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <algorithm>
#include <vector>

static bool test(id<MTLDevice> device, id<MTLCommandQueue> queue,
                 NSString *folder, bool metalport, unsigned levels) {
    NSString *index = [folder stringByAppendingPathComponent:@"programs.json"];
    NSData *data = [NSData dataWithContentsOfFile:index];
    if (!data) return false;
    NSArray *rows = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
    unsigned idNumber = 80 + levels;
    if (rows.count <= idNumber) return false;
    NSDictionary *row = rows[idNumber];
    NSString *name = [NSString stringWithFormat:@"CSInstancedRenderingVisibilityKernelLOD%u", levels-1];
    if (![row[@"kernel"] isEqual:name] || ![row[@"path_id"] isEqual:@8847] ||
        ![row[@"thread_group"] isEqual:@[@512, @1, @1]]) return false;
    NSError *error = nil;
    NSString *path = [folder stringByAppendingPathComponent:[NSString stringWithFormat:@"%u.metal", idNumber]];
    NSString *source = [NSString stringWithContentsOfFile:path encoding:NSUTF8StringEncoding error:&error];
    MTLCompileOptions *options = [MTLCompileOptions new];
    options.languageVersion = MTLLanguageVersion2_3;
    id<MTLLibrary> lib = source ? [device newLibraryWithSource:source options:options error:&error] : nil;
    id<MTLFunction> fn = [lib newFunctionWithName:(metalport ? @"computeMain" : @"main0")];
    id<MTLComputePipelineState> pipeline = fn ? [device newComputePipelineStateWithFunction:fn error:&error] : nil;
    if (!pipeline || pipeline.maxTotalThreadsPerThreadgroup < 512) {
        NSLog(@"%@ %@", name, error);
        return false;
    }

    // Include a partially occupied last group. All allocated slots have guard space.
    constexpr unsigned count = 1031, capacity = 1536, shift = 2, lane = 1;
    unsigned globals[4] = {count, shift, lane, 0};
    std::vector<unsigned> input(4 * capacity, 0);
    std::vector<unsigned> expected[3];
    for (unsigned i = 0; i < capacity; ++i) {
        unsigned value = (i * 3 + 1) % 7;
        input[4*i + lane] = value;
        if (i < count && value >= shift && value < shift + levels)
            expected[value - shift].push_back(i);
    }
    id<MTLCommandBuffer> cmd = [queue commandBuffer];
    id<MTLComputeCommandEncoder> encoder = [cmd computeCommandEncoder];
    if (!encoder) return false;
    [encoder setComputePipelineState:pipeline];
    [encoder setBytes:globals length:sizeof(globals) atIndex:(metalport ? levels + 1 : 0)];
    auto storage = MTLResourceStorageModeShared;
    id<MTLBuffer> src = [device newBufferWithBytes:input.data() length:input.size()*4 options:storage];
    if (!src) return false;
    [encoder setBuffer:src offset:0 atIndex:(metalport ? 0 : 1)];
    id<MTLBuffer> output[3], counter[3];
    for (unsigned j = 0; j < levels; ++j) {
        unsigned slot = j + (metalport ? 1 : 2), countSlot = levels + 2 + j;
        if (metalport) {
            NSArray *bindings = row[@"counters"];
            if (bindings.count != levels || [bindings[j][@"buffer"] unsignedIntValue] != slot ||
                [bindings[j][@"counter"] unsignedIntValue] != countSlot) return false;
        }
        output[j] = [device newBufferWithLength:capacity * 4 options:storage];
        counter[j] = [device newBufferWithLength:4 options:storage];
        if (!output[j] || !counter[j]) return false;
        memset(output[j].contents, 0xff, capacity * 4);
        memset(counter[j].contents, 0, 4);
        [encoder setBuffer:output[j] offset:0 atIndex:slot];
        [encoder setBuffer:counter[j] offset:0 atIndex:countSlot];
    }
    [encoder dispatchThreadgroups:MTLSizeMake(capacity / 512, 1, 1)
            threadsPerThreadgroup:MTLSizeMake(512, 1, 1)];
    [encoder endEncoding];
    [cmd commit];
    [cmd waitUntilCompleted];
    if (cmd.status != MTLCommandBufferStatusCompleted) return false;
    for (unsigned j = 0; j < levels; ++j) {
        unsigned n = *static_cast<unsigned *>(counter[j].contents);
        if (n != expected[j].size()) return false;
        auto start = static_cast<unsigned *>(output[j].contents);
        std::vector<unsigned> actual(start, start + n);
        std::sort(actual.begin(), actual.end()); // Atomic append order may vary.
        if (actual != expected[j] || !std::all_of(start+n, start+capacity,
                                                 [](unsigned v){ return v == UINT32_MAX; })) return false;
    }
    printf("%s LOD%u passed for %u inputs\n", metalport ? "MetalPort" : "SPIRV-Cross", levels-1, count);
    return true;
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc != 3) return 2;
        id<MTLDevice> device = MTLCreateSystemDefaultDevice();
        id<MTLCommandQueue> queue = [device newCommandQueue];
        if (!queue) return 2;
        for (int i = 1; i <= 2; ++i)
            for (unsigned levels = 1; levels <= 3; ++levels)
                if (!test(device, queue, [NSString stringWithUTF8String:argv[i]], i == 2, levels)) {
                    fprintf(stderr, "Failed directory %d, LOD%u\n", i, levels-1);
                    return 1;
                }
    }
    return 0;
}
