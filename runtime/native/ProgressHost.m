// Test-only, signed progress host. No Unity or Steam code.
#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <sys/socket.h>
#include <unistd.h>

// Exercise the exact production NSTask, nonblocking progress writer and EOF
// handling. Substitute only the cache, keeping the fixture out of user data.
#import "Preparation.m"

static BOOL completed;
@implementation UnityPortPreparationStore
- (instancetype)initForTest { return [super init]; }
+ (instancetype)openForBundle:(NSBundle *)bundle total:(int)count force:(BOOL)force {
    if (bundle != NSBundle.mainBundle || count != 1702 || force) return nil;
    return [[self alloc] initForTest];
}
- (void)finish:(BOOL)success { completed = success; }
@end

static NSURL *FixtureFile(NSString *name) {
    NSURL *directory = NSBundle.mainBundle.bundleURL.URLByDeletingLastPathComponent;
    NSURL *marker = [directory URLByAppendingPathComponent:@".unity-port-test-only"];
    if (![NSBundle.mainBundle.bundleIdentifier hasPrefix:@"local.unity-port.progress-test."] ||
        ![NSFileManager.defaultManager fileExistsAtPath:marker.path]) exit(2);
    return [directory URLByAppendingPathComponent:name];
}

// Inspect only the test child's on-screen windows in front of our window.
// No image capture, window names or desktop metadata are recorded.
static BOOL PanelVisible(pid_t child, CGWindowID hostWindow) {
    NSArray *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(
        kCGWindowListOptionOnScreenAboveWindow | kCGWindowListExcludeDesktopElements, hostWindow));
    for (NSDictionary *info in windows) {
        if ([info[(__bridge id)kCGWindowOwnerPID] intValue] != child) continue;
        CGRect frame;
        if (CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)info[(__bridge id)kCGWindowBounds], &frame)
            && frame.size.width >= 400 && frame.size.height >= 125
            && [info[(__bridge id)kCGWindowAlpha] doubleValue] > 0) return YES;
    }
    return NO;
}

// A local two-way control channel is independent of the progress pipe.
// The host must stay alive and foreground until the observer acknowledges
// its final sample. EOF from _exit can otherwise race a focus query.
static int StartObserver(NSArray<NSString *> *arguments, BOOL orphan) {
    int pair[2];
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, pair) || fcntl(pair[0], F_SETFD, FD_CLOEXEC)) exit(8);
    NSTask *observer = [NSTask new];
    observer.executableURL = NSBundle.mainBundle.executableURL;
    observer.arguments = arguments;
    observer.standardInput = [[NSFileHandle alloc] initWithFileDescriptor:pair[1] closeOnDealloc:YES];
    if (orphan) observer.standardOutput = writer;
    if (![observer launchAndReturnError:nil]) exit(8);
    [observer.standardInput closeFile];
    return pair[0];
}

static void StopSampling(int channel) {
    char ack;
    if (write(channel, "E", 1) != 1 || read(channel, &ack, 1) != 1 || ack != 'A') exit(14);
    close(channel);
}

// An independent run loop is important. NSWorkspace can otherwise return
// stale foreground state throughout the dummy game's blocked main thread.
static int Observe(pid_t child, CGWindowID hostWindow, BOOL orphan, BOOL checkOnly) {
    pid_t host = getppid();
    if (host <= 1 || child <= 1 || !hostWindow || fcntl(STDIN_FILENO, F_SETFL, O_NONBLOCK)) return 3;
    NSWorkspace *workspace = checkOnly ? nil : NSWorkspace.sharedWorkspace;
    NSUInteger samples = 0, visible = 0, accessory = 0, lostFocus = 0, regular = 0;
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:8];
    char byte;
    ssize_t received;
    while ((received = read(STDIN_FILENO, &byte, 1)) < 0 && (errno == EAGAIN || errno == EINTR)) {
        if (deadline.timeIntervalSinceNow <= 0) return 4;
        if (checkOnly) { usleep(1000); continue; }
        @autoreleasepool {
            ++samples;
            if (workspace.frontmostApplication.processIdentifier != host) ++lostFocus;
            if (PanelVisible(child, hostWindow)) {
                ++visible;
                NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:child];
                if (app && app.activationPolicy == NSApplicationActivationPolicyAccessory) ++accessory;
                if (app && app.activationPolicy == NSApplicationActivationPolicyRegular) ++regular;
            }
            [NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.06]];
        }
    }
    if (received != 1 || byte != 'E' || write(STDIN_FILENO, "A", 1) != 1) return 4;
    if (checkOnly) return 0;
    // For the parent-exit case this process holds an extra copy of the
    // progress writer on stdout. EOF alone cannot make the helper exit.
    BOOL detached = NO;
    if (orphan) {
        for (int i = 0; i < 50; ++i) {
            if (getppid() != host && write(STDOUT_FILENO, "0\n", 2) == -1 && errno == EPIPE) {
                detached = YES;
                break;
            }
            usleep(50000);
        }
    }
    NSDictionary *report = @{@"samples": @(samples), @"visible": @(visible), @"accessory": @(accessory),
        @"lost_focus": @(lostFocus), @"regular": @(regular), @"detached": @(detached)};
    NSData *data = [NSJSONSerialization dataWithJSONObject:report options:0 error:nil];
    return [data writeToURL:FixtureFile(@"observations.json") atomically:YES] ? 0 : 5;
}

@interface ProgressHost : NSObject <NSApplicationDelegate, NSWindowDelegate>
@property BOOL fullscreen;
@property BOOL orphan;
@end

@implementation ProgressHost {
    NSWindow *_window;
}

- (void)simulate {
    if (!NSApp.active || NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier != getpid() ||
        (_fullscreen && !(_window.styleMask & NSWindowStyleMaskFullScreen))) exit(6);

    if (!UnityPortBeginShaderPreparation(1702, 0, 0) || !writer || !task) exit(7);
    NSTask *helper = task;
    int channel = StartObserver(@[@"--observe", @(helper.processIdentifier).stringValue,
                                  @(_window.windowNumber).stringValue, _orphan ? @"parent-exit" : @"eof"], _orphan);

    // Deliberately do not run the application event loop during this load.
    for (int i = 1; i <= 25; ++i) {
        usleep(100000);
        UnityPortShaderPreparationProgress(i * 1702 / 25);
    }
    if (!writer || submitted != 1702) exit(9);
    StopSampling(channel);
    if (_orphan) _exit(0);
    UnityPortEndShaderPreparation(1);
    [helper waitUntilExit];
    if (!completed || writer || task || helper.terminationReason != NSTaskTerminationReasonExit ||
        helper.terminationStatus || !NSApp.active) exit(10);
    if (![[NSData data] writeToURL:FixtureFile(@"clean-exit") atomically:YES]) exit(11);
    [NSApp terminate:nil];
}

- (void)windowDidEnterFullScreen:(NSNotification *)notification {
    [self performSelector:@selector(simulate) withObject:nil afterDelay:0.2];
}

- (void)applicationDidFinishLaunching:(NSNotification *)notification {
    _window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 740, 460)
        styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskResizable | NSWindowStyleMaskClosable
        backing:NSBackingStoreBuffered defer:NO];
    _window.title = @"Shader progress test";
    _window.restorable = NO;
    _window.delegate = self;
    _window.collectionBehavior = NSWindowCollectionBehaviorFullScreenPrimary;
    NSTextField *label = [NSTextField labelWithString:@"Simulating a game load for 2.5 seconds…"];
    label.frame = NSMakeRect(22, 18, 400, 22);
    label.textColor = NSColor.secondaryLabelColor;
    [_window.contentView addSubview:label];
    [_window center];
    [_window makeKeyAndOrderFront:nil];
    [NSTimer scheduledTimerWithTimeInterval:0.1 repeats:YES block:^(NSTimer *timer) {
        if (!NSApp.active || !_window.keyWindow) return;
        [timer invalidate];
        if (self.fullscreen) [self->_window toggleFullScreen:nil];
        else [self performSelector:@selector(simulate) withObject:nil afterDelay:0.2];
    }];
}
@end

int main(void) {
    @autoreleasepool {
        FixtureFile(@"observations.json");
        signal(SIGPIPE, SIG_IGN);
        NSArray<NSString *> *args = NSProcessInfo.processInfo.arguments;
        if (args.count == 5 && [args[1] isEqual:@"--observe"])
            return Observe(args[2].intValue, (CGWindowID)args[3].integerValue, [args[4] isEqual:@"parent-exit"], NO);
        if ([args containsObject:@"--check-observer"]) return Observe(getpid(), 1, NO, YES);
        if ([args containsObject:@"--check"]) {
            int channel = StartObserver(@[@"--check-observer"], NO);
            if (!UnityPortBeginShaderPreparation(1702, 0, 1) || task || writer) return 15;
            UnityPortShaderPreparationProgress(1702);
            StopSampling(channel);
            UnityPortEndShaderPreparation(1);
            return completed ? 0 : 16;
        }
        if (![args containsObject:@"--host"]) return 12;
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 15 * NSEC_PER_SEC),
                       dispatch_get_global_queue(QOS_CLASS_DEFAULT, 0), ^{ _exit(13); });
        NSApplication *app = NSApplication.sharedApplication;
        __attribute__((objc_precise_lifetime)) ProgressHost *host = [ProgressHost new];
        host.fullscreen = [args containsObject:@"--fullscreen"];
        host.orphan = [args containsObject:@"--parent-exit"];
        app.delegate = host;
        [app run];
    }
    return 0;
}
