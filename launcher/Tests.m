// Foundation-only test program. The builder supplies a disposable fixture as
// the working directory. No AppKit or game executable is linked or started.
#import "Settings.h"
#include <unistd.h>

#define CHECK(...) do { if (!(__VA_ARGS__)) { fprintf(stderr, "Failed launcher check at line %d\n", __LINE__); \
    return 1; } } while (0)

static BOOL Write(NSString *file, NSString *text) {
    return [text writeToFile:file atomically:YES encoding:NSUTF8StringEncoding error:nil];
}

int main(void) {
    @autoreleasepool {
        NSFileManager *fm = NSFileManager.defaultManager;
        CHECK([fm fileExistsAtPath:@".foy-test-only"]);
        NSURL *directory = [NSURL fileURLWithPath:fm.currentDirectoryPath isDirectory:YES];
        FOYSettings *store = [[FOYSettings alloc] initWithDirectory:directory];
        if ([NSProcessInfo.processInfo.arguments containsObject:@"--locked"]) {
            CHECK([store load] != nil);
            return 0;
        }
        NSDictionary *custom = @{@"version": @1, @"aa": @"taa"};
        NSDictionary *warm = @{@"version": @1, @"aa": @"taa", @"prewarm": @YES};
        NSDictionary *reports = @{@"version": @1, @"aa": @"taa", @"hang_reports": @YES};
        NSDictionary *both = @{@"version": @1, @"aa": @"taa", @"prewarm": @YES, @"hang_reports": @YES};
        CHECK(![store load] && store.supportsPrewarm && store.supportsHangReports && [store.values isEqual:both]);
        CHECK([FOYDefaults() isEqual:@{@"version": @1, @"aa": @"game"}]);
        for (NSString *key in @[@"aa", @"version"]) {
            NSMutableDictionary *invalid = [custom mutableCopy];
            invalid[key] = @"bad";
            CHECK(!FOYValidSettings(invalid) && [store save:invalid]);
            [invalid removeObjectForKey:key];
            invalid[@"other"] = @"game";
            CHECK(!FOYValidSettings(invalid));
        }

        NSString *file = @"foy-fixes.json";
        NSDictionary *off = @{@"version": @1, @"aa": @"taa", @"prewarm": @NO, @"hang_reports": @NO};
        CHECK(![store save:off] && [store.values isEqual:custom]);
        NSData *bytes = [NSData dataWithContentsOfFile:file];
        CHECK([[NSJSONSerialization JSONObjectWithData:bytes options:0 error:nil] isEqual:custom]);
        CHECK(Write(file, @"{\"prew\\u0061rm\":false,\"aa\":\"taa\",\"version\":1}"));
        CHECK(![store load] && [store.values isEqual:custom]);
        CHECK(Write(file, @"{\"hang\\u005freports\":true,\"prewarm\":false,\"aa\":\"taa\",\"version\":1}"));
        CHECK(![store load] && [store.values isEqual:reports]);
        CHECK(Write(file, @"{\"hang_reports\":false,\"prewarm\":true,\"aa\":\"taa\",\"version\":1}"));
        CHECK(![store load] && [store.values isEqual:warm]);
        CHECK(![store save:FOYDefaults()]);
        CHECK(![store load] && [store.values isEqual:FOYDefaults()]);
        CHECK(!unlink(file.fileSystemRepresentation));
        CHECK(![store load] && [store.values isEqual:FOYDefaults()] && ![fm fileExistsAtPath:file]);
        CHECK(![store save:custom]);
        FOYSettings *stale = [[FOYSettings alloc] initWithDirectory:directory];
        CHECK(![stale load]);
        CHECK(![store save:FOYDefaults()]);
        CHECK([stale save:custom] && ![stale load] && [stale.values isEqual:FOYDefaults()]);
        CHECK(Write(@".foy-transaction.json", @"{}"));
        CHECK([store save:custom] && [stale load]);
        CHECK(!unlink(".foy-transaction.json"));

        NSData *prior = [NSData dataWithContentsOfFile:file];
        CHECK(!rename("foy-fixes.json", "prior"));
        CHECK(!symlink("prior", "foy-fixes.json"));
        CHECK([store save:custom] && [store load]);
        CHECK(!unlink("foy-fixes.json") && !link("prior", "foy-fixes.json"));
        CHECK([store load] && !unlink("foy-fixes.json"));
        CHECK([prior isEqualToData:[NSData dataWithContentsOfFile:@"prior"]]);

        for (NSString *raw in @[@"{}", @"{\"version\":true,\"aa\":\"game\"}", @"{\"version\":1.0,\"aa\":\"game\"}",
                                @"{\"version\":2,\"aa\":\"game\"}", @"{\"version\":1,\"aa\":\"auto\"}",
                                @"{\"version\":1,\"aa\":null}", @"{\"version\":1,\"aa\":\"taa\",}",
                                @"{\"version\":1,\"version\":1,\"aa\":\"taa\"}",
                                @"{\"version\":1,\"aa\":\"off\",\"aa\":\"taa\"}",
                                @"{\"version\":1,\"aa\":\"taa\",\"prewarm\":1}",
                                @"{\"version\":1,\"aa\":\"taa\",\"prewarm\":0}",
                                @"{\"version\":1,\"aa\":\"taa\",\"prewarm\":\"true\"}",
                                @"{\"version\":1,\"aa\":\"taa\",\"prewarm\":null}",
                                @"{\"version\":1,\"aa\":\"taa\",\"prewarm\":true,}",
                                @"{\"version\":1,\"aa\":\"taa\",\"prewarm\":true,\"prew\\u0061rm\":false}",
                                @"{\"version\":1,\"aa\":\"taa\",\"hang_reports\":0}",
                                @"{\"version\":1,\"aa\":\"taa\",\"hang_reports\":1}",
                                @"{\"version\":1,\"aa\":\"taa\",\"hang_reports\":\"true\"}",
                                @"{\"version\":1,\"aa\":\"taa\",\"hang_reports\":null}",
                                @"{\"version\":1,\"aa\":\"taa\",\"hang_reports\":[]}",
                                @"{\"version\":1,\"aa\":\"taa\",\"prewarm\":true,\"hang_reports\":1}",
                                @"{\"version\":1,\"aa\":\"taa\",\"hang_reports\":true,\"prewarm\":null}",
                                @"{\"version\":1,\"aa\":\"taa\",\"hang_reports\":true,\"hang\\u005freports\":false}",
                                @"{\"version\":1,\"aa\":\"taa\",\"prewarm\":true,\"hang_reports\":true,}",
                                @"{\"version\":1,\"aa\":\"taa\",\"hang-reports\":true}",
                                @"{\"version\":1,\"aa\":\"taa\",\"future\":true}",
                                @"{\"version\":1,\"aa\":\"game\",\"resolution\":\"game\",\"window\":\"game\"}"]) {
            CHECK(Write(file, raw) && [store load] && [store save:custom]);
            CHECK([[NSData dataWithContentsOfFile:file] isEqualToData:[raw dataUsingEncoding:NSUTF8StringEncoding]]);
        }
        NSString *max = [@"{\"version\":1,\"aa\":\"taa\"}" stringByPaddingToLength:4096 withString:@" " startingAtIndex:0];
        CHECK(Write(file, max) && ![store load] && [store.values isEqual:custom]);
        CHECK(Write(file, [max stringByAppendingString:@" "]) && [store load]);
        CHECK(!unlink("foy-fixes.json") && ![store load]);

        NSData *manifest = [NSData dataWithContentsOfFile:@"manifest.json"];
        CHECK(Write(@"manifest.json", @"{\"game\":\"" FOY_NAME @"\",\"arch\":\"arm64\",\"diagnostic\":true,"
            @"\"fixes\":{\"version\":1,\"aa\":true},\"bundle_identifier\":\"local.foy.prototype\"}") && [store save:custom]);
        CHECK(Write(@"manifest.json", @"{\"game\":\"" FOY_NAME @"\",\"arch\":\"arm64\",\"diagnostic\":false,"
            @"\"bundle_identifier\":\"local.foy.prototype\"}") && [store save:custom]);
        CHECK(Write(@"manifest.json", @"{\"game\":\"" FOY_NAME @"\",\"arch\":\"arm64\",\"diagnostic\":false,"
            @"\"fixes\":{\"version\":1,\"aa\":true,\"controls\":[\"aa\"]},\"bundle_identifier\":\"local.foy.prototype\"}"));
        CHECK([store save:warm] && ![store load] && !store.supportsPrewarm && !store.supportsHangReports);
        CHECK(!store.supportsSharedTAA && [store save:@{@"version": @1, @"aa": @"taa-shared"}]);
        CHECK([store save:warm] && ![store save:custom] && ![store load] && [store.values isEqual:custom]);
        CHECK(Write(@"manifest.json", @"{\"game\":\"" FOY_NAME @"\",\"arch\":\"arm64\",\"diagnostic\":false,"
            @"\"fixes\":{\"version\":1,\"aa\":true,\"controls\":[\"aa\",\"prewarm\"]},\"bundle_identifier\":\"local.foy.prototype\"}"));
        CHECK(![store load] && store.supportsPrewarm && !store.supportsHangReports);
        CHECK([store save:reports] && [store save:both] && ![store save:warm]);
        CHECK(Write(file, @"{\"version\":1,\"aa\":\"taa\",\"hang_reports\":true}") && [store load]);
        CHECK(Write(@"manifest.json", @"{\"game\":\"" FOY_NAME @"\",\"arch\":\"arm64\",\"diagnostic\":false,"
            @"\"fixes\":{\"version\":1,\"aa\":true,\"controls\":[\"aa\",\"hang-reports\"]},\"bundle_identifier\":\"local.foy.prototype\"}"));
        CHECK(![store load] && !store.supportsPrewarm && store.supportsHangReports && [store.values isEqual:reports]);
        CHECK([store save:both] && ![store save:reports]);
        CHECK([manifest writeToFile:@"manifest.json" atomically:YES]);
        CHECK(Write(@"steam_appid.txt", @"wrong") && [[store save:custom] containsString:@"steam_appid.txt"]);
        CHECK(!unlink("steam_appid.txt") && [[store load] containsString:@"steam_appid.txt"]);
        CHECK(Write(@"steam_appid.txt", FOY_STEAM_ID @"\n") && ![store load]);
        CHECK(store.supportsSharedTAA);
        for (NSString *aa in @[@"game", @"taa", @"taa-shared", @"off", @"fxaa", @"smaa"]) {
            for (NSDictionary *choice in @[custom, warm, reports, both]) {
                NSMutableDictionary *settings = [choice mutableCopy];
                settings[@"aa"] = aa;
                CHECK(![store save:settings] && ![store load] && [store.values isEqual:settings]);
            }
        }
    }
    return 0;
}
