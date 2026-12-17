// Observe completed JIT compilations through Unity Mono's profiler API.
// No per-call instrumentation. Never consult Mono from the watchdog.
#include "ManagedFrames.h"
#include <dlfcn.h>
#include <fcntl.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>
#include <uuid/uuid.h>

// Only use public accessors, never a particular Mono object layout.
typedef struct _MonoProfiler Profiler;
typedef struct _MonoProfilerDesc *Handle;
typedef struct _MonoMethod Method;
typedef struct _MonoJitInfo JitInfo;
typedef struct _MonoClass ClassInfo;
typedef struct _MonoImage Image;
typedef struct _MonoDomain Domain;
static struct {
    Handle (*create)(Profiler *);
    void (*onJit)(Handle, void (*)(Profiler *, Method *, JitInfo *));
    void (*onUnload)(Handle, void (*)(Profiler *, Domain *));
    void (*onFree)(Handle, void (*)(Profiler *, const unsigned char *));
    void *(*start)(JitInfo *);
    int (*size)(JitInfo *);
    Method *(*method)(JitInfo *);
    uint32_t (*token)(Method *);
    ClassInfo *(*owner)(Method *);
    Image *(*image)(ClassInfo *);
    const char *(*guid)(Image *);
    int (*dynamic)(Image *);
} mono;

// Fixed capacity, 2 MiB of zero-fill. The writer reserves one unique slot
// and publishes its nonzero MethodDef row last. A capture skips unfinished
// slots, even if the JIT thread itself stopped progressing.
enum { MaxMethods = 65536 };
typedef struct {
    uintptr_t start;
    uuid_t module;
    uint32_t size;
    _Atomic uint32_t row;
} CodeRange;
_Static_assert(sizeof(CodeRange) == 32, "Unexpected managed range size");
static CodeRange ranges[MaxMethods];
static _Atomic uint64_t reserved;
static _Atomic bool invalidated;
static bool observing;

static void Remember(uintptr_t start, int size, uint32_t token, const char *guid) {
    uint32_t row = token & 0x00ffffff;
    uuid_t module;
    if (!start || size <= 0 || start > UINTPTR_MAX - (uintptr_t)size ||
        token >> 24 != 6 || !row || !guid || uuid_parse(guid, module) || uuid_is_null(module)) return;
    uint64_t slot = atomic_fetch_add_explicit(&reserved, 1, memory_order_relaxed);
    if (slot >= MaxMethods) return;
    CodeRange *r = ranges + slot;
    r->start = start;
    r->size = (uint32_t)size;
    memcpy(r->module, module, sizeof module);
    atomic_store_explicit(&r->row, row, memory_order_release);
}

static void Compiled(Profiler *p, Method *method, JitInfo *info) {
    (void)p;
    // Code shared with an internal-call wrapper may belong to a different
    // method. Do not assign a managed name on ambiguous evidence.
    if (!method || !info || atomic_load(&invalidated) || mono.method(info) != method) return;
    ClassInfo *owner = mono.owner(method);
    Image *image = owner ? mono.image(owner) : NULL;
    if (image && !mono.dynamic(image))
        Remember((uintptr_t)mono.start(info), mono.size(info), mono.token(method), mono.guid(image));
}

static void Unloading(Profiler *p, Domain *domain) {
    (void)p;
    (void)domain;
    atomic_store(&invalidated, true);
}

static void Released(Profiler *p, const unsigned char *chunk) {
    (void)p;
    (void)chunk;
    atomic_store(&invalidated, true);
}

void UnityPortObserveManagedCode(const char *runtime) {
    // Mono requires profiler registration before managed execution. The
    // path comes from this app's private frameworks, never a sample.
    if (observing || !runtime || *runtime != '/') return;
    void *library = dlopen(runtime, RTLD_NOW | RTLD_LOCAL | RTLD_FIRST);
    if (!library) return;
#define LOAD(field, name) do { \
    mono.field = dlsym(library, "mono_" #name); \
    if (!mono.field) { dlclose(library); return; } \
} while (0)
    LOAD(create, profiler_create);
    LOAD(onJit, profiler_set_jit_done_callback);
    LOAD(onUnload, profiler_set_domain_unloading_callback);
    LOAD(onFree, profiler_set_jit_chunk_destroyed_callback);
    LOAD(start, jit_info_get_code_start);
    LOAD(size, jit_info_get_code_size);
    LOAD(method, jit_info_get_method);
    LOAD(token, method_get_token);
    LOAD(owner, method_get_class);
    LOAD(image, class_get_image);
    LOAD(guid, image_get_guid);
    LOAD(dynamic, image_is_dynamic);
#undef LOAD
    Handle handle = mono.create(NULL);
    if (!handle) { dlclose(library); return; }
    // The profiler and the runtime remain alive until process exit.
    mono.onUnload(handle, Unloading);
    mono.onFree(handle, Released);
    mono.onJit(handle, Compiled);
    observing = true;
}

void UnityPortWriteManagedRanges(int fd) {
    if (!observing) return;
    // A domain unload or a recycled code buffer makes old addresses
    // unreliable. Keep the native sample even if this index is unusable.
    uint64_t count = atomic_load(&reserved);
    if (atomic_load(&invalidated)) {
        dprintf(fd, "UnityPort managed invalidated\n");
        return;
    }
    int copy = fcntl(fd, F_DUPFD_CLOEXEC, STDERR_FILENO + 1);
    if (copy < 0) return;
    FILE *stream = fdopen(copy, "w");
    if (!stream) { close(copy); return; }
    unsigned written = 0;
    fprintf(stream, "UnityPort managed v1 %llu\n", count);
    for (size_t i = 0; i < count && i < MaxMethods; ++i) {
        const CodeRange *r = ranges + i;
        uint32_t row = atomic_load_explicit(&r->row, memory_order_acquire);
        if (!row) continue;
        uuid_string_t id;
        uuid_unparse_lower(r->module, id);
        if (fprintf(stream, "J %lx %u %s %u\n", (unsigned long)r->start, r->size, id, row) < 0) break;
        ++written;
    }
    fprintf(stream, "UnityPort managed end %u\n", atomic_load(&invalidated) ? 0 : written);
    fclose(stream);
}

void UnityPortFinishManagedRanges(int fd) {
    // Code may have been released while macOS was collecting stacks.
    // Leave the native sample intact and revoke the earlier snapshot.
    if (observing && atomic_load(&invalidated)) dprintf(fd, "\nUnityPort managed invalidated\n");
}
