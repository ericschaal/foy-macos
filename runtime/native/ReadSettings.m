#import "ReadSettings.h"
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>

const char UnityPortSettingsFile[] = "unity-port-fixes.json";
NSString *const UnityPortMetalFX = @"metalfx";

BOOL UnityPortValidSettings(NSDictionary *settings) {
    if (![settings isKindOfClass:NSDictionary.class]) return NO;
    NSUInteger fields = 2;
    for (NSString *key in @[@"prewarm", @"hang_reports"]) {
        id flag = settings[key];
        if (!flag) continue;
        if (flag != (__bridge id)kCFBooleanTrue && flag != (__bridge id)kCFBooleanFalse) return NO;
        ++fields;
    }
    if (settings.count != fields) return NO;
    NSNumber *version = settings[@"version"];
    return [version isKindOfClass:NSNumber.class] && CFGetTypeID((__bridge CFTypeRef)version) == CFNumberGetTypeID()
        && !CFNumberIsFloatType((__bridge CFNumberRef)version) && [version isEqual:@1]
        && [@[@"game", UnityPortMetalFX, @"fxaa", @"smaa", @"off"] containsObject:settings[@"aa"]];
}

NSDictionary *UnityPortCanonicalSettings(NSDictionary *settings) {
    NSMutableDictionary *result = [settings mutableCopy];
    for (NSString *key in @[@"prewarm", @"hang_reports"])
        if (settings[key] == (__bridge id)kCFBooleanFalse) [result removeObjectForKey:key];
    return [result copy];
}

int UnityPortOpenDirectory(int parent, const char *path) {
    return openat(parent, path, O_RDONLY | O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW);
}

NSData *UnityPortReadFile(int dir, const char *name, off_t limit, BOOL *missing) {
    int fd = openat(dir, name, O_RDONLY | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW);
    if (missing) *missing = fd < 0 && errno == ENOENT;
    if (fd < 0) return nil;
    struct stat status;
    if (fstat(fd, &status) || !S_ISREG(status.st_mode) || status.st_nlink != 1 || status.st_size > limit) {
        close(fd);
        return nil;
    }
    NSFileHandle *file = [[NSFileHandle alloc] initWithFileDescriptor:fd closeOnDealloc:YES];
    NSData *data = [file readDataUpToLength:limit + 1 error:nil];
    return data.length == (NSUInteger)status.st_size ? data : nil;
}

BOOL UnityPortValidSteamID(int dir, BOOL *missing) {
    NSData *file = UnityPortReadFile(dir, "steam_appid.txt", 64, missing);
    NSString *value = file ? [[NSString alloc] initWithData:file encoding:NSASCIIStringEncoding] : nil;
    return [[value stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet]
            isEqualToString:UNITY_PORT_STEAM_ID];
}

NSDictionary *UnityPortJSON(NSData *data) {
    id result = data ? [NSJSONSerialization JSONObjectWithData:data options:0 error:nil] : nil;
    return [result isKindOfClass:NSDictionary.class] ? result : nil;
}

NSDictionary *UnityPortDecodeSettings(NSData *bytes) {
    if (!bytes.length || memchr(bytes.bytes, 0, bytes.length)) return nil;
    NSString *text = [[NSString alloc] initWithData:bytes encoding:NSUTF8StringEncoding];
    NSDictionary *settings = UnityPortJSON(bytes);
    if ([settings[@"aa"] isEqual:@"taa"] || [settings[@"aa"] isEqual:@"taa-shared"]) {
        NSMutableDictionary *upgraded = [settings mutableCopy];
        upgraded[@"aa"] = @"smaa";
        settings = upgraded;
    }
    if (!text || [text hasPrefix:@"\ufeff"] || !UnityPortValidSettings(settings)) return nil;
    // Foundation collapses duplicate JSON keys and permits trailing commas.
    // No valid key or value in this flat schema contains either separator.
    if ([text componentsSeparatedByString:@":"].count != settings.count + 1 ||
        [text componentsSeparatedByString:@","].count != settings.count)
        return nil;
    return UnityPortCanonicalSettings(settings);
}
