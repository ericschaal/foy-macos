#import <AppKit/AppKit.h>
#import <IOKit/graphics/IOGraphicsTypes.h>
#import "Settings.h"

static void Option(NSPopUpButton *menu, NSString *label, NSString *value) {
    if ([menu indexOfItemWithRepresentedObject:value] >= 0) return;
    [menu addItemWithTitle:label];
    menu.lastItem.representedObject = value;
}

static void Resolution(NSPopUpButton *menu, NSString *label, NSString *size) {
    if (!FOYValidResolution(size)) return;
    NSString *pixels = [size stringByReplacingOccurrencesOfString:@"x" withString:@" × "];
    Option(menu, [NSString stringWithFormat:@"%@   ·   %@", label, pixels], size);
}

static void DisplaySize(NSPopUpButton *menu) {
    CGDirectDisplayID display = CGMainDisplayID();
    NSArray *modes = CFBridgingRelease(CGDisplayCopyAllDisplayModes(display, NULL));
    CGDisplayModeRef native = NULL;
    for (id mode in modes) {
        CGDisplayModeRef candidate = (__bridge CGDisplayModeRef)mode;
        if (CGDisplayModeGetIOFlags(candidate) & kDisplayModeNativeFlag) {
            native = CGDisplayModeRetain(candidate);
            break;
        }
    }
    CGDisplayModeRef mode = native ?: CGDisplayCopyDisplayMode(display);
    if (!mode) return;
    size_t width = CGDisplayModeGetPixelWidth(mode), height = CGDisplayModeGetPixelHeight(mode);
    Resolution(menu, native ? @"Native" : @"Current display", [NSString stringWithFormat:@"%zux%zu", width, height]);
    CGDisplayModeRelease(mode);
}

@interface Launcher : NSObject <NSApplicationDelegate>
@property BOOL preview;
@end

@implementation Launcher {
    FOYSettings *_store;
    NSWindow *_window;
    NSPopUpButton *_aa, *_resolution, *_mode;
    NSButton *_save, *_reset, *_play;
    NSTextField *_status;
}

- (void)add:(NSView *)view frame:(NSRect)frame {
    view.frame = frame;
    [_window.contentView addSubview:view];
}

- (NSPopUpButton *)menu:(NSString *)title y:(CGFloat)y {
    NSTextField *label = [NSTextField labelWithString:title];
    [self add:label frame:NSMakeRect(26, y + 6, 132, 18)];
    NSPopUpButton *menu = [[NSPopUpButton alloc] initWithFrame:NSZeroRect pullsDown:NO];
    menu.accessibilityLabel = title;
    menu.target = self;
    menu.action = @selector(changed:);
    Option(menu, @"Use game setting", @"game");
    [self add:menu frame:NSMakeRect(162, y, 276, 28)];
    return menu;
}

- (void)select:(NSDictionary *)settings {
    [_aa selectItemAtIndex:[_aa indexOfItemWithRepresentedObject:settings[@"aa"]]];
    [_resolution selectItemAtIndex:[_resolution indexOfItemWithRepresentedObject:settings[@"resolution"]]];
    [_mode selectItemAtIndex:[_mode indexOfItemWithRepresentedObject:settings[@"window"]]];
}

- (NSDictionary *)selected {
    return @{@"aa": _aa.selectedItem.representedObject, @"resolution": _resolution.selectedItem.representedObject,
             @"window": _mode.selectedItem.representedObject, @"version": @1};
}

- (void)status:(NSString *)message error:(BOOL)error {
    _status.textColor = error ? NSColor.systemRedColor : NSColor.secondaryLabelColor;
    _status.stringValue = message;
    BOOL enabled = !_preview && _store.values != nil;
    _aa.enabled = _resolution.enabled = _mode.enabled = _play.enabled = enabled;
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
        if (!error) {
            Resolution(_resolution, @"Custom", _store.values[@"resolution"]);
            [self select:_store.values];
        }
        [self status:error ?: @"Sign in to Steam before playing." error:error != nil];
        return;
    }
    if (sender == _reset) [self select:FOYDefaults()];
    NSString *error = [_store save:self.selected];
    [self status:error ?: @"Settings saved. Changes apply the next time you play." error:error != nil];
}

- (void)play:(id)sender {
    if (_preview || !_store.values || !_play.enabled) return;
    if ([NSRunningApplication runningApplicationsWithBundleIdentifier:FOYPlayerID].count) {
        [self status:@"Quit the running game before starting a new session." error:YES];
        return;
    }
    NSString *error = [_store save:self.selected];
    if (error) { [self status:error error:YES]; return; }
    [self status:@"Opening the game…" error:NO];
    _aa.enabled = _resolution.enabled = _mode.enabled = _save.enabled = _reset.enabled = _play.enabled = NO;
    NSWorkspaceOpenConfiguration *config = NSWorkspaceOpenConfiguration.configuration;
    config.allowsRunningApplicationSubstitution = NO;
    config.arguments = FOYArguments(_store.values);
    [NSWorkspace.sharedWorkspace openApplicationAtURL:_store.player configuration:config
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

    NSString *error = nil;
    if (!_preview) {
        NSURL *directory = NSBundle.mainBundle.bundleURL.URLByDeletingLastPathComponent;
        _store = [[FOYSettings alloc] initWithDirectory:directory];
        error = [_store load];
    }
    NSDictionary *values = _store.values ?: FOYDefaults();
    _window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 460, 315)
        styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskMiniaturizable
        backing:NSBackingStoreBuffered defer:NO];
    _window.title = @"FOY Launcher";
    _window.releasedWhenClosed = NO;
    NSImageView *icon = [NSImageView imageViewWithImage:_store.values ?
        [NSWorkspace.sharedWorkspace iconForFile:_store.player.path] :
        [NSImage imageWithSystemSymbolName:@"display" accessibilityDescription:nil]];
    icon.imageScaling = NSImageScaleProportionallyUpOrDown;
    [self add:icon frame:NSMakeRect(21, 243, 56, 56)];
    NSTextField *title = [NSTextField labelWithString:FOY_NAME];
    title.font = [NSFont systemFontOfSize:19 weight:NSFontWeightSemibold];
    [self add:title frame:NSMakeRect(89, 271, 350, 24)];
    NSTextField *subtitle = [NSTextField labelWithString:@"Display settings for this Mac"];
    subtitle.textColor = NSColor.secondaryLabelColor;
    [self add:subtitle frame:NSMakeRect(89, 248, 350, 18)];
    NSBox *rule = [NSBox new];
    rule.boxType = NSBoxSeparator;
    [self add:rule frame:NSMakeRect(24, 226, 412, 1)];

    _aa = [self menu:@"Anti-aliasing" y:182];
    _aa.toolTip = @"Overrides the game menu during play. The menu may still show Off when TAA is active.";
    Option(_aa, @"TAA", @"taa");
    Option(_aa, @"FXAA", @"fxaa");
    Option(_aa, @"SMAA", @"smaa");
    Option(_aa, @"Off", @"off");
    _resolution = [self menu:@"Resolution" y:144];
    _resolution.toolTip = @"Request this size when starting from the launcher. You can still resize in game.";
    DisplaySize(_resolution);
    Resolution(_resolution, @"720p", @"1280x720");
    Resolution(_resolution, @"1080p", @"1920x1080");
    Resolution(_resolution, @"1440p", @"2560x1440");
    Resolution(_resolution, @"Custom", values[@"resolution"]);
    _mode = [self menu:@"Window mode" y:106];
    _mode.toolTip = @"Request this window mode each time the launcher starts the game.";
    Option(_mode, @"Windowed", @"windowed");
    Option(_mode, @"Full screen", @"fullscreen");
    [self select:values];

    _status = [NSTextField wrappingLabelWithString:@""];
    _status.font = [NSFont systemFontOfSize:12];
    [self add:_status frame:NSMakeRect(25, 55, 410, 35)];
    _reset = [NSButton buttonWithTitle:@"Restore Defaults" target:self action:@selector(save:)];
    _reset.toolTip = @"Use the game setting for all three options.";
    [self add:_reset frame:NSMakeRect(18, 14, 146, 32)];
    _save = [NSButton buttonWithTitle:@"Save" target:self action:@selector(save:)];
    [self add:_save frame:NSMakeRect(246, 14, 88, 32)];
    _play = [NSButton buttonWithTitle:@"Play" target:self action:@selector(play:)];
    _play.keyEquivalent = @"\r";
    [self add:_play frame:NSMakeRect(338, 14, 104, 32)];
    [self status:error ?: (_preview ? @"Preview only" : @"Sign in to Steam before playing.") error:error != nil];
    [_window center];
    [_window makeKeyAndOrderFront:nil];
    if (_preview) [NSApp performSelector:@selector(terminate:) withObject:nil afterDelay:4];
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
