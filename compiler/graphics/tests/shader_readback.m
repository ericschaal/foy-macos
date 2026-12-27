// Device-only part of the Rust compiler's texture tests. Inputs and expected
// results are raw 32-bit words so comparisons include every channel and slice.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import "../metal_source.h"

static MTLSize sizeOfGrid(NSArray *v) {
    return MTLSizeMake([v[0] unsignedIntValue], [v[1] unsignedIntValue], [v[2] unsignedIntValue]);
}

static NSData *words(NSArray<NSNumber *> *values) {
    NSMutableData *data = [NSMutableData dataWithLength:values.count * sizeof(uint32_t)];
    uint32_t *p = data.mutableBytes;
    for (NSNumber *v in values) *p++ = v.unsignedIntValue;
    return data;
}

static id<MTLFunction> compile(id<MTLDevice> device, NSString *source, NSString *entry,
                               BOOL textureAtomics, BOOL fastMath, BOOL indirect, NSError **error) {
    MTLCompileOptions *options = [MTLCompileOptions new];
    options.languageVersion = MTLLanguageVersion2_3;
    if (indirect || [source hasPrefix:@"#define xlatMtlMain v"])
        options.preprocessorMacros = @{@"UNITY_SUPPORT_INDIRECT_BUFFERS": @1};
    if (textureAtomics) {
        if (@available(macOS 14.0, *)) options.languageVersion = MTLLanguageVersion3_1;
        else return nil;
    }
    options.fastMathEnabled = fastMath;
    id<MTLLibrary> lib = [device newLibraryWithSource:source options:options error:error];
    return entry ? [lib newFunctionWithName:entry] : nil;
}

typedef void (^Encode)(id<MTLCommandBuffer>, NSUInteger);
typedef NSMutableDictionary<NSString *, id<MTLResource>> Resources;

// Different allocations can have measurably different throughput even for
// identical shaders. Reinitialize the same resources before each readback.
static id<MTLTexture> texture(Resources *resources, NSString *key, id<MTLDevice> device, MTLTextureDescriptor *d) {
    if (!resources[key]) resources[key] = [device newTextureWithDescriptor:d];
    return (id<MTLTexture>)resources[key];
}

static id<MTLTexture> upload(Resources *resources, NSString *key, id<MTLDevice> device,
                             NSDictionary *input, NSString *atomicFormat) {
    MTLSize size = sizeOfGrid(input[@"size"]);
    NSUInteger channels = [input[@"channels"] unsignedIntValue];
    BOOL integer = [input[@"uint"] boolValue];
    MTLPixelFormat format = channels == 4 ? (integer ? MTLPixelFormatRGBA32Uint : MTLPixelFormatRGBA32Float) :
                            channels == 2 ? MTLPixelFormatRG32Float :
                            [input[@"depth"] boolValue] ? MTLPixelFormatDepth32Float :
                            integer ? MTLPixelFormatR32Uint : MTLPixelFormatR32Float;
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:format
                                       width:size.width height:size.height mipmapped:NO];
    if ([input[@"buffer"] boolValue]) {
        if (size.height != 1 || size.depth != 1) return nil;
        d.textureType = MTLTextureTypeTextureBuffer;
    } else if ([input[@"volume"] boolValue]) {
        d.textureType = MTLTextureType3D;
        d.depth = size.depth;
    } else if ([input[@"cube"] boolValue]) {
        if (size.width != size.height || size.depth != 6) return nil;
        d.textureType = MTLTextureTypeCube;
    } else if (size.depth > 1) {
        d.textureType = MTLTextureType2DArray;
        d.arrayLength = size.depth;
    }
    NSArray *mip = input[@"mip1"];
    if (mip) {
        if (d.textureType != MTLTextureType2D && d.textureType != MTLTextureType2DArray) return nil;
        if (MAX(size.width, size.height) < 2) return nil;
        d.mipmapLevelCount = 2;
    }
    d.usage = [key hasPrefix:@"u"] ? MTLTextureUsageShaderWrite : MTLTextureUsageShaderRead;
    if ([input[@"read"] boolValue]) d.usage |= MTLTextureUsageShaderRead;
    if (atomicFormat) {
        if (channels != 1 || ![key hasPrefix:@"u"]) return nil;
        if ([atomicFormat isEqual:@"r32Uint"]) d.pixelFormat = MTLPixelFormatR32Uint;
        else if ([atomicFormat isEqual:@"r32Sint"]) d.pixelFormat = MTLPixelFormatR32Sint;
        else return nil;
        if (@available(macOS 14.0, *)) d.usage |= MTLTextureUsageShaderRead | MTLTextureUsageShaderAtomic;
        else return nil;
    }
    d.storageMode = MTLStorageModeShared;
    id<MTLTexture> tex = texture(resources, key, device, d);
    if (!tex) return nil;
    NSUInteger slices = d.textureType == MTLTextureTypeCube ? 6 : d.arrayLength;
    for (NSUInteger level = 0; level < d.mipmapLevelCount; ++level) {
        NSUInteger width = MAX(1, size.width >> level), height = MAX(1, size.height >> level);
        NSUInteger row = width * channels * 4, image = row * height;
        NSData *data = words(level ? mip : input[@"data"]);
        if (data.length != image * size.depth) return nil;
        MTLRegion region = MTLRegionMake3D(0, 0, 0, width, height, d.depth);
        for (NSUInteger i = 0; i < slices; ++i)
            [tex replaceRegion:region mipmapLevel:level slice:i withBytes:(const char *)data.bytes + i * image
                   bytesPerRow:row bytesPerImage:image];
    }
    return tex;
}

static BOOL mismatch(NSError **error) {
    *error = [NSError errorWithDomain:@"ReadbackMismatch" code:3 userInfo:nil];
    return NO;
}

typedef NSMutableDictionary<NSString *, id<MTLBuffer>> Buffers;
typedef NSMutableDictionary<NSNumber *, NSData *> Constants;

static id<MTLBuffer> uploadBuffer(id<MTLDevice> device, Resources *resources, NSString *key,
                                  const void *bytes, NSUInteger length) {
    id<MTLBuffer> buffer = (id<MTLBuffer>)resources[key];
    if (!buffer) {
        buffer = [device newBufferWithLength:length options:MTLResourceStorageModeShared];
        resources[key] = buffer;
    }
    if (!buffer || buffer.length != length) return nil;
    memcpy(buffer.contents, bytes, length);
    return buffer;
}

static BOOL uploadRecords(id<MTLDevice> device, Resources *resources, NSDictionary *shader,
                          NSDictionary *records, Buffers *buffers, Constants *constants) {
    NSDictionary *slots = shader[@"bindings"], *members = shader[@"buffer_arguments"];
    NSDictionary *indices = members ?: slots;
    if (records.count || slots[@"sizes"]) {
        NSUInteger count = members ? members.count : 29;
        if (!count || count > 256) return NO;
        NSMutableData *sizes = [NSMutableData dataWithLength:count * sizeof(uint32_t)];
        for (NSString *key in records) {
            NSUInteger slot = [indices[key] unsignedIntegerValue];
            NSData *data = words(records[key][@"data"]);
            NSUInteger length = [records[key][@"bytes"] unsignedIntegerValue];
            if (!indices[key] || slot >= count || length > UINT32_MAX || length > data.length || !data.length) return NO;
            ((uint32_t *)sizes.mutableBytes)[slot] = (uint32_t)length;
            id<MTLBuffer> buffer = uploadBuffer(device, resources, key, data.bytes, data.length);
            if (!buffer) return NO;
            buffers[key] = buffer;
        }
        if (slots[@"sizes"]) constants[slots[@"sizes"]] = sizes;
    }
    return YES;
}

static BOOL checkRecords(NSDictionary *records, Buffers *buffers, NSError **error) {
    for (NSString *key in records) {
        id<MTLBuffer> buffer = buffers[key];
        NSData *expected = words(records[key][@"expected"] ?: records[key][@"data"]);
        if (!buffer || buffer.length != expected.length || memcmp(buffer.contents, expected.bytes, expected.length)) {
            NSLog(@"Buffer mismatch for %@",key);
            return mismatch(error);
        }
    }
    return YES;
}

static BOOL capture(id<MTLCommandQueue> queue, NSDictionary *test, id<MTLFunction> fn,
                    Resources *resources, NSError **error) {
    NSDictionary *vertex = test[@"vertex"], *slots = vertex[@"bindings"];
    NSUInteger start = [test[@"vertexStart"] unsignedIntegerValue];
    NSUInteger count = [test[@"vertexCount"] unsignedIntegerValue];
    NSUInteger base = [test[@"baseInstance"] unsignedIntegerValue];
    NSUInteger instances = [test[@"instances"] unsignedIntegerValue];
    if (test[@"fragment"] || test[@"batch"] || test[@"reference"] || !count || !instances ||
        count > 1024 || instances > 1024 || start > UINT32_MAX-count || base > UINT32_MAX-instances) return NO;
    id<MTLRenderPipelineState> state;
    NSString *issue = vertexOnlyPipeline(queue.device, fn, &state);
    if (issue) { NSLog(@"%@",issue); return NO; }
    Constants *constants = [NSMutableDictionary dictionary];
    Buffers *buffers = [NSMutableDictionary dictionary];
    for (NSArray *v in test[@"buffers"]) constants[@(constants.count)] = words(v);
    if (slots[@"vertex_count"]) constants[slots[@"vertex_count"]] = words(@[@(count)]);
    if (!uploadRecords(queue.device, resources, vertex, test[@"records"], buffers, constants)) return NO;
    NSData *input = words(test[@"input"]);
    if (input.length != [vertex[@"attributes"] count] * (start + count) * 16 || input.length > 4096) return NO;
    MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
    pass.renderTargetWidth = pass.renderTargetHeight = pass.defaultRasterSampleCount = 1;
    id<MTLCommandBuffer> cmd = [queue commandBuffer];
    id<MTLRenderCommandEncoder> encoder = [cmd renderCommandEncoderWithDescriptor:pass];
    [encoder setRenderPipelineState:state];
    if (input.length) [encoder setVertexBytes:input.bytes length:input.length atIndex:30];
    for (NSNumber *i in constants)
        [encoder setVertexBytes:constants[i].bytes length:constants[i].length atIndex:i.unsignedIntegerValue];
    for (NSString *key in buffers)
        [encoder setVertexBuffer:buffers[key] offset:0 atIndex:[slots[key] unsignedIntegerValue]];
    [encoder drawPrimitives:MTLPrimitiveTypePoint vertexStart:start vertexCount:count instanceCount:instances baseInstance:base];
    [encoder endEncoding];
    [cmd commit];
    [cmd waitUntilCompleted];
    if (cmd.status != MTLCommandBufferStatusCompleted) { *error = cmd.error; return NO; }
    return checkRecords(test[@"records"], buffers, error);
}

static BOOL draw(id<MTLCommandQueue> queue, NSDictionary *test, Resources *resources,
                 NSData *__strong *pairColor, Encode *encode, NSError **error) {
    id<MTLDevice> device = queue.device;
    NSUInteger slices = [test[@"slices"] unsignedIntegerValue];
    NSUInteger side = [test[@"side"] unsignedIntegerValue] ?: 8;
    BOOL hasDepth = slices || test[@"depth"];
    if (side > 4096 || (slices && side != 8)) return NO;
    MTLRenderPipelineDescriptor *p = [MTLRenderPipelineDescriptor new];
    NSDictionary *vertex = [test[@"vertex"] isKindOfClass:NSDictionary.class] ? test[@"vertex"] : nil;
    NSString *source = vertex ? vertex[@"msl"] : test[@"vertex"];
    NSDictionary *mesh = test[@"indirect"];
    BOOL indirect = mesh != nil;
    p.vertexFunction = compile(device, source, graphicsEntry(source),
                               NO, [test[@"fastVertexMath"] boolValue], indirect, error);
    if (!p.vertexFunction) return NO;
    if (vertex[@"vertex_capture"]) return capture(queue, test, p.vertexFunction, resources, error);
    p.fragmentFunction = compile(device, test[@"fragment"], graphicsEntry(test[@"fragment"]),
                                 NO, [test[@"fastFragmentMath"] boolValue], NO, error);
    if (!p.fragmentFunction) return NO;
    if (pairColor) {
        NSDictionary *inputs = test[@"inputs"];
        NSString *measured = inputs[@"vertex"] ? source : test[@"fragment"];
        NSString *label = sourceDigest([measured dataUsingEncoding:NSUTF8StringEncoding]);
        if (inputs[@"vertex"] && inputs[@"fragment"]) {
            NSString *fragment = sourceDigest([test[@"fragment"] dataUsingEncoding:NSUTF8StringEncoding]);
            label = sourceDigest([[label stringByAppendingString:fragment] dataUsingEncoding:NSUTF8StringEncoding]);
        }
        p.label = label;
    }
    MTLPixelFormat format = [test[@"uint"] boolValue] ? MTLPixelFormatRGBA32Uint : MTLPixelFormatRGBA32Float;
    NSUInteger channels = [test[@"channels"] unsignedIntValue] ?: 4;
    if (channels == 2) format = MTLPixelFormatRG32Float;
    else if (channels != 4) return NO;
    p.colorAttachments[0].pixelFormat = format;
    BOOL sameColor = [test[@"sameColor"] boolValue];
    if (sameColor) p.colorAttachments[1].pixelFormat = format;
    if (hasDepth) p.depthAttachmentPixelFormat = MTLPixelFormatDepth32Float;
    MTLVertexDescriptor *layout = [MTLVertexDescriptor new];
    NSMutableArray<NSData *> *attributes = [NSMutableArray array];
    for (NSArray *v in test[@"attributes"]) [attributes addObject:words(v)];
    NSUInteger count = (slices || test[@"uv"]) ? 2 : 1 + attributes.count;
    if (count > 16 || (attributes.count && attributes.count + 1 != count)) return NO;
    for (NSUInteger i = 0; i < count; ++i) {
        layout.attributes[i].format = MTLVertexFormatFloat4;
        layout.attributes[i].bufferIndex = 30-i;
        layout.layouts[30-i].stride = 16;
    }
    p.vertexDescriptor = layout;
    id<MTLRenderPipelineState> pipeline = [device newRenderPipelineStateWithDescriptor:p error:error];
    if (!pipeline) return NO;
    id<MTLRenderPipelineState> prepass = nil;
    MTLRenderPassDescriptor *storage = nil;
    if (vertex[@"vertex_prepass"]) {
        MTLRenderPipelineDescriptor *writes = [MTLRenderPipelineDescriptor new];
        writes.rasterizationEnabled = NO;
        writes.vertexDescriptor = layout;
        writes.vertexFunction = compile(device, source, vertex[@"vertex_prepass"], NO,
                                        [test[@"fastVertexMath"] boolValue], indirect, error);
        if (!writes.vertexFunction) return NO;
        prepass = [device newRenderPipelineStateWithDescriptor:writes error:error];
        if (!prepass) return NO;
        storage = [MTLRenderPassDescriptor renderPassDescriptor];
        storage.renderTargetWidth = side;
        storage.renderTargetHeight = side;
        storage.defaultRasterSampleCount = 1;
    }

    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:format
                                                 width:side height:side mipmapped:NO];
    d.storageMode = MTLStorageModeShared;
    d.usage = MTLTextureUsageRenderTarget;
    id<MTLTexture> output = texture(resources, @"output", device, d);
    if (!output) return NO;
    MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
    pass.colorAttachments[0].texture = output;
    pass.colorAttachments[0].loadAction = MTLLoadActionClear;
    pass.colorAttachments[0].clearColor = MTLClearColorMake(0, 1, 1, 1);
    pass.colorAttachments[0].storeAction = MTLStoreActionStore;
    if (sameColor) {
        pass.colorAttachments[1].texture = texture(resources, @"history", device, d);
        if (!pass.colorAttachments[1].texture) return NO;
        pass.colorAttachments[1].loadAction = MTLLoadActionClear;
        pass.colorAttachments[1].clearColor = MTLClearColorMake(1, 0, 1, 0);
        pass.colorAttachments[1].storeAction = MTLStoreActionStore;
    }

    id<MTLCommandBuffer> cmd = [queue commandBuffer];
    id<MTLTexture> multisampled = nil;
    if (hasDepth) {
        d.pixelFormat = MTLPixelFormatDepth32Float;
        pass.depthAttachment.texture = texture(resources, @"depth", device, d);
        if (!pass.depthAttachment.texture) return NO;
        pass.depthAttachment.loadAction = MTLLoadActionClear;
        pass.depthAttachment.storeAction = MTLStoreActionStore;
    }
    NSString *positionSlot = test[@"positionSlot"];
    NSData *positions = positionSlot ? words(test[@"fragmentBuffers"][positionSlot]) : nil;
    if (slices || positions) {
        d.pixelFormat = MTLPixelFormatR32Float;
        d.textureType = slices > 1 ? MTLTextureType2DMultisampleArray : MTLTextureType2DMultisample;
        d.sampleCount = positions ? positions.length / sizeof(MTLSamplePosition) : 4;
        if (positions && (positions.length != d.sampleCount * sizeof(MTLSamplePosition)
            || d.sampleCount < 2 || ![device supportsTextureSampleCount:d.sampleCount])) return NO;
        d.storageMode = MTLStorageModePrivate;
        d.arrayLength = MAX(1, slices);
        d.usage = MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead;
        multisampled = texture(resources, @"msaa", device, d);
        if (!multisampled) return NO;
        for (NSUInteger i = 0; i < d.arrayLength; ++i) {
            MTLRenderPassDescriptor *clear = [MTLRenderPassDescriptor renderPassDescriptor];
            if (positions) [clear setSamplePositions:positions.bytes count:d.sampleCount];
            clear.colorAttachments[0].texture = multisampled;
            clear.colorAttachments[0].slice = i;
            clear.colorAttachments[0].loadAction = MTLLoadActionClear;
            clear.colorAttachments[0].storeAction = MTLStoreActionStore;
            clear.colorAttachments[0].clearColor = MTLClearColorMake(i ? 0.75 : 0.25, 0, 0, 1);
            [[cmd renderCommandEncoderWithDescriptor:clear] endEncoding];
        }
    }
    id<MTLDepthStencilState> depth = nil;
    if (hasDepth) {
        MTLDepthStencilDescriptor *state = [MTLDepthStencilDescriptor new];
        state.depthCompareFunction = MTLCompareFunctionAlways;
        state.depthWriteEnabled = YES;
        depth = [device newDepthStencilStateWithDescriptor:state];
    }
    Constants *constants = [NSMutableDictionary dictionary];
    for (NSArray *v in test[@"buffers"]) constants[@(constants.count)] = words(v);
    Buffers *buffers = [NSMutableDictionary dictionary];
    NSDictionary *slots = vertex[@"bindings"];
    // Additional attributes in this probe use the standalone length-table slot.
    if (slots[@"sizes"] && count > 1) return NO;
    if (!uploadRecords(device, resources, vertex, test[@"records"], buffers, constants)) return NO;
    NSMutableDictionary<NSNumber *, NSData *> *fragment = [NSMutableDictionary dictionary];
    if (test[@"color"]) fragment[@0] = words(test[@"color"]);
    for (NSString *key in test[@"fragmentBuffers"])
        fragment[@(key.integerValue)] = words(test[@"fragmentBuffers"][key]);
    NSMutableDictionary<NSNumber *, id<MTLTexture>> *textures = [NSMutableDictionary dictionary];
    if (test[@"input"]) {
        NSDictionary *image = @{@"size":@[@(side),@(side),@1], @"channels":@4, @"data":test[@"input"]};
        textures[@0] = upload(resources, @"input", device, image, nil);
        if (!textures[@0]) return NO;
    }
    for (NSString *key in test[@"textures"]) {
        NSDictionary *input = test[@"textures"][key];
        id<MTLTexture> t;
        if (input[@"source"]) {
            id<MTLTexture> array = (id<MTLTexture>)resources[input[@"source"]];
            NSUInteger slice = [input[@"slice"] unsignedIntegerValue];
            if (!test[@"prepare"] || ![array conformsToProtocol:@protocol(MTLTexture)] ||
                array.textureType != MTLTextureType2DArray || slice >= array.arrayLength ||
                !(array.usage & MTLTextureUsageShaderRead)) return NO;
            t = [array newTextureViewWithPixelFormat:array.pixelFormat textureType:MTLTextureType2D
                                            levels:NSMakeRange(0, 1) slices:NSMakeRange(slice, 1)];
        } else {
            t = upload(resources, key, device, input, nil);
        }
        if (!t) return NO;
        textures[@(key.integerValue)] = t;
    }
    NSMutableArray *vertexTextures = [NSMutableArray array];
    for (NSDictionary *image in test[@"vertexTextures"]) {
        NSString *key = [NSString stringWithFormat:@"vertex%lu", vertexTextures.count];
        id<MTLTexture> tex = upload(resources, key, device, image, nil);
        if (!tex) return NO;
        [vertexTextures addObject:tex];
    }
    NSMutableArray *samplers = [NSMutableArray array];
    NSUInteger nSamplers = [test[@"samplers"] unsignedIntValue] ?: (test[@"input"] ? 1 : 0);
    if (nSamplers > 16) return NO;
    for (NSUInteger i = 0; i < nSamplers; ++i) {
        MTLSamplerDescriptor *s = [MTLSamplerDescriptor new];
        if ([test[@"comparison"] containsObject:@(i)]) s.compareFunction = MTLCompareFunctionLess;
        if ([test[@"mipSamplers"] containsObject:@(i)]) s.mipFilter = MTLSamplerMipFilterNearest;
        if ([test[@"linearSamplers"] containsObject:@(i)]) s.minFilter = s.magFilter = MTLSamplerMinMagFilterLinear;
        if ([test[@"repeatSamplers"] containsObject:@(i)]) s.sAddressMode = s.tAddressMode = MTLSamplerAddressModeRepeat;
        [samplers addObject:[device newSamplerStateWithDescriptor:s]];
    }
    BOOL quad = [test[@"quad"] boolValue];
    BOOL point = [test[@"point"] boolValue];
    NSUInteger instances = [test[@"instances"] unsignedIntegerValue] ?: 1;
    NSUInteger base = [test[@"baseInstance"] unsignedIntegerValue];
    if (instances > 1024 || base > UINT32_MAX - instances) return NO;
    id<MTLBuffer> indices = nil, args = nil;
    NSMutableArray<id<MTLBuffer>> *streams = [NSMutableArray array];
    if (indirect) {
        if (quad || point || prepass || slices || test[@"uv"]) return NO;
        NSData *positions = words(mesh[@"positions"]);
        NSUInteger vertices = positions.length / 16;
        if (!vertices || vertices > UINT16_MAX || positions.length % 16) return NO;
        for (NSData *stream in [@[positions] arrayByAddingObjectsFromArray:attributes]) {
            if (stream.length != positions.length) return NO;
            NSString *key = [NSString stringWithFormat:@"attribute%lu", streams.count];
            id<MTLBuffer> value = uploadBuffer(device, resources, key, stream.bytes, stream.length);
            if (!value) return NO;
            [streams addObject:value];
        }
        NSArray *order = mesh[@"indices"];
        if (!order.count || order.count % 3 || order.count > UINT32_MAX) return NO;
        NSMutableData *triangles = [NSMutableData dataWithLength:order.count * sizeof(uint16_t)];
        for (NSUInteger i = 0; i < order.count; ++i) {
            NSUInteger index = [order[i] unsignedIntegerValue];
            if (index >= vertices) return NO;
            ((uint16_t *)triangles.mutableBytes)[i] = (uint16_t)index;
        }
        const MTLDrawIndexedPrimitivesIndirectArguments command = {
            .indexCount = (uint32_t)order.count, .instanceCount = (uint32_t)instances, .baseInstance = (uint32_t)base,
        };
        indices = uploadBuffer(device, resources, @"indices", triangles.bytes, triangles.length);
        args = uploadBuffer(device, resources, @"arguments", &command, sizeof(command));
        if (!indices || !args) return NO;
    }
    *encode = ^(id<MTLCommandBuffer> command, NSUInteger count) {
        // A fresh pass per draw prevents hidden-surface removal of earlier draws.
        NSUInteger passes = prepass ? 2 : 1;
        for (NSUInteger n = 0; n < count * passes; ++n) {
            BOOL writes = prepass && n % 2 == 0;
            id<MTLRenderCommandEncoder> encoder = [command renderCommandEncoderWithDescriptor:writes ? storage : pass];
            [encoder setRenderPipelineState:writes ? prepass : pipeline];
            [encoder setFrontFacingWinding:[test[@"reverse"] boolValue] ? MTLWindingClockwise : MTLWindingCounterClockwise];
            if (indirect) {
                for (NSUInteger i = 0; i < streams.count; ++i)
                    [encoder setVertexBuffer:streams[i] offset:0 atIndex:30-i];
            } else {
                const float vertices[] = {-1,-1,0.5,1, 3,-1,0.5,1, -1,3,0.5,1, 3,3,0.5,1};
                [encoder setVertexBytes:vertices length:sizeof(vertices) atIndex:30];
                for (NSUInteger i = 0; i < attributes.count; ++i)
                    [encoder setVertexBytes:attributes[i].bytes length:attributes[i].length atIndex:29-i];
            }
            if (test[@"uv"] || slices) {
                const float uv[] = {0,1,0,0, 2,1,0,0, 0,-1,0,0};
                const float projected[] = {0,0,0,0, 2,0,0,0, 0,2,0,0};
                [encoder setVertexBytes:slices ? projected : uv length:sizeof(uv) atIndex:29];
            }
            for (NSNumber *i in constants)
                [encoder setVertexBytes:constants[i].bytes length:constants[i].length atIndex:i.unsignedIntegerValue];
            for (NSString *key in buffers)
                [encoder setVertexBuffer:buffers[key] offset:0 atIndex:[slots[key] unsignedIntegerValue]];
            if (!writes) {
                if (multisampled) [encoder setFragmentTexture:multisampled atIndex:0];
                if (depth) [encoder setDepthStencilState:depth];
                for (NSNumber *i in fragment)
                    [encoder setFragmentBytes:fragment[i].bytes length:fragment[i].length atIndex:i.unsignedIntegerValue];
                for (NSNumber *i in textures)
                    [encoder setFragmentTexture:textures[i] atIndex:i.unsignedIntegerValue];
                for (NSUInteger i = 0; i < samplers.count; ++i)
                    [encoder setFragmentSamplerState:samplers[i] atIndex:i];
            }
            for (NSUInteger i = 0; i < vertexTextures.count; ++i)
                [encoder setVertexTexture:vertexTextures[i] atIndex:i];
            if (vertexTextures.count)
                for (NSUInteger i = 0; i < samplers.count; ++i)
                    [encoder setVertexSamplerState:samplers[i] atIndex:i];
            if (indirect) {
                [encoder drawIndexedPrimitives:MTLPrimitiveTypeTriangle indexType:MTLIndexTypeUInt16
                                  indexBuffer:indices indexBufferOffset:0 indirectBuffer:args indirectBufferOffset:0];
            } else {
                [encoder drawPrimitives:point ? MTLPrimitiveTypePoint : quad ? MTLPrimitiveTypeTriangleStrip : MTLPrimitiveTypeTriangle
                           vertexStart:0 vertexCount:point ? 1 : quad ? 4 : 3 instanceCount:instances baseInstance:base];
            }
            [encoder endEncoding];
        }
    };
    (*encode)(cmd, 1);
    [cmd commit];
    [cmd waitUntilCompleted];
    if (cmd.status != MTLCommandBufferStatusCompleted) {
        *error = cmd.error;
        return NO;
    }
    if (!checkRecords(test[@"records"], buffers, error)) return NO;
    NSMutableData *readback = [NSMutableData dataWithLength:side*side*channels*4];
    [output getBytes:readback.mutableBytes bytesPerRow:side*channels*4 fromRegion:MTLRegionMake2D(0,0,side,side) mipmapLevel:0];
    const uint32_t *pixels = readback.bytes;
    // Local player comparisons require a finite, nonconstant image before timing.
    if (pairColor) {
        if (hasDepth || sameColor || format != MTLPixelFormatRGBA32Float) return NO;
        if (test[@"expectedRed"]) {
            NSData *red = words(test[@"expectedRed"]);
            if (red.length != side * side * sizeof(uint32_t)) return NO;
            for (NSUInteger i = 0; i < side * side; ++i) {
                uint32_t want = ((const uint32_t *)red.bytes)[i];
                if (pixels[4*i] != want) {
                    NSLog(@"pixel %lu red: expected %08x, got %08x", i, want, pixels[4*i]);
                    return mismatch(error);
                }
            }
        }
        if (!*pairColor) {
            const float *rgba = readback.bytes;
            BOOL varied = NO;
            for (NSUInteger i = 0; i < side*side*4; ++i) {
                if (!isfinite(rgba[i])) {
                    NSLog(@"Nonfinite color at word %lu", i);
                    return NO;
                }
                if (rgba[i] != rgba[i % 4]) varied = YES;
            }
            if (!varied) {
                NSLog(@"Constant color image");
                return NO;
            }
            *pairColor = readback;
            return YES;
        }
    }
    NSData *expected = pairColor ? *pairColor : words(test[@"expected"]);
    if (expected.length != readback.length) return NO;
    if (sameColor) {
        NSMutableData *second = [NSMutableData dataWithLength:readback.length];
        [pass.colorAttachments[1].texture getBytes:second.mutableBytes bytesPerRow:side*channels*4
                                       fromRegion:MTLRegionMake2D(0,0,side,side) mipmapLevel:0];
        if (![second isEqualToData:expected]) {
            NSLog(@"Second color attachment differs from CPU reference");
            return mismatch(error);
        }
    }
    if (hasDepth) {
        NSMutableData *z = [NSMutableData dataWithLength:side*side*4];
        [pass.depthAttachment.texture getBytes:z.mutableBytes bytesPerRow:side*4 fromRegion:MTLRegionMake2D(0,0,side,side) mipmapLevel:0];
        NSData *want = slices ? expected : words(test[@"depth"]);
        if (!slices && want.length != z.length) return NO;
        for (NSUInteger i = 0; i < side*side; ++i) {
            uint32_t value = ((const uint32_t *)z.bytes)[i];
            uint32_t target = ((const uint32_t *)want.bytes)[slices ? i*channels : i];
            if (value != target) {
                NSLog(@"depth %lu: expected %08x, got %08x", i, target, value);
                return mismatch(error);
            }
        }
    }
    for (NSUInteger i = 0; i < side*side*channels; ++i) {
        uint32_t want = ((const uint32_t *)expected.bytes)[i];
        if (pixels[i] != want) {
            NSLog(@"pixel %lu channel %lu: expected %08x, got %08x", i/channels, i%channels, want, pixels[i]);
            return mismatch(error);
        }
    }
    return YES;
}

static BOOL checkBatchColor(id<MTLTexture> output, NSData *expected, NSError **error) {
    NSUInteger row = output.width * 4 * sizeof(float);
    if (!output || !expected || expected.length != row * output.height) return NO;
    NSMutableData *readback = [NSMutableData dataWithLength:expected.length];
    [output getBytes:readback.mutableBytes bytesPerRow:row
          fromRegion:MTLRegionMake2D(0,0,output.width,output.height) mipmapLevel:0];
    return [readback isEqualToData:expected] || mismatch(error);
}

// Capture the same batch used for timing, in a separate process with capture enabled.
static BOOL recordBatch(id<MTLCommandQueue> queue, Encode encode, NSUInteger batch,
                        NSString *path, id<MTLTexture> output, NSData *expected, NSError **error) {
    MTLCaptureManager *manager = MTLCaptureManager.sharedCaptureManager;
    if (!encode || !batch || batch > 1024 || !output || !path.isAbsolutePath ||
        ![path.pathExtension isEqualToString:@"gputrace"] ||
        [NSFileManager.defaultManager fileExistsAtPath:path] || manager.isCapturing ||
        ![manager supportsDestination:MTLCaptureDestinationGPUTraceDocument]) return NO;
    MTLCaptureDescriptor *desc = [MTLCaptureDescriptor new];
    desc.captureObject = queue;
    desc.destination = MTLCaptureDestinationGPUTraceDocument;
    desc.outputURL = [NSURL fileURLWithPath:path];
    if (![manager startCaptureWithDescriptor:desc error:error]) return NO;
    id<MTLCommandBuffer> cmd = [queue commandBuffer];
    encode(cmd, batch);
    [cmd commit];
    [cmd waitUntilCompleted];
    [manager stopCapture];
    if (cmd.status != MTLCommandBufferStatusCompleted) {
        *error = cmd.error;
        return NO;
    }
    return checkBatchColor(output, expected, error);
}

// One warmup block, then ABBA and BAAB blocks to balance execution order.
static BOOL timePair(id<MTLCommandQueue> queue, Encode __strong *encode, NSUInteger batch,
                     NSArray *shapes, id<MTLTexture> output, NSData *color, NSError **error) {
    if (!batch || batch > 1024) return NO;
    NSArray<NSMutableArray *> *samples = @[[NSMutableArray array], [NSMutableArray array]];
    const NSUInteger warmup = 1, blocks = 21;
    for (NSUInteger block = 0; block < warmup + blocks; ++block) {
        for (NSUInteger i = 0; i < 4; ++i) @autoreleasepool {
            NSUInteger backend = (block + (i == 0 || i == 3)) % 2;
            id<MTLCommandBuffer> cmd = [queue commandBuffer];
            encode[backend](cmd, batch);
            [cmd commit];
            [cmd waitUntilCompleted];
            if (cmd.status != MTLCommandBufferStatusCompleted) {
                *error = cmd.error;
                return NO;
            }
            // Check one full batch per backend before the two remaining warmup submissions.
            if (color && block == 0 && i < 2 && !checkBatchColor(output, color, error)) return NO;
            if (block >= warmup) [samples[backend] addObject:@((cmd.GPUEndTime - cmd.GPUStartTime) * 1e6 / batch)];
        }
    }
    NSMutableDictionary *report = [@{@"samples_us":samples, @"batch":@(batch), @"device":queue.device.name,
                                     @"order":@"ABBA/BAAB", @"warmup_blocks":@(warmup)} mutableCopy];
    if (shapes.count) report[@"threads_per_threadgroup"] = shapes;
    if (color) report[@"rgba32float_sha256"] = sourceDigest(color);
    NSData *json = [NSJSONSerialization dataWithJSONObject:report options:0 error:error];
    return json && fwrite(json.bytes, 1, json.length, stdout) == json.length;
}

static BOOL dispatch(id<MTLCommandQueue> queue, NSDictionary *test, Resources *resources,
                     NSMutableArray *shapes, Encode *encode, NSError **error) {
    NSDictionary *kernel = test[@"kernel"];
    NSDictionary *slots = kernel[@"bindings"];
    NSDictionary *atomicFormats = kernel[@"atomic_textures"];
    id<MTLFunction> fn = compile(queue.device, kernel[@"msl"], @"computeMain", atomicFormats.count > 0, NO, NO, error);
    if (!fn) return NO;
    id<MTLComputePipelineState> pipeline = [queue.device newComputePipelineStateWithFunction:fn error:error];
    if (!pipeline) return NO;
    if (pipeline.staticThreadgroupMemoryLength > queue.device.maxThreadgroupMemoryLength) {
        NSLog(@"Threadgroup needs %lu bytes, device supports %lu",
              pipeline.staticThreadgroupMemoryLength, queue.device.maxThreadgroupMemoryLength);
        *error = [NSError errorWithDomain:@"ThreadgroupSize" code:4 userInfo:nil];
        return NO;
    }

    id<MTLCommandBuffer> cmd = [queue commandBuffer];
    id<MTLSamplerState> point = nil;
    if (slots[@"s0"]) {
        MTLSamplerDescriptor *desc = [MTLSamplerDescriptor new];
        if ([kernel[@"comparison_samplers"] containsObject:slots[@"s0"]])
            desc.compareFunction = MTLCompareFunctionLess;
        point = [queue.device newSamplerStateWithDescriptor:desc];
    }
    Constants *constants = [NSMutableDictionary dictionary];
    for (NSString *key in kernel[@"constants"]) {
        NSUInteger index = key.integerValue;
        if (index >= [test[@"buffers"] count]) return NO;
        NSData *buffer = words(test[@"buffers"][index]);
        if (!buffer.length || buffer.length < [kernel[@"constants"][key] unsignedIntValue]) return NO;
        NSNumber *slot = slots[[@"b" stringByAppendingString:key]];
        if (!slot) return NO;
        constants[slot] = buffer;
    }
    Buffers *buffers = [NSMutableDictionary dictionary];
    NSDictionary *records = test[@"records"];
    if (!uploadRecords(queue.device, resources, kernel, records, buffers, constants)) return NO;
    NSDictionary *members = kernel[@"buffer_arguments"];
    id<MTLBuffer> views = nil;
    if (members) {
        if (!slots[@"views"] || members.count != buffers.count ||
            queue.device.argumentBuffersSupport != MTLArgumentBuffersTier2) return NO;
        id<MTLArgumentEncoder> args = [fn newArgumentEncoderWithBufferIndex:[slots[@"views"] unsignedIntegerValue]];
        if (!args.encodedLength) return NO;
        views = [queue.device newBufferWithLength:args.encodedLength options:MTLResourceStorageModeShared];
        if (!views) return NO;
        [args setArgumentBuffer:views offset:0];
        for (NSString *key in buffers)
            [args setBuffer:buffers[key] offset:0 atIndex:[members[key] unsignedIntegerValue]];
    }
    NSMutableDictionary *textures = [NSMutableDictionary dictionary];
    NSDictionary *inputs = test[@"textures"];
    for (NSString *key in inputs) {
        NSDictionary *input = inputs[key];
        if (!slots[key]) return NO;
        if (buffers[key]) return NO;
        id<MTLTexture> tex = upload(resources, key, queue.device, input, atomicFormats[[slots[key] stringValue]]);
        if (!tex) return NO;
        textures[key] = tex;
    }
    MTLSize groups = sizeOfGrid(test[@"groups"]), threads = sizeOfGrid(kernel[@"threads"]);
    // Independent texels may use a physical shape different from DXBC. Keep
    // every logical invocation, including the shader's own padding threads.
    MTLSize grid = MTLSizeMake(groups.width * threads.width, groups.height * threads.height,
                               groups.depth * threads.depth);
    BOOL partial = NO;
    if (kernel[@"metal_threads"] && [queue.device supportsFamily:MTLGPUFamilyApple4]) {
        MTLSize shape = sizeOfGrid(kernel[@"metal_threads"]);
        if (!shape.width || !shape.height || !shape.depth ||
            shape.width > pipeline.maxTotalThreadsPerThreadgroup / shape.height / shape.depth) return NO;
        threads = shape;
        partial = grid.width % shape.width || grid.height % shape.height || grid.depth % shape.depth;
        groups = MTLSizeMake(grid.width / shape.width, grid.height / shape.height, grid.depth / shape.depth);
    }
    [shapes addObject:@[@(threads.width), @(threads.height), @(threads.depth)]];
    *encode = ^(id<MTLCommandBuffer> command, NSUInteger count) {
        id<MTLComputeCommandEncoder> encoder = [command computeCommandEncoder];
        [encoder setComputePipelineState:pipeline];
        if (point) [encoder setSamplerState:point atIndex:[slots[@"s0"] unsignedIntValue]];
        for (NSNumber *slot in constants) {
            NSData *data = constants[slot];
            [encoder setBytes:data.bytes length:data.length atIndex:slot.unsignedIntegerValue];
        }
        if (views) [encoder setBuffer:views offset:0 atIndex:[slots[@"views"] unsignedIntegerValue]];
        for (NSString *key in buffers) {
            if (views) {
                MTLResourceUsage usage = [key hasPrefix:@"u"] ? MTLResourceUsageRead | MTLResourceUsageWrite : MTLResourceUsageRead;
                [encoder useResource:buffers[key] usage:usage];
            } else {
                [encoder setBuffer:buffers[key] offset:0 atIndex:[slots[key] unsignedIntValue]];
            }
        }
        for (NSString *key in textures)
            [encoder setTexture:textures[key] atIndex:[slots[key] unsignedIntValue]];
        for (NSUInteger k = 0; k < count; ++k) {
            if (partial) [encoder dispatchThreads:grid threadsPerThreadgroup:threads];
            else [encoder dispatchThreadgroups:groups threadsPerThreadgroup:threads];
        }
        [encoder endEncoding];
    };
    (*encode)(cmd, 1);
    [cmd commit];
    [cmd waitUntilCompleted];
    if (cmd.status != MTLCommandBufferStatusCompleted) {
        *error = cmd.error;
        return NO;
    }
    if (!checkRecords(records, buffers, error)) return NO;
    for (NSString *key in inputs) {
        if (![key hasPrefix:@"u"]) continue;
        id<MTLTexture> tex = textures[key];
        NSUInteger row = tex.width * [inputs[key][@"channels"] unsignedIntValue] * 4, image = row * tex.height;
        NSMutableData *result = [NSMutableData dataWithLength:image * tex.depth * tex.arrayLength];
        MTLRegion region = MTLRegionMake3D(0, 0, 0, tex.width, tex.height, tex.depth);
        for (NSUInteger i = 0; i < tex.arrayLength; ++i)
            [tex getBytes:(char *)result.mutableBytes + i * image bytesPerRow:row bytesPerImage:image
                fromRegion:region mipmapLevel:0 slice:i];
        NSData *expected = words(inputs[key][@"expected"]);
        if (result.length != expected.length) return NO;
        const uint32_t *got = result.bytes, *want = expected.bytes;
        for (NSUInteger i = 0; i < result.length / 4; ++i) {
            if (got[i] != want[i]) {
                NSLog(@"%@ word %lu: expected %08x, got %08x", key, (unsigned long)i, want[i], got[i]);
                return mismatch(error);
            }
        }
    }
    return YES;
}

int main(int argc, const char **argv) {
    @autoreleasepool {
        BOOL record = argc == 5 && !strcmp(argv[2], "--capture");
        if (argc != 2 && !record) return 2;
        NSError *error = nil;
        NSData *data = [NSData dataWithContentsOfFile:@(argv[1]) options:0 error:&error];
        NSDictionary *test = data ? [NSJSONSerialization JSONObjectWithData:data options:0 error:&error] : nil;
        id<MTLCommandQueue> queue = [MTLCreateSystemDefaultDevice() newCommandQueue];
        if (!queue || !test) return 1;
        BOOL compareColor = [test[@"compareColor"] boolValue];
        if (record && !compareColor) return 2;
        if (compareColor && (!test[@"reference"] || test[@"expected"] || test[@"kernel"])) return 2;
        NSData *pairColor = nil;
        Encode encode[2] = {nil, nil};
        Resources *resources = [NSMutableDictionary dictionary];
        NSMutableArray *shapes = [NSMutableArray array];
        if (test[@"prepare"]) {
            Encode preparation = nil;
            if (test[@"kernel"] || test[@"batch"] || test[@"reference"]) return 2;
            if (!dispatch(queue, test[@"prepare"], resources, shapes, &preparation, &error)) {
                NSLog(@"Compute preparation failed: %@", error);
                return 1;
            }
        }
        for (NSUInteger i = 0; i < (test[@"reference"] ? 2 : 1); ++i) {
            NSMutableDictionary *job = [test mutableCopy];
            if (i) {
                for (NSString *key in (test[@"kernel"] ? @[@"kernel"] : @[@"vertex",@"fragment"])) {
                    if (!test[@"reference"][key]) return 2;
                    job[key] = test[@"reference"][key];
                }
            }
            Encode work = nil;
            if (!(job[@"kernel"] ? dispatch(queue, job, resources, shapes, &work, &error)
                                 : draw(queue, job, resources, compareColor ? &pairColor : NULL, &work, &error))) {
                if ([error.domain isEqual:@"ThreadgroupSize"]) return 4;
                NSLog(@"%@ readback failed on %@: %@", i ? @"Reference" : @"Rust", queue.device.name, error);
                if (i && [error.domain isEqual:@"ReadbackMismatch"]) return 3;
                return 1;
            }
            encode[i] = work;
        }
        NSUInteger batch = [test[@"batch"] unsignedIntegerValue];
        id<MTLTexture> output = (id<MTLTexture>)resources[@"output"];
        if (record) {
            for (NSUInteger i = 0; i < 2; ++i) {
                if (!recordBatch(queue, encode[i], batch, @(argv[3+i]), output, pairColor, &error)) {
                    NSLog(@"Metal trace capture failed on %@: %@", queue.device.name, error);
                    return 1;
                }
            }
            return puts(sourceDigest(pairColor).UTF8String) < 0;
        }
        if (test[@"batch"] && (!encode[1] || !timePair(queue, encode, batch, shapes, output, pairColor, &error))) {
            NSLog(@"GPU timing failed on %@: %@", queue.device.name, error);
            return 1;
        }
    }
    return 0;
}
