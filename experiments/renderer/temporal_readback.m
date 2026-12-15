// Compare the packaged HDR solver pipelines on identical synthetic input.
// Build locally with clang -O2 -fobjc-arc -framework Foundation -framework Metal.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <simd/simd.h>
#import "../../graphics/metal_source.h"

typedef _Float16 Half;
typedef id<MTLTexture> Texture;
typedef id<MTLRenderPipelineState> Pipeline;
static void check(BOOL ok, NSString *message) {
    if (!ok) { fprintf(stderr, "%s\n", message.UTF8String); exit(1); }
}

static id<MTLFunction> shader(id<MTLDevice> gpu, NSString *path, MTLFunctionType stage) {
    MTLCompileOptions *opts = [MTLCompileOptions new];
    opts.languageVersion = MTLLanguageVersion2_3;
    id<MTLFunction> fn = nil;
    NSString *issue = compileStage(gpu, opts, path.stringByDeletingLastPathComponent,
                                    path.lastPathComponent.stringByDeletingPathExtension, stage, &fn);
    check(issue == nil, issue);
    return fn;
}

static Pipeline pipeline(id<MTLDevice> gpu, id<MTLFunction> vs, id<MTLFunction> fs, int count) {
    MTLRenderPipelineDescriptor *desc = [MTLRenderPipelineDescriptor new];
    desc.vertexFunction = vs;
    desc.fragmentFunction = fs;
    MTLVertexDescriptor *attrs = [MTLVertexDescriptor vertexDescriptor];
    attrs.attributes[0].format = MTLVertexFormatFloat3;
    attrs.attributes[0].bufferIndex = 30;
    attrs.layouts[30].stride = sizeof(simd_float3);
    desc.vertexDescriptor = attrs;
    for (int i = 0; i < count; ++i) desc.colorAttachments[i].pixelFormat = MTLPixelFormatRGBA16Float;
    NSError *error = nil;
    Pipeline result = [gpu newRenderPipelineStateWithDescriptor:desc error:&error];
    check(result != nil, error.localizedDescription ?: @"Link failed");
    return result;
}

static Texture makeTexture(id<MTLDevice> gpu, int w, int h, MTLPixelFormat format, BOOL output) {
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:format
                                                        width:w height:h mipmapped:NO];
    d.usage = MTLTextureUsageShaderRead | (output ? MTLTextureUsageRenderTarget : 0);
    d.storageMode = MTLStorageModeShared;
    Texture tex = [gpu newTextureWithDescriptor:d];
    check(tex != nil, @"No texture");
    return tex;
}

static void fill(Texture source, Texture history, Texture depth, Texture motion) {
    int w = (int)source.width, h = (int)source.height;
    Half *color = malloc(w * 4 * sizeof(Half)), *prev = malloc(w * 4 * sizeof(Half));
    Half *velocity = malloc(w * 2 * sizeof(Half));
    float *z = malloc(w * sizeof(float));
    check(color && prev && velocity && z, @"Unable to allocate test inputs");
    uint32_t state = 0xD17E;
    for (int y = 0; y < h; ++y) {
        for (int x = 0; x < w; ++x) {
            state = state * 1664525u + 1013904223u;
            z[x] = ((x + 2 * y) % 103 < 40) ? 0.001f : ((state >> 16) / 65535.f);
            velocity[x*2] = x < w/3 ? 0 : (x % 41 - 20) / (float)w;
            velocity[x*2+1] = y < h/2 ? 0 : (y % 27 - 13) / (float)h;
            for (int c = 0; c < 4; ++c) {
                float value = ((state >> (8 * c)) & 255) / 255.f;
                float scale = (c == 3 || y < h/3) ? 1 : (x % 32 == 1 ? 512 : 5);
                color[4*x+c] = value * scale;
                prev[4*x+c] = (1.f - value) * scale;
            }
        }
        MTLRegion row = MTLRegionMake2D(0, y, w, 1);
        [source replaceRegion:row mipmapLevel:0 withBytes:color bytesPerRow:w*8];
        [history replaceRegion:row mipmapLevel:0 withBytes:prev bytesPerRow:w*8];
        [motion replaceRegion:row mipmapLevel:0 withBytes:velocity bytesPerRow:w*4];
        [depth replaceRegion:row mipmapLevel:0 withBytes:z bytesPerRow:w*4];
    }
    free(color); free(prev); free(velocity); free(z);
}

static double draw(id<MTLCommandQueue> queue, Pipeline state, NSArray *input, NSArray *samplers,
                   NSArray *output, unsigned frame, unsigned repeat) {
    Texture dst = output[0];
    const float w = dst.width, h = dst.height;
    // The local PPv2 constant layout has the screen scale followed by
    // texel sizes, jitter, blend weights, motion factor and sharpness.
    simd_float4 cb[33] = {};
    cb[26] = (simd_float4){1,1,1,1};
    cb[28] = cb[29] = (simd_float4){1/w,1/h,w,h};
    cb[30] = (simd_float4){((frame*5)%8 / 8.f - .5f) / w, ((frame*3)%7 / 7.f - .5f) / h,0,0};
    cb[31] = (simd_float4){.95f,.85f,6000,0};
    cb[32].x = frame % 2 ? .25f : 0;
    simd_float3 tri[] = {{-1,-1,0},{-1,3,0},{3,-1,0}};
    MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
    for (NSUInteger i = 0; i < output.count; ++i) {
        pass.colorAttachments[i].texture = output[i];
        pass.colorAttachments[i].loadAction = MTLLoadActionDontCare;
        pass.colorAttachments[i].storeAction = MTLStoreActionStore;
    }
    id<MTLCommandBuffer> batch = [queue commandBuffer];
    for (unsigned i = 0; i < repeat; ++i) {
        id<MTLRenderCommandEncoder> enc = [batch renderCommandEncoderWithDescriptor:pass];
        [enc setRenderPipelineState:state];
        [enc setVertexBytes:tri length:sizeof(tri) atIndex:30];
        [enc setVertexBytes:cb length:27 * sizeof(simd_float4) atIndex:0];
        [enc setFragmentBytes:cb length:sizeof(cb) atIndex:0];
        for (NSUInteger j = 0; j < input.count; ++j) [enc setFragmentTexture:input[j] atIndex:j];
        for (NSUInteger j = 0; j < samplers.count; ++j) [enc setFragmentSamplerState:samplers[j] atIndex:j];
        [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
        [enc endEncoding];
    }
    [batch commit];
    [batch waitUntilCompleted];
    check(batch.status == MTLCommandBufferStatusCompleted, batch.error.localizedDescription ?: @"Draw failed");
    return (batch.GPUEndTime - batch.GPUStartTime) * 1e3 / repeat;
}

static void compare(Texture current, Texture history, Texture single) {
    NSUInteger w = current.width, h = current.height, bytes = 8*w*h;
    MTLRegion region = MTLRegionMake2D(0,0,w,h);
    Half *reference = malloc(bytes), *test = malloc(bytes);
    check(reference && test, @"Unable to allocate readback buffers");
    [current getBytes:reference bytesPerRow:w*8 fromRegion:region mipmapLevel:0];
    float high = 0, low = INFINITY;
    for (size_t i = 0; i < w*h*4; ++i) {
        check(isfinite((float)reference[i]), @"Non-finite reference");
        high = fmaxf(high, reference[i]);
        low = fminf(low, reference[i]);
    }
    check(low < .5f && high > 1, @"Missing HDR range");
    for (Texture other in @[history, single]) {
        [other getBytes:test bytesPerRow:w*8 fromRegion:region mipmapLevel:0];
        check(memcmp(reference, test, bytes) == 0, @"HDR color mismatch");
    }
    free(reference);
    free(test);
}

static void run(id<MTLDevice> gpu, NSString *vertex, NSString *fragment, BOOL depthTest, BOOL benchmark) {
    id<MTLCommandQueue> queue = [gpu newCommandQueue];
    id<MTLFunction> vs = shader(gpu, vertex, MTLFunctionTypeVertex);
    id<MTLFunction> fs = shader(gpu, fragment, MTLFunctionTypeFragment);
    Pipeline dual = pipeline(gpu, vs, fs, 2), solo = pipeline(gpu, vs, fs, 1);
    MTLSamplerDescriptor *filter = [MTLSamplerDescriptor new];
    filter.sAddressMode = filter.tAddressMode = MTLSamplerAddressModeClampToEdge;
    filter.minFilter = filter.magFilter = MTLSamplerMinMagFilterLinear;
    id<MTLSamplerState> linear = [gpu newSamplerStateWithDescriptor:filter];
    filter.minFilter = filter.magFilter = MTLSamplerMinMagFilterNearest;
    id<MTLSamplerState> point = [gpu newSamplerStateWithDescriptor:filter];
    NSArray *samplers = depthTest ? @[linear, point, linear] : @[linear, linear];
    int w = benchmark ? 3456 : 521, h = benchmark ? 1928 : 289;
    Texture source = makeTexture(gpu,w,h,MTLPixelFormatRGBA16Float,NO);
    Texture depth = makeTexture(gpu,w,h,MTLPixelFormatR32Float,NO);
    Texture motion = makeTexture(gpu,w,h,MTLPixelFormatRG16Float,NO);
    Texture history = makeTexture(gpu,w,h,MTLPixelFormatRGBA16Float,YES);
    Texture next = makeTexture(gpu,w,h,MTLPixelFormatRGBA16Float,YES);
    Texture current = makeTexture(gpu,w,h,MTLPixelFormatRGBA16Float,YES);
    Texture shared = makeTexture(gpu,w,h,MTLPixelFormatRGBA16Float,YES);
    fill(source,history,depth,motion);
    for (unsigned frame = 0; frame < (benchmark ? 44 : 16); ++frame) @autoreleasepool {
        NSArray *input = depthTest ? @[source,history,depth,motion] : @[source,history,motion];
        unsigned repeat = benchmark && frame >= 4 ? 8 : 1;
        double times[2] = {};
        for (int i = 0; i < 2; ++i) {
            unsigned one = (frame+i) % 2;
            times[one] = draw(queue, one ? solo : dual, input, samplers,
                              one ? @[shared] : @[current,next], frame, repeat);
        }
        if (repeat == 1) compare(current, next, shared);
        printf("%d %u %u %d %d %.8f %.8f\n",depthTest,frame,repeat,w,h,times[0],times[1]);
        Texture old = history;
        history = next;
        next = old;
    }
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc < 4 || argc > 5 || (argc == 5 && strcmp(argv[4],"--benchmark"))) return 2;
        id<MTLDevice> gpu = MTLCreateSystemDefaultDevice();
        check(gpu != nil, @"Metal device unavailable");
        run(gpu, @(argv[1]), @(argv[2]), YES, argc == 5);
        run(gpu, @(argv[1]), @(argv[3]), NO, argc == 5);
    }
    return 0;
}
