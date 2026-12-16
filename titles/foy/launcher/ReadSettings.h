#import <Foundation/Foundation.h>

// Shared by the launcher and the read-only Unity entry point.
FOUNDATION_EXPORT const char FOYSettingsFile[];
FOUNDATION_EXPORT NSString *const FOYSharedTAA;
enum { FOYSettingsLimit = 4096 };
FOUNDATION_EXPORT BOOL FOYValidSettings(NSDictionary *settings);
FOUNDATION_EXPORT NSDictionary *FOYCanonicalSettings(NSDictionary *settings);
FOUNDATION_EXPORT int FOYOpenDirectory(int parent, const char *path);
FOUNDATION_EXPORT NSData *FOYReadFile(int dir, const char *name, off_t limit, BOOL *missing);
FOUNDATION_EXPORT BOOL FOYValidSteamID(int dir, BOOL *missing);
FOUNDATION_EXPORT NSDictionary *FOYJSON(NSData *data);
FOUNDATION_EXPORT NSDictionary *FOYDecodeSettings(NSData *bytes);
