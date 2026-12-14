#import "Settings.h"
#include <fcntl.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <unistd.h>

NSString *const FOYPlayerID = FOY_PLAYER_ID;
static const char fileName[] = "foy-fixes.json";

NSDictionary *FOYDefaults(void) {
    return @{@"version": @1, @"aa": @"game"};
}

BOOL FOYValidSettings(NSDictionary *settings) {
    if (![settings isKindOfClass:NSDictionary.class]) return NO;
    id prewarm = settings[@"prewarm"];
    if (settings.count != (prewarm ? 3 : 2) ||
        (prewarm && CFGetTypeID((__bridge CFTypeRef)prewarm) != CFBooleanGetTypeID())) return NO;
    NSNumber *version = settings[@"version"];
    return [version isKindOfClass:NSNumber.class] && CFGetTypeID((__bridge CFTypeRef)version) == CFNumberGetTypeID()
        && !CFNumberIsFloatType((__bridge CFNumberRef)version) && [version isEqual:@1]
        && [@[@"game", @"taa", @"fxaa", @"smaa", @"off"] containsObject:settings[@"aa"]];
}

static NSDictionary *CanonicalSettings(NSDictionary *settings) {
    if (settings[@"prewarm"] == (__bridge id)kCFBooleanFalse)
        return @{@"version": @1, @"aa": settings[@"aa"]};
    return settings;
}

static int Directory(int parent, const char *path) {
    return openat(parent, path, O_RDONLY | O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW);
}

static NSData *ReadFile(int dir, const char *name, off_t limit, BOOL *missing) {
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

static NSDictionary *JSON(NSData *data) {
    id result = data ? [NSJSONSerialization JSONObjectWithData:data options:0 error:nil] : nil;
    return [result isKindOfClass:NSDictionary.class] ? result : nil;
}

static NSDictionary *DecodeSettings(NSData *bytes) {
    if (memchr(bytes.bytes, 0, bytes.length)) return nil;
    NSString *text = [[NSString alloc] initWithData:bytes encoding:NSUTF8StringEncoding];
    NSDictionary *settings = JSON(bytes);
    if (!text || [text hasPrefix:@"\ufeff"] || !FOYValidSettings(settings)) return nil;
    // Foundation collapses duplicate JSON keys and permits trailing commas.
    // No valid key or value in this flat schema contains either separator.
    if ([text componentsSeparatedByString:@":"].count != settings.count + 1 ||
        [text componentsSeparatedByString:@","].count != settings.count)
        return nil;
    return CanonicalSettings(settings);
}

static BOOL Playable(int dir, BOOL *supportsPrewarm) {
    NSData *appID = ReadFile(dir, "steam_appid.txt", 64, NULL);
    NSString *steam = appID ? [[NSString alloc] initWithData:appID encoding:NSASCIIStringEncoding] : nil;
    if (![[steam stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet] isEqual:FOY_STEAM_ID])
        return NO;
    NSDictionary *manifest = JSON(ReadFile(dir, "manifest.json", 2 * 1024 * 1024, NULL));
    NSDictionary *fixes = manifest[@"fixes"];
    if (manifest[@"diagnostic"] != (__bridge id)kCFBooleanFalse || ![manifest[@"game"] isEqual:FOY_NAME]
        || ![fixes isKindOfClass:NSDictionary.class] || ![fixes[@"version"] isEqual:@1]
        || fixes[@"aa"] != (__bridge id)kCFBooleanTrue
        || ![manifest[@"arch"] isEqual:@"arm64"] || ![manifest[@"bundle_identifier"] isEqual:FOYPlayerID]) return NO;
    NSArray *controls = fixes[@"controls"];
    *supportsPrewarm = [controls isKindOfClass:NSArray.class] && [controls containsObject:@"prewarm"];
    int app = Directory(dir, (FOY_NAME @".app").fileSystemRepresentation);
    if (app < 0) return NO;
    int contents = Directory(app, "Contents");
    close(app);
    if (contents < 0) return NO;
    NSData *data = ReadFile(contents, "Info.plist", 1024 * 1024, NULL);
    int bin = Directory(contents, "MacOS");
    close(contents);
    if (bin < 0) return NO;
    struct stat info;
    BOOL regular = !fstatat(bin, "FountainOfYouth", &info, AT_SYMLINK_NOFOLLOW)
        && S_ISREG(info.st_mode) && (info.st_mode & 0111) && info.st_size > 0;
    close(bin);
    id plist = data ? [NSPropertyListSerialization propertyListWithData:data options:0 format:NULL error:nil] : nil;
    return regular && [plist isKindOfClass:NSDictionary.class] && [plist[@"CFBundleIdentifier"] isEqual:FOYPlayerID]
        && [plist[@"CFBundleName"] isEqual:FOY_NAME] && [plist[@"CFBundleExecutable"] isEqual:@"FountainOfYouth"];
}

static BOOL Publish(int dir, NSData *data, NSData *before) {
    NSString *temp = [@".foy-fixes-" stringByAppendingString:NSUUID.UUID.UUIDString];
    const char *name = temp.fileSystemRepresentation;
    int fd = openat(dir, name, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC | O_NOFOLLOW, 0600);
    if (fd < 0) return NO;
    NSFileHandle *file = [[NSFileHandle alloc] initWithFileDescriptor:fd closeOnDealloc:YES];
    BOOL written = [file writeData:data error:nil] && [file synchronizeAndReturnError:nil];
    BOOL closed = [file closeAndReturnError:nil], missing;
    NSData *current = ReadFile(dir, fileName, 4096, &missing);
    if (closed && written && (before ? [before isEqualToData:current] : missing) &&
        !renameatx_np(dir, name, dir, fileName, before ? 0 : RENAME_EXCL))
        return [data isEqualToData:ReadFile(dir, fileName, 4096, &missing)];
    unlinkat(dir, name, 0);
    return NO;
}

@implementation FOYSettings {
    NSURL *_directory;
    NSData *_snapshot;
}

- (instancetype)initWithDirectory:(NSURL *)directory {
    if ((self = [super init])) {
        _directory = directory;
        _player = [directory URLByAppendingPathComponent:FOY_NAME @".app" isDirectory:YES];
    }
    return self;
}

// Coordinate with the CLI on the directory inode. All reads and the final
// rename use that same descriptor. Never replace a file edited since loading.
- (NSString *)access:(NSDictionary *)pending {
    int dir = Directory(AT_FDCWD, _directory.fileSystemRepresentation);
    if (dir < 0) return @"Keep the launcher in the folder containing the game.";
    @try {
        if (flock(dir, LOCK_EX | LOCK_NB)) return @"The game folder is busy. Try again shortly.";
        struct stat transaction;
        if (!fstatat(dir, ".foy-transaction.json", &transaction, AT_SYMLINK_NOFOLLOW) || errno != ENOENT)
            return @"Finish the interrupted upgrade with the converter, then reopen the launcher.";
        BOOL supportsPrewarm = NO;
        if (!Playable(dir, &supportsPrewarm)) return @"Keep the launcher beside the playable game, manifest and Steam app ID.";
        BOOL missing;
        NSData *bytes = ReadFile(dir, fileName, 4096, &missing);
        if (!bytes && !missing) return @"Cannot read foy-fixes.json. Check the file and its permissions.";
        if (!pending) {
            NSDictionary *loaded = missing ? FOYDefaults() : DecodeSettings(bytes);
            if (!FOYValidSettings(loaded)) return @"Check foy-fixes.json. Use the converter to update older settings.";
            if (!supportsPrewarm && loaded[@"prewarm"]) return @"Update the game with the converter to use shader warm-up.";
            _supportsPrewarm = supportsPrewarm;
            _snapshot = bytes;
            _values = loaded;
        } else {
            if (!supportsPrewarm && pending[@"prewarm"]) return @"Update the game with the converter to use shader warm-up.";
            if (!(_snapshot == bytes || [_snapshot isEqualToData:bytes]))
                return @"Settings changed outside this window. Reopen the launcher to load them.";
            if ([_values isEqual:pending]) return nil;
            NSData *out = [NSJSONSerialization dataWithJSONObject:pending options:NSJSONWritingSortedKeys error:nil];
            if (!out || !Publish(dir, out, bytes)) return @"Cannot save settings. Check the file and reopen the launcher.";
            _snapshot = out;
            _values = [pending copy];
        }
        return nil;
    } @finally {
        close(dir);
    }
}

- (NSString *)load {
    _values = nil;
    _supportsPrewarm = NO;
    return [self access:nil];
}

- (NSString *)save:(NSDictionary *)values {
    if (!_values || !FOYValidSettings(values)) return @"Check the rendering options before saving.";
    return [self access:CanonicalSettings(values)];
}
@end
