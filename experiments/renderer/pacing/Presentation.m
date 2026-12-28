// Diagnostic plug-in for the disposable lab only. Never change the system layer class.
#import <AppKit/AppKit.h>
#import <Metal/Metal.h>
#import <QuartzCore/QuartzCore.h>
#import <objc/runtime.h>
#import <stdatomic.h>

int PacingMarker(const unsigned char *row, size_t width);

// Same Unity 2022 native interface prefixes as UnityPortMetalFX.
typedef struct {
    void *unused[2];
    void *(*GetInterfaceSplit)(uint64_t high, uint64_t low);
} UnityInterfaces;

typedef struct {
    void *unused[2];
    id<MTLCommandBuffer> (*CurrentCommandBuffer)(void);
} UnityMetal;

static UnityMetal *metal;
static id<MTLCommandQueue> renderQueue;
static atomic_bool ready;
static FILE *output;
static id<CAMetalDrawable> (*acquire)(id, SEL);

void UnityPluginLoad(UnityInterfaces *unity) {
    metal = unity->GetInterfaceSplit(0x992C8EAEA95811E5, 0x9A62C4B5B9876117);
}

static void bindQueue(int unused) {
    if (metal) renderQueue = metal->CurrentCommandBuffer().commandQueue;
    atomic_store(&ready, renderQueue != nil);
}

void *PacingQueueEvent(void) { return (void *)bindQueue; }

static id<CAMetalDrawable> observedDrawable(id layer, SEL selector) {
    id<CAMetalDrawable> drawable = acquire(layer, selector);
    if (!drawable || !atomic_load(&ready)) return drawable;
    id<MTLTexture> texture = drawable.texture;
    uint64_t surface = texture.gpuResourceID._impl;
    NSUInteger width = texture.width / 4;
    if (texture.framebufferOnly || width < 64 || (texture.pixelFormat != MTLPixelFormatBGRA8Unorm &&
        texture.pixelFormat != MTLPixelFormatBGRA8Unorm_sRGB)) return drawable;

    // A presented handler can run after reuse. Copy the old strip before returning this texture to Unity.
    NSUInteger stride = (width * 4 + 255) & ~255UL;
    id<MTLBuffer> strip = [texture.device newBufferWithLength:stride options:MTLResourceStorageModeShared];
    id<MTLCommandBuffer> copy = [renderQueue commandBuffer];
    id<MTLBlitCommandEncoder> blit = [copy blitCommandEncoder];
    [blit copyFromTexture:texture sourceSlice:0 sourceLevel:0
            sourceOrigin:MTLOriginMake(0, texture.height / 2, 0) sourceSize:MTLSizeMake(width, 1, 1)
                toBuffer:strip destinationOffset:0 destinationBytesPerRow:stride destinationBytesPerImage:stride];
    [blit endEncoding];
    [copy commit];
    [drawable addPresentedHandler:^(id<MTLDrawable> shown) {
        int marker = copy.status == MTLCommandBufferStatusCompleted && strip ? PacingMarker(strip.contents, width) : -1;
        fprintf(output, "%lu,%llu,%.9f,%d\n", (unsigned long)shown.drawableID, surface, shown.presentedTime, marker);
    }];
    return drawable;
}

static CAMetalLayer *metalLayer(CALayer *layer) {
    if ([layer isKindOfClass:CAMetalLayer.class]) return (CAMetalLayer *)layer;
    for (CALayer *child in layer.sublayers) {
        CAMetalLayer *found = metalLayer(child);
        if (found) return found;
    }
    return nil;
}

NSWindow *ObservePresentation(const char *path) {
    if (![NSThread isMainThread] || output ||
        ![NSBundle.mainBundle.bundleIdentifier isEqualToString:@"local.foy.render-pacing"]) return nil;
    for (NSWindow *window in NSApp.windows) {
        CAMetalLayer *layer = metalLayer(window.contentView.layer);
        if (!layer || window.windowNumber <= 0) continue;
        Class parent = object_getClass(layer);
        SEL selector = @selector(nextDrawable);
        Method original = class_getInstanceMethod(parent, selector);
        Class probe = objc_allocateClassPair(parent, "PacingTestLayer", 0);
        if (!probe || !original || !class_addMethod(probe, selector, (IMP)observedDrawable,
                                                    method_getTypeEncoding(original))) return nil;
        acquire = (void *)method_getImplementation(original);
        objc_registerClassPair(probe);
        if (class_getInstanceSize(probe) != class_getInstanceSize(parent)) return nil;
        // Pending presentation callbacks live until process exit.
        NSString *file = [[NSString stringWithUTF8String:path] stringByAppendingString:@".metal"];
        output = fopen(file.fileSystemRepresentation, "wx");
        if (!output) return nil;
        fprintf(output, "drawable,resource,time,previous\n");
        object_setClass(layer, probe);
        return window;
    }
    return nil;
}
