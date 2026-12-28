// Read only this process's test window. No desktop, audio or pixels are recorded.
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <AppKit/AppKit.h>
#import <CoreVideo/CoreVideo.h>
#import <stdatomic.h>
#import <unistd.h>

static atomic_int state;
static atomic_uint windowID;
static SCStream *stream;
static dispatch_queue_t queue;
static FILE *logFile;

static void fail(NSString *reason) {
    NSLog(@"Pacing window: %@", reason);
    atomic_store(&state, -1);
}

// The title bar shifts the strip vertically. Find its self-checking code around mid-height.
static int decode(CVPixelBufferRef buffer) {
    size_t width = CVPixelBufferGetWidth(buffer);
    size_t height = CVPixelBufferGetHeight(buffer);
    size_t stride = CVPixelBufferGetBytesPerRow(buffer);
    const unsigned char *pixels = CVPixelBufferGetBaseAddress(buffer);
    if (!pixels || width < 256 || height < 16) return -1;
    for (size_t y = height * 2 / 5; y < height * 3 / 5; y += 2) {
        uint32_t bits = 0;
        for (size_t i = 0; i < 32; ++i) {
            unsigned char red = pixels[y * stride + 4 * ((2 * i + 1) * width / 256) + 2];
            if (red > 172) bits |= 1u << i;
            else if (red > 84) { bits = 0; break; }
        }
        if ((bits & 0x8000) && ((bits ^ (bits >> 16)) & 0xffff) == 0xffff) return bits & 0x7fff;
    }
    return -1;
}

@interface PacingWindow : NSObject <SCStreamOutput, SCStreamDelegate>
@end

@implementation PacingWindow
- (void)stream:(SCStream *)sender didStopWithError:(NSError *)error {
    fail(error.localizedDescription);
}
- (void)stream:(SCStream *)sender didOutputSampleBuffer:(CMSampleBufferRef)sample
        ofType:(SCStreamOutputType)type {
    if (type != SCStreamOutputTypeScreen || !logFile) return;
    NSArray *attachments = (__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(sample, NO);
    NSNumber *status = attachments.firstObject[SCStreamFrameInfoStatus];
    if (!status || status.integerValue != SCFrameStatusComplete) return;
    CVPixelBufferRef buf = CMSampleBufferGetImageBuffer(sample);
    if (!buf || CVPixelBufferGetPixelFormatType(buf) != kCVPixelFormatType_32BGRA ||
        CVPixelBufferLockBaseAddress(buf, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
        fail(@"Missing BGRA frame");
        return;
    }
    int frame = decode(buf);
    CVPixelBufferUnlockBaseAddress(buf, kCVPixelBufferLock_ReadOnly);
    double time = CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(sample));
    fprintf(logFile, "%.9f,%d\n", time, frame);
}
@end

static PacingWindow *sink;

void BeginPacingWindow(const char *path) {
    logFile = fopen(path, "wx");
    if (!logFile) { fail(@"Could not open measurements"); return; }
    fprintf(logFile, "time,id\n");
    queue = dispatch_queue_create("local.foy.render-pacing.window", DISPATCH_QUEUE_SERIAL);
    NSMutableSet *owned = [NSMutableSet set];
    for (NSWindow *w in NSApp.windows)
        if (w.windowNumber > 0 && w.contentView.bounds.size.width > 200)
            [owned addObject:@(w.windowNumber)];
    [SCShareableContent getCurrentProcessShareableContentWithCompletionHandler:
        ^(SCShareableContent *content, NSError *error) {
        if (error) { fail(error.localizedDescription); return; }
        SCWindow *window = nil;
        for (SCWindow *w in content.windows) {
            if (![owned containsObject:@(w.windowID)] ||
                (w.owningApplication && w.owningApplication.processID != getpid())) continue;
            if (!window || w.frame.size.width > window.frame.size.width) window = w;
        }
        if (!window) {
            fail([NSString stringWithFormat:@"No matching lab window (%lu owned, %lu available)",
                  (unsigned long)owned.count, (unsigned long)content.windows.count]);
            return;
        }
        atomic_store(&windowID, window.windowID);
        SCContentFilter *filter = [[SCContentFilter alloc] initWithDesktopIndependentWindow:window];
        SCStreamConfiguration *config = [SCStreamConfiguration new];
        config.width = 1024;
        config.height = 640;
        config.scalesToFit = YES;
        config.preservesAspectRatio = NO;
        config.ignoreShadowsSingleWindow = YES;
        config.showsCursor = NO;
        config.capturesAudio = NO;
        config.pixelFormat = kCVPixelFormatType_32BGRA;
        config.minimumFrameInterval = CMTimeMake(1, 120);
        sink = [PacingWindow new];
        stream = [[SCStream alloc] initWithFilter:filter configuration:config delegate:sink];
        NSError *problem = nil;
        if (![stream addStreamOutput:sink type:SCStreamOutputTypeScreen sampleHandlerQueue:queue error:&problem]) {
            fail(problem.localizedDescription);
            return;
        }
        [stream startCaptureWithCompletionHandler:^(NSError *e) {
            if (e) fail(e.localizedDescription);
            else atomic_store(&state, 1);
        }];
    }];
}

int PacingWindowState(void) { return atomic_load(&state); }

// ScreenCaptureKit can deliver complete frames even for an entirely hidden window.
int PacingWindowVisible(void) {
    NSWindow *window = [NSApp windowWithWindowNumber:atomic_load(&windowID)];
    return window.visible && window.onActiveSpace && (window.occlusionState & NSWindowOcclusionStateVisible);
}

void EndPacingWindow(void) {
    [stream stopCaptureWithCompletionHandler:^(NSError *error) {
        dispatch_async(queue, ^{
            int result = fclose(logFile);
            logFile = NULL;
            if (error || result) fail(@"Failed to finish capture");
            else if (atomic_load(&state) == 1) atomic_store(&state, 2);
        });
    }];
}
