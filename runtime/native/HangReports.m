// An opt-in heartbeat entirely outside the Unity, Mono and Photon locks.
// Only the game's own PID can be sampled. No crash handlers or game hooks.
#include "HangReports.h"
#include "ManagedFrames.h"
#include <dirent.h>
#include <dispatch/dispatch.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <mach/mach.h>
#include <os/log.h>
#include <spawn.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { Delay = 8000, Arm = 3000, Cooldown = 30000, Keep = 6, History = 30 };
static const char title[] = "UnityPort local hang report v1\n";
static _Atomic uint64_t heartbeat;
static dispatch_source_t mainTimer, watchdog;
static char homePath[PATH_MAX];

typedef struct {
    uint64_t time, delay, cpu, footprint;
} Reading;

typedef struct {
    uint64_t started, last, watchFrom, observed, saved, attempted;
    unsigned sequence, reports, failures;
    bool triggered;
    size_t count;
    Reading samples[History];
} Monitor;

static Monitor monitor;

static uint64_t Now(void) {
    // Wall-clock adjustments and time asleep do not count as a hang.
    return clock_gettime_nsec_np(CLOCK_UPTIME_RAW) / NSEC_PER_MSEC;
}

static bool ShouldCapture(Monitor *m, uint64_t now, uint64_t pulse, unsigned sequence) {
    // A gap in both timers (for example app suspension) isn't a hang.
    // Start measuring afresh in case the main queue stays blocked on return.
    bool gap = now < m->last || now - m->last > 3000 || m->sequence != sequence;
    m->last = now;
    m->sequence = sequence;
    if (!pulse || pulse > now || (sequence & 1)) {
        m->watchFrom = 0;
        return false;
    }
    if (!m->watchFrom) m->watchFrom = now + Arm;
    else if (gap) m->watchFrom = now;
    if (pulse != m->observed) {
        m->observed = pulse;
        m->triggered = false;
        m->failures = 0;
    }
    uint64_t start = pulse > m->watchFrom ? pulse : m->watchFrom;
    return now >= start && now - start >= Delay && !m->triggered && m->reports < 3 &&
           (!m->saved || now - m->saved >= Cooldown) && m->failures < 3 &&
           (!m->failures || now - m->attempted >= 2000);
}

static void Finished(Monitor *m, bool success) {
    if (success) {
        m->saved = m->last;
        m->reports++;
        m->triggered = true;
    } else {
        m->attempted = m->last;
        m->failures++;
    }
}

static int ReportsDirectory(const char *home) {
    int flags = O_RDONLY | O_CLOEXEC | O_DIRECTORY | O_NOFOLLOW;
    int dir = open(home, flags);
    const char *names[] = {"Library", "Logs", UNITY_PORT_LOG_DIR};
    for (size_t i = 0; dir >= 0 && i < 3; ++i) {
        struct stat st;
        if (fstat(dir, &st) || st.st_uid != geteuid() || (st.st_mode & 0022) ||
            (i == 2 && mkdirat(dir, names[i], 0700) && errno != EEXIST)) {
            close(dir);
            return -1;
        }
        int next = openat(dir, names[i], flags);
        close(dir);
        dir = next;
    }
    struct stat st;
    if (dir >= 0 && (fstat(dir, &st) || st.st_uid != geteuid() || (st.st_mode & 0077) ||
                     flock(dir, LOCK_EX | LOCK_NB))) {
        close(dir);
        return -1;
    }
    return dir;
}

static bool OurReport(int dir, const char *name) {
    int size = 0;
    if (sscanf(name, "Hang-%*8[0-9]-%*6[0-9]-%*8[0-9a-f].sample.txt%n", &size) != 0 ||
        size != (int)strlen("Hang-00000000-000000-00000000.sample.txt") || name[size]) return false;
    int fd = openat(dir, name, O_RDONLY | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW);
    if (fd < 0) return false;
    char data[sizeof title - 1];
    struct stat st;
    bool ours = !fstat(fd, &st) && S_ISREG(st.st_mode) && st.st_uid == geteuid() &&
        st.st_nlink == 1 && !(st.st_mode & 0077) && read(fd, data, sizeof data) == sizeof data &&
        !memcmp(data, title, sizeof data);
    close(fd);
    return ours;
}

// Rotate only our own private samples. Never truncate or follow existing entries.
static void Rotate(int dir, const char *current) {
    DIR *scan = fdopendir(dup(dir));
    if (!scan) return;
    // A wall-clock correction can make the new file sort before every old one.
    char names[Keep - 1][NAME_MAX + 1] = {{0}};
    struct dirent *entry;
    while ((entry = readdir(scan))) {
        if (!strcmp(current, entry->d_name) || !OurReport(dir, entry->d_name)) continue;
        char candidate[NAME_MAX + 1];
        strlcpy(candidate, entry->d_name, sizeof candidate);
        for (size_t i = 0; i < Keep - 1 && *candidate; ++i) {
            if (strcmp(candidate, names[i]) <= 0) continue;
            char tail[NAME_MAX + 1];
            strlcpy(tail, names[i], sizeof tail);
            strlcpy(names[i], candidate, sizeof names[i]);
            strlcpy(candidate, tail, sizeof candidate);
        }
        if (*candidate && OurReport(dir, candidate)) unlinkat(dir, candidate, 0);
    }
    closedir(scan);
}

// Keep the destination open, even if the player is force-quit during sampling.
// The system tool writes to its inherited descriptor. It never picks a path
// or PID from environment variables, game messages or user-provided arguments.
static int SelfSample(int fd) {
    char pid[32];
    snprintf(pid, sizeof pid, "%d", getpid());
    // Resolve symbols after taking the sample. Eager symbol loading for
    // Unity can postpone the first sample until after the game has recovered.
    char *args[] = {"/usr/bin/sample", pid, "2", "10", "-file", "/dev/fd/1", NULL};
    char *env[] = {"PATH=/usr/bin:/bin", NULL};
    posix_spawn_file_actions_t files;
    posix_spawnattr_t attr;
    int result = posix_spawn_file_actions_init(&files);
    if (result) return result;
    result = posix_spawnattr_init(&attr);
    if (!result) {
        pid_t child;
        result = posix_spawnattr_setflags(&attr, POSIX_SPAWN_CLOEXEC_DEFAULT);
        if (!result) result = posix_spawn_file_actions_adddup2(&files, fd, STDOUT_FILENO);
        if (!result) result = posix_spawn_file_actions_adddup2(&files, fd, STDERR_FILENO);
        if (!result) result = posix_spawn(&child, args[0], &files, &attr, args, env);
        if (!result) {
            int status;
            pid_t done;
            do { done = waitpid(child, &status, 0); } while (done < 0 && errno == EINTR);
            result = done < 0 ? errno : WIFEXITED(status) ? WEXITSTATUS(status) : -1;
        }
        posix_spawnattr_destroy(&attr);
    }
    posix_spawn_file_actions_destroy(&files);
    return result;
}

static int BeginReport(int dir, const Monitor *m, time_t date) {
    char stamp[32], name[80];
    struct tm utc;
    if (!gmtime_r(&date, &utc) || !strftime(stamp, sizeof stamp, "%Y%m%d-%H%M%S", &utc)) return -1;
    snprintf(name, sizeof name, "Hang-%s-%08x.sample.txt", stamp, arc4random());
    int fd = openat(dir, name, O_WRONLY | O_CLOEXEC | O_CREAT | O_EXCL | O_NOFOLLOW, 0600);
    if (fd < 0) return -1;
    dprintf(fd, "%sUTC %s, game PID %d, threshold %d ms\n", title, stamp, getpid(), Delay);
    dprintf(fd, "Elapsed ms, main queue delay ms, cumulative process CPU ms, physical footprint MiB\n");
    for (size_t i = m->count > History ? m->count - History : 0; i < m->count; ++i) {
        const Reading *s = &m->samples[i % History];
        dprintf(fd, "%llu, %llu, %llu, %llu\n", s->time, s->delay, s->cpu, s->footprint);
    }
    UnityPortWriteManagedRanges(fd);
    fsync(fd);
    Rotate(dir, name);
    return fd;
}

static uint64_t Millis(struct timeval t) {
    return t.tv_sec * 1000ULL + t.tv_usec / 1000;
}

static void Inspect(void *context) {
    Monitor *m = context;
    uint64_t last = atomic_load(&heartbeat), now = Now();
    struct rusage usage = {0};
    getrusage(RUSAGE_SELF, &usage);
    task_vm_info_data_t vm = {0};
    mach_msg_type_number_t n = TASK_VM_INFO_COUNT;
    task_info(mach_task_self(), TASK_VM_INFO, (task_info_t)&vm, &n);
    m->samples[m->count++ % History] = (Reading){now - m->started, last && now > last ? now-last : 0,
        Millis(usage.ru_utime) + Millis(usage.ru_stime), vm.phys_footprint >> 20};
    if (!ShouldCapture(m, now, last, UnityPortShaderPreparationSequence())) return;
    int dir = ReportsDirectory(homePath);
    int fd = dir < 0 ? -1 : BeginReport(dir, m, time(NULL));
    if (dir >= 0) close(dir);
    if (fd < 0) {
        Finished(m, false);
        os_log_error(OS_LOG_DEFAULT, "Could not create a private hang report");
        return;
    }
    int result = SelfSample(fd);
    Finished(m, result == 0);
    UnityPortFinishManagedRanges(fd);
    dprintf(fd, "\nUnityPort sample exit status %d\n", result);
    fsync(fd);
    close(fd);
}

static void Pulse(void *context) {
    (void)context;
    atomic_store(&heartbeat, Now());
}

void UnityPortStartHangReports(const char *home) {
    if (mainTimer || watchdog || !home || *home != '/' ||
        strlcpy(homePath, home, sizeof homePath) >= sizeof homePath) return;
    monitor.started = Now();
    mainTimer = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, dispatch_get_main_queue());
    watchdog = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0,
                                      dispatch_get_global_queue(QOS_CLASS_UTILITY, 0));
    dispatch_source_set_timer(mainTimer, DISPATCH_TIME_NOW, NSEC_PER_SEC / 2, NSEC_PER_MSEC * 50);
    dispatch_source_set_event_handler_f(mainTimer, Pulse);
    dispatch_set_context(watchdog, &monitor);
    dispatch_source_set_timer(watchdog, DISPATCH_TIME_NOW, NSEC_PER_SEC, NSEC_PER_MSEC * 100);
    dispatch_source_set_event_handler_f(watchdog, Inspect);
    dispatch_resume(mainTimer);
    dispatch_resume(watchdog);
}

void UnityPortStopHangReports(void) {
    if (mainTimer) dispatch_source_cancel(mainTimer);
    if (watchdog) dispatch_source_cancel(watchdog);
}
