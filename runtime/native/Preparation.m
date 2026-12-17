// Called from the source-built post-processing package on Unity's main
// thread. The progress helper has its own AppKit loop. Communication is
// one-way, bounded and contains only the number of submitted rows.
#import "PreparationStore.h"
#include <errno.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <stdatomic.h>
#include <unistd.h>

static UnityPortPreparationStore *store;
static NSFileHandle *writer;
static NSTask *task;
static int total, submitted;
static _Atomic unsigned preparationSequence;

// Odd while the main thread is intentionally busy preparing the full catalog.
// Reading the sequence never needs to take a Unity or Objective-C lock.
unsigned UnityPortShaderPreparationSequence(void) {
    return atomic_load(&preparationSequence);
}

static void ClosePanel(void) {
    [writer closeAndReturnError:nil];
    writer = nil;
    task = nil;
}

static BOOL StartPanel(NSBundle *bundle, int count) {
    NSURL *file = [bundle.bundleURL URLByAppendingPathComponent:@"Contents/Helpers/UnityPortShaderProgress"];
    struct stat s;
    if (lstat(file.fileSystemRepresentation, &s) || !S_ISREG(s.st_mode) || !(s.st_mode & 0111))
        return NO;

    NSPipe *pipe = [NSPipe pipe];
    if (!pipe) return NO;
    int fd = pipe.fileHandleForWriting.fileDescriptor;
    int flags = fcntl(fd, F_GETFL);
    // A dismissed helper must never block or signal the player.
    if (flags < 0 || fcntl(fd, F_SETNOSIGPIPE, 1) ||
        fcntl(fd, F_SETFL, flags | O_NONBLOCK)) return NO;
    NSTask *child = [NSTask new];
    child.executableURL = file;
    child.arguments = @[@(count).stringValue];
    child.standardInput = pipe;
    child.standardOutput = NSFileHandle.fileHandleWithNullDevice;
    child.standardError = NSFileHandle.fileHandleWithNullDevice;
    if (![child launchAndReturnError:nil]) return NO;
    // NSTask closes the parent's reading end when given the pipe itself.
    writer = pipe.fileHandleForWriting;
    task = child;
    return YES;
}

__attribute__((visibility("default")))
int UnityPortBeginShaderPreparation(int count, int force, int batch) {
    if (total || count < 1 || count > 8192) return 0;
    @autoreleasepool {
        @try {
            NSBundle *bundle = NSBundle.mainBundle;
            store = [UnityPortPreparationStore openForBundle:bundle total:count force:force != 0];
            if (!store && !force) return 0;
            if (!batch && !StartPanel(bundle, count) && !force) {
                [store finish:NO];
                store = nil;
                return 0;
            }
        } @catch (NSException *exception) {
            ClosePanel();
            store = nil;
            if (!force) return 0;
        }
        atomic_fetch_add(&preparationSequence, 1);
        total = count;
        submitted = 0;
        return 1;
    }
}

__attribute__((visibility("default")))
void UnityPortShaderPreparationProgress(int count) {
    if (count <= submitted || count > total) return;
    submitted = count;
    if (!writer) return;
    char line[8];
    int size = snprintf(line, sizeof line, "%d\n", count);
    ssize_t result = write(writer.fileDescriptor, line, (size_t)size);
    if (result != size && !(result < 0 && (errno == EAGAIN || errno == EINTR))) ClosePanel();
}

__attribute__((visibility("default")))
void UnityPortEndShaderPreparation(int success) {
    if (!total) return;
    @autoreleasepool {
        ClosePanel();
        @try {
            [store finish:success != 0 && submitted == total];
        } @catch (NSException *exception) {
            // A cache write failure must not stop the player.
        }
        store = nil;
        total = submitted = 0;
        atomic_fetch_add(&preparationSequence, 1);
    }
}
