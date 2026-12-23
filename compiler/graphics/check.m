// Compile each distinct packed shader on the Mac GPU. The working directory
// contains only the MSL source files for this run and the JSON manifest.
#import "metal_source.h"

// A prepass has no fragment partner. Link it once per source, including
// vertex programs that never appear in a matched graphics pair.
static NSString *linkPrepass(id<MTLDevice> device, id<MTLFunction> fn) {
    MTLRenderPipelineDescriptor *pipeline = [MTLRenderPipelineDescriptor new];
    pipeline.vertexFunction = fn;
    pipeline.rasterizationEnabled = NO;
    MTLVertexDescriptor *layout = [MTLVertexDescriptor vertexDescriptor];
    NSUInteger stride = 0;
    for (MTLVertexAttribute *input in fn.vertexAttributes) {
        if (!input.active) continue;
        if (input.attributeIndex >= 31) return @"Invalid vertex attribute index";
        MTLVertexAttributeDescriptor *attr = layout.attributes[input.attributeIndex];
        switch (input.attributeType) {
            case MTLDataTypeFloat4: attr.format = MTLVertexFormatFloat4; break;
            case MTLDataTypeInt4: attr.format = MTLVertexFormatInt4; break;
            case MTLDataTypeUInt4: attr.format = MTLVertexFormatUInt4; break;
            default: return @"Unexpected prepass vertex attribute";
        }
        attr.offset = stride;
        attr.bufferIndex = 30;
        stride += 16;
    }
    if (stride) {
        layout.layouts[30].stride = stride;
        pipeline.vertexDescriptor = layout;
    }
    NSError *error = nil;
    id<MTLRenderPipelineState> state = [device newRenderPipelineStateWithDescriptor:pipeline error:&error];
    return state ? nil : (error.localizedDescription ?: @"Metal prepass link failed");
}

static NSString *validate(id<MTLDevice> device, MTLCompileOptions *options,
                          NSString *key, id stage) {
    NSString *prepass = nil;
    if ([stage isKindOfClass:NSDictionary.class]) {
        if ([stage count] != 1) return @"Unknown shader target";
        if ([stage[@"vertex_prepass"] isKindOfClass:NSString.class]) {
            prepass = stage[@"vertex_prepass"];
            stage = @"vertex";
        } else if (![stage[@"metal_3_1"] isEqual:@"compute"]) {
            return @"Unknown shader target";
        } else if (@available(macOS 14.0, *)) {
            options = [options copy];
            options.languageVersion = MTLLanguageVersion3_1;
            stage = stage[@"metal_3_1"];
        } else {
            return @"Texture atomics require Metal 3.1";
        }
    }
    MTLFunctionType type;
    if ([stage isEqual:@"vertex"]) type = MTLFunctionTypeVertex;
    else if ([stage isEqual:@"fragment"]) type = MTLFunctionTypeFragment;
    else if ([stage isEqual:@"compute"]) type = MTLFunctionTypeKernel;
    else return @"Unknown shader stage";

    id<MTLFunction> fn = nil;
    NSString *issue = compileProgram(device, options, @".", key, type, prepass, &fn);
    if (issue) return issue;
    if (prepass) return linkPrepass(device, fn);
    if (type == MTLFunctionTypeKernel) {
        NSError *error = nil;
        id<MTLComputePipelineState> pipeline = [device newComputePipelineStateWithFunction:fn
                                                                                  error:&error];
        if (!pipeline) return error.localizedDescription ?: @"Pipeline creation failed";
        if (pipeline.staticThreadgroupMemoryLength > 32 * 1024)
            return @"Exceeds Apple7 threadgroup memory";
    }
    return nil;
}

int main(void) {
    @autoreleasepool {
        id<MTLDevice> device = MTLCreateSystemDefaultDevice();
        NSData *bytes = [NSData dataWithContentsOfFile:@"sources.json"];
        NSDictionary *manifest = bytes ? [NSJSONSerialization JSONObjectWithData:bytes options:0 error:NULL] : nil;
        if (!device || ![manifest isKindOfClass:NSDictionary.class] || !manifest.count) return 2;
        NSArray *keys = manifest.allKeys;
        NSUInteger workers = MIN(8, keys.count);
        __block NSUInteger completed = 0, failures = 0;
        fprintf(stderr, "%s, %lu distinct Metal programs\n", device.name.UTF8String, (unsigned long)keys.count);
        dispatch_apply(workers, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t worker){
            MTLCompileOptions *options = [MTLCompileOptions new];
            options.languageVersion = MTLLanguageVersion2_3;
            for (NSUInteger i=worker; i<keys.count; i+=workers) @autoreleasepool {
                NSString *key = keys[i];
                NSString *error = validate(device, options, key, manifest[key]);
                NSDictionary *row = @{@"sha256":key, @"error":error ?: @""};
                NSData *line = [NSJSONSerialization dataWithJSONObject:row options:0 error:NULL];
                @synchronized (keys) {
                    fwrite(line.bytes,1,line.length,stdout);
                    putchar('\n');
                    if (error) ++failures;
                    if (++completed % 500 == 0) {
                        fflush(stdout);
                        fprintf(stderr, "%lu/%lu checked, %lu failed\n", (unsigned long)completed,
                                (unsigned long)keys.count, (unsigned long)failures);
                    }
                }
            }
        });
        fprintf(stderr, "Finished %lu, %lu failed\n",(unsigned long)completed, (unsigned long)failures);
        return failures ? 1 : 0;
    }
}
