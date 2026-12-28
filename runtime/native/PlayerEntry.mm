// The Unity player takes its startup options before managed code runs.
#import "ReadSettings.h"
#import "HangReports.h"
#import "ManagedFrames.h"
#import "SteamStartup.h"
#import <AppKit/AppKit.h>
#import <QuartzCore/CAMetalLayer.h>
#ifdef UNITY_PORT_EMBEDDED_LAUNCHER
#import "Launcher.h"
#include <vector>
#endif
#include <atomic>
#include <climits>
#include <cstdlib>
#include <fcntl.h>
#include <memory>
#include <new>
#include <strings.h>
#include <sysexits.h>
#include <unistd.h>

int PlayerMain(int argc, const char *argv[]);

static const char option[] = "-max-async-pso-job-count";

static bool ProductionPlayer() {
    return [NSBundle.mainBundle.bundleIdentifier isEqualToString:UNITY_PORT_PLAYER_ID];
}

static bool HasAppID() {
    NSURL *folder = NSBundle.mainBundle.bundleURL.URLByDeletingLastPathComponent;
    int dir = UnityPortOpenDirectory(AT_FDCWD, folder.fileSystemRepresentation);
    if (dir < 0) return false;
    BOOL missing = NO;
    BOOL valid = UnityPortValidSteamID(dir, &missing);
    close(dir);
    // A client launch can supply the ID itself. A local file takes precedence.
    // Steamworks still performs all account and ownership checks.
    return valid || (missing && [NSProcessInfo.processInfo.environment[@"SteamAppId"] isEqual:UNITY_PORT_STEAM_ID]);
}

static void ReportSteamProblem(UnityPortSteamProblem problem) {
    if (problem == UnityPortSteamInvalidAppID)
        fprintf(stderr, "%s: Restore steam_appid.txt from the conversion folder beside the game.\n", UNITY_PORT_NAME.UTF8String);
    else
        fprintf(stderr, "%s: %s Sign in to Steam for Mac and reopen the game.\n", UNITY_PORT_NAME.UTF8String,
                problem == UnityPortSteamInitFailed ? "Steam initialization failed." : "Steam is not running.");
    if (![NSThread isMainThread]) return;
    for (NSString *arg in NSProcessInfo.processInfo.arguments) {
        NSString *flag = arg.lowercaseString;
        if ([flag hasPrefix:@"--"]) flag = [flag substringFromIndex:1];
        if ([flag isEqual:@"-batchmode"] || [flag isEqual:@"-nographics"] ||
            [flag isEqual:@"-silent-crashes"]) return;
    }
    UnityPortShowSteamProblem(problem);
}

// Steamworks.NET calls this on the failure path only. The game owns shutdown.
extern "C" __attribute__((visibility("default")))
void UnityPortSteamInitializationFailed(void) {
    static std::atomic_flag shown = ATOMIC_FLAG_INIT;
    @autoreleasepool {
        if (!ProductionPlayer() || shown.test_and_set()) return;
        UnityPortStopHangReports();
        ReportSteamProblem(UnityPortSteamInitFailed);
    }
}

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
        int dir = UnityPortOpenDirectory(AT_FDCWD, app.URLByDeletingLastPathComponent.fileSystemRepresentation);
        if (dir < 0) return false;
        NSData *bytes = UnityPortReadFile(dir, UnityPortSettingsFile, UnityPortSettingsLimit, NULL);
        close(dir);
        NSDictionary *options = UnityPortDecodeSettings(bytes);
        if (options[@"hang_reports"] == (__bridge id)kCFBooleanTrue &&
            [NSBundle.mainBundle.executableURL.lastPathComponent isEqualToString:UNITY_PORT_EXECUTABLE]) {
            NSURL *runtime = [NSBundle.mainBundle.privateFrameworksURL
                URLByAppendingPathComponent:@"libmonobdwgc-2.0.dylib"];
            UnityPortObserveManagedCode(runtime.fileSystemRepresentation);
            UnityPortStartHangReports(NSHomeDirectory().fileSystemRepresentation);
        }
        return options[@"prewarm"] == (__bridge id)kCFBooleanTrue;
    }
}

static void ConfigurePresentation() {
    // Unity 2022's display-link blit can present a stale frame when the renderer falls behind.
    const char *flag = "UNITY_DISPLAYLINK_BLIT";
    if (std::getenv(flag) || setenv(flag, "0", 0) != 0) return;

    // Two drawables keep the direct path from queuing an extra frame of movement.
    [NSNotificationCenter.defaultCenter addObserverForName:NSWindowDidBecomeMainNotification
        object:nil queue:nil usingBlock:^(NSNotification *event) {
            NSWindow *window = event.object;
            CALayer *layer = window.contentView.layer;
            if ([layer isKindOfClass:CAMetalLayer.class])
                ((CAMetalLayer *)layer).maximumDrawableCount = 2;
        }];
}

static int RunPlayer(int argc, const char *argv[]) {
    @autoreleasepool {
        if (ProductionPlayer()) {
            if (!HasAppID()) {
                ReportSteamProblem(UnityPortSteamInvalidAppID);
                return EX_CONFIG;
            }
            if (!UnityPortSteamRunning()) {
                ReportSteamProblem(UnityPortSteamNeededByPlayer);
                return EX_UNAVAILABLE;
            }
        }
        ConfigurePresentation();
    }
    bool prewarm = LoadOptions();
    struct StopMonitor { ~StopMonitor() { UnityPortStopHangReports(); } } stop;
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

int main(int argc, const char *argv[]) {
#ifdef UNITY_PORT_EMBEDDED_LAUNCHER
    if (argc > 1 && !strcmp(argv[1], UNITY_PORT_DIRECT_ARG)) {
        // Keep argv[0], the user's original arguments and the terminating
        // null intact. Never expose the private launch selector to Unity.
        std::vector<const char *> player(argv, argv + argc + 1);
        player.erase(player.begin() + 1);
        return RunPlayer(argc - 1, player.data());
    }
    // Finder launches without arguments (older systems may add a PSN).
    // Explicit Unity arguments, such as batch mode, always go to the player.
    if (argc == 1 || (argc == 2 && !strncmp(argv[1], "-psn_", 5)))
        return UnityPortRunLauncher(NO);
    if (argc == 2 && !strcmp(argv[1], "--unity-port-preview"))
        return UnityPortRunLauncher(YES);
#endif
    return RunPlayer(argc, argv);
}
