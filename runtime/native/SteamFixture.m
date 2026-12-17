// Only linked into the disposable player used by entry._fixture.
#import "SteamStartup.h"

BOOL UnityPortSteamRunning(void) {
    return [NSProcessInfo.processInfo.arguments containsObject:@"--fixture-client"];
}

void UnityPortShowSteamProblem(UnityPortSteamProblem problem) {
    if (problem == UnityPortSteamNeededByLauncher) abort();
    if (problem == UnityPortSteamInvalidAppID) { puts("appid"); return; }
    puts(problem == UnityPortSteamInitFailed ? "init" : "player");
}
