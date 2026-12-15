#pragma once
#import <Foundation/Foundation.h>

typedef NS_ENUM(NSInteger, FOYSteamProblem) {
    FOYSteamNeededByLauncher,
    FOYSteamNeededByPlayer,
    FOYSteamInvalidAppID,
    FOYSteamInitFailed
};

// Check only for the Mac client. Steamworks handles identity and ownership.
FOUNDATION_EXPORT BOOL FOYSteamRunning(void);
FOUNDATION_EXPORT void FOYShowSteamProblem(FOYSteamProblem problem);
