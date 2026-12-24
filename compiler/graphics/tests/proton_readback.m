// Device checks for the pinned Proton shaders.
#import "../metal_source.h"

static void check(BOOL ok, id detail) {
    if (!ok) {
        NSLog(@"Proton readback failed: %@", detail);
        exit(1);
    }
}

static void finish(id<MTLCommandBuffer> cmd) {
    [cmd commit];
    [cmd waitUntilCompleted];
    check(cmd.status == MTLCommandBufferStatusCompleted, cmd.error);
}

// Exercise all ways that pixels in the same quad can return before the store.
static void checkDerivatives(id<MTLCommandQueue> queue, MTLRenderPipelineDescriptor *pipeline) {
    NSError *error = nil;
    id<MTLRenderPipelineState> state = [queue.device newRenderPipelineStateWithDescriptor:pipeline error:&error];
    check(state != nil, error);
    MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
    pass.defaultRasterSampleCount = 1;
    pass.renderTargetWidth = pass.renderTargetHeight = 2;
    id<MTLBuffer> data = [queue.device newBufferWithLength:80 options:MTLResourceStorageModeShared];
    check(data != nil, @"derivative buffer");
    const uint32_t sizes[29] = {[14] = 64};
    const float expected[4] = {11, -14, 1, 1};
    for (unsigned mask = 0; mask < 16; ++mask) {
        float args[4];
        for (unsigned i = 0; i < 4; ++i) args[i] = mask & (1u << i) ? 1 : -1;
        uint32_t *words = data.contents;
        for (unsigned i = 0; i < 20; ++i) words[i] = 0xdeadbeef;
        id<MTLCommandBuffer> cmd = [queue commandBuffer];
        id<MTLRenderCommandEncoder> encoder = [cmd renderCommandEncoderWithDescriptor:pass];
        [encoder setRenderPipelineState:state];
        [encoder setFragmentBytes:args length:sizeof(args) atIndex:0];
        [encoder setFragmentBuffer:data offset:0 atIndex:14];
        [encoder setFragmentBytes:sizes length:sizeof(sizes) atIndex:29];
        [encoder drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
        [encoder endEncoding];
        finish(cmd);
        for (unsigned i = 0; i < 20; ++i) {
            BOOL live = (mask & (1u << (i/4))) != 0;
            if (live ? memcmp(&words[i], &expected[i%4], 4) != 0 : words[i] != 0xdeadbeef)
                check(NO, [NSString stringWithFormat:@"quad mask %u word %u", mask, i]);
        }
    }
}

static void checkStencil(id<MTLCommandQueue> queue, MTLRenderPipelineDescriptor *pipeline) {
    pipeline.stencilAttachmentPixelFormat = MTLPixelFormatStencil8;
    NSError *error = nil;
    id<MTLRenderPipelineState> state = [queue.device newRenderPipelineStateWithDescriptor:pipeline error:&error];
    check(state != nil, error);
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:
        MTLPixelFormatStencil8 width:8 height:8 mipmapped:NO];
    d.storageMode = MTLStorageModePrivate;
    d.usage = MTLTextureUsageRenderTarget;
    id<MTLTexture> stencil = [queue.device newTextureWithDescriptor:d];
    id<MTLBuffer> data = [queue.device newBufferWithLength:256*8 options:MTLResourceStorageModeShared];
    check(stencil && data, @"stencil allocation");

    MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
    pass.stencilAttachment.texture = stencil;
    pass.stencilAttachment.loadAction = MTLLoadActionClear;
    pass.stencilAttachment.storeAction = MTLStoreActionStore;
    MTLDepthStencilDescriptor *desc = [MTLDepthStencilDescriptor new];
    MTLStencilDescriptor *replace = [MTLStencilDescriptor new];
    replace.depthStencilPassOperation = MTLStencilOperationReplace;
    desc.frontFaceStencil = desc.backFaceStencil = replace;
    id<MTLCommandBuffer> cmd = [queue commandBuffer];
    id<MTLRenderCommandEncoder> encoder = [cmd renderCommandEncoderWithDescriptor:pass];
    [encoder setRenderPipelineState:state];
    [encoder setDepthStencilState:[queue.device newDepthStencilStateWithDescriptor:desc]];
    [encoder setStencilReferenceValue:3];
    const uint32_t args[4] = {0xa5};
    [encoder setFragmentBytes:args length:sizeof(args) atIndex:0];
    [encoder drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
    [encoder endEncoding];
    id<MTLBlitCommandEncoder> blit = [cmd blitCommandEncoder];
    [blit copyFromTexture:stencil sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0)
        sourceSize:MTLSizeMake(8,8,1) toBuffer:data destinationOffset:0
        destinationBytesPerRow:256 destinationBytesPerImage:0];
    [blit endEncoding];
    finish(cmd);
    const uint8_t *bytes = data.contents;
    for (unsigned y = 0; y < 8; ++y) for (unsigned x = 0; x < 8; ++x)
        check(bytes[256*y+x] == args[0], @"shader stencil reference");
}

// The two rows contain colored tiles, mapped black tiles and unmapped holes.
static const int tiles[8] = {1, 0, -1, 1, -1, 1, 0, -1};

static id<MTLTexture> sparseInput(id<MTLCommandQueue> queue, MTLSize tile) {
    id<MTLDevice> device = queue.device;
    MTLHeapDescriptor *h = [MTLHeapDescriptor new];
    h.type = MTLHeapTypeSparse;
    h.storageMode = MTLStorageModePrivate;
    h.size = 8 * device.sparseTileSizeInBytes;
    id<MTLHeap> heap = [device newHeapWithDescriptor:h];
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm
                                                width:4*tile.width height:2*tile.height mipmapped:NO];
    d.storageMode = MTLStorageModePrivate;
    d.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;
    id<MTLTexture> source = [heap newTextureWithDescriptor:d];
    check(source.isSparse, @"missing sparse texture");

    id<MTLCommandBuffer> cmd = [queue commandBuffer];
    id<MTLResourceStateCommandEncoder> state = [cmd resourceStateCommandEncoder];
    for (NSUInteger i = 0; i < 8; ++i) {
        if (tiles[i] < 0) continue;
        [state updateTextureMapping:source mode:MTLSparseTextureMappingModeMap
                             region:MTLRegionMake2D(i%4, i/4, 1, 1) mipLevel:0 slice:0];
    }
    [state endEncoding];
    finish(cmd);

    NSUInteger bytes = tile.width * tile.height * 4;
    id<MTLBuffer> data = [device newBufferWithLength:bytes*2 options:MTLResourceStorageModeShared];
    check(data != nil, @"tile upload");
    uint32_t *pixels = data.contents;
    for (NSUInteger i = 0; i < bytes/2; ++i) pixels[i] = i < bytes/4 ? 0 : 0xffff00ff;
    cmd = [queue commandBuffer];
    id<MTLBlitCommandEncoder> blit = [cmd blitCommandEncoder];
    for (NSUInteger i = 0; i < 8; ++i) {
        if (tiles[i] < 0) continue;
        [blit copyFromBuffer:data sourceOffset:tiles[i]*bytes sourceBytesPerRow:4*tile.width
         sourceBytesPerImage:bytes sourceSize:tile toTexture:source destinationSlice:0 destinationLevel:0
           destinationOrigin:MTLOriginMake((i%4)*tile.width, (i/4)*tile.height, 0)];
    }
    [blit endEncoding];
    finish(cmd);
    return source;
}

static void checkSparse(id<MTLTexture> color, id<MTLTexture> flags, MTLSize tile, BOOL gather, unsigned offset) {
    NSUInteger w = color.width, h = color.height;
    NSMutableData *rgba = [NSMutableData dataWithLength:w*h*16];
    NSMutableData *mask = [NSMutableData dataWithLength:w*h*4];
    MTLRegion region = MTLRegionMake2D(0, 0, w, h);
    [color getBytes:rgba.mutableBytes bytesPerRow:w*16 fromRegion:region mipmapLevel:0];
    [flags getBytes:mask.mutableBytes bytesPerRow:w*4 fromRegion:region mipmapLevel:0];
    const uint32_t *pixels = rgba.bytes, *resident = mask.bytes;
    for (NSUInteger y = 0; y < h; ++y) for (NSUInteger x = 0; x < w; ++x) {
        NSUInteger i = x + w*y;
        BOOL mapped = YES;
        for (int c = 0; c < 4; ++c) {
            // Gather returns the lower left, lower right, upper right, upper left taps.
            NSUInteger u = MIN(w - 1, x + offset + (gather && (c == 1 || c == 2)));
            NSUInteger v = MIN(h - 1, y + offset + (gather && c < 2));
            int value = tiles[u/tile.width + 4*(v/tile.height)];
            mapped &= value >= 0;
            uint32_t expected = value == 1 && (gather || c != 1) ? 0x3f800000 : 0;
            if (pixels[4*i+c] != expected)
                check(NO, [NSString stringWithFormat:@"color (%lu,%lu) channel %d", x, y, c]);
        }
        if (resident[i] != (uint32_t)mapped)
            check(NO, [NSString stringWithFormat:@"residency (%lu,%lu)", x, y]);
    }
}

// The flat float pair shares a DXBC register with the primitive ID.
static void checkPrimitiveID(id<MTLCommandQueue> queue, MTLRenderPipelineDescriptor *pipeline) {
    MTLVertexDescriptor *layout = [MTLVertexDescriptor vertexDescriptor];
    layout.attributes[0].format = MTLVertexFormatFloat4;
    layout.attributes[0].bufferIndex = 30;
    layout.layouts[30].stride = 16;
    pipeline.vertexDescriptor = layout;
    const MTLPixelFormat formats[] = {MTLPixelFormatRGBA32Float, MTLPixelFormatRG32Float, MTLPixelFormatRGBA32Uint};
    MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
    for (unsigned i = 0; i < 3; ++i) {
        pipeline.colorAttachments[i].pixelFormat = formats[i];
        MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:formats[i]
                                                                             width:2 height:1 mipmapped:NO];
        d.usage = MTLTextureUsageRenderTarget;
        d.storageMode = MTLStorageModeShared;
        pass.colorAttachments[i].texture = [queue.device newTextureWithDescriptor:d];
        pass.colorAttachments[i].storeAction = MTLStoreActionStore;
    }
    NSError *error = nil;
    id<MTLRenderPipelineState> state = [queue.device newRenderPipelineStateWithDescriptor:pipeline error:&error];
    check(state != nil, error);
    const float vertices[][4] = {
        {-1,-1,0,1},{0,-1,0,1},{-1,3,0,1}, {0,-1,0,1},{1,-1,0,1},{0,3,0,1}
    };
    id<MTLCommandBuffer> cmd = [queue commandBuffer];
    id<MTLRenderCommandEncoder> encoder = [cmd renderCommandEncoderWithDescriptor:pass];
    [encoder setRenderPipelineState:state];
    [encoder setVertexBytes:vertices length:sizeof(vertices) atIndex:30];
    [encoder drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:6];
    [encoder endEncoding];
    finish(cmd);
    const float a[] = {1,2,3,0, 1,2,3,0}, b[] = {4,5, 4,5};
    const uint32_t c[] = {6,7,8,9, 7,8,9,10};
    const void *expected[] = {a,b,c};
    for (unsigned i = 0; i < 3; ++i) {
        uint32_t result[8];
        size_t bytes = i == 1 ? sizeof(b) : sizeof(a);
        [pass.colorAttachments[i].texture getBytes:result bytesPerRow:bytes
                                          fromRegion:MTLRegionMake2D(0,0,2,1) mipmapLevel:0];
        check(!memcmp(result, expected[i], bytes), @"packed primitive ID");
    }
}

static id<MTLTexture> atomicTexture(id<MTLDevice> device, MTLPixelFormat format, unsigned side) {
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:format
                                                                         width:side height:side mipmapped:NO];
    if (@available(macOS 14.0, *))
        d.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite | MTLTextureUsageShaderAtomic;
    else check(NO, @"texture atomics require Metal 3.1");
    d.storageMode = MTLStorageModeShared;
    id<MTLTexture> texture = [device newTextureWithDescriptor:d];
    check(texture != nil, @"atomic texture");
    uint32_t data[16*16] = {0};
    check(side <= 16, @"invalid atomic texture size");
    [texture replaceRegion:MTLRegionMake2D(0,0,side,side) mipmapLevel:0 withBytes:data bytesPerRow:4*side];
    return texture;
}

// The second draw fails the strict depth test. Its side effects are visible
// only when the shader has not requested early tests.
static void checkAtomicDepth(id<MTLCommandQueue> queue, MTLRenderPipelineDescriptor *pipeline, BOOL early) {
    NSError *error = nil;
    pipeline.depthAttachmentPixelFormat = MTLPixelFormatDepth32Float;
    id<MTLRenderPipelineState> state = [queue.device newRenderPipelineStateWithDescriptor:pipeline error:&error];
    check(state != nil, error);
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatDepth32Float
                                                                         width:8 height:8 mipmapped:NO];
    d.storageMode = MTLStorageModePrivate;
    d.usage = MTLTextureUsageRenderTarget;
    MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
    pass.depthAttachment.texture = [queue.device newTextureWithDescriptor:d];
    pass.depthAttachment.loadAction = MTLLoadActionClear;
    pass.depthAttachment.clearDepth = 1;
    MTLDepthStencilDescriptor *depth = [MTLDepthStencilDescriptor new];
    depth.depthWriteEnabled = YES;
    depth.depthCompareFunction = MTLCompareFunctionLess;
    id<MTLTexture> counter = atomicTexture(queue.device, MTLPixelFormatR32Sint, 1);
    id<MTLCommandBuffer> cmd = [queue commandBuffer];
    id<MTLRenderCommandEncoder> encoder = [cmd renderCommandEncoderWithDescriptor:pass];
    [encoder setRenderPipelineState:state];
    [encoder setDepthStencilState:[queue.device newDepthStencilStateWithDescriptor:depth]];
    [encoder setFragmentTexture:counter atIndex:0];
    for (unsigned i = 0; i < 2; ++i)
        [encoder drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
    [encoder endEncoding];
    finish(cmd);
    int32_t count;
    [counter getBytes:&count bytesPerRow:4 fromRegion:MTLRegionMake2D(0,0,1,1) mipmapLevel:0];
    check(count == (early ? 64 : 128), [NSString stringWithFormat:@"atomic fragment count %d", count]);
}

// The viewport starts half a pixel into column zero in the coverage probes.
static unsigned rightHalfMask(id<MTLDevice> device) {
    MTLSamplePosition positions[4];
    [device getDefaultSamplePositions:positions count:4];
    unsigned mask = 0;
    for (unsigned s = 0; s < 4; ++s) if (positions[s].x >= 0.5) mask |= 1u << s;
    return mask;
}

// Read every sample separately. Resolving would hide a permutation of the sample IDs.
static void checkSamples(id<MTLCommandQueue> queue, id<MTLTexture> color, MTLCompileOptions *options,
                         NSString *mode) {
    NSString *source = @"#include <metal_stdlib>\nusing namespace metal;\n"
        "kernel void capture(texture2d_ms<float, access::read> t [[texture(0)]],"
        " device float4* dst [[buffer(0)]], uint3 id [[thread_position_in_grid]]) {"
        " dst[id.z + 4 * (id.x + 16 * id.y)] = t.read(id.xy, id.z); }";
    NSError *error = nil;
    id<MTLLibrary> lib = [queue.device newLibraryWithSource:source options:options error:&error];
    check(lib != nil, error);
    id<MTLComputePipelineState> p = [queue.device newComputePipelineStateWithFunction:
                                   [lib newFunctionWithName:@"capture"] error:&error];
    check(p != nil, error);
    id<MTLBuffer> data = [queue.device newBufferWithLength:16*16*4*16 options:MTLResourceStorageModeShared];
    check(data != nil, @"sample readback");
    id<MTLCommandBuffer> cmd = [queue commandBuffer];
    id<MTLComputeCommandEncoder> e = [cmd computeCommandEncoder];
    [e setComputePipelineState:p];
    [e setTexture:color atIndex:0];
    [e setBuffer:data offset:0 atIndex:0];
    [e dispatchThreadgroups:MTLSizeMake(2,2,4) threadsPerThreadgroup:MTLSizeMake(8,8,1)];
    [e endEncoding];
    finish(cmd);
    const uint32_t *pixels = data.contents;
    unsigned partial = rightHalfMask(queue.device);
    for (unsigned i = 0; i < 16*16*4; ++i) for (unsigned c = 0; c < 4; ++c) {
        float expected = c == 3 || c == i%4;
        if ([mode isEqual:@"coverage"]) {
            unsigned mask = (i / 4) % 16;
            expected = (mask & (1u << (i%4))) ? (c != 3) : (9 - c);
        } else if ([mode isEqual:@"atomic_coverage"]) {
            expected = ((i / 4) % 16 || (partial & (1u << (i%4)))) ? (c == 1 || c == 3) : (9 - c);
        } else if ([mode isEqual:@"sample_count"]) {
            expected = 4;
        } else if ([mode hasPrefix:@"eval_"]) {
            // Pull-model interpolation minus a matching fixed-function reference.
            expected = c == 3;
        }
        if (memcmp(&pixels[4*i+c], &expected, sizeof(expected)))
            check(NO, [NSString stringWithFormat:@"sample %u channel %u", i, c]);
    }
}

// A noncommutative recurrence exposes both dropped and reordered updates.
static void checkRasterOrder(id<MTLCommandQueue> queue, MTLRenderPipelineDescriptor *pipeline,
                             unsigned samples) {
    NSError *error = nil;
    pipeline.rasterSampleCount = samples;
    id<MTLRenderPipelineState> state = [queue.device newRenderPipelineStateWithDescriptor:pipeline error:&error];
    check(state != nil, error);
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatR32Float
                                                                         width:8 height:8 mipmapped:NO];
    d.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;
    d.storageMode = MTLStorageModeShared;
    if (samples > 1) d.textureType = MTLTextureType2DArray;
    d.arrayLength = samples;
    id<MTLTexture> tex = [queue.device newTextureWithDescriptor:d];
    check(tex != nil, @"raster order texture");
    MTLRegion region = MTLRegionMake2D(0,0,8,8);
    float data[64];
    for (unsigned s = 0; s < samples; ++s) {
        for (unsigned i = 0; i < 64; ++i) data[i] = 64*s + i;
        [tex replaceRegion:region mipmapLevel:0 slice:s withBytes:data bytesPerRow:32 bytesPerImage:sizeof(data)];
    }
    MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
    pass.defaultRasterSampleCount = samples;
    pass.renderTargetWidth = pass.renderTargetHeight = 8;
    id<MTLCommandBuffer> cmd = [queue commandBuffer];
    id<MTLRenderCommandEncoder> encoder = [cmd renderCommandEncoderWithDescriptor:pass];
    [encoder setRenderPipelineState:state];
    [encoder setFragmentTexture:tex atIndex:0];
    // At 4x, cover only the right half of the first column.
    if (samples > 1) [encoder setViewport:(MTLViewport){0.5,0,8,8,0,1}];
    for (unsigned n = 1; n <= 8; ++n) {
        const float args[8] = {0,0,0,0, 2,n,0,0};
        [encoder setFragmentBytes:args length:sizeof(args) atIndex:0];
        [encoder drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
    }
    [encoder endEncoding];
    finish(cmd);
    unsigned partial = samples == 1 ? 1 : rightHalfMask(queue.device);
    for (unsigned s = 0; s < samples; ++s) {
        [tex getBytes:data bytesPerRow:32 bytesPerImage:sizeof(data) fromRegion:region mipmapLevel:0 slice:s];
        for (unsigned i = 0; i < 64; ++i) {
            float value = 64*s + i;
            if (i%8 || (partial & (1u << s)))
                for (unsigned n = 1; n <= 8; ++n) value = value*2 + n;
            if (data[i] != value)
                check(NO, [NSString stringWithFormat:@"ordered write %u:%u expected %g got %g", s,i,value,data[i]]);
        }
    }
}

int main(int argc, const char **argv) {
    @autoreleasepool {
        if (argc != 4) return 2;
        id<MTLDevice> device = MTLCreateSystemDefaultDevice();
        id<MTLCommandQueue> queue = [device newCommandQueue];
        check(queue != nil, @"missing Metal device");
        MTLCompileOptions *options = [MTLCompileOptions new];
        options.languageVersion = MTLLanguageVersion2_3;
        options.fastMathEnabled = NO;
        NSDictionary *targets = shaderTargets(@".");
        id<MTLFunction> vs = nil, ps = nil;
        NSString *issue = compileTarget(device, options, @".", @(argv[2]), targets[@(argv[2])], NO, &vs);
        check(issue == nil, issue);
        issue = compileTarget(device, options, @".", @(argv[3]), targets[@(argv[3])], NO, &ps);
        check(issue == nil, issue);

        MTLRenderPipelineDescriptor *pipeline = [MTLRenderPipelineDescriptor new];
        pipeline.vertexFunction = vs;
        pipeline.fragmentFunction = ps;
        NSString *mode = @(argv[1]);
        if ([mode isEqual:@"primitive_id"]) {
            checkPrimitiveID(queue, pipeline);
            return 0;
        }
        if ([mode hasPrefix:@"rov"]) {
            checkRasterOrder(queue, pipeline, [mode isEqual:@"rov"] ? 1 : 4);
            return 0;
        }
        if ([mode isEqual:@"atomic_draw"] || [mode isEqual:@"atomic_early"]) {
            checkAtomicDepth(queue, pipeline, [mode isEqual:@"atomic_early"]);
            return 0;
        }
        if ([mode isEqual:@"derivatives"]) {
            checkDerivatives(queue, pipeline);
            return 0;
        }
        if ([mode isEqual:@"stencil"]) {
            checkStencil(queue, pipeline);
            return 0;
        }
        BOOL coverage = [mode isEqual:@"coverage"];
        BOOL atomicCoverage = [mode isEqual:@"atomic_coverage"];
        BOOL msaa = coverage || atomicCoverage || [mode isEqual:@"msaa"] || [mode isEqual:@"sample_count"]
                   || [mode hasPrefix:@"eval_"];
        MTLSize tile = [device sparseTileSizeWithTextureType:MTLTextureType2D
                         pixelFormat:MTLPixelFormatRGBA8Unorm sampleCount:1];
        id<MTLTexture> input = msaa ? nil : sparseInput(queue, tile);
        MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:
            (msaa ? MTLPixelFormatRGBA16Float : MTLPixelFormatRGBA32Float)
            width:msaa ? 16 : input.width height:msaa ? 16 : input.height mipmapped:NO];
        d.usage = MTLTextureUsageRenderTarget;
        if (msaa) {
            d.sampleCount = 4;
            d.textureType = MTLTextureType2DMultisample;
            d.storageMode = MTLStorageModePrivate;
            d.usage |= MTLTextureUsageShaderRead;
        } else {
            d.storageMode = MTLStorageModeShared;
        }
        id<MTLTexture> color = [device newTextureWithDescriptor:d];
        d.pixelFormat = MTLPixelFormatR32Uint;
        id<MTLTexture> flags = msaa ? nil : [device newTextureWithDescriptor:d];
        check(color && (msaa || flags), @"render targets");
        pipeline.rasterSampleCount = color.sampleCount;
        MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
        for (NSUInteger i = 0; i < (msaa ? 1 : 2); ++i) {
            id<MTLTexture> target = i ? flags : color;
            pipeline.colorAttachments[i].pixelFormat = target.pixelFormat;
            pass.colorAttachments[i].texture = target;
            pass.colorAttachments[i].loadAction = MTLLoadActionClear;
            pass.colorAttachments[i].clearColor = MTLClearColorMake(9,8,7,6);
            pass.colorAttachments[i].storeAction = MTLStoreActionStore;
        }
        NSError *error = nil;
        id<MTLRenderPipelineState> state = [device newRenderPipelineStateWithDescriptor:pipeline error:&error];
        check(state != nil, error);
        id<MTLCommandBuffer> cmd = [queue commandBuffer];
        id<MTLRenderCommandEncoder> encoder = [cmd renderCommandEncoderWithDescriptor:pass];
        [encoder setRenderPipelineState:state];
        id<MTLTexture> masks = nil;
        unsigned offset = [mode isEqual:@"gather_po"] ? 17 : 0;
        if (atomicCoverage) {
            masks = atomicTexture(device, MTLPixelFormatR32Uint, 16);
            [encoder setFragmentTexture:masks atIndex:0];
            [encoder setViewport:(MTLViewport){0.5,0,16,16,0,1}];
        } else if (input) {
            const float args[4] = {offset,offset,0,0};
            [encoder setFragmentBytes:args length:sizeof(args) atIndex:0];
            [encoder setFragmentTexture:input atIndex:0];
            [encoder setFragmentSamplerState:[device newSamplerStateWithDescriptor:[MTLSamplerDescriptor new]] atIndex:0];
        }
        // A different four-sample mask per column, including zero and all samples.
        for (unsigned i = 0; i < (coverage ? 16 : 1); ++i) {
            if (coverage) {
                const uint32_t mask[4] = {i};
                [encoder setScissorRect:(MTLScissorRect){i, 0, 1, 16}];
                [encoder setFragmentBytes:mask length:sizeof(mask) atIndex:0];
            }
            [encoder drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
        }
        [encoder endEncoding];
        finish(cmd);
        if (msaa) checkSamples(queue, color, options, mode);
        else checkSparse(color, flags, tile, [mode hasPrefix:@"gather"], offset);
        if (masks) {
            uint32_t bits[16*16];
            [masks getBytes:bits bytesPerRow:64 fromRegion:MTLRegionMake2D(0,0,16,16) mipmapLevel:0];
            unsigned partial = rightHalfMask(device);
            for (unsigned i = 0; i < 16*16; ++i)
                check(bits[i] == (i%16 ? 15 : partial), @"atomic coverage");
        }
    }
    return 0;
}
