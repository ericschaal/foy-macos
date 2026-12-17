// Tests for the actual entry implementation. No game, account or game files.
#include "HangReports.m"
#include "ManagedFrames.m"
#include <assert.h>

static unsigned sequence;
unsigned UnityPortShaderPreparationSequence(void) { return sequence; }

static void CheckManagedRanges(void) {
    static const char id[] = "12345678-9abc-4def-8012-3456789abcde";
    FILE *fixture = tmpfile();
    assert(fixture);
    int fd = fileno(fixture);
    UnityPortObserveManagedCode(NULL);
    UnityPortObserveManagedCode("relative");
    UnityPortWriteManagedRanges(fd);
    assert(!observing && lseek(fd, 0, SEEK_END) == 0);
    observing = true;
    Remember(0, 10, 0x06000001, id);
    Remember(UINTPTR_MAX - 2, 8, 0x06000001, id);
    Remember(0x1000, -1, 0x06000001, id);
    Remember(0x1000, 8, 0x06000001, "bad");
    Remember(0x1000, 8, 0x06000000, id);
    Remember(0x1000, 8, 0x04000001, id);
    assert(!atomic_load(&reserved));
    Remember(0x1000, 8, 0x06000001, id);
    ++reserved; // A compiler thread stopped before publishing a row.
    Remember(0x2000, 12, 0x06000002, id);
    UnityPortWriteManagedRanges(fd);
    UnityPortFinishManagedRanges(fd);
    Unloading(NULL, NULL);
    UnityPortFinishManagedRanges(fd);
    char text[512] = {0};
    assert(pread(fd, text, sizeof text - 1, 0) > 0);
    assert(!strcmp(text, "UnityPort managed v1 3\n"
                   "J 1000 8 12345678-9abc-4def-8012-3456789abcde 1\n"
                   "J 2000 12 12345678-9abc-4def-8012-3456789abcde 2\n"
                   "UnityPort managed end 2\n\nUnityPort managed invalidated\n"));
    fclose(fixture);
    invalidated = false;
    reserved = 0;
    dispatch_apply(MaxMethods + 1, dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^(size_t n) {
        Remember(0x2000 + n * 16, 16, 0x06000001 + (unsigned)n, id);
    });
    assert(reserved == MaxMethods + 1);
    for (size_t i = 0; i < MaxMethods; ++i) {
        CodeRange *r = ranges + i;
        assert(r->row && r->size == 16 && r->start == 0x2000 + (r->row - 1) * 16);
    }
    Released(NULL, NULL);
    assert(invalidated);
    observing = false;
}

static void CheckHeartbeat(void) {
    Monitor m = {0};
    for (uint64_t t = 1000; t <= 9000; t += 1000) assert(!ShouldCapture(&m, t, 0, 0));
    for (uint64_t t = 10000; t <= 14000; t += 1000) assert(!ShouldCapture(&m, t, t, 0));
    // Full prewarming and the transition out of it must be silent.
    for (uint64_t t = 15000; t <= 71000; t += 1000) assert(!ShouldCapture(&m, t, 14000, 1));
    assert(!ShouldCapture(&m, 72000, 14000, 2));
    for (uint64_t t = 73000; t <= 79000; t += 1000) assert(!ShouldCapture(&m, t, t, 2));
    for (uint64_t t = 80000; t < 87000; t += 1000) assert(!ShouldCapture(&m, t, 79000, 2));
    assert(ShouldCapture(&m, 87000, 79000, 2));
    Finished(&m, true);
    for (uint64_t t = 88000; t < 131000; t += 1000) assert(!ShouldCapture(&m, t, 79000, 2));
    // A lengthy gap in both timers is not evidence that the game hung.
    assert(!ShouldCapture(&m, 190000, 79000, 2));
    for (uint64_t t = 191000; t <= 195000; t += 1000) assert(!ShouldCapture(&m, t, t, 2));
    for (uint64_t t = 196000; t < 203000; t += 1000) assert(!ShouldCapture(&m, t, 195000, 2));
    assert(ShouldCapture(&m, 203000, 195000, 2));
    Finished(&m, true);
    assert(m.reports == 2);
    m.reports = 3;
    for (uint64_t t = 204000; t <= 250000; t += 1000)
        assert(!ShouldCapture(&m, t, t <= 230000 ? t : 230000, 2));
}

static void CheckDelayedWatchdog(void) {
    Monitor m = {0};
    for (uint64_t t = 1000; t <= 10000; t += 1000) assert(!ShouldCapture(&m, t, t, 0));
    // Both queues go silent. Only the watchdog resumes at t=14.
    for (uint64_t t = 14000; t < 22000; t += 1000) assert(!ShouldCapture(&m, t, 10000, 0));
    assert(ShouldCapture(&m, 22000, 10000, 0));
    // Temporary directory contention does not consume any report allowance.
    Finished(&m, false);
    assert(!ShouldCapture(&m, 23000, 10000, 0));
    assert(ShouldCapture(&m, 24000, 10000, 0));
    Finished(&m, true);
    assert(m.reports == 1);
    // If the main queue blocks at the end of preparation, the timer re-arms.
    for (uint64_t t = 25000; t <= 56000; t += 1000) assert(!ShouldCapture(&m, t, 25000, 1));
    for (uint64_t t = 57000; t < 68000; t += 1000) assert(!ShouldCapture(&m, t, 57000, 2));
    for (uint64_t t = 68000; t <= 72000; t += 2000) {
        assert(ShouldCapture(&m, t, 57000, 2));
        Finished(&m, false);
    }
    for (uint64_t t = 73000; t <= 95000; t += 1000) assert(!ShouldCapture(&m, t, 57000, 2));
}

static int Reports(int dir) {
    int copy = openat(dir, ".", O_DIRECTORY | O_RDONLY);
    DIR *scan = fdopendir(copy);
    assert(scan);
    struct dirent *entry;
    int count = 0;
    while ((entry = readdir(scan))) {
        if (!OurReport(dir, entry->d_name)) continue;
        struct stat st;
        assert(!fstatat(dir, entry->d_name, &st, AT_SYMLINK_NOFOLLOW));
        assert((st.st_mode & 0777) == 0600);
        ++count;
    }
    closedir(scan);
    return count;
}

static void CheckFolder(const char *home) {
    assert(!chdir(home));
    assert(!mkdir("Library", 0700));
    assert(!mkdir("Library/Logs", 0700));
    assert(!symlink("../..", "Library/Logs/" UNITY_PORT_LOG_DIR));
    assert(ReportsDirectory(home) < 0);
    assert(!unlink("Library/Logs/" UNITY_PORT_LOG_DIR));
    int dir = ReportsDirectory(home);
    assert(dir >= 0);
    const char *other = "Hang-20000101-000000-00000000.sample.txt";
    const char *link = "Hang-20000101-000001-00000000.sample.txt";
    int fd = openat(dir, other, O_WRONLY | O_CREAT | O_EXCL, 0600);
    assert(fd >= 0 && write(fd, "untouched", 9) == 9);
    close(fd);
    assert(!symlinkat(other, dir, link));
    assert(!OurReport(dir, other) && !OurReport(dir, link));
    close(dir);
    for (int i = 0; i < Keep + 4; ++i) {
        dir = ReportsDirectory(home);
        assert(dir >= 0);
        int report = BeginReport(dir, &monitor, 1700000000 + i);
        assert(report >= 0);
        close(report);
        assert(Reports(dir) == (i < Keep ? i+1 : Keep));
        close(dir);
    }
    dir = ReportsDirectory(home);
    assert(dir >= 0);
    int current = BeginReport(dir, &monitor, 1600000000);
    struct stat target;
    assert(current >= 0 && !fstat(current, &target) && target.st_nlink == 1);
    assert(Reports(dir) == Keep);
    close(current);
    close(dir);
    assert(!access("Library/Logs/" UNITY_PORT_LOG_DIR "/Hang-20000101-000000-00000000.sample.txt", F_OK));
    assert(!access("Library/Logs/" UNITY_PORT_LOG_DIR "/Hang-20000101-000001-00000000.sample.txt", F_OK));
    assert(!chmod("Library/Logs/" UNITY_PORT_LOG_DIR, 0755));
    assert(ReportsDirectory(home) < 0);
}

// Give the synthetic stall a unique native frame. A report that catches
// only normal event processing after the pause is not a successful test.
static __attribute__((noinline, disable_tail_calls)) void UnityPortIntentionalStall(void) {
    sleep(14);
}

int main(int argc, char **argv) {
    if (argc == 2) {
        CheckManagedRanges();
        CheckHeartbeat();
        CheckDelayedWatchdog();
        CheckFolder(argv[1]);
        return 0;
    }
    // Explicit live smoke only. The regular converter never starts the sampler.
    if (argc != 3 || strcmp(argv[2], "--stall")) return 2;
    UnityPortStartHangReports(argv[1]);
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 6 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
        UnityPortIntentionalStall();
        UnityPortStopHangReports();
        exit(0);
    });
    dispatch_main();
}
