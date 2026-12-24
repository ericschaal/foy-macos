// Link synthetic point and triangle pipelines with real packaged MSL. No draw commands.
#import "metal_source.h"

typedef NSCache<NSString *, id<MTLFunction>> FunctionCache;

// Reject malformed or repeated indices before subscripting Metal descriptors.
static BOOL validSlots(NSArray *slots, NSUInteger limit) {
    if (![slots isKindOfClass:NSArray.class] || slots.count > limit) return NO;
    NSUInteger used = 0;
    for (NSArray *entry in slots) {
        if (![entry isKindOfClass:NSArray.class] || entry.count != 2 ||
            ![entry[0] isKindOfClass:NSString.class] || ![entry[1] isKindOfClass:NSNumber.class]) return NO;
        if (CFGetTypeID((__bridge CFTypeRef)entry[1]) == CFBooleanGetTypeID()) return NO;
        NSUInteger i = [entry[1] unsignedIntegerValue];
        if (i >= limit || ![entry[1] isEqual:@(i)] || (used & (1UL << i))) return NO;
        used |= 1UL << i;
    }
    return YES;
}

static BOOL validJob(NSArray *job) {
    return [job isKindOfClass:NSArray.class] && job.count == 6 &&
        [job[0] isKindOfClass:NSString.class] && [job[1] isKindOfClass:NSString.class] &&
        [job[2] isKindOfClass:NSString.class] && validSlots(job[3], 31) && validSlots(job[4], 8) &&
        (job[5] == (__bridge id)kCFBooleanTrue || job[5] == (__bridge id)kCFBooleanFalse);
}

static NSString *stage(id<MTLDevice> device, MTLCompileOptions *options,
                       FunctionCache *cache, NSDictionary *targets, NSString *sha, MTLFunctionType type,
                       id<MTLFunction> *result) {
    id<MTLFunction> function = [cache objectForKey:sha];
    if (!function) {
        NSString *issue = compileTarget(device, options, @"msl", sha, targets[sha], NO, &function);
        if (issue) return issue;
        [cache setObject:function forKey:sha];
    }
    if (function.functionType != type) return @"Unexpected cached shader stage";
    *result = function;
    return nil;
}

static NSString *linkPair(id<MTLDevice> device, MTLCompileOptions *options,
                          FunctionCache *cache, NSDictionary *targets, NSArray *request) {
    id<MTLFunction> vs = nil, fs = nil;
    NSString *issue = stage(device, options, cache, targets, request[1], MTLFunctionTypeVertex, &vs);
    if (issue) return issue;
    issue = stage(device, options, cache, targets, request[2], MTLFunctionTypeFragment, &fs);
    if (issue) return issue;
    NSError *error = nil;
    MTLRenderPipelineDescriptor *pipeline = [MTLRenderPipelineDescriptor new];
    pipeline.vertexFunction = vs;
    pipeline.fragmentFunction = fs;

    MTLVertexDescriptor *vertex = [MTLVertexDescriptor vertexDescriptor];
    NSUInteger stride = 0;
    for (NSArray *attribute in request[3]) {
        NSUInteger i = [attribute[1] unsignedIntegerValue];
        NSString *kind = attribute[0];
        MTLVertexFormat format;
        if ([kind isEqual:@"float4"]) format = MTLVertexFormatFloat4;
        else if ([kind isEqual:@"uint4"]) format = MTLVertexFormatUInt4;
        else if ([kind isEqual:@"int4"]) format = MTLVertexFormatInt4;
        else if ([kind isEqual:@"float3"]) format = MTLVertexFormatFloat3;
        else if ([kind isEqual:@"float2"]) format = MTLVertexFormatFloat2;
        else if ([kind isEqual:@"float"]) format = MTLVertexFormatFloat;
        else return @"Unexpected vertex attribute";
        vertex.attributes[i].format = format;
        vertex.attributes[i].offset = stride;
        vertex.attributes[i].bufferIndex = 30;
        stride += 16;
    }
    if (stride) {
        vertex.layouts[30].stride = stride;
        pipeline.vertexDescriptor = vertex;
    }
    pipeline.inputPrimitiveTopology = [request[5] boolValue] ? MTLPrimitiveTopologyClassPoint
                                                            : MTLPrimitiveTopologyClassTriangle;
    pipeline.depthAttachmentPixelFormat = MTLPixelFormatDepth32Float;
    for (NSArray *output in request[4]) {
        NSUInteger i = [output[1] unsignedIntegerValue];
        NSString *kind = output[0];
        MTLPixelFormat format;
        if ([kind isEqual:@"float4"]) format = MTLPixelFormatRGBA16Float;
        else if ([kind isEqual:@"uint4"]) format = MTLPixelFormatRGBA32Uint;
        else if ([kind isEqual:@"int4"]) format = MTLPixelFormatRGBA32Sint;
        else if ([kind isEqual:@"float2"]) format = MTLPixelFormatRG16Float;
        else if ([kind isEqual:@"float"]) format = MTLPixelFormatR16Float;
        else if ([kind isEqual:@"rgb11"]) format = MTLPixelFormatRG11B10Float;
        else if ([kind isEqual:@"rgba8"]) format = MTLPixelFormatRGBA8Unorm;
        else if ([kind isEqual:@"bgra8"]) format = MTLPixelFormatBGRA8Unorm;
        else return @"Unexpected fragment output";
        pipeline.colorAttachments[i].pixelFormat = format;
    }
    id<MTLRenderPipelineState> state = [device newRenderPipelineStateWithDescriptor:pipeline error:&error];
    return state ? nil : (error.localizedDescription ?: @"Metal pipeline link failed");
}

int main(void) {
    @autoreleasepool {
        id<MTLDevice> device = MTLCreateSystemDefaultDevice();
        NSData *bytes = [NSData dataWithContentsOfFile:@"link-requests.json"];
        NSArray *jobs = bytes ? [NSJSONSerialization JSONObjectWithData:bytes options:0 error:NULL] : nil;
        NSString *digest = sourceDigest(bytes);
        if (!device || !digest || ![jobs isKindOfClass:NSArray.class] || !jobs.count) return 2;
        for (NSArray *job in jobs) {
            if (!validJob(job)) {
                fprintf(stderr, "Invalid Metal link request\n");
                return 2;
            }
        }
        NSDictionary *targets = shaderTargets(@"msl");
        if (!targets.count) return 2;
        // NSCache allows concurrent lookups. Racing misses only recompile a stage.
        // Always link each descriptor, including all target-format variants.
        FunctionCache *cache = [NSCache new];
        cache.countLimit = 128;
        __block NSUInteger done = 0, failed = 0;
        NSUInteger workers = 4;
        dispatch_apply(workers, dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^(size_t worker) {
            MTLCompileOptions *options = [MTLCompileOptions new];
            options.languageVersion = MTLLanguageVersion2_3;
            for (NSUInteger i = worker; i < jobs.count; i += workers) @autoreleasepool {
                NSArray *job = jobs[i];
                NSString *error = linkPair(device, options, cache, targets, job);
                NSDictionary *row = @{@"job":@(i), @"name":job[0], @"error":error ?: @"",
                                      @"requests_sha256":digest};
                NSData *line = [NSJSONSerialization dataWithJSONObject:row options:0 error:NULL];
                @synchronized (jobs) {
                    fwrite(line.bytes, 1, line.length, stdout);
                    putchar('\n');
                    if (error && ++failed <= 10)
                        fprintf(stderr, "%s %s\n", [job[0] UTF8String], error.UTF8String);
                    if (++done % 500 == 0 || done == jobs.count) {
                        fflush(stdout);
                        fprintf(stderr, "%lu/%lu linked, %lu failed\n", done, jobs.count, failed);
                    }
                }
            }
        });
        return failed ? 1 : 0;
    }
}
