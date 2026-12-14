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
        NSDictionary *custom = @{@"version": @1, @"aa": @"taa", @"resolution": @"3456x2168", @"window": @"windowed"};
        CHECK(![store load] && [store.values isEqual:custom]);
        CHECK([FOYArguments(store.values) isEqual:@[@"-screen-width", @"3456", @"-screen-height", @"2168",
                                                   @"-screen-fullscreen", @"0"]]);
        NSMutableDictionary *single = [FOYDefaults() mutableCopy];
        single[@"aa"] = @"off";
        CHECK(!FOYArguments(single).count);
        single[@"window"] = @"fullscreen";
        CHECK([FOYArguments(single) isEqual:@[@"-screen-fullscreen", @"1"]]);
        single[@"window"] = @"game";
        single[@"resolution"] = @"1280x720";
        CHECK([FOYArguments(single) isEqual:@[@"-screen-width", @"1280", @"-screen-height", @"720"]]);
        CHECK(FOYValidResolution(@"640x360") && FOYValidResolution(@"16384x16384"));
        for (id size in @[@"0640x360", @"639x360", @"640x359", @"16385x360", @"640x16385",
                          @"1280x720\n", @"1920x1080 --args", @"display", @720, NSNull.null])
            CHECK(!FOYValidResolution(size));
        for (NSString *key in @[@"aa", @"window", @"resolution", @"version"]) {
            NSMutableDictionary *invalid = [custom mutableCopy];
            invalid[key] = @"bad";
            CHECK(!FOYArguments(invalid) && [store save:invalid]);
            [invalid removeObjectForKey:key];
            invalid[@"other"] = @"game";
            CHECK(!FOYValidSettings(invalid));
        }

        NSString *file = @"foy-fixes.json";
        CHECK(![store save:FOYDefaults()]);
        CHECK(![store load] && [store.values isEqual:FOYDefaults()] && !FOYArguments(store.values).count);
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

        NSString *tail = @",\"aa\":\"game\",\"resolution\":\"game\",\"window\":\"game\"}";
        for (NSString *head in @[@"{\"version\":true", @"{\"version\":1.0", @"{\"version\":2",
                                 @"{\"version\":1,\"version\":1", @"{\"version\":1,\"extra\":1"]) {
            NSString *raw = [head stringByAppendingString:tail];
            CHECK(Write(file, raw) && [store load] && [store save:custom]);
            CHECK([[NSData dataWithContentsOfFile:file] isEqualToData:[raw dataUsingEncoding:NSUTF8StringEncoding]]);
        }
        CHECK(Write(file, @"{}") && [store load]);
        CHECK(Write(file, [@" " stringByPaddingToLength:4100 withString:@" " startingAtIndex:0]) && [store load]);
        CHECK(!unlink("foy-fixes.json") && ![store load]);

        NSData *manifest = [NSData dataWithContentsOfFile:@"manifest.json"];
        CHECK(Write(@"manifest.json", @"{\"game\":\"" FOY_NAME @"\",\"arch\":\"arm64\",\"diagnostic\":true,"
            @"\"fixes\":{\"version\":1,\"aa\":true},\"bundle_identifier\":\"local.foy.prototype\"}") && [store save:custom]);
        CHECK(Write(@"manifest.json", @"{\"game\":\"" FOY_NAME @"\",\"arch\":\"arm64\",\"diagnostic\":false,"
            @"\"bundle_identifier\":\"local.foy.prototype\"}") && [store save:custom]);
        CHECK([manifest writeToFile:@"manifest.json" atomically:YES]);
        CHECK(Write(@"steam_appid.txt", @"wrong") && [store save:custom]);
        CHECK(Write(@"steam_appid.txt", FOY_STEAM_ID @"\n") && ![store load]);
        NSMutableDictionary *settings = [custom mutableCopy];
        settings[@"window"] = @"fullscreen";
        for (NSString *aa in @[@"game", @"off", @"fxaa", @"smaa"]) {
            settings[@"aa"] = aa;
            CHECK(![store save:settings] && ![store load] && [store.values isEqual:settings]);
        }
        NSData *arguments = [NSJSONSerialization dataWithJSONObject:FOYArguments(store.values) options:0 error:nil];
        CHECK(arguments && fwrite(arguments.bytes, 1, arguments.length, stdout) == arguments.length);
    }
    return 0;
}
