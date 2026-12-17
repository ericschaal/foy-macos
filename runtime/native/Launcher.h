#pragma once
#import <AppKit/AppKit.h>

// Consumed by the native entry point, before forwarding arguments to Unity.
#define FOY_DIRECT_ARG "--foy-play"

FOUNDATION_EXPORT int FOYRunLauncher(BOOL preview);

@interface FOYLauncher : NSObject <NSApplicationDelegate>
@property BOOL preview;
- (NSWindow *)buildWindow;
@end
