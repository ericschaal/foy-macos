#import "Settings.h"
#include <fcntl.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <unistd.h>

NSString *const UnityPortPlayerID = UNITY_PORT_PLAYER_ID;

NSDictionary *UnityPortDefaults(void) {
    return @{@"version": @1, @"aa": @"game"};
}

static BOOL Playable(int dir) {
    NSDictionary *manifest = UnityPortJSON(UnityPortReadFile(dir, "manifest.json", 2 * 1024 * 1024, NULL));
    NSDictionary *fixes = manifest[@"fixes"];
    if (manifest[@"diagnostic"] != (__bridge id)kCFBooleanFalse || ![manifest[@"game"] isEqual:UNITY_PORT_NAME]
        || ![fixes isKindOfClass:NSDictionary.class] || ![fixes[@"version"] isEqual:@1]
        || fixes[@"aa"] != (__bridge id)kCFBooleanTrue
        || ![fixes[@"controls"] isEqual:@[@"aa", @"prewarm", @"prepare-shaders",
                                               @"automatic-prewarm", @"hang-reports", UnityPortSharedTAA]]
        || ![manifest[@"arch"] isEqual:@"arm64"] || ![manifest[@"bundle_identifier"] isEqual:UnityPortPlayerID]) return NO;
    int app = UnityPortOpenDirectory(dir, (UNITY_PORT_NAME @".app").fileSystemRepresentation);
    if (app < 0) return NO;
    int contents = UnityPortOpenDirectory(app, "Contents");
    close(app);
    if (contents < 0) return NO;
    NSData *data = UnityPortReadFile(contents, "Info.plist", 1024 * 1024, NULL);
    int bin = UnityPortOpenDirectory(contents, "MacOS");
    close(contents);
    if (bin < 0) return NO;
    struct stat info;
    BOOL regular = !fstatat(bin, UNITY_PORT_EXECUTABLE.fileSystemRepresentation, &info, AT_SYMLINK_NOFOLLOW)
        && S_ISREG(info.st_mode) && (info.st_mode & 0111) && info.st_size > 0;
    close(bin);
    id plist = data ? [NSPropertyListSerialization propertyListWithData:data options:0 format:NULL error:nil] : nil;
    return regular && [plist isKindOfClass:NSDictionary.class] && [plist[@"CFBundleIdentifier"] isEqual:UnityPortPlayerID]
        && [plist[@"CFBundleName"] isEqual:UNITY_PORT_NAME] && [plist[@"CFBundleExecutable"] isEqual:UNITY_PORT_EXECUTABLE];
}

static BOOL Publish(int dir, NSData *data, NSData *before) {
    NSString *temp = [@".unity-port-fixes-" stringByAppendingString:NSUUID.UUID.UUIDString];
    const char *name = temp.fileSystemRepresentation;
    int fd = openat(dir, name, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC | O_NOFOLLOW, 0600);
    if (fd < 0) return NO;
    NSFileHandle *file = [[NSFileHandle alloc] initWithFileDescriptor:fd closeOnDealloc:YES];
    BOOL written = [file writeData:data error:nil] && [file synchronizeAndReturnError:nil];
    BOOL closed = [file closeAndReturnError:nil], missing;
    NSData *current = UnityPortReadFile(dir, UnityPortSettingsFile, UnityPortSettingsLimit, &missing);
    if (closed && written && (before ? [before isEqualToData:current] : missing) &&
        !renameatx_np(dir, name, dir, UnityPortSettingsFile, before ? 0 : RENAME_EXCL))
        return [data isEqualToData:UnityPortReadFile(dir, UnityPortSettingsFile, UnityPortSettingsLimit, &missing)];
    unlinkat(dir, name, 0);
    return NO;
}

@implementation UnityPortSettings {
    NSURL *_directory;
    NSData *_snapshot;
}

- (instancetype)initWithDirectory:(NSURL *)directory {
    if ((self = [super init])) {
        _directory = directory;
        _player = [directory URLByAppendingPathComponent:UNITY_PORT_NAME @".app" isDirectory:YES];
    }
    return self;
}

// Coordinate with the CLI on the directory inode. All reads and the final
// rename use that same descriptor. Never replace a file edited since loading.
- (NSString *)access:(NSDictionary *)pending {
    int dir = UnityPortOpenDirectory(AT_FDCWD, _directory.fileSystemRepresentation);
    if (dir < 0) return @"Could not open the game folder.";
    @try {
        if (flock(dir, LOCK_EX | LOCK_NB)) return @"The game folder is busy. Try again shortly.";
        struct stat transaction;
        if (!fstatat(dir, ".unity-port-transaction.json", &transaction, AT_SYMLINK_NOFOLLOW) || errno != ENOENT)
            return @"Finish the interrupted upgrade with the converter, then reopen the launcher.";
        if (!Playable(dir)) return @"Keep the game beside its original manifest.json.";
        if (!UnityPortValidSteamID(dir, NULL))
            return @"Restore steam_appid.txt from the conversion folder beside the game, then retry.";
        BOOL missing;
        NSData *bytes = UnityPortReadFile(dir, UnityPortSettingsFile, UnityPortSettingsLimit, &missing);
        if (!bytes && !missing) return @"Cannot read unity-port-fixes.json. Check the file and its permissions.";
        NSDictionary *values = pending ?: (missing ? UnityPortDefaults() : UnityPortDecodeSettings(bytes));
        if (!UnityPortValidSettings(values)) return @"Invalid unity-port-fixes.json. Correct it or move it aside, then click Retry.";
        if (!pending) {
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
    return [self access:nil];
}

- (NSString *)save:(NSDictionary *)values {
    if (!_values || !UnityPortValidSettings(values)) return @"Check the launcher settings before saving.";
    return [self access:UnityPortCanonicalSettings(values)];
}
@end
