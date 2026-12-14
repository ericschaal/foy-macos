// Verify storage side effects from a translated point pass with only fragment buffers bound.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <algorithm>
#include <array>
#include <cstdio>

namespace {
constexpr unsigned guard = 64, words = 4, capacity = 2 * guard + 2 * words;

id<MTLFunction> shader(id<MTLDevice> gpu, const char *path) {
    NSError *error = nil;
    NSString *source = [NSString stringWithContentsOfFile:@(path) encoding:NSUTF8StringEncoding error:&error];
    MTLCompileOptions *options = [MTLCompileOptions new];
    options.languageVersion = MTLLanguageVersion2_3;
    id<MTLLibrary> library = source ? [gpu newLibraryWithSource:source options:options error:&error] : nil;
    id<MTLFunction> function = [library newFunctionWithName:@"xlatMtlMain"];
    if (!function) NSLog(@"Cannot load %s: %@", path, error);
    return function;
}

bool draw(id<MTLCommandQueue> queue, id<MTLRenderPipelineState> pipeline, id<MTLDepthStencilState> test,
          unsigned width, unsigned height, unsigned index, bool visible) {
    // Both records and the padding on either side start with distinct canaries.
    std::array<uint32_t, capacity> expected;
    for (unsigned i = 0; i < capacity; ++i) expected[i] = 0xabcd0000u + i;
    id<MTLBuffer> output = [queue.device newBufferWithBytes:expected.data() length:sizeof(expected)
                                                  options:MTLResourceStorageModeShared];
    const uint32_t cb0[words] = {index, 0x3f123456u, 0xbf654321u, 0x40120304u};
    std::copy_n(cb0, words, expected.begin() + guard + index * words);

    auto texture = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm
                                      width:width height:height mipmapped:NO];
    texture.usage = MTLTextureUsageRenderTarget;
    texture.storageMode = MTLStorageModeShared;
    auto color = [queue.device newTextureWithDescriptor:texture];
    texture.pixelFormat = MTLPixelFormatDepth32Float;
    texture.storageMode = MTLStorageModePrivate;
    auto depth = [queue.device newTextureWithDescriptor:texture];
    if (!output || !color || !depth) return false;

    auto pass = [MTLRenderPassDescriptor renderPassDescriptor];
    pass.colorAttachments[0].texture = color;
    pass.colorAttachments[0].clearColor = MTLClearColorMake(0, 0, 0, 0);
    pass.colorAttachments[0].loadAction = MTLLoadActionClear;
    pass.colorAttachments[0].storeAction = MTLStoreActionStore;
    pass.depthAttachment.texture = depth;
    pass.depthAttachment.loadAction = MTLLoadActionClear;
    pass.depthAttachment.storeAction = MTLStoreActionDontCare;
    // With point z=0 and Less, a zero clear depth rejects the color write.
    pass.depthAttachment.clearDepth = visible ? 1 : 0;
    auto command = [queue commandBuffer];
    auto encoder = [command renderCommandEncoderWithDescriptor:pass];
    if (!encoder) return false;
    [encoder setRenderPipelineState:pipeline];
    [encoder setDepthStencilState:test];
    [encoder setFragmentBytes:cb0 length:sizeof(cb0) atIndex:0];
    [encoder setFragmentBuffer:output offset:guard * sizeof(uint32_t) atIndex:3];
    [encoder drawPrimitives:MTLPrimitiveTypePoint vertexStart:0 vertexCount:1];
    [encoder endEncoding];
    [command commit];
    [command waitUntilCompleted];
    if (command.status != MTLCommandBufferStatusCompleted) {
        NSLog(@"Point draw failed: %@", command.error);
        return false;
    }

    // A late depth failure must preserve every storage write, even with no visible color.
    auto *data = static_cast<const uint32_t *>(output.contents);
    if (!std::equal(expected.begin(), expected.end(), data)) return false;
    std::array<uint32_t, 9 * 9> pixels{};
    [color getBytes:pixels.data() bytesPerRow:width * sizeof(uint32_t)
         fromRegion:MTLRegionMake2D(0, 0, width, height) mipmapLevel:0];
    unsigned red = 0;
    for (unsigned i = 0; i < width * height; ++i) {
        if (!pixels[i]) continue;
        const unsigned x = i % width, y = i / width;
        if (pixels[i] != 0xff0000ffu || x < (width - 1) / 2 || x > width / 2 ||
            y < (height - 1) / 2 || y > height / 2) return false;
        ++red;
    }
    return red == unsigned(visible);
}
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        id<MTLDevice> gpu = MTLCreateSystemDefaultDevice();
        if (!gpu || argc != 3) return 2;
        auto queue = [gpu newCommandQueue];
        auto descriptor = [MTLRenderPipelineDescriptor new];
        descriptor.vertexFunction = shader(gpu, argv[1]);
        descriptor.fragmentFunction = shader(gpu, argv[2]);
        if (!queue || !descriptor.vertexFunction || !descriptor.fragmentFunction) return 2;
        descriptor.inputPrimitiveTopology = MTLPrimitiveTopologyClassPoint;
        descriptor.colorAttachments[0].pixelFormat = MTLPixelFormatRGBA8Unorm;
        descriptor.depthAttachmentPixelFormat = MTLPixelFormatDepth32Float;
        NSError *error = nil;
        auto pipeline = [gpu newRenderPipelineStateWithDescriptor:descriptor error:&error];
        if (!pipeline) { NSLog(@"Pipeline failed: %@", error); return 1; }
        auto depth = [MTLDepthStencilDescriptor new];
        depth.depthCompareFunction = MTLCompareFunctionLess;
        auto test = [gpu newDepthStencilStateWithDescriptor:depth];
        if (!test) return 2;
        unsigned cases = 0, passed = 0;
        for (unsigned width : {8u, 9u}) for (unsigned height : {8u, 9u})
            for (unsigned index : {0u, 1u}) for (bool visible : {true, false}) {
                ++cases;
                if (draw(queue, pipeline, test, width, height, index, visible)) ++passed;
                else fprintf(stderr, "Mismatch at %ux%u index %u visible %d\n", width, height, index, visible);
            }
        printf("{\"cases\":%u,\"passed\":%u,\"words\":%u,\"guards\":%u}\n",
               cases, passed, cases * words, cases * (capacity - words));
        return cases == passed ? 0 : 1;
    }
}
