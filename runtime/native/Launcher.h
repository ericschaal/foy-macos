#pragma once
#import <AppKit/AppKit.h>

// Consumed by the native entry point, before forwarding arguments to Unity.
#define UNITY_PORT_DIRECT_ARG "--unity-port-play"

FOUNDATION_EXPORT int UnityPortRunLauncher(BOOL preview);

@interface UnityPortLauncher : NSObject <NSApplicationDelegate>
@property BOOL preview;
- (NSWindow *)buildWindow;
@end
