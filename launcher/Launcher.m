#import <AppKit/AppKit.h>
#import "Settings.h"
#import "SteamStartup.h"

static void Option(NSPopUpButton *menu, NSString *label, NSString *value) {
    [menu addItemWithTitle:label];
    menu.lastItem.representedObject = value;
}

@interface Launcher : NSObject <NSApplicationDelegate>
@property BOOL preview;
- (NSWindow *)buildWindow;
- (void)openPlayer:(NSURL *)player;
@end

@implementation Launcher {
    FOYSettings *_store;
    NSWindow *_window;
    NSPopUpButton *_aa;
    NSButton *_prewarm, *_reports, *_save, *_reset, *_play;
    NSTextField *_warmupHint, *_reportHint, *_status;
}

- (void)add:(NSView *)view frame:(NSRect)frame {
    view.frame = frame;
    [_window.contentView addSubview:view];
}

- (void)select:(NSDictionary *)settings {
    [_aa selectItemAtIndex:[_aa indexOfItemWithRepresentedObject:settings[@"aa"]]];
    _prewarm.state = [settings[@"prewarm"] boolValue] ? NSControlStateValueOn : NSControlStateValueOff;
    _reports.state = [settings[@"hang_reports"] boolValue] ? NSControlStateValueOn : NSControlStateValueOff;
}

- (NSDictionary *)selected {
    NSMutableDictionary *values = [@{@"version": @1, @"aa": _aa.selectedItem.representedObject} mutableCopy];
    if (_prewarm.state == NSControlStateValueOn) values[@"prewarm"] = @YES;
    if (_reports.state == NSControlStateValueOn) values[@"hang_reports"] = @YES;
    return values;
}

- (void)status:(NSString *)message error:(BOOL)error {
    _status.textColor = error ? NSColor.systemRedColor : NSColor.secondaryLabelColor;
    _status.stringValue = message;
    BOOL enabled = !_preview && _store.values != nil;
    _aa.enabled = _play.enabled = enabled;
    _prewarm.enabled = enabled && _store.supportsPrewarm;
    _reports.enabled = enabled && _store.supportsHangReports;
    NSString *update = @"Update the game with the converter to enable this option.";
    _warmupHint.stringValue = enabled && !_store.supportsPrewarm ?
        update : @"First launch shows progress and may take a few minutes.";
    _reportHint.stringValue = enabled && !_store.supportsHangReports ? update :
        @"If the game stops responding, save its thread stacks\nin ~/Library/Logs/FOY. No reports are sent.";
    _save.title = _store && !_store.values ? @"Retry" : @"Save";
    _save.enabled = !_preview && (!_store.values || ![_store.values isEqual:self.selected]);
    _reset.enabled = enabled && ![self.selected isEqual:FOYDefaults()];
}

- (void)changed:(id)sender {
    [self status:[_store.values isEqual:self.selected] ? @"Sign in to Steam before playing."
        : @"Play also saves these settings." error:NO];
}

- (void)save:(id)sender {
    if (_preview) return;
    if (!_store.values) {
        NSString *error = [_store load];
        if (!error) [self select:_store.values];
        [self status:error ?: @"Sign in to Steam before playing." error:error != nil];
        return;
    }
    if (sender == _reset) [self select:FOYDefaults()];
    NSString *error = [_store save:self.selected];
    [self status:error ?: @"Saved. Changes apply the next time you play." error:error != nil];
}

- (void)play:(id)sender {
    if (_preview || !_store.values || !_play.enabled) return;
    if ([NSRunningApplication runningApplicationsWithBundleIdentifier:FOYPlayerID].count) {
        [self status:@"Quit the running game before starting a new session." error:YES];
        return;
    }
    if (!FOYSteamRunning()) {
        [self status:@"Sign in to Steam, then return here and click Play." error:YES];
        FOYShowSteamProblem(FOYSteamNeededByLauncher);
        return;
    }
    NSString *error = [_store save:self.selected];
    if (error) { [self status:error error:YES]; return; }
    [self status:@"Opening the game…" error:NO];
    _aa.enabled = _prewarm.enabled = _reports.enabled = _save.enabled = _reset.enabled = _play.enabled = NO;
    [self openPlayer:_store.player];
}

- (void)openPlayer:(NSURL *)player {
    NSWorkspaceOpenConfiguration *config = NSWorkspaceOpenConfiguration.configuration;
    config.allowsRunningApplicationSubstitution = NO;
    [NSWorkspace.sharedWorkspace openApplicationAtURL:player configuration:config
        completionHandler:^(NSRunningApplication *app, NSError *failure) {
            dispatch_async(dispatch_get_main_queue(), ^{
                if (app && !failure) [NSApp terminate:nil];
                else [self status:@"macOS could not open the game. Check the installation and try again." error:YES];
            });
        }];
}

- (void)applicationDidFinishLaunching:(NSNotification *)notification {
    NSMenu *bar = [NSMenu new];
    NSMenu *appMenu = [NSMenu new];
    [bar addItem:[NSMenuItem new]];
    [bar setSubmenu:appMenu forItem:bar.itemArray.firstObject];
    [appMenu addItemWithTitle:@"Hide FOY Launcher" action:@selector(hide:) keyEquivalent:@"h"];
    [appMenu addItem:NSMenuItem.separatorItem];
    [appMenu addItemWithTitle:@"Quit FOY Launcher" action:@selector(terminate:) keyEquivalent:@"q"];
    NSApp.mainMenu = bar;

    NSWindow *window = [self buildWindow];
    [window center];
    [window makeKeyAndOrderFront:nil];
    if (_preview) [NSApp performSelector:@selector(terminate:) withObject:nil afterDelay:4];
}

- (NSWindow *)buildWindow {
    NSString *error = nil;
    if (!_preview) {
        NSURL *directory = NSBundle.mainBundle.bundleURL.URLByDeletingLastPathComponent;
        _store = [[FOYSettings alloc] initWithDirectory:directory];
        error = [_store load];
    }
    NSDictionary *values = _store.values ?: FOYDefaults();
    _window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 440, 386)
        styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskMiniaturizable
        backing:NSBackingStoreBuffered defer:NO];
    _window.title = @"FOY Launcher";
    _window.releasedWhenClosed = NO;
    NSImageView *icon = [NSImageView imageViewWithImage:_store.values ?
        [NSWorkspace.sharedWorkspace iconForFile:_store.player.path] :
        [NSImage imageWithSystemSymbolName:@"display" accessibilityDescription:nil]];
    icon.imageScaling = NSImageScaleProportionallyUpOrDown;
    [self add:icon frame:NSMakeRect(19, 317, 52, 52)];
    NSTextField *title = [NSTextField labelWithString:FOY_NAME];
    title.font = [NSFont systemFontOfSize:19 weight:NSFontWeightSemibold];
    [self add:title frame:NSMakeRect(81, 343, 340, 24)];
    NSTextField *subtitle = [NSTextField labelWithString:@"The game controls graphics presets and resolution."];
    subtitle.textColor = NSColor.secondaryLabelColor;
    [self add:subtitle frame:NSMakeRect(81, 320, 340, 18)];
    NSBox *rule = [NSBox new];
    rule.boxType = NSBoxSeparator;
    [self add:rule frame:NSMakeRect(24, 302, 392, 1)];

    [self add:[NSTextField labelWithString:@"Anti-aliasing"] frame:NSMakeRect(25, 266, 115, 18)];
    _aa = [[NSPopUpButton alloc] initWithFrame:NSZeroRect pullsDown:NO];
    _aa.accessibilityLabel = @"Anti-aliasing";
    _aa.target = self;
    _aa.action = @selector(changed:);
    _aa.toolTip = @"With an override, the menu can still show the game’s saved value.";
    Option(_aa, @"Use game setting", @"game");
    Option(_aa, @"TAA", @"taa");
    if (_store.supportsSharedTAA)
        Option(_aa, @"TAA (shared color, preview)", FOYSharedTAA);
    Option(_aa, @"FXAA", @"fxaa");
    Option(_aa, @"SMAA", @"smaa");
    Option(_aa, @"Off", @"off");
    [self add:_aa frame:NSMakeRect(150, 260, 269, 28)];

    NSTextField *hint = [NSTextField wrappingLabelWithString:
        @"“Use game setting” follows the in-game menu.\nTAA stays active when you switch graphics presets."];
    hint.textColor = NSColor.secondaryLabelColor;
    [self add:hint frame:NSMakeRect(25, 217, 390, 38)];
    _prewarm = [NSButton checkboxWithTitle:@"Warm up shaders" target:self action:@selector(changed:)];
    [self add:_prewarm frame:NSMakeRect(24, 186, 390, 20)];
    _warmupHint = [NSTextField labelWithString:@""];
    _warmupHint.textColor = NSColor.secondaryLabelColor;
    [self add:_warmupHint frame:NSMakeRect(44, 163, 370, 18)];
    _reports = [NSButton checkboxWithTitle:@"Save local hang reports" target:self action:@selector(changed:)];
    [self add:_reports frame:NSMakeRect(24, 130, 390, 20)];
    _reportHint = [NSTextField wrappingLabelWithString:@""];
    _reportHint.textColor = NSColor.secondaryLabelColor;
    [self add:_reportHint frame:NSMakeRect(44, 87, 370, 38)];
    [self select:values];
    _status = [NSTextField wrappingLabelWithString:@""];
    _status.font = [NSFont systemFontOfSize:12];
    [self add:_status frame:NSMakeRect(25, 48, 390, 33)];
    _reset = [NSButton buttonWithTitle:@"Restore Defaults" target:self action:@selector(save:)];
    _reset.toolTip = @"Use the game’s anti-aliasing setting and turn off shader warm-up and hang reports.";
    [self add:_reset frame:NSMakeRect(18, 14, 146, 32)];
    _save = [NSButton buttonWithTitle:@"Save" target:self action:@selector(save:)];
    [self add:_save frame:NSMakeRect(226, 14, 88, 32)];
    _play = [NSButton buttonWithTitle:@"Play" target:self action:@selector(play:)];
    _play.keyEquivalent = @"\r";
    [self add:_play frame:NSMakeRect(318, 14, 104, 32)];
    [self status:error ?: (_preview ? @"Preview only" : @"Sign in to Steam before playing.") error:error != nil];
    return _window;
}

- (BOOL)applicationShouldTerminateAfterLastWindowClosed:(NSApplication *)sender { return YES; }
@end

int main(void) {
    @autoreleasepool {
        __attribute__((objc_precise_lifetime)) Launcher *delegate = [Launcher new];
        delegate.preview = [NSProcessInfo.processInfo.arguments containsObject:@"--preview"];
        NSApplication *app = NSApplication.sharedApplication;
        app.delegate = delegate;
        [app setActivationPolicy:NSApplicationActivationPolicyRegular];
        [app run];
    }
    return 0;
}
