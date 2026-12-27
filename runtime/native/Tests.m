// Foundation-only test program. The builder supplies a disposable fixture as
// the working directory. No AppKit or game executable is linked or started.
#import "Settings.h"
#include <unistd.h>

#define CHECK(...) do { if (!(__VA_ARGS__)) { fprintf(stderr, "Failed launcher check at line %d\n", __LINE__); \
    return 1; } } while (0)

static BOOL Write(NSString *file, NSString *text) {
    return [text writeToFile:file atomically:YES encoding:NSUTF8StringEncoding error:nil];
}

static BOOL Manifest(BOOL diagnostic, id controls) {
    NSMutableDictionary *fixes = [@{@"version": @1, @"aa": @YES} mutableCopy];
    if (controls) fixes[@"controls"] = controls;
    NSDictionary *manifest = @{@"game": UNITY_PORT_NAME, @"arch": @"arm64", @"diagnostic": @(diagnostic),
                               @"bundle_identifier": UNITY_PORT_PLAYER_ID, @"fixes": fixes};
    NSData *data = [NSJSONSerialization dataWithJSONObject:manifest options:0 error:nil];
    return [data writeToFile:@"manifest.json" atomically:YES];
}

int main(void) {
    @autoreleasepool {
        NSFileManager *fm = NSFileManager.defaultManager;
        CHECK([fm fileExistsAtPath:@".unity-port-test-only"]);
        NSURL *directory = [NSURL fileURLWithPath:fm.currentDirectoryPath isDirectory:YES];
        UnityPortSettings *store = [[UnityPortSettings alloc] initWithDirectory:directory];
        if ([NSProcessInfo.processInfo.arguments containsObject:@"--locked"]) {
            CHECK([store load] != nil);
            return 0;
        }
        NSDictionary *custom = @{@"version": @1, @"aa": @"fxaa"};
        NSDictionary *warm = @{@"version": @1, @"aa": @"fxaa", @"prewarm": @YES};
        NSDictionary *reports = @{@"version": @1, @"aa": @"fxaa", @"hang_reports": @YES};
        NSDictionary *both = @{@"version": @1, @"aa": @"fxaa", @"prewarm": @YES, @"hang_reports": @YES};
        CHECK(![store load] && [store.values isEqual:both]);
        CHECK([UnityPortDefaults() isEqual:@{@"version": @1, @"aa": @"game"}]);
        for (NSString *key in @[@"aa", @"version"]) {
            NSMutableDictionary *invalid = [custom mutableCopy];
            invalid[key] = @"bad";
            CHECK(!UnityPortValidSettings(invalid) && [store save:invalid]);
            [invalid removeObjectForKey:key];
            invalid[@"other"] = @"game";
            CHECK(!UnityPortValidSettings(invalid));
        }

        NSString *file = @"unity-port-fixes.json";
        for (NSString *retired in @[@"taa", @"taa-shared"]) {
            NSDictionary *old = @{@"version": @1, @"aa": retired, @"prewarm": @YES};
            NSData *data = [NSJSONSerialization dataWithJSONObject:old options:0 error:nil];
            CHECK(!UnityPortValidSettings(old));
            CHECK([UnityPortDecodeSettings(data) isEqual:@{@"version": @1, @"aa": @"smaa", @"prewarm": @YES}]);
        }
        NSDictionary *off = @{@"version": @1, @"aa": @"fxaa", @"prewarm": @NO, @"hang_reports": @NO};
        CHECK(![store save:off] && [store.values isEqual:custom]);
        NSData *bytes = [NSData dataWithContentsOfFile:file];
        CHECK([[NSJSONSerialization JSONObjectWithData:bytes options:0 error:nil] isEqual:custom]);
        CHECK(Write(file, @"{\"prew\\u0061rm\":false,\"aa\":\"fxaa\",\"version\":1}"));
        CHECK(![store load] && [store.values isEqual:custom]);
        CHECK(Write(file, @"{\"hang\\u005freports\":true,\"prewarm\":false,\"aa\":\"fxaa\",\"version\":1}"));
        CHECK(![store load] && [store.values isEqual:reports]);
        CHECK(Write(file, @"{\"hang_reports\":false,\"prewarm\":true,\"aa\":\"fxaa\",\"version\":1}"));
        CHECK(![store load] && [store.values isEqual:warm]);
        CHECK(![store save:UnityPortDefaults()]);
        CHECK(![store load] && [store.values isEqual:UnityPortDefaults()]);
        CHECK(!unlink(file.fileSystemRepresentation));
        CHECK(![store load] && [store.values isEqual:UnityPortDefaults()] && ![fm fileExistsAtPath:file]);
        CHECK(![store save:custom]);
        UnityPortSettings *stale = [[UnityPortSettings alloc] initWithDirectory:directory];
        CHECK(![stale load]);
        CHECK(![store save:UnityPortDefaults()]);
        CHECK([stale save:custom] && ![stale load] && [stale.values isEqual:UnityPortDefaults()]);
        CHECK(Write(@".unity-port-transaction.json", @"{}"));
        CHECK([store save:custom] && [stale load]);
        CHECK(!unlink(".unity-port-transaction.json"));

        NSData *prior = [NSData dataWithContentsOfFile:file];
        CHECK(!rename("unity-port-fixes.json", "prior"));
        CHECK(!symlink("prior", "unity-port-fixes.json"));
        CHECK([store save:custom] && [store load]);
        CHECK(!unlink("unity-port-fixes.json") && !link("prior", "unity-port-fixes.json"));
        CHECK([store load] && !unlink("unity-port-fixes.json"));
        CHECK([prior isEqualToData:[NSData dataWithContentsOfFile:@"prior"]]);

        for (NSString *raw in @[@"{}", @"{\"version\":true,\"aa\":\"game\"}", @"{\"version\":1.0,\"aa\":\"game\"}",
                                @"{\"version\":2,\"aa\":\"game\"}", @"{\"version\":1,\"aa\":\"auto\"}",
                                @"{\"version\":1,\"aa\":null}", @"{\"version\":1,\"aa\":\"fxaa\",}",
                                @"{\"version\":1,\"version\":1,\"aa\":\"fxaa\"}",
                                @"{\"version\":1,\"aa\":\"off\",\"aa\":\"fxaa\"}",
                                @"{\"version\":1,\"aa\":\"fxaa\",\"prewarm\":1}",
                                @"{\"version\":1,\"aa\":\"fxaa\",\"prewarm\":0}",
                                @"{\"version\":1,\"aa\":\"fxaa\",\"prewarm\":\"true\"}",
                                @"{\"version\":1,\"aa\":\"fxaa\",\"prewarm\":null}",
                                @"{\"version\":1,\"aa\":\"fxaa\",\"prewarm\":true,}",
                                @"{\"version\":1,\"aa\":\"fxaa\",\"prewarm\":true,\"prew\\u0061rm\":false}",
                                @"{\"version\":1,\"aa\":\"fxaa\",\"hang_reports\":0}",
                                @"{\"version\":1,\"aa\":\"fxaa\",\"hang_reports\":1}",
                                @"{\"version\":1,\"aa\":\"fxaa\",\"hang_reports\":\"true\"}",
                                @"{\"version\":1,\"aa\":\"fxaa\",\"hang_reports\":null}",
                                @"{\"version\":1,\"aa\":\"fxaa\",\"hang_reports\":[]}",
                                @"{\"version\":1,\"aa\":\"fxaa\",\"prewarm\":true,\"hang_reports\":1}",
                                @"{\"version\":1,\"aa\":\"fxaa\",\"hang_reports\":true,\"prewarm\":null}",
                                @"{\"version\":1,\"aa\":\"fxaa\",\"hang_reports\":true,\"hang\\u005freports\":false}",
                                @"{\"version\":1,\"aa\":\"fxaa\",\"prewarm\":true,\"hang_reports\":true,}",
                                @"{\"version\":1,\"aa\":\"fxaa\",\"hang-reports\":true}",
                                @"{\"version\":1,\"aa\":\"fxaa\",\"future\":true}"]) {
            CHECK(Write(file, raw) && [store load] && [store save:custom]);
            CHECK([[NSData dataWithContentsOfFile:file] isEqualToData:[raw dataUsingEncoding:NSUTF8StringEncoding]]);
        }
        NSString *max = [@"{\"version\":1,\"aa\":\"fxaa\"}" stringByPaddingToLength:4096 withString:@" " startingAtIndex:0];
        CHECK(Write(file, max) && ![store load] && [store.values isEqual:custom]);
        CHECK(Write(file, [max stringByAppendingString:@" "]) && [store load]);
        CHECK(!unlink("unity-port-fixes.json") && ![store load]);

        NSData *manifest = [NSData dataWithContentsOfFile:@"manifest.json"];
        NSDictionary *valid = [NSJSONSerialization JSONObjectWithData:manifest options:0 error:nil];
        CHECK(Manifest(YES, valid[@"fixes"][@"controls"]) && [store save:custom]);
        CHECK(Manifest(NO, nil) && [store save:custom]);
        CHECK(Manifest(NO, @"aa") && [store save:custom]);
        CHECK(Manifest(NO, @[@"prewarm"]) && [store save:custom]);
        CHECK(Write(@"manifest.json", @"{}") && [store save:custom]);
        CHECK(Manifest(NO, @[@"aa"]) && [store save:warm] && [store load]);
        CHECK(Manifest(NO, @[@"aa", @"prewarm"]) && [store load]);
        CHECK([manifest writeToFile:@"manifest.json" atomically:YES] && ![store load]);
        CHECK(Write(@"steam_appid.txt", @"wrong") && [[store save:custom] containsString:@"steam_appid.txt"]);
        CHECK(!unlink("steam_appid.txt") && [[store load] containsString:@"steam_appid.txt"]);
        CHECK(Write(@"steam_appid.txt", UNITY_PORT_STEAM_ID @"\n") && ![store load]);
        for (NSString *aa in @[@"game", @"metalfx", @"off", @"fxaa", @"smaa"]) {
            for (NSDictionary *choice in @[custom, warm, reports, both]) {
                NSMutableDictionary *settings = [choice mutableCopy];
                settings[@"aa"] = aa;
                CHECK(![store save:settings] && ![store load] && [store.values isEqual:settings]);
            }
        }
    }
    return 0;
}
