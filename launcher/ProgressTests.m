// Compile this file alone with the helper's flags. With no arguments the
// fixture never starts AppKit. --snapshot [dark] writes only the test panel
// as a PNG to redirected stdout without ordering a window onto the desktop.
#define main ProgressMain
#import "ShaderProgress.m"
#undef main

#define CHECK(test) do { if (!(test)) { fprintf(stderr, "Progress check failed at %d\n", __LINE__); \
    return 1; } } while (0)

static int TestCounts(void) {
    unsigned value;
    CHECK(Count("1", 1, &value) && value == 1);
    CHECK(Count("8192", 4, &value) && value == 8192);
    const char *invalid[] = {"", "-1", "+1", "012", "8193", "10000", "1.5", "1 ", " 1"};
    for (size_t i = 0; i < sizeof(invalid) / sizeof(*invalid); ++i)
        CHECK(!Count(invalid[i], strlen(invalid[i]), &value));
    Progress progress = { .total = 1702 };
    int pair[2];
    CHECK(!pipe(pair) && !fcntl(pair[0], F_SETFL, O_NONBLOCK));
    CHECK(Drain(pair[0], &progress) && !progress.done);
    CHECK(write(pair[1], "0\n8\n17", 6) == 6);
    CHECK(Drain(pair[0], &progress) && progress.done == 8);
    CHECK(write(pair[1], "0\n", 2) == 2);
    CHECK(Drain(pair[0], &progress) && progress.done == 170);
    const char noise[] = "170\n4\n-9\n\n1703\n8193\n999999999\n1200x\n1701\0\n";
    Consume(&progress, noise, sizeof(noise) - 1);
    CHECK(progress.done == 170);
    CHECK(write(pair[1], "1702\n", 5) == 5 && !close(pair[1]));
    CHECK(!Drain(pair[0], &progress) && progress.done == progress.total);
    close(pair[0]);
    CHECK(!StillPreparing(0, &progress, Milliseconds()));
    return 0;
}

static int Snapshot(BOOL dark) {
    CHECK(!isatty(STDOUT_FILENO));
    NSApplication *app = NSApplication.sharedApplication;
    CHECK([app setActivationPolicy:NSApplicationActivationPolicyAccessory]);
    ShaderPanel *panel = [[ShaderPanel alloc] initWithTotal:1702];
    panel.appearance = [NSAppearance appearanceNamed:dark ? NSAppearanceNameDarkAqua : NSAppearanceNameAqua];
    [panel updateCount:1064 seconds:67];
    CHECK(!panel.visible && !panel.canBecomeKeyWindow && !panel.canBecomeMainWindow);
    CHECK(panel.ignoresMouseEvents && !panel.hidesOnDeactivate && panel.level == NSFloatingWindowLevel);
    CHECK(panel.styleMask & NSWindowStyleMaskNonactivatingPanel);
    CHECK(panel.collectionBehavior & NSWindowCollectionBehaviorFullScreenAuxiliary);
    CHECK(panel.collectionBehavior & NSWindowCollectionBehaviorCanJoinAllSpaces);
    if (@available(macOS 13.0, *)) CHECK(panel.collectionBehavior & NSWindowCollectionBehaviorCanJoinAllApplications);
    NSView *view = panel.contentView;
    [view layoutSubtreeIfNeeded];
    BOOL foundBar = NO, foundPercent = NO;
    for (NSView *child in view.subviews) {
        if ([child isKindOfClass:NSProgressIndicator.class]) {
            NSProgressIndicator *bar = (id)child;
            foundBar = !bar.indeterminate && bar.maxValue == 1702 && bar.doubleValue == 1064;
        }
        if ([child isKindOfClass:NSTextField.class]) {
            NSTextField *label = (id)child;
            foundPercent |= [label.stringValue isEqual:@"62%"];
            CHECK(label.fittingSize.width <= NSWidth(label.frame) + 1);
        }
    }
    CHECK(foundBar && foundPercent);
    NSBitmapImageRep *image = [view bitmapImageRepForCachingDisplayInRect:view.bounds];
    [view cacheDisplayInRect:view.bounds toBitmapImageRep:image];
    [NSGraphicsContext saveGraphicsState];
    NSGraphicsContext.currentContext = [NSGraphicsContext graphicsContextWithBitmapImageRep:image];
    [panel.effectiveAppearance performAsCurrentDrawingAppearance:^{
        [NSColor.windowBackgroundColor setFill];
        NSRectFillUsingOperation(NSMakeRect(0, 0, image.pixelsWide, image.pixelsHigh),
                                 NSCompositingOperationDestinationOver);
    }];
    [NSGraphicsContext restoreGraphicsState];
    NSData *png = [image representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
    CHECK(!panel.visible && png.length && fwrite(png.bytes, 1, png.length, stdout) == png.length);
    return 0;
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc == 1) return TestCounts();
        CHECK(!strcmp(argv[1], "--snapshot") && (argc == 2 || (argc == 3 && !strcmp(argv[2], "dark"))));
        return Snapshot(argc == 3);
    }
}
