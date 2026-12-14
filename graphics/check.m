// Compile each distinct packed shader on the Mac GPU. The working directory
// contains only the MSL source files for this run and the JSON manifest.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <CommonCrypto/CommonDigest.h>
#import "../vendor/metalport/tools/metal_entry.h"

static NSString *validate(id<MTLDevice> device, MTLCompileOptions *options,
                          NSString *key, NSString *stage) {
    if (key.length != CC_SHA256_DIGEST_LENGTH * 2 ||
        [key rangeOfCharacterFromSet:[NSCharacterSet characterSetWithCharactersInString:
            @"0123456789abcdef"].invertedSet].location != NSNotFound) return @"Invalid key";
    NSData *data = [NSData dataWithContentsOfFile:[key stringByAppendingPathExtension:@"metal"]];
    if (!data || !data.length) return @"Missing source";
    unsigned char sha[CC_SHA256_DIGEST_LENGTH];
    CC_SHA256(data.bytes, (CC_LONG)data.length, sha);
    NSMutableString *actual = [NSMutableString string];
    for (unsigned i=0; i<CC_SHA256_DIGEST_LENGTH; ++i) [actual appendFormat:@"%02x",sha[i]];
    if (![actual isEqualToString:key]) return @"Source digest mismatch";
    NSError *error = nil;
    NSString *source = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
    if (!source) return @"Invalid source encoding";
    id<MTLLibrary> library = [device newLibraryWithSource:source options:options error:&error];
    if (!library) return error.localizedDescription ?: @"Metal compile failed";
    BOOL compute = [stage isEqualToString:@"compute"];
    NSString *entry = compute ? @"computeMain" : graphicsEntry(source);
    if (!entry) return @"Malformed entry point";
    id<MTLFunction> fn = [library newFunctionWithName:entry];
    if (!fn) return @"Entry point missing";
    if (compute) {
        id<MTLComputePipelineState> pipeline = [device newComputePipelineStateWithFunction:fn
                                                                                  error:&error];
        if (!pipeline) return error.localizedDescription ?: @"Pipeline creation failed";
        if (pipeline.staticThreadgroupMemoryLength > 32 * 1024)
            return @"Exceeds Apple7 threadgroup memory";
    } else {
        MTLFunctionType expected = [stage isEqualToString:@"vertex"] ?
            MTLFunctionTypeVertex : MTLFunctionTypeFragment;
        if (fn.functionType != expected) return @"Unexpected shader stage";
    }
    return nil;
}

int main(void) {
    @autoreleasepool {
        id<MTLDevice> device = MTLCreateSystemDefaultDevice();
        NSData *bytes = [NSData dataWithContentsOfFile:@"sources.json"];
        NSDictionary *manifest = bytes ? [NSJSONSerialization JSONObjectWithData:bytes options:0 error:nil] : nil;
        if (!device || !manifest.count) return 2;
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
                NSData *line = [NSJSONSerialization dataWithJSONObject:row options:0 error:nil];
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
