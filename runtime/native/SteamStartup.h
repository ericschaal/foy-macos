#pragma once
#import <Foundation/Foundation.h>

typedef NS_ENUM(NSInteger, UnityPortSteamProblem) {
    UnityPortSteamNeededByLauncher,
    UnityPortSteamNeededByPlayer,
    UnityPortSteamInvalidAppID,
    UnityPortSteamInitFailed
};

// Check only for the Mac client. Steamworks handles identity and ownership.
FOUNDATION_EXPORT BOOL UnityPortSteamRunning(void);
FOUNDATION_EXPORT void UnityPortShowSteamProblem(UnityPortSteamProblem problem);
