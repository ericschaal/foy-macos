// The Unity player takes its startup options before managed code runs.
#import "ReadSettings.h"
#import "HangReports.h"
#import "ManagedFrames.h"
#include <climits>
#include <fcntl.h>
#include <memory>
#include <new>
#include <strings.h>
#include <unistd.h>

int PlayerMain(int argc, const char *argv[]);

static const char option[] = "-max-async-pso-job-count";

static bool HasJobLimit(int argc, const char *argv[]) {
    const size_t length = sizeof(option) - 1;
    for (int i = 1; i < argc; ++i) {
        const char *arg = argv[i];
        if (arg[0] == '-' && arg[1] == '-') ++arg;
        if (!strncasecmp(arg, option, length) && (arg[length] == '\0' || arg[length] == '='))
            return true;
    }
    return false;
}

static bool LoadOptions() {
    @autoreleasepool {
        NSURL *app = NSBundle.mainBundle.bundleURL;
        if (![app.pathExtension.lowercaseString isEqualToString:@"app"]) return false;
        int dir = FOYOpenDirectory(AT_FDCWD, app.URLByDeletingLastPathComponent.fileSystemRepresentation);
        if (dir < 0) return false;
        NSData *bytes = FOYReadFile(dir, FOYSettingsFile, FOYSettingsLimit, NULL);
        close(dir);
        NSDictionary *options = FOYDecodeSettings(bytes);
        if (options[@"hang_reports"] == (__bridge id)kCFBooleanTrue &&
            [NSBundle.mainBundle.executableURL.lastPathComponent isEqualToString:@"FountainOfYouth"]) {
            NSURL *runtime = [NSBundle.mainBundle.privateFrameworksURL
                URLByAppendingPathComponent:@"libmonobdwgc-2.0.dylib"];
            FOYObserveManagedCode(runtime.fileSystemRepresentation);
            FOYStartHangReports(NSHomeDirectory().fileSystemRepresentation);
        }
        return options[@"prewarm"] == (__bridge id)kCFBooleanTrue;
    }
}

int main(int argc, const char *argv[]) {
    bool prewarm = LoadOptions();
    struct StopMonitor { ~StopMonitor() { FOYStopHangReports(); } } stop;
    if (!prewarm || argc < 1 || argc > INT_MAX - 2 || HasJobLimit(argc, argv))
        return PlayerMain(argc, argv);

    // Keep every original pointer, including argv[0]. The extended vector
    // and both extra strings remain valid throughout PlayerMain.
    std::unique_ptr<const char *[]> args(new (std::nothrow) const char *[size_t(argc) + 3]);
    if (!args) return PlayerMain(argc, argv);
    for (int i = 0; i < argc; ++i) args[i] = argv[i];
    args[argc] = option;
    args[argc + 1] = "1";
    args[argc + 2] = nullptr;
    return PlayerMain(argc + 2, args.get());
}
