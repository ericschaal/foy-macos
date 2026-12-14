// Link synthetic point and triangle pipelines with real packaged MSL. No draw commands.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import "../vendor/metalport/tools/metal_entry.h"

static id<MTLFunction> function(id<MTLDevice> device, MTLCompileOptions *options,
                                NSString *sha, NSError **error) {
    NSString *path = [NSString stringWithFormat:@"msl/%@.metal", sha];
    NSString *source = [NSString stringWithContentsOfFile:path encoding:NSUTF8StringEncoding error:error];
    if (!source) return nil;
    id<MTLLibrary> lib = [device newLibraryWithSource:source options:options error:error];
    NSString *entry = graphicsEntry(source);
    return entry ? [lib newFunctionWithName:entry] : nil;
}

static NSString *linkPair(id<MTLDevice> device, MTLCompileOptions *options, NSArray *request) {
    NSError *error = nil;
    MTLRenderPipelineDescriptor *pipeline = [MTLRenderPipelineDescriptor new];
    pipeline.vertexFunction = function(device, options, request[1], &error);
    if (!pipeline.vertexFunction) return error.localizedDescription ?: @"Missing vertex function";
    pipeline.fragmentFunction = function(device, options, request[2], &error);
    if (!pipeline.fragmentFunction) return error.localizedDescription ?: @"Missing fragment function";

    MTLVertexDescriptor *vertex = [MTLVertexDescriptor vertexDescriptor];
    NSUInteger stride = 0;
    for (NSArray *attribute in request[3]) {
        NSUInteger i = [attribute[1] unsignedIntegerValue];
        NSString *kind = attribute[0];
        MTLVertexFormat format;
        if ([kind isEqual:@"float4"]) format = MTLVertexFormatFloat4;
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
        else if ([kind isEqual:@"float2"]) format = MTLPixelFormatRG16Float;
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
        if (!device || !jobs.count) return 2;
        __block NSUInteger done = 0, failed = 0;
        NSUInteger workers = 4;
        dispatch_apply(workers, dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^(size_t worker) {
            MTLCompileOptions *options = [MTLCompileOptions new];
            options.languageVersion = MTLLanguageVersion2_3;
            for (NSUInteger i = worker; i < jobs.count; i += workers) @autoreleasepool {
                NSArray *job = jobs[i];
                NSString *error = linkPair(device, options, job);
                NSDictionary *row = @{@"job":@(i), @"name":job[0], @"error":error ?: @""};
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
