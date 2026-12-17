#import <Foundation/Foundation.h>

// Shared by the launcher and the read-only Unity entry point.
FOUNDATION_EXPORT const char UnityPortSettingsFile[];
FOUNDATION_EXPORT NSString *const UnityPortSharedTAA;
enum { UnityPortSettingsLimit = 4096 };
FOUNDATION_EXPORT BOOL UnityPortValidSettings(NSDictionary *settings);
FOUNDATION_EXPORT NSDictionary *UnityPortCanonicalSettings(NSDictionary *settings);
FOUNDATION_EXPORT int UnityPortOpenDirectory(int parent, const char *path);
FOUNDATION_EXPORT NSData *UnityPortReadFile(int dir, const char *name, off_t limit, BOOL *missing);
FOUNDATION_EXPORT BOOL UnityPortValidSteamID(int dir, BOOL *missing);
FOUNDATION_EXPORT NSDictionary *UnityPortJSON(NSData *data);
FOUNDATION_EXPORT NSDictionary *UnityPortDecodeSettings(NSData *bytes);
