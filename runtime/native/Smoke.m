// Test-only launcher panel with a disposable player identity.
#import "Launcher.h"
#import "Settings.h"
#include <unistd.h>

static NSURL *Fixture(void) {
    NSURL *directory = NSBundle.mainBundle.bundleURL.URLByDeletingLastPathComponent;
    NSURL *marker = [directory URLByAppendingPathComponent:@".unity-port-test-only"];
    if (![UnityPortPlayerID hasPrefix:@"local.unity-port.smoke."] ||
        ![NSFileManager.defaultManager fileExistsAtPath:marker.path]) abort();
    return directory;
}

#import <AppKit/AppKit.h>
#import "SteamStartup.h"
#define CHECK(...) do { if (!(__VA_ARGS__)) { fprintf(stderr, "Launcher UI check failed at %d\n", __LINE__); \
    exit(1); } } while (0)

// Keep launcher tests independent of the real Steam client and account.
static BOOL clientRunning;
static int prompts;

static NSURL *SmokeMarker(void) {
    return [Fixture() URLByAppendingPathComponent:@".unity-port-test-only"];
}

BOOL UnityPortSteamRunning(void) {
    if ([NSProcessInfo.processInfo.arguments containsObject:@UNITY_PORT_DIRECT_ARG]) {
        NSString *pid = [NSString stringWithContentsOfURL:SmokeMarker() encoding:NSUTF8StringEncoding error:nil];
        CHECK([pid isEqual:@(getpid()).stringValue]);
        return YES;
    }
    return clientRunning;
}

void UnityPortShowSteamProblem(UnityPortSteamProblem problem) {
    CHECK(problem == UnityPortSteamNeededByLauncher);
    ++prompts;
}

static void Exercise(void) {
    UnityPortSettings *store = [[UnityPortSettings alloc] initWithDirectory:Fixture()];
    CHECK(![store load]);
    NSView *view = nil;
    for (NSWindow *window in NSApp.windows)
        if ([window.title isEqual:UNITY_PORT_NAME @" Launcher"]) view = window.contentView;
    CHECK(view);
    NSMutableDictionary<NSString *, NSButton *> *buttons = [NSMutableDictionary dictionary];
    for (NSView *child in view.subviews) {
        CHECK(![child isKindOfClass:NSPopUpButton.class]);
        if ([child isKindOfClass:NSButton.class]) buttons[((NSButton *)child).title] = (id)child;
    }
    CHECK(buttons.count == 6);
    NSButton *metalfx = buttons[@"MetalFX Spatial"];
    NSButton *prewarm = buttons[@"Warm up shaders"];
    NSButton *reports = buttons[@"Save local hang reports"];
    CHECK(prewarm.enabled && prewarm.state == NSControlStateValueOn);
    CHECK(reports.enabled && reports.state == NSControlStateValueOn);
    CHECK(metalfx.enabled && metalfx.state == NSControlStateValueOn);
    CHECK(!buttons[@"Save"].enabled && buttons[@"Play"].enabled && buttons[@"Restore Defaults"].enabled);
    [buttons[@"Restore Defaults"] performClick:nil];
    CHECK(![store load] && [store.values isEqual:UnityPortDefaults()]);
    CHECK(metalfx.state == NSControlStateValueOff && !buttons[@"Restore Defaults"].enabled);
    CHECK(prewarm.state == NSControlStateValueOff && reports.state == NSControlStateValueOff);
    [reports performClick:nil];
    CHECK(buttons[@"Save"].enabled && buttons[@"Restore Defaults"].enabled);
    [buttons[@"Save"] performClick:nil];
    CHECK(![store load] && [store.values[@"hang_reports"] boolValue] && !store.values[@"prewarm"]);
    [prewarm performClick:nil];
    CHECK(buttons[@"Save"].enabled && buttons[@"Restore Defaults"].enabled);
    [buttons[@"Save"] performClick:nil];
    CHECK(![store load] && !store.values[@"metalfx"] && [store.values[@"prewarm"] boolValue]);
    CHECK([store.values[@"hang_reports"] boolValue]);
    for (NSNumber *enabled in @[@YES, @NO]) {
        [metalfx performClick:nil];
        CHECK(buttons[@"Save"].enabled);
        [buttons[@"Save"] performClick:nil];
        CHECK(![store load] && [store.values[@"metalfx"] boolValue] == enabled.boolValue && [store.values[@"prewarm"] boolValue]);
        CHECK([store.values[@"hang_reports"] boolValue] && !buttons[@"Save"].enabled);
    }
    [reports performClick:nil];
    [buttons[@"Save"] performClick:nil];
    CHECK(![store load] && !store.values[@"hang_reports"] && [store.values[@"prewarm"] boolValue]);
    [prewarm performClick:nil];
    [buttons[@"Save"] performClick:nil];
    CHECK(![store load] && [store.values isEqual:UnityPortDefaults()]);
    [metalfx performClick:nil];
    [prewarm performClick:nil];
    [reports performClick:nil];
    [buttons[@"Play"] performClick:nil];
    CHECK(prompts == 1 && buttons[@"Play"].enabled && buttons[@"Save"].enabled);
    CHECK(![store load] && [store.values isEqual:UnityPortDefaults()]);
    CHECK(metalfx.state == NSControlStateValueOn &&
          prewarm.state == NSControlStateValueOn && reports.state == NSControlStateValueOn);
    clientRunning = YES;
    // Files can change between opening Steam and returning to the panel.
    NSURL *appID = [Fixture() URLByAppendingPathComponent:@"steam_appid.txt"];
    NSData *original = [NSData dataWithContentsOfURL:appID];
    CHECK(original && [NSFileManager.defaultManager removeItemAtURL:appID error:nil]);
    [buttons[@"Play"] performClick:nil];
    CHECK(prompts == 1 && buttons[@"Play"].enabled && buttons[@"Save"].enabled);
    BOOL explained = NO;
    for (NSView *child in view.subviews)
        if ([child isKindOfClass:NSTextField.class] &&
            [((NSTextField *)child).stringValue containsString:@"steam_appid.txt"]) explained = YES;
    CHECK(explained && [original writeToURL:appID options:NSDataWritingWithoutOverwriting error:nil]);
    CHECK(![store load] && [store.values isEqual:UnityPortDefaults()]);
    CHECK([@(getpid()).stringValue writeToURL:SmokeMarker() atomically:YES encoding:NSUTF8StringEncoding error:nil]);
    [buttons[@"Play"] performClick:nil];
    CHECK(NO); // A successful exec replaces this process image.
}

// Only the application loop is replaced. The real panel's Play action
// re-enters the signed executable and reaches the stand-in PlayerMain.
int UnityPortRunLauncher(BOOL preview) {
    @autoreleasepool {
        CHECK(!preview && [NSData dataWithContentsOfURL:SmokeMarker()].length == 0);
        [NSApplication.sharedApplication setActivationPolicy:NSApplicationActivationPolicyProhibited];
        NSURL *options = [Fixture() URLByAppendingPathComponent:[NSString stringWithUTF8String:UnityPortSettingsFile]];
        NSData *original = [NSData dataWithContentsOfURL:options];
        CHECK(original && [@"{}" writeToURL:options atomically:YES encoding:NSUTF8StringEncoding error:nil]);
        UnityPortLauncher *panel = [UnityPortLauncher new];
        NSWindow *window = [panel buildWindow];
        CHECK(!window.visible);
        NSButton *retry = nil;
        for (NSView *child in window.contentView.subviews)
            if ([child isKindOfClass:NSButton.class] && [((NSButton *)child).title isEqual:@"Retry"])
                retry = (NSButton *)child;
        CHECK(retry.enabled && [original writeToURL:options atomically:YES]);
        [retry performClick:nil];
        CHECK([retry.title isEqual:@"Save"]);
        Exercise();
        return 1;
    }
}
