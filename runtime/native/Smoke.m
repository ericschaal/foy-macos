// Test-only launcher panel with a disposable player identity.
#import "Launcher.h"
#import "Settings.h"
#include <unistd.h>

static NSURL *Fixture(void) {
    NSURL *directory = NSBundle.mainBundle.bundleURL.URLByDeletingLastPathComponent;
    NSURL *marker = [directory URLByAppendingPathComponent:@".foy-test-only"];
    if (![FOYPlayerID hasPrefix:@"local.unity-port.smoke."] ||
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
    return [Fixture() URLByAppendingPathComponent:@".foy-test-only"];
}

BOOL FOYSteamRunning(void) {
    if ([NSProcessInfo.processInfo.arguments containsObject:@FOY_DIRECT_ARG]) {
        NSString *pid = [NSString stringWithContentsOfURL:SmokeMarker() encoding:NSUTF8StringEncoding error:nil];
        CHECK([pid isEqual:@(getpid()).stringValue]);
        return YES;
    }
    return clientRunning;
}

void FOYShowSteamProblem(FOYSteamProblem problem) {
    CHECK(problem == FOYSteamNeededByLauncher);
    ++prompts;
}

static void Choose(NSPopUpButton *menu, NSString *value) {
    NSInteger index = [menu indexOfItemWithRepresentedObject:value];
    CHECK(menu.enabled && index >= 0);
    [menu selectItemAtIndex:index];
    CHECK([menu sendAction:menu.action to:menu.target]);
}

static void Exercise(void) {
    FOYSettings *store = [[FOYSettings alloc] initWithDirectory:Fixture()];
    CHECK(![store load]);
    NSView *view = nil;
    for (NSWindow *window in NSApp.windows)
        if ([window.title isEqual:FOY_NAME @" Launcher"]) view = window.contentView;
    CHECK(view);
    NSMutableDictionary<NSString *, NSButton *> *buttons = [NSMutableDictionary dictionary];
    NSMutableDictionary<NSString *, NSPopUpButton *> *menus = [NSMutableDictionary dictionary];
    for (NSView *child in view.subviews) {
        if ([child isKindOfClass:NSPopUpButton.class]) menus[child.accessibilityLabel] = (id)child;
        else if ([child isKindOfClass:NSButton.class]) buttons[((NSButton *)child).title] = (id)child;
    }
    CHECK(buttons.count == 5 && menus.count == 1);
    NSButton *prewarm = buttons[@"Warm up shaders"];
    NSButton *reports = buttons[@"Save local hang reports"];
    CHECK(prewarm.enabled && prewarm.state == NSControlStateValueOn);
    CHECK(reports.enabled && reports.state == NSControlStateValueOn);
    NSPopUpButton *aa = menus[@"Anti-aliasing"];
    CHECK([[aa.itemArray valueForKey:@"representedObject"] isEqual:@[@"game", @"taa", @"taa-shared", @"fxaa", @"smaa", @"off"]]);
    CHECK([aa.itemArray.firstObject.title isEqual:@"Use game setting"]);
    CHECK([aa.selectedItem.representedObject isEqual:FOYSharedTAA]);
    CHECK(!buttons[@"Save"].enabled && buttons[@"Play"].enabled && buttons[@"Restore Defaults"].enabled);
    [buttons[@"Restore Defaults"] performClick:nil];
    CHECK(![store load] && [store.values isEqual:FOYDefaults()]);
    CHECK([aa.selectedItem.representedObject isEqual:@"game"] && !buttons[@"Restore Defaults"].enabled);
    CHECK(prewarm.state == NSControlStateValueOff && reports.state == NSControlStateValueOff);
    [reports performClick:nil];
    CHECK(buttons[@"Save"].enabled && buttons[@"Restore Defaults"].enabled);
    [buttons[@"Save"] performClick:nil];
    CHECK(![store load] && [store.values[@"hang_reports"] boolValue] && !store.values[@"prewarm"]);
    [prewarm performClick:nil];
    CHECK(buttons[@"Save"].enabled && buttons[@"Restore Defaults"].enabled);
    [buttons[@"Save"] performClick:nil];
    CHECK(![store load] && [store.values[@"aa"] isEqual:@"game"] && [store.values[@"prewarm"] boolValue]);
    CHECK([store.values[@"hang_reports"] boolValue]);
    for (NSString *choice in @[@"taa-shared", @"fxaa", @"smaa", @"off", @"game"]) {
        Choose(aa, choice);
        CHECK(buttons[@"Save"].enabled);
        [buttons[@"Save"] performClick:nil];
        CHECK(![store load] && [store.values[@"aa"] isEqual:choice] && [store.values[@"prewarm"] boolValue]);
        CHECK([store.values[@"hang_reports"] boolValue] && !buttons[@"Save"].enabled);
    }
    [reports performClick:nil];
    [buttons[@"Save"] performClick:nil];
    CHECK(![store load] && !store.values[@"hang_reports"] && [store.values[@"prewarm"] boolValue]);
    [prewarm performClick:nil];
    [buttons[@"Save"] performClick:nil];
    CHECK(![store load] && [store.values isEqual:FOYDefaults()]);
    Choose(aa, @"taa");
    [prewarm performClick:nil];
    [reports performClick:nil];
    [buttons[@"Play"] performClick:nil];
    CHECK(prompts == 1 && buttons[@"Play"].enabled && buttons[@"Save"].enabled);
    CHECK(![store load] && [store.values isEqual:FOYDefaults()]);
    CHECK([aa.selectedItem.representedObject isEqual:@"taa"] &&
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
    CHECK(![store load] && [store.values isEqual:FOYDefaults()]);
    CHECK([@(getpid()).stringValue writeToURL:SmokeMarker() atomically:YES encoding:NSUTF8StringEncoding error:nil]);
    [buttons[@"Play"] performClick:nil];
    CHECK(NO); // A successful exec replaces this process image.
}

// Only the application loop is replaced. The real panel's Play action
// re-enters the signed executable and reaches the stand-in PlayerMain.
int FOYRunLauncher(BOOL preview) {
    @autoreleasepool {
        CHECK(!preview && [NSData dataWithContentsOfURL:SmokeMarker()].length == 0);
        [NSApplication.sharedApplication setActivationPolicy:NSApplicationActivationPolicyProhibited];
        NSURL *options = [Fixture() URLByAppendingPathComponent:[NSString stringWithUTF8String:FOYSettingsFile]];
        NSData *original = [NSData dataWithContentsOfURL:options];
        CHECK(original && [@"{}" writeToURL:options atomically:YES encoding:NSUTF8StringEncoding error:nil]);
        FOYLauncher *panel = [FOYLauncher new];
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
