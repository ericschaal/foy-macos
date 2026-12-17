#import "PreparationStore.h"
#import <CommonCrypto/CommonDigest.h>
#import <Metal/Metal.h>
#include <fcntl.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <sys/sysctl.h>
#include <unistd.h>

// The signed key covers the shader content and plan. Include the local
// environment without persisting a machine identifier or a device serial.
static NSString *MarkerName(NSDictionary *info, int total, NSString *os, NSString *gpu) {
    NSString *key = info[@"UnityPortShaderWarmupKey"];
    NSNumber *rows = info[@"UnityPortShaderWarmupRows"];
    NSCharacterSet *hex = [NSCharacterSet characterSetWithCharactersInString:@"0123456789abcdef"];
    if (![key isKindOfClass:NSString.class] || key.length != 64 ||
        [key rangeOfCharacterFromSet:hex.invertedSet].location != NSNotFound ||
        ![rows isKindOfClass:NSNumber.class] || CFGetTypeID((__bridge CFTypeRef)rows) != CFNumberGetTypeID() ||
        CFNumberIsFloatType((__bridge CFNumberRef)rows) || ![rows isEqual:@(total)] ||
        total < 1 || total > 8192 || !os.length || !gpu.length) return nil;
    NSData *identity = [NSJSONSerialization dataWithJSONObject:@[@1, key, rows, os, gpu] options:0 error:nil];
    if (!identity) return nil;
    unsigned char digest[CC_SHA256_DIGEST_LENGTH];
    CC_SHA256(identity.bytes, (CC_LONG)identity.length, digest);
    NSMutableString *name = [NSMutableString stringWithCapacity:2 * sizeof digest];
    for (size_t i = 0; i < sizeof digest; ++i) [name appendFormat:@"%02x", digest[i]];
    return name;
}

static int Directory(int parent, const char *name) {
    return openat(parent, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
}

static BOOL Owned(int fd) {
    struct stat s;
    return !fstat(fd, &s) && s.st_uid == geteuid() && (s.st_mode & 0222) == S_IWUSR;
}

static int OpenStore(NSURL *cache, NSString *identifier) {
    NSCharacterSet *safe = [NSCharacterSet characterSetWithCharactersInString:
                            @"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789.-"];
    if (!cache.isFileURL || !cache.path.isAbsolutePath || ![identifier isKindOfClass:NSString.class] ||
        !identifier.length || [identifier hasPrefix:@"."] ||
        [identifier rangeOfCharacterFromSet:safe.invertedSet].location != NSNotFound) return -1;

    // O_NOFOLLOW on a whole path would still follow links in its parents.
    int dir = Directory(AT_FDCWD, "/");
    for (NSString *part in cache.path.pathComponents) {
        if ([part isEqual:@"/"]) continue;
        int next = [part isEqual:@".."] ? -1 : Directory(dir, part.fileSystemRepresentation);
        close(dir);
        if (next < 0) return -1;
        dir = next;
    }
    for (NSString *part in @[identifier, @"UnityPortShaderPreparation"]) {
        const char *name = part.fileSystemRepresentation;
        if (!Owned(dir) || (mkdirat(dir, name, 0700) && errno != EEXIST)) {
            close(dir);
            return -1;
        }
        int next = Directory(dir, name);
        close(dir);
        if (next < 0) return -1;
        dir = next;
    }
    if (!Owned(dir) || flock(dir, LOCK_EX | LOCK_NB)) {
        close(dir);
        return -1;
    }
    return dir;
}

// A one-byte record is either a claim ('1' or '2') or a completed pass ('D').
// Return zero only for an absent record. Never replace unexpected files.
static int ReadState(int dir, const char *name) {
    int fd = openat(dir, name, O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC);
    if (fd < 0) return errno == ENOENT ? 0 : -1;
    struct stat s;
    char value;
    BOOL valid = !fstat(fd, &s) && S_ISREG(s.st_mode) && s.st_nlink == 1 && s.st_uid == geteuid()
        && !(s.st_mode & 0022) && s.st_size == 1 && read(fd, &value, 1) == 1
        && (value == '1' || value == '2' || value == 'D');
    close(fd);
    return valid ? value : -1;
}

static BOOL Publish(int dir, const char *name, int expected, char value) {
    NSString *temp = [@".pending-" stringByAppendingString:NSUUID.UUID.UUIDString];
    const char *stage = temp.fileSystemRepresentation;
    int fd = openat(dir, stage, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC | O_NOFOLLOW, 0600);
    if (fd < 0) return NO;
    BOOL written = write(fd, &value, 1) == 1 && !fsync(fd);
    if (!close(fd) && written && ReadState(dir, name) == expected &&
        !renameatx_np(dir, stage, dir, name, expected ? 0 : RENAME_EXCL)) return YES;
    unlinkat(dir, stage, 0);
    return NO;
}

@implementation UnityPortPreparationStore {
    int _dir;
    NSString *_name;
    char _claim;
}

- (instancetype)initWithDirectory:(int)dir name:(NSString *)name claim:(char)claim {
    if ((self = [super init])) {
        _dir = dir;
        _name = name;
        _claim = claim;
    } else close(dir);
    return self;
}

+ (instancetype)openInCache:(NSURL *)cache info:(NSDictionary *)info total:(int)total
                         os:(NSString *)os gpu:(NSString *)gpu force:(BOOL)force {
    NSString *name = MarkerName(info, total, os, gpu);
    if (!name) return nil;
    int dir = OpenStore(cache, info[@"CFBundleIdentifier"]);
    if (dir < 0) return nil;
    int prior = ReadState(dir, name.fileSystemRepresentation);
    // A crash leaves the claim in place. Retry once automatically. A manual
    // preparation starts a fresh attempt even after success or two interruptions.
    char claim = !force && prior == '1' ? '2' : '1';
    if (prior < 0 || (!force && (prior == 'D' || prior == '2')) ||
        !Publish(dir, name.fileSystemRepresentation, prior, claim)) {
        close(dir);
        return nil;
    }
    return [[self alloc] initWithDirectory:dir name:name claim:claim];
}

+ (instancetype)openForBundle:(NSBundle *)bundle total:(int)total force:(BOOL)force {
    char build[128] = {0};
    size_t size = sizeof build;
    if (sysctlbyname("kern.osversion", build, &size, NULL, 0) || !size || build[size-1]) return nil;
    NSURL *cache = [NSFileManager.defaultManager URLsForDirectory:NSCachesDirectory
                                                       inDomains:NSUserDomainMask].firstObject;
    return [self openInCache:cache info:bundle.infoDictionary total:total
                          os:[NSString stringWithUTF8String:build] gpu:MTLCreateSystemDefaultDevice().name force:force];
}

- (void)finish:(BOOL)success {
    if (_dir < 0) return;
    if (success) Publish(_dir, _name.fileSystemRepresentation, _claim, 'D');
    close(_dir);
    _dir = -1;
}

- (void)dealloc {
    if (_dir >= 0) close(_dir);
}
@end
