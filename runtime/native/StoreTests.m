// Only the disposable directory and synthetic hardware identity supplied here
// reach the store. No calls to the user's cache or the Metal device.
#import "PreparationStore.h"
#include <limits.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <unistd.h>

@interface FOYPreparationStore (TestInputs)
+ (instancetype)openInCache:(NSURL *)cache info:(NSDictionary *)info total:(int)total
                         os:(NSString *)os gpu:(NSString *)gpu force:(BOOL)force;
@end

#define CHECK(...) do { if (!(__VA_ARGS__)) { fprintf(stderr, "Store check failed at line %d\n", __LINE__); \
    return 1; } } while (0)

static FOYPreparationStore *Take(NSURL *cache, NSDictionary *info, BOOL force) {
    return [FOYPreparationStore openInCache:cache info:info total:42 os:@"A1" gpu:@"GPU1" force:force];
}

int main(int argc, char **argv) {
    @autoreleasepool {
        CHECK(argc == 2);
        NSFileManager *fm = NSFileManager.defaultManager;
        // NSURL can shorten /private/tmp to the /tmp symlink. The store
        // checks every path component with O_NOFOLLOW, including in tests.
        char resolved[PATH_MAX];
        CHECK(realpath(argv[1], resolved));
        NSURL *temp = [NSURL fileURLWithPath:[NSString stringWithUTF8String:resolved] isDirectory:YES];
        NSURL *root = [temp URLByAppendingPathComponent:NSUUID.UUID.UUIDString];
        CHECK(!mkdir(root.fileSystemRepresentation, 0700));
        NSString *identifier = @"local.unity-port.store-test";
        NSString *key = [@"a" stringByPaddingToLength:64 withString:@"a" startingAtIndex:0];
        NSDictionary *info = @{@"CFBundleIdentifier":identifier, @"FOYShaderWarmupKey":key,
                               @"FOYShaderWarmupRows":@42};
        NSMutableDictionary *other = info.mutableCopy;
        for (id bad in @[@YES, @42.0, @"42", @41]) {
            other[@"FOYShaderWarmupRows"] = bad;
            CHECK(!Take(root, other, YES));
        }
        other[@"FOYShaderWarmupRows"] = @42;
        for (id bad in @[@1, @"", key.uppercaseString, [key substringFromIndex:1]]) {
            other[@"FOYShaderWarmupKey"] = bad;
            CHECK(!Take(root, other, NO));
        }
        other[@"FOYShaderWarmupKey"] = key;
        other[@"CFBundleIdentifier"] = @"../elsewhere";
        CHECK(!Take(root, other, NO));
        CHECK(![FOYPreparationStore openInCache:root info:info total:42 os:@"" gpu:@"GPU1" force:NO]);
        CHECK(![FOYPreparationStore openInCache:root info:info total:42 os:@"A1" gpu:@"" force:NO]);
        CHECK([fm contentsOfDirectoryAtPath:root.path error:nil].count == 0);

        FOYPreparationStore *store = Take(root, info, NO);
        CHECK(store && !Take(root, info, NO) && !Take(root, info, YES));
        [store finish:NO];
        [store finish:YES]; // Already released. Cannot convert a failure to success.
        store = Take(root, info, NO);
        CHECK(store);
        [store finish:YES];
        CHECK(!Take(root, info, NO));
        store = Take(root, info, YES);
        CHECK(store);
        [store finish:NO];
        store = Take(root, info, NO);
        CHECK(store);
        [store finish:YES];
        CHECK(!Take(root, info, NO));

        // A dropped preparation releases the lock but leaves an attempt.
        other[@"CFBundleIdentifier"] = identifier;
        other[@"FOYShaderWarmupKey"] = [key stringByReplacingCharactersInRange:NSMakeRange(0, 1) withString:@"b"];
        for (int i = 0; i < 2; ++i) @autoreleasepool {
            FOYPreparationStore *interrupted = Take(root, other, NO);
            CHECK(interrupted);
        }
        CHECK(!Take(root, other, NO));
        store = Take(root, other, YES);
        CHECK(store);
        [store finish:YES];
        CHECK(!Take(root, other, NO) && !Take(root, info, NO));
        for (NSArray *pair in @[@[@"A2", @"GPU1"], @[@"A1", @"GPU2"]]) {
            store = [FOYPreparationStore openInCache:root info:info total:42 os:pair[0] gpu:pair[1] force:NO];
            CHECK(store);
            [store finish:YES];
            CHECK(![FOYPreparationStore openInCache:root info:info total:42 os:pair[0] gpu:pair[1] force:NO]);
        }

        // The same content in the lab gets independent state. Replacing the
        // pending file with a symlink during preparation must block publication.
        other = info.mutableCopy;
        other[@"CFBundleIdentifier"] = @"local.unity-port.store-lab";
        store = Take(root, other, NO);
        CHECK(store);
        NSString *lab = [root.path stringByAppendingPathComponent:other[@"CFBundleIdentifier"]];
        NSString *folder = [lab stringByAppendingPathComponent:@"FOYShaderPreparation"];
        NSArray *children = [fm contentsOfDirectoryAtPath:folder error:nil];
        CHECK(children.count == 1);
        NSString *marker = [folder stringByAppendingPathComponent:children.firstObject];
        NSString *saved = [root.path stringByAppendingPathComponent:@"untouched"];
        CHECK(!rename(marker.fileSystemRepresentation, saved.fileSystemRepresentation));
        CHECK(!symlink(saved.fileSystemRepresentation, marker.fileSystemRepresentation));
        [store finish:YES];
        CHECK(!Take(root, other, YES) && [fm destinationOfSymbolicLinkAtPath:marker error:nil]);
        CHECK(!unlink(marker.fileSystemRepresentation));
        CHECK(!link(saved.fileSystemRepresentation, marker.fileSystemRepresentation));
        CHECK(!Take(root, other, YES));
        CHECK(!unlink(marker.fileSystemRepresentation));
        CHECK([[NSString stringWithContentsOfFile:saved encoding:NSUTF8StringEncoding error:nil] isEqual:@"1"]);
        CHECK([@"bad" writeToFile:marker atomically:NO encoding:NSUTF8StringEncoding error:nil]);
        CHECK(!Take(root, other, YES));
        // Use a fresh key so an existing bad record cannot mask an unsafe path.
        other[@"FOYShaderWarmupKey"] = [key stringByReplacingCharactersInRange:NSMakeRange(0, 1) withString:@"c"];
        CHECK(!chmod(lab.fileSystemRepresentation, 0500) && !Take(root, other, NO));
        CHECK(!chmod(lab.fileSystemRepresentation, 0700));
        NSString *alias = [root.path stringByAppendingPathComponent:@"alias"];
        CHECK(!symlink(lab.fileSystemRepresentation, alias.fileSystemRepresentation));
        CHECK(!Take([root URLByAppendingPathComponent:@"alias/FOYShaderPreparation"], info, YES));
        other[@"CFBundleIdentifier"] = @"alias";
        CHECK(!Take(root, other, YES));
        other[@"CFBundleIdentifier"] = @"sibling";
        NSString *sibling = [root.path stringByAppendingPathComponent:@"sibling"];
        CHECK(!mkdir(sibling.fileSystemRepresentation, 0700));
        NSString *linked = [sibling stringByAppendingPathComponent:@"FOYShaderPreparation"];
        CHECK(!symlink(folder.fileSystemRepresentation, linked.fileSystemRepresentation));
        CHECK(!Take(root, other, YES));
        CHECK([fm contentsOfDirectoryAtPath:folder error:nil].count == 1);
    }
    return 0;
}
