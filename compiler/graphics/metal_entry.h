// Read the content-addressed entry name emitted by the Rust packer.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>

static NSString *graphicsEntry(NSString *source) {
    NSString *prefix = @"#define xlatMtlMain ";
    if (![source hasPrefix:prefix]) return @"xlatMtlMain";
    NSRange newline = [source rangeOfString:@"\n"];
    if (newline.location != prefix.length + 11) return nil;
    NSString *name = [source substringWithRange:NSMakeRange(prefix.length, 11)];
    if (![name hasPrefix:@"v"] && ![name hasPrefix:@"f"]) return nil;
    NSCharacterSet *hex = [NSCharacterSet characterSetWithCharactersInString:@"0123456789abcdef"];
    if ([[name substringFromIndex:1] rangeOfCharacterFromSet:hex.invertedSet].location != NSNotFound) return nil;
    return name;
}

// Use the same interleaved record at slot 30 in the checker and device probe.
static inline NSString *vertexOnlyPipeline(id<MTLDevice> device, id<MTLFunction> fn,
                                            id<MTLRenderPipelineState> *state) {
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
            default: return @"Unexpected vertex attribute";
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
    *state = [device newRenderPipelineStateWithDescriptor:pipeline error:&error];
    return *state ? nil : (error.localizedDescription ?: @"Non-rasterizing vertex pipeline failed");
}
