// Only linked into the disposable player used by entry._fixture.
#import "SteamStartup.h"

BOOL FOYSteamRunning(void) {
    return [NSProcessInfo.processInfo.arguments containsObject:@"--fixture-client"];
}

void FOYShowSteamProblem(FOYSteamProblem problem) {
    if (problem == FOYSteamNeededByLauncher) abort();
    puts(problem == FOYSteamInitFailed ? "init" : "player");
}
