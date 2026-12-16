// Standalone AppKit agent. Unity owns the game's main thread and writes
// cumulative counts to this process's stdin. Closing the pipe ends the UI.
#import <AppKit/AppKit.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

typedef struct {
    unsigned total, done;
    char line[5];  // Four digits plus an overflow sentinel.
    size_t length;
} Progress;

static BOOL Count(const char *text, size_t length, unsigned *out) {
    if (!length || length > 4 || (length > 1 && text[0] == '0')) return NO;
    unsigned count = 0;
    for (size_t i = 0; i < length; ++i) {
        if (text[i] < '0' || text[i] > '9') return NO;
        count = count * 10 + (text[i] - '0');
    }
    if (count > 8192) return NO;
    *out = count;
    return YES;
}

static void Consume(Progress *progress, const char *bytes, size_t length) {
    for (size_t i = 0; i < length; ++i) {
        if (bytes[i] == '\n') {
            unsigned next;
            if (Count(progress->line, progress->length, &next) &&
                next >= progress->done && next <= progress->total)
                progress->done = next;
            progress->length = 0;
        } else if (progress->length < sizeof(progress->line)) {
            progress->line[progress->length++] = bytes[i];
        }
    }
}

static BOOL Drain(int fd, Progress *progress) {
    char bytes[1024];
    for (int i = 0; i < 64; ++i) {
        ssize_t n = read(fd, bytes, sizeof(bytes));
        if (n == 0) return NO;
        if (n < 0) return errno == EAGAIN || errno == EINTR;
        Consume(progress, bytes, (size_t)n);
    }
    return YES;
}

static uint64_t Milliseconds(void) {
    return clock_gettime_nsec_np(CLOCK_MONOTONIC) / NSEC_PER_MSEC;
}

// Keep draining even before starting AppKit. A fast repeat launch need
// neither wait for a pipe buffer nor flash a window for a fraction of a second.
static BOOL StillPreparing(pid_t parent, Progress *progress, uint64_t start) {
    struct pollfd input = { .fd = STDIN_FILENO, .events = POLLIN };
    while (getppid() == parent && Drain(input.fd, progress)) {
        uint64_t elapsed = Milliseconds() - start;
        if (elapsed >= 300) return YES;
        if (poll(&input, 1, (int)(300 - elapsed)) < 0 && errno != EINTR) return NO;
    }
    return NO;
}

@interface ShaderPanel : NSPanel
- (instancetype)initWithTotal:(unsigned)total;
- (void)updateCount:(unsigned)done seconds:(uint64_t)seconds;
@end

@implementation ShaderPanel {
    NSProgressIndicator *_bar;
    NSTextField *_percent, *_count, *_elapsed;
    NSString *_total;
    uint64_t _lastSecond;
}

- (BOOL)canBecomeKeyWindow { return NO; }
- (BOOL)canBecomeMainWindow { return NO; }

- (NSTextField *)label:(NSString *)text frame:(NSRect)frame {
    NSTextField *label = [NSTextField labelWithString:text];
    label.frame = frame;
    [self.contentView addSubview:label];
    return label;
}

- (instancetype)initWithTotal:(unsigned)total {
    NSWindowStyleMask style = NSWindowStyleMaskTitled | NSWindowStyleMaskFullSizeContentView |
                              NSWindowStyleMaskNonactivatingPanel;
    self = [super initWithContentRect:NSMakeRect(0, 0, 440, 152) styleMask:style
                             backing:NSBackingStoreBuffered defer:NO];
    if (!self) return nil;
    self.title = @"Preparing shaders";
    self.titleVisibility = NSWindowTitleHidden;
    self.titlebarAppearsTransparent = YES;
    self.restorable = NO;
    self.hidesOnDeactivate = NO;
    self.ignoresMouseEvents = YES;
    self.floatingPanel = YES;
    self.level = NSFloatingWindowLevel;
    self.animationBehavior = NSWindowAnimationBehaviorNone;
    NSWindowCollectionBehavior behavior = NSWindowCollectionBehaviorCanJoinAllSpaces |
        NSWindowCollectionBehaviorFullScreenAuxiliary | NSWindowCollectionBehaviorTransient |
        NSWindowCollectionBehaviorIgnoresCycle;
    if (@available(macOS 13.0, *)) behavior |= NSWindowCollectionBehaviorCanJoinAllApplications;
    self.collectionBehavior = behavior;

    [self label:self.title frame:NSMakeRect(24, 102, 300, 27)].font =
        [NSFont systemFontOfSize:20 weight:NSFontWeightSemibold];
    _percent = [self label:@"" frame:NSMakeRect(324, 102, 92, 27)];
    _percent.font = [NSFont monospacedDigitSystemFontOfSize:20 weight:NSFontWeightMedium];
    _percent.alignment = NSTextAlignmentRight;
    _bar = [[NSProgressIndicator alloc] initWithFrame:NSMakeRect(26, 78, 388, 18)];
    _bar.style = NSProgressIndicatorStyleBar;
    _bar.indeterminate = NO;
    _bar.minValue = 0;
    _bar.maxValue = total;
    _bar.accessibilityLabel = self.title;
    [self.contentView addSubview:_bar];
    _total = [NSNumberFormatter localizedStringFromNumber:@(total) numberStyle:NSNumberFormatterDecimalStyle];
    _count = [self label:@"" frame:NSMakeRect(24, 53, 260, 18)];
    _elapsed = [self label:@"" frame:NSMakeRect(281, 53, 135, 18)];
    _elapsed.alignment = NSTextAlignmentRight;
    _count.font = _elapsed.font = [NSFont monospacedDigitSystemFontOfSize:13 weight:NSFontWeightRegular];
    _elapsed.textColor = NSColor.secondaryLabelColor;
    [self label:@"First-time setup may take a few minutes." frame:NSMakeRect(24, 20, 392, 18)].textColor =
        NSColor.secondaryLabelColor;
    return self;
}

- (void)updateCount:(unsigned)done seconds:(uint64_t)seconds {
    if (!_count.stringValue.length || done != _bar.doubleValue) {
        _bar.doubleValue = done;
        _percent.stringValue = [NSString stringWithFormat:@"%u%%", done * 100 / (unsigned)_bar.maxValue];
        NSString *number = [NSNumberFormatter localizedStringFromNumber:@(done) numberStyle:NSNumberFormatterDecimalStyle];
        _count.stringValue = [NSString stringWithFormat:@"%@ of %@ shader variants", number, _total];
    }
    if (!_elapsed.stringValue.length || _lastSecond != seconds) {
        _lastSecond = seconds;
        _elapsed.stringValue = [NSString stringWithFormat:@"%llu:%02llu elapsed", seconds / 60, seconds % 60];
    }
}
@end

int main(int argc, const char *argv[]) {
    __block Progress progress = {0};
    pid_t parent = getppid();
    struct stat input;
    if (parent <= 1 || argc != 2 || !Count(argv[1], strlen(argv[1]), &progress.total) || !progress.total ||
        fstat(STDIN_FILENO, &input) || !S_ISFIFO(input.st_mode)) return 1;
    int flags = fcntl(STDIN_FILENO, F_GETFL);
    if (flags < 0 || fcntl(STDIN_FILENO, F_SETFL, flags | O_NONBLOCK)) return 1;
    uint64_t start = Milliseconds();
    if (!StillPreparing(parent, &progress, start)) return 0;
    @autoreleasepool {
        NSApplication *app = NSApplication.sharedApplication;
        if (![app setActivationPolicy:NSApplicationActivationPolicyAccessory]) return 1;
        ShaderPanel *panel = [[ShaderPanel alloc] initWithTotal:progress.total];
        // Never activate the helper or let it float above an unrelated app.
        // The parent check also covers orphaned writers that keep stdin open.
        [NSTimer scheduledTimerWithTimeInterval:0.05 repeats:YES block:^(NSTimer *timer) {
            if (getppid() != parent || !Drain(STDIN_FILENO, &progress)) {
                [timer invalidate];
                [panel orderOut:nil];
                [app terminate:nil];
                return;
            }
            if (NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier != parent) {
                if (panel.visible) [panel orderOut:nil];
                return;
            }
            [panel updateCount:progress.done seconds:(Milliseconds() - start) / 1000];
            if (!panel.visible) {
                [panel center];
                [panel orderFrontRegardless];
            }
        }];
        [app run];
    }
    return 0;
}
