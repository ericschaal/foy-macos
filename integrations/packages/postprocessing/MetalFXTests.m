// Exercise the same Unity render event against a real Metal command buffer.
#import "MetalFX.m"
#include <assert.h>

static id<MTLCommandBuffer> commands;
static id<MTLCommandEncoder> encoder;

static void endEncoder(void) {
    [encoder endEncoding];
    encoder = nil;
}

static id<MTLCommandBuffer> currentBuffer(void) {
    assert(!encoder);
    return commands;
}

static void *getInterface(uint64_t high, uint64_t low) {
    assert(high == 0x992C8EAEA95811E5 && low == 0x9A62C4B5B9876117);
    static UnityMetal api = {.CurrentCommandBuffer = currentBuffer, .EndCurrentCommandEncoder = endEncoder};
    return &api;
}

static void check(id<MTLDevice> device, MTLPixelFormat format) {
    enum { W = 321, H = 181, OutW = 428, OutH = 242 };
    MTLTextureDescriptor *desc = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:format
        width:W height:H mipmapped:NO];
    desc.usage = MTLTextureUsageShaderRead | MTLTextureUsageRenderTarget;
    desc.storageMode = MTLStorageModeShared;
    id<MTLTexture> input = [device newTextureWithDescriptor:desc];
    uint8_t row[W][4];
    for (int x = 0; x < W; ++x)
        memcpy(row[x], (uint8_t[]){40, x < W / 2 ? 80 : 160, 211, 255}, 4);
    for (int y = 0; y < H; ++y)
        [input replaceRegion:MTLRegionMake2D(0, y, W, 1) mipmapLevel:0 withBytes:row bytesPerRow:sizeof(row)];

    void *result, (*event)(int, void *);
    void *source = (__bridge void *)input;
    assert(!CreateSpatialScaler(source, W, H, &result, &event));
    void *scaler = CreateSpatialScaler(source, OutW, OutH, &result, &event);
    assert(scaler && event && result);
    id<MTLTexture> output = (__bridge id<MTLTexture>)result;
    assert(output.pixelFormat == format && output.storageMode == MTLStorageModePrivate);
    assert(output.width == OutW && output.height == OutH);

    id<MTLCommandQueue> queue = device.newCommandQueue;
    commands = queue.commandBuffer;
    encoder = commands.blitCommandEncoder;
    event(0, scaler);
    const int stride = (4 * OutW + 255) & ~255;
    id<MTLBuffer> data = [device newBufferWithLength:stride * OutH options:MTLResourceStorageModeShared];
    id<MTLBlitCommandEncoder> read = commands.blitCommandEncoder;
    [read copyFromTexture:output sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0, 0, 0)
        sourceSize:MTLSizeMake(OutW, OutH, 1) toBuffer:data destinationOffset:0
        destinationBytesPerRow:stride destinationBytesPerImage:stride * OutH];
    [read endEncoding];
    event(1, scaler);
    [commands commit];
    [commands waitUntilCompleted];
    assert(commands.status == MTLCommandBufferStatusCompleted);
    for (int y = 0; y < OutH; y += OutH - 1) {
        for (int x = 0; x < OutW; x += OutW - 1) {
            uint8_t *pixel = (uint8_t *)data.contents + stride * y + x * 4;
            assert(abs(pixel[0] - 40) <= 3 && abs(pixel[1] - (x ? 160 : 80)) <= 3 && abs(pixel[2] - 211) <= 3);
        }
    }
}

int main(void) {
    @autoreleasepool {
        id<MTLDevice> device = MTLCreateSystemDefaultDevice();
        assert(device);
        UnityPluginLoad(&(UnityInterfaces){.GetInterfaceSplit = getInterface});
        if (@available(macOS 13.0, *)) {
            if ([MTLFXSpatialScalerDescriptor supportsDevice:device]) {
                check(device, MTLPixelFormatRGBA8Unorm_sRGB);
                check(device, MTLPixelFormatRGBA8Unorm);
                return 0;
            }
        }
        puts("MetalFX Spatial unavailable on this device");
        return 0;
    }
}
