#import "SteamStartup.h"
#import <AppKit/AppKit.h>

static NSString *const ClientID = @"com.valvesoftware.steam";

BOOL FOYSteamRunning(void) {
    for (NSRunningApplication *app in [NSRunningApplication runningApplicationsWithBundleIdentifier:ClientID])
        if (!app.terminated) return YES;
    return NO;
}

static NSAlert *SteamAlert(FOYSteamProblem problem, BOOL installed) {
    NSAlert *alert = [NSAlert new];
    BOOL launcher = problem == FOYSteamNeededByLauncher;
    if (problem == FOYSteamInvalidAppID) {
        alert.messageText = @"The game folder is incomplete";
        alert.informativeText = @"Restore steam_appid.txt from the original conversion folder. "
            @"Place it beside the Mac game, then open the game again.";
        [alert addButtonWithTitle:@"Quit"];
        return alert;
    }
    if (problem == FOYSteamInitFailed) {
        alert.messageText = @"The game couldn’t connect to Steam";
        alert.informativeText = @"Check that you’re signed in with an account that owns the game. "
            @"If Steam is already open, quit and reopen it. Once your Library loads, open the Mac game again.";
    } else {
        alert.messageText = installed ? @"Open Steam to play" : @"Steam for Mac is required";
        NSString *first = installed ? @"Sign in to Steam" : @"Install Steam for Mac and sign in";
        NSString *next = launcher ? @"return here and click Play." : @"open the Mac game again.";
        alert.informativeText = [NSString stringWithFormat:
            @"%@ with an account that owns the game. Once your Library loads, %@", first, next];
    }
    if (installed) [alert addButtonWithTitle:@"Open Steam"];
    NSButton *close = [alert addButtonWithTitle:launcher ? @"Cancel" : @"Quit"];
    if (installed) close.keyEquivalent = @"\033";
    return alert;
}

static void Present(FOYSteamProblem problem) {
    // On a direct launch the player can enter here before creating NSApp.
    [NSApplication sharedApplication];
    NSWorkspace *workspace = NSWorkspace.sharedWorkspace;
    NSURL *client = problem == FOYSteamInvalidAppID ? nil : [workspace URLForApplicationWithBundleIdentifier:ClientID];
    BOOL installed = client.isFileURL;
    NSAlert *alert = SteamAlert(problem, installed);
    if ([alert runModal] != NSAlertFirstButtonReturn || !installed) return;
    // Open the client only. Steam cannot launch this Windows listing on macOS.
    if (![workspace openURL:client]) {
        NSAlert *error = [NSAlert new];
        error.messageText = @"Steam couldn’t open";
        error.informativeText = @"Open Steam from Applications and sign in before trying again.";
        [error runModal];
    }
}

void FOYShowSteamProblem(FOYSteamProblem problem) {
    // The caller can be the managed Steam initialization failure handler.
    // UI failure must never interrupt the game's own shutdown sequence.
    @try {
        Present(problem);
    } @catch (NSException *exception) {
        fputs(problem == FOYSteamInvalidAppID ? "FOY: Restore steam_appid.txt beside the game.\n"
              : "FOY: Sign in to the Mac Steam client and reopen the game.\n", stderr);
    }
}
