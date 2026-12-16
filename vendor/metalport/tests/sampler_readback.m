// Draw a point for each translated fragment program and return one RGBA8 pixel per draw.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import "../tools/metal_entry.h"

static id<MTLFunction> shader(id<MTLDevice> device, const char *path) {
    NSError *error = nil;
    NSString *source = [NSString stringWithContentsOfFile:@(path) encoding:NSUTF8StringEncoding error:&error];
    MTLCompileOptions *options = [MTLCompileOptions new];
    options.languageVersion = MTLLanguageVersion2_3;
    id<MTLLibrary> library = source ? [device newLibraryWithSource:source options:options error:&error] : nil;
    NSString *entry = graphicsEntry(source);
    id<MTLFunction> function = entry ? [library newFunctionWithName:entry] : nil;
    if (!function) {
        NSLog(@"Cannot load %s: %@", path, error);
        exit(1);
    }
    return function;
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        id<MTLDevice> device = MTLCreateSystemDefaultDevice();
        if (!device || argc < 3) return 2;
        id<MTLCommandQueue> queue = [device newCommandQueue];
        MTLPixelFormat format = MTLPixelFormatRGBA8Unorm;
        MTLTextureDescriptor *texture = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:format
                                                width:2 height:2 mipmapped:YES];
        texture.storageMode = MTLStorageModeShared;
        texture.usage = MTLTextureUsageShaderRead;
        id<MTLTexture> input = [device newTextureWithDescriptor:texture];
        const uint8_t base[] = {0, 0, 0, 255, 255, 0, 0, 255, 0, 255, 0, 255, 255, 255, 0, 255};
        const uint8_t mip[] = {0, 0, 255, 255};
        [input replaceRegion:MTLRegionMake2D(0, 0, 2, 2) mipmapLevel:0 withBytes:base bytesPerRow:8];
        [input replaceRegion:MTLRegionMake2D(0, 0, 1, 1) mipmapLevel:1 withBytes:mip bytesPerRow:4];

        texture.width = texture.height = texture.mipmapLevelCount = 1;
        texture.usage = MTLTextureUsageRenderTarget;
        id<MTLTexture> output = [device newTextureWithDescriptor:texture];
        if (!queue || !input || !output) return 2;
        MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
        pass.colorAttachments[0].texture = output;
        pass.colorAttachments[0].clearColor = MTLClearColorMake(0, 0, 0, 0);
        pass.colorAttachments[0].loadAction = MTLLoadActionClear;
        pass.colorAttachments[0].storeAction = MTLStoreActionStore;
        MTLRenderPipelineDescriptor *pipeline = [MTLRenderPipelineDescriptor new];
        pipeline.inputPrimitiveTopology = MTLPrimitiveTopologyClassPoint;
        pipeline.colorAttachments[0].pixelFormat = format;
        pipeline.vertexFunction = shader(device, argv[1]);
        for (int i = 2; i < argc; ++i) {
            pipeline.fragmentFunction = shader(device, argv[i]);
            NSError *error = nil;
            id<MTLRenderPipelineState> state = [device newRenderPipelineStateWithDescriptor:pipeline error:&error];
            if (!state) { NSLog(@"%s: %@", argv[i], error); return 1; }
            id<MTLCommandBuffer> command = [queue commandBuffer];
            id<MTLRenderCommandEncoder> encoder = [command renderCommandEncoderWithDescriptor:pass];
            [encoder setRenderPipelineState:state];
            // Deliberately leave every sampler argument unbound.
            [encoder setFragmentTexture:input atIndex:0];
            [encoder drawPrimitives:MTLPrimitiveTypePoint vertexStart:0 vertexCount:1];
            [encoder endEncoding];
            [command commit];
            [command waitUntilCompleted];
            if (command.status != MTLCommandBufferStatusCompleted) {
                NSLog(@"%s: %@", argv[i], command.error);
                return 1;
            }
            uint8_t rgba[4];
            [output getBytes:rgba bytesPerRow:4 fromRegion:MTLRegionMake2D(0, 0, 1, 1) mipmapLevel:0];
            fwrite(rgba, 1, sizeof(rgba), stdout);
        }
    }
    return 0;
}
