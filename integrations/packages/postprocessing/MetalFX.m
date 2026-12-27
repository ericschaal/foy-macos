#import <Metal/Metal.h>
#import <MetalFX/MetalFX.h>

// Prefixes of Unity 2022's IUnityInterfaces and IUnityGraphicsMetal C APIs.
typedef struct {
    void *unused[2];
    void *(*GetInterfaceSplit)(uint64_t high, uint64_t low);
} UnityInterfaces;

typedef struct {
    NSBundle *(*MetalBundle)(void);
    id<MTLDevice> (*MetalDevice)(void);
    id<MTLCommandBuffer> (*CurrentCommandBuffer)(void);
    id<MTLCommandEncoder> (*CurrentCommandEncoder)(void);
    void (*EndCurrentCommandEncoder)(void);
} UnityMetal;

static UnityMetal *metal;

void UnityPluginLoad(UnityInterfaces *unity) {
    metal = unity->GetInterfaceSplit(0x992C8EAEA95811E5, 0x9A62C4B5B9876117);
}

// Unity orders both operations on the render thread, including during resize.
static void render(int release, void *handle) {
    if (release) {
        CFRelease(handle);
        return;
    }
    if (@available(macOS 13.0, *)) {
        id<MTLFXSpatialScaler> scaler = (__bridge id<MTLFXSpatialScaler>)handle;
        metal->EndCurrentCommandEncoder();
        [scaler encodeToCommandBuffer:metal->CurrentCommandBuffer()];
    }
}

// MetalFX perceptual mode consumes the encoded values, without sRGB decoding.
static id<MTLTexture> perceptual(id<MTLTexture> texture) {
    switch (texture.pixelFormat) {
        case MTLPixelFormatBGRA8Unorm_sRGB:
            return [texture newTextureViewWithPixelFormat:MTLPixelFormatBGRA8Unorm];
        case MTLPixelFormatRGBA8Unorm_sRGB:
            return [texture newTextureViewWithPixelFormat:MTLPixelFormatRGBA8Unorm];
        case MTLPixelFormatBGRA8Unorm:
        case MTLPixelFormatRGBA8Unorm:
            return texture;
        default:
            return nil;
    }
}

void *CreateSpatialScaler(void *source, int width, int height, void **destination,
                          void (**callback)(int, void *)) {
    if (@available(macOS 13.0, *)) {
        id<MTLTexture> input = perceptual((__bridge id<MTLTexture>)source);
        if (!metal || !input || width <= (int)input.width || height <= (int)input.height ||
            ![MTLFXSpatialScalerDescriptor supportsDevice:input.device])
            return NULL;

        MTLFXSpatialScalerDescriptor *desc = [MTLFXSpatialScalerDescriptor new];
        desc.inputWidth = input.width;
        desc.inputHeight = input.height;
        desc.outputWidth = width;
        desc.outputHeight = height;
        desc.colorTextureFormat = input.pixelFormat;
        desc.outputTextureFormat = MTLPixelFormatRGBA8Unorm;
        desc.colorProcessingMode = MTLFXSpatialScalerColorProcessingModePerceptual;
        id<MTLFXSpatialScaler> scaler = [desc newSpatialScalerWithDevice:input.device];
        if (!scaler || (input.usage & scaler.colorTextureUsage) != scaler.colorTextureUsage)
            return NULL;

        // Unity creates shared render textures. MetalFX requires a private output.
        BOOL srgb = input != (__bridge id<MTLTexture>)source;
        MTLTextureDescriptor *target = [MTLTextureDescriptor
            texture2DDescriptorWithPixelFormat:srgb ? MTLPixelFormatRGBA8Unorm_sRGB : MTLPixelFormatRGBA8Unorm
            width:width height:height mipmapped:NO];
        target.usage = scaler.outputTextureUsage | MTLTextureUsageShaderRead;
        target.storageMode = MTLStorageModePrivate;
        id<MTLTexture> output = [input.device newTextureWithDescriptor:target];
        output.label = @"MetalFX output";
        scaler.colorTexture = input;
        scaler.outputTexture = perceptual(output);
        if (!scaler.outputTexture) return NULL;
        *destination = (__bridge void *)output;
        *callback = render;
        return (__bridge_retained void *)scaler;
    }
    return NULL;
}
