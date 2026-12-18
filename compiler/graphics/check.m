// Compile each distinct packed shader on the Mac GPU. The working directory
// contains only the MSL source files for this run and the JSON manifest.
#import "metal_source.h"

static NSString *validate(id<MTLDevice> device, MTLCompileOptions *options,
                          NSString *key, id stage) {
    if ([stage isKindOfClass:NSDictionary.class]) {
        if ([stage count] != 1 || ![stage[@"metal_3_1"] isEqual:@"compute"])
            return @"Unknown shader target";
        if (@available(macOS 14.0, *)) {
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
    NSString *issue = compileStage(device, options, @".", key, type, &fn);
    if (issue) return issue;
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
