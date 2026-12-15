// Only linked by smoke.py. Both apps use a private, random player identity.
#import "Settings.h"

static NSURL *Fixture(void) {
    NSURL *directory = NSBundle.mainBundle.bundleURL.URLByDeletingLastPathComponent;
    NSURL *marker = [directory URLByAppendingPathComponent:@".foy-test-only"];
    if (![FOYPlayerID hasPrefix:@"local.foy.smoke."] ||
        ![NSFileManager.defaultManager fileExistsAtPath:marker.path]) abort();
    return directory;
}

#ifdef FOY_STUB
int main(void) {
    @autoreleasepool {
        NSArray *args = NSProcessInfo.processInfo.arguments;
        NSData *data = [NSJSONSerialization dataWithJSONObject:
            [args subarrayWithRange:NSMakeRange(1, args.count - 1)] options:0 error:nil];
        NSURL *path = [Fixture() URLByAppendingPathComponent:@"arguments.json"];
        return [data writeToURL:path options:NSDataWritingAtomic error:nil] ? 0 : 1;
    }
}
#else
#import <AppKit/AppKit.h>
#import "SteamStartup.h"
#define CHECK(...) do { if (!(__VA_ARGS__)) { fprintf(stderr, "Launcher UI check failed at %d\n", __LINE__); \
    exit(1); } } while (0)

// Keep launcher tests independent of the real Steam client and account.
static BOOL clientRunning;
static int prompts;

BOOL FOYSteamRunning(void) { return clientRunning; }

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

static void Snapshot(NSView *view, NSString *name) {
    [view displayIfNeeded];
    NSBitmapImageRep *image = [view bitmapImageRepForCachingDisplayInRect:view.bounds];
    [view cacheDisplayInRect:view.bounds toBitmapImageRep:image];
    // AppKit draws the panel background separately from the content view.
    // Composite only the window color behind the test controls.
    [NSGraphicsContext saveGraphicsState];
    NSGraphicsContext.currentContext = [NSGraphicsContext graphicsContextWithBitmapImageRep:image];
    [view.effectiveAppearance performAsCurrentDrawingAppearance:^{
        [NSColor.windowBackgroundColor setFill];
        NSRectFillUsingOperation(NSMakeRect(0, 0, image.pixelsWide, image.pixelsHigh),
                                 NSCompositingOperationDestinationOver);
    }];
    [NSGraphicsContext restoreGraphicsState];
    NSData *png = [image representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
    CHECK([png writeToURL:[Fixture() URLByAppendingPathComponent:name] atomically:YES]);
}

static void Exercise(void) {
    FOYSettings *store = [[FOYSettings alloc] initWithDirectory:Fixture()];
    CHECK(![store load]);
    NSView *view = nil;
    for (NSWindow *window in NSApp.windows)
        if ([window.title isEqual:@"FOY Launcher"]) view = window.contentView;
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
    CHECK([aa.selectedItem.representedObject isEqual:@"taa"]);
    CHECK(!buttons[@"Save"].enabled && buttons[@"Play"].enabled && buttons[@"Restore Defaults"].enabled);
    Snapshot(view, @"enabled.png");
    [buttons[@"Restore Defaults"] performClick:nil];
    CHECK(![store load] && [store.values isEqual:FOYDefaults()]);
    CHECK([aa.selectedItem.representedObject isEqual:@"game"] && !buttons[@"Restore Defaults"].enabled);
    CHECK(prewarm.state == NSControlStateValueOff && reports.state == NSControlStateValueOff);
    Snapshot(view, @"defaults.png");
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
    CHECK(![NSFileManager.defaultManager fileExistsAtPath:
             [Fixture() URLByAppendingPathComponent:@"arguments.json"].path]);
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
    [buttons[@"Play"] performClick:nil];
}

#ifdef FOY_OFFSCREEN
#define main LauncherMain
#import "Launcher.m"
#undef main

@interface TestLauncher : Launcher
@property int launches;
@end
@implementation TestLauncher
- (void)openPlayer:(NSURL *)player {
    CHECK([player.lastPathComponent isEqual:FOY_NAME @".app"]);
    _launches++;
}
@end

int main(void) {
    @autoreleasepool {
        [NSApplication.sharedApplication setActivationPolicy:NSApplicationActivationPolicyProhibited];
        TestLauncher *test = [TestLauncher new];
        NSWindow *window = [test buildWindow];
        CHECK(!window.visible);
        Exercise();
        CHECK(!window.visible && prompts == 1 && test.launches == 1);
    }
    return 0;
}
#else
__attribute__((constructor)) static void OnLaunch(void) {
    @autoreleasepool {
        [NSNotificationCenter.defaultCenter addObserverForName:NSApplicationDidFinishLaunchingNotification
            object:nil queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *note) {
                (void)note;
                dispatch_after(dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC / 4),
                               dispatch_get_main_queue(), ^{ Exercise(); });
            }];
    }
}
#endif
#endif
