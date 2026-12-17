#import "Settings.h"
#include <fcntl.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <unistd.h>

NSString *const FOYPlayerID = FOY_PLAYER_ID;

NSDictionary *FOYDefaults(void) {
    return @{@"version": @1, @"aa": @"game"};
}

static BOOL Playable(int dir, NSArray **controls) {
    NSDictionary *manifest = FOYJSON(FOYReadFile(dir, "manifest.json", 2 * 1024 * 1024, NULL));
    NSDictionary *fixes = manifest[@"fixes"];
    if (manifest[@"diagnostic"] != (__bridge id)kCFBooleanFalse || ![manifest[@"game"] isEqual:FOY_NAME]
        || ![fixes isKindOfClass:NSDictionary.class] || ![fixes[@"version"] isEqual:@1]
        || fixes[@"aa"] != (__bridge id)kCFBooleanTrue
        || ![fixes[@"controls"] isKindOfClass:NSArray.class] || ![fixes[@"controls"] containsObject:@"aa"]
        || ![manifest[@"arch"] isEqual:@"arm64"] || ![manifest[@"bundle_identifier"] isEqual:FOYPlayerID]) return NO;
    *controls = fixes[@"controls"];
    int app = FOYOpenDirectory(dir, (FOY_NAME @".app").fileSystemRepresentation);
    if (app < 0) return NO;
    int contents = FOYOpenDirectory(app, "Contents");
    close(app);
    if (contents < 0) return NO;
    NSData *data = FOYReadFile(contents, "Info.plist", 1024 * 1024, NULL);
    int bin = FOYOpenDirectory(contents, "MacOS");
    close(contents);
    if (bin < 0) return NO;
    struct stat info;
    BOOL regular = !fstatat(bin, FOY_EXECUTABLE.fileSystemRepresentation, &info, AT_SYMLINK_NOFOLLOW)
        && S_ISREG(info.st_mode) && (info.st_mode & 0111) && info.st_size > 0;
    close(bin);
    id plist = data ? [NSPropertyListSerialization propertyListWithData:data options:0 format:NULL error:nil] : nil;
    return regular && [plist isKindOfClass:NSDictionary.class] && [plist[@"CFBundleIdentifier"] isEqual:FOYPlayerID]
        && [plist[@"CFBundleName"] isEqual:FOY_NAME] && [plist[@"CFBundleExecutable"] isEqual:FOY_EXECUTABLE];
}

static BOOL Publish(int dir, NSData *data, NSData *before) {
    NSString *temp = [@".foy-fixes-" stringByAppendingString:NSUUID.UUID.UUIDString];
    const char *name = temp.fileSystemRepresentation;
    int fd = openat(dir, name, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC | O_NOFOLLOW, 0600);
    if (fd < 0) return NO;
    NSFileHandle *file = [[NSFileHandle alloc] initWithFileDescriptor:fd closeOnDealloc:YES];
    BOOL written = [file writeData:data error:nil] && [file synchronizeAndReturnError:nil];
    BOOL closed = [file closeAndReturnError:nil], missing;
    NSData *current = FOYReadFile(dir, FOYSettingsFile, FOYSettingsLimit, &missing);
    if (closed && written && (before ? [before isEqualToData:current] : missing) &&
        !renameatx_np(dir, name, dir, FOYSettingsFile, before ? 0 : RENAME_EXCL))
        return [data isEqualToData:FOYReadFile(dir, FOYSettingsFile, FOYSettingsLimit, &missing)];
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
    int dir = FOYOpenDirectory(AT_FDCWD, _directory.fileSystemRepresentation);
    if (dir < 0) return @"Could not open the game folder.";
    @try {
        if (flock(dir, LOCK_EX | LOCK_NB)) return @"The game folder is busy. Try again shortly.";
        struct stat transaction;
        if (!fstatat(dir, ".foy-transaction.json", &transaction, AT_SYMLINK_NOFOLLOW) || errno != ENOENT)
            return @"Finish the interrupted upgrade with the converter, then reopen the launcher.";
        NSArray *controls;
        if (!Playable(dir, &controls)) return @"Keep the game beside its original manifest.json.";
        if (!FOYValidSteamID(dir, NULL))
            return @"Restore steam_appid.txt from the conversion folder beside the game, then retry.";
        BOOL missing;
        NSData *bytes = FOYReadFile(dir, FOYSettingsFile, FOYSettingsLimit, &missing);
        if (!bytes && !missing) return @"Cannot read foy-fixes.json. Check the file and its permissions.";
        NSDictionary *values = pending ?: (missing ? FOYDefaults() : FOYDecodeSettings(bytes));
        if (!FOYValidSettings(values)) return @"Invalid foy-fixes.json. Correct it or move it aside, then click Retry.";
        if ([values[@"aa"] isEqual:FOYSharedTAA] && ![controls containsObject:FOYSharedTAA])
            return @"Update the game to use shared TAA, or choose standard TAA with the converter.";
        if (values[@"prewarm"] && ![controls containsObject:@"prewarm"])
            return @"Update the game with the converter to use shader warm-up.";
        if (values[@"hang_reports"] && ![controls containsObject:@"hang-reports"])
            return @"Update the game with the converter to save local hang reports.";
        if (!pending) {
            _supportsSharedTAA = [controls containsObject:FOYSharedTAA];
            _supportsPrewarm = [controls containsObject:@"prewarm"];
            _supportsHangReports = [controls containsObject:@"hang-reports"];
            _snapshot = bytes;
            _values = values;
        } else {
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
    _supportsSharedTAA = NO;
    _supportsPrewarm = NO;
    _supportsHangReports = NO;
    return [self access:nil];
}

- (NSString *)save:(NSDictionary *)values {
    if (!_values || !FOYValidSettings(values)) return @"Check the launcher settings before saving.";
    return [self access:FOYCanonicalSettings(values)];
}
@end
