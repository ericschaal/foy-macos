// Compile local MSL and create compute pipelines. Never dispatch or read game state.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc != 2) return 2;
        id<MTLDevice> device = MTLCreateSystemDefaultDevice();
        if (!device) {
            NSLog(@"No Metal device available");
            return 2;
        }
        NSString *dir = [NSString stringWithUTF8String:argv[1]];
        NSData *data = [NSData dataWithContentsOfFile:[dir stringByAppendingPathComponent:@"programs.json"]];
        NSArray *rows = data ? [NSJSONSerialization JSONObjectWithData:data options:0 error:nil] : nil;
        if (![rows isKindOfClass:NSArray.class] || !rows.count) return 2;
        MTLCompileOptions *options = [MTLCompileOptions new];
        options.languageVersion = MTLLanguageVersion2_3;
        NSUInteger passed = 0;
        NSMutableArray *results = [NSMutableArray array];
        for (NSDictionary *row in rows) @autoreleasepool {
            NSMutableDictionary *r = [row mutableCopy];
            [results addObject:r];
            if (row[@"failed"]) continue;
            NSString *file = [NSString stringWithFormat:@"%lu.metal", (unsigned long)results.count - 1];
            NSError *error = nil;
            NSString *source = [NSString stringWithContentsOfFile:[dir stringByAppendingPathComponent:file]
                                                        encoding:NSUTF8StringEncoding error:&error];
            id<MTLLibrary> lib = source ? [device newLibraryWithSource:source options:options error:&error] : nil;
            if (row[@"stage"]) {
                MTLFunctionType type = [row[@"stage"] isEqual:@"Vertex"] ?
                    MTLFunctionTypeVertex : MTLFunctionTypeFragment;
                id<MTLFunction> fn = [lib newFunctionWithName:@"main0"];
                if (fn && fn.functionType == type) {
                    passed++;
                } else {
                    r[@"failed"] = lib ? @"entry" : @"compile";
                    NSLog(@"%@ %@ %@", file, r[@"failed"], error.localizedDescription);
                }
                continue;
            }
            id<MTLFunction> kernel = [lib newFunctionWithName:(row[@"entry"] ?: @"main0")];
            id<MTLComputePipelineState> pipeline = kernel ?
                [device newComputePipelineStateWithFunction:kernel error:&error] : nil;
            if (!pipeline) {
                r[@"failed"] = !lib ? @"compile" : (!kernel ? @"entry" : @"pipeline");
                NSLog(@"%@ %@ %@", file, r[@"failed"], error.localizedDescription);
                continue;
            }
            NSUInteger size = 1;
            for (NSNumber *n in row[@"thread_group"]) size *= n.unsignedIntegerValue;
            r[@"max_threads"] = @(pipeline.maxTotalThreadsPerThreadgroup);
            if (size > pipeline.maxTotalThreadsPerThreadgroup) {
                r[@"failed"] = @"thread count";
                continue;
            }
            passed++;
        }
        NSDictionary *report = @{@"device":device.name, @"passed":@(passed),
                                 @"programs":results, @"msl":@"2.3"};
        NSData *json = [NSJSONSerialization dataWithJSONObject:report
                      options:NSJSONWritingPrettyPrinted | NSJSONWritingSortedKeys error:nil];
        if (!json) return 2;
        [[NSFileHandle fileHandleWithStandardOutput] writeData:json];
        NSLog(@"%lu of %lu passed", (unsigned long)passed, (unsigned long)rows.count);
        return passed == rows.count ? 0 : 1;
    }
}
