// Compile the shipped compute kernels under the Metal 2.3 language profile.
// The physical GPU sets resource requirements. An M5 run cannot emulate M1.
#import <Metal/Metal.h>
#import <Foundation/Foundation.h>
#include <algorithm>
#include <cstdio>

namespace {
struct Limits {
    NSUInteger buffers=0, textures=0, samplers=0, threads=0, memory=0;
    void merge(const Limits &o) {
        buffers=std::max(buffers,o.buffers);
        textures=std::max(textures,o.textures);
        samplers=std::max(samplers,o.samplers);
        threads=std::max(threads,o.threads);
        memory=std::max(memory,o.memory);
    }

    NSDictionary *report() const {
        return @{@"bufferSlotSpan":@(buffers),@"textureSlotSpan":@(textures),
                 @"samplerSlotSpanIncludingInline":@(samplers),@"threadsPerGroup":@(threads),
                 @"staticThreadgroupBytes":@(memory)};
    }
};

// Apple Metal feature tables, Apple7. Enforce the physical device's tighter limits too.
constexpr Limits apple7 = {31,128,16,1024,32768};

static bool check(id<MTLDevice> gpu, NSString *folder, NSDictionary *row, NSUInteger index,
                  Limits &maxima, NSMutableDictionary *summary) {
    NSArray *group=row[@"thread_group"];
    if (![group isKindOfClass:NSArray.class] || group.count!=3 || row[@"failed"]) return false;
    auto dims=gpu.maxThreadsPerThreadgroup;
    NSUInteger x=[group[0] unsignedIntegerValue], y=[group[1] unsignedIntegerValue],
               z=[group[2] unsignedIntegerValue];
    if (!x || !y || !z || x>dims.width || y>dims.height || z>dims.depth) return false;
    NSString *file=[NSString stringWithFormat:@"%lu.metal",(unsigned long)index];
    NSError *error=nil;
    NSString *src=[NSString stringWithContentsOfFile:[folder stringByAppendingPathComponent:file]
                                            encoding:NSUTF8StringEncoding error:&error];
    MTLCompileOptions *options=[MTLCompileOptions new];
    options.languageVersion=MTLLanguageVersion2_3;
    id<MTLLibrary> lib=src ? [gpu newLibraryWithSource:src options:options error:&error] : nil;
    id<MTLFunction> fn=[lib newFunctionWithName:(row[@"entry"] ?: @"main0")];
    MTLComputePipelineReflection *reflection=nil;
    id<MTLComputePipelineState> pso=fn ? [gpu newComputePipelineStateWithFunction:fn
                            options:MTLPipelineOptionBindingInfo reflection:&reflection error:&error] : nil;
    if (!pso || !reflection) {
        NSLog(@"%@ %@ %@",row[@"asset"],file,error);
        return false;
    }
    Limits usage;
    usage.threads=x*y*z;
    usage.memory=pso.staticThreadgroupMemoryLength;
    // Older M1 installations can use the arguments property on macOS 11 and 12.
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    for (MTLArgument *arg in reflection.arguments) {
        switch(arg.type) {
            case MTLArgumentTypeBuffer:
                usage.buffers=std::max(usage.buffers,arg.index+arg.arrayLength);
                break;
            case MTLArgumentTypeTexture:
                usage.textures=std::max(usage.textures,arg.index+arg.arrayLength);
                break;
            case MTLArgumentTypeSampler:
                usage.samplers=std::max(usage.samplers,arg.index+arg.arrayLength);
                break;
            default: break;
        }
    }
#pragma clang diagnostic pop
    usage.samplers += [src componentsSeparatedByString:@"constexpr sampler "].count-1;
    maxima.merge(usage);
    summary[@"requirements"]=usage.report();
    summary[@"pipelineMaxThreads"]=@(pso.maxTotalThreadsPerThreadgroup);
    return usage.threads<=std::min(pso.maxTotalThreadsPerThreadgroup,apple7.threads)
        && usage.memory<=std::min(gpu.maxThreadgroupMemoryLength,apple7.memory)
        && usage.buffers<=apple7.buffers && usage.textures<=apple7.textures
        && usage.samplers<=apple7.samplers;
}
} // namespace

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc!=2) { fprintf(stderr,"Usage: metal_audit <compute directory>\n"); return 2; }
        id<MTLDevice> device=MTLCreateSystemDefaultDevice();
        if (!device) { fprintf(stderr,"No Metal device available\n"); return 2; }
        NSString *dir=[NSString stringWithUTF8String:argv[1]];
        NSData *data=[NSData dataWithContentsOfFile:[dir stringByAppendingPathComponent:@"programs.json"]];
        NSArray *rows=data ? [NSJSONSerialization JSONObjectWithData:data options:0 error:nil] : nil;
        // A game can have no compute shaders. The engine is audited separately.
        if (![rows isKindOfClass:NSArray.class]) return 2;
        NSMutableArray *results=[NSMutableArray array];
        Limits maxima;
        NSUInteger passed=0;
        for (NSDictionary *row in rows) @autoreleasepool {
            NSMutableDictionary *r=[@{@"asset":row[@"asset"],@"kernel":row[@"kernel"],
                 @"id":@(results.count)} mutableCopy];
            bool ok=check(device,dir,row,results.count,maxima,r);
            r[@"passed"]=@(ok);
            if (ok) ++passed;
            [results addObject:r];
        }
        NSDictionary *report=@{@"device":device.name,@"msl":@"2.3",
             @"physicalM1":[NSNumber numberWithBool:[device.name hasPrefix:@"Apple M1 "] ||
                                                [device.name isEqual:@"Apple M1"]],
             @"unifiedMemory":@(device.hasUnifiedMemory),
             @"apple7OrLater":@([device supportsFamily:MTLGPUFamilyApple7]),
             @"bcCompression":@(device.supportsBCTextureCompression),
             @"readWriteTextureTier":@(device.readWriteTextureSupport),
             @"systemMemoryBytes":@(NSProcessInfo.processInfo.physicalMemory),
             @"apple7Ceilings":apple7.report(),@"observedMaxima":maxima.report(),
             @"passed":@(passed),@"total":@(rows.count),@"pipelines":results};
        NSData *json=[NSJSONSerialization dataWithJSONObject:report
                      options:NSJSONWritingPrettyPrinted|NSJSONWritingSortedKeys error:nil];
        if (!json) return 2;
        [[NSFileHandle fileHandleWithStandardOutput] writeData:json];
        return passed==rows.count && [device supportsFamily:MTLGPUFamilyApple7] ? 0 : 1;
    }
}
