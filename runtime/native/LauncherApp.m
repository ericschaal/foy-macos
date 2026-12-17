#import "Launcher.h"

int FOYRunLauncher(BOOL preview) {
    @autoreleasepool {
        __attribute__((objc_precise_lifetime)) FOYLauncher *delegate = [FOYLauncher new];
        delegate.preview = preview;
        NSApplication *app = NSApplication.sharedApplication;
        app.delegate = delegate;
        [app setActivationPolicy:NSApplicationActivationPolicyRegular];
        [app run];
    }
    return 0;
}
