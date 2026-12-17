#import "Launcher.h"

int UnityPortRunLauncher(BOOL preview) {
    @autoreleasepool {
        __attribute__((objc_precise_lifetime)) UnityPortLauncher *delegate = [UnityPortLauncher new];
        delegate.preview = preview;
        NSApplication *app = NSApplication.sharedApplication;
        app.delegate = delegate;
        [app setActivationPolicy:NSApplicationActivationPolicyRegular];
        [app run];
    }
    return 0;
}
