// A disposable embedder for the same Mono runtime as the converted player.
#import <Foundation/Foundation.h>
#include "../../runtime/native/HangReports.h"
#include "../../runtime/native/ManagedFrames.h"
#include <assert.h>
#include <dlfcn.h>

unsigned UnityPortShaderPreparationSequence(void) { return 0; }

int main(int argc, char **argv) {
    if (argc != 5) return 2;
    UnityPortObserveManagedCode(argv[1]);
    void *library = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL | RTLD_FIRST);
    assert(library);
#define MONO(name) dlsym(library, "mono_" #name)
    void (*setPath)(const char *) = MONO(set_assemblies_path);
    void *(*init)(const char *, const char *) = MONO(jit_init_version);
    void *(*load)(void *, const char *) = MONO(domain_assembly_open);
    void *(*image)(void *) = MONO(assembly_get_image);
    void *(*findClass)(void *, const char *, const char *) = MONO(class_from_name);
    void *(*findMethod)(void *, const char *, int) = MONO(class_get_method_from_name);
    void *(*invoke)(void *, void *, void **, void **) = MONO(runtime_invoke);
    void (*cleanup)(void *) = MONO(jit_cleanup);
#undef MONO
    assert(setPath && init && load && image && findClass && findMethod && invoke && cleanup);
    setPath(argv[2]);
    void *domain = init("UnityPortHangFixture", "v4.0.30319");
    assert(domain);
    void *assembly = load(domain, argv[3]);
    assert(assembly);
    void *owner = findClass(image(assembly), "", "ManagedHangFixture");
    assert(owner);
    void *method = findMethod(owner, "BusyLoop", 0);
    assert(method);
    UnityPortStartHangReports(argv[4]);
    __block int status = -1;
    @autoreleasepool {
        [NSTimer scheduledTimerWithTimeInterval:6 repeats:NO block:^(NSTimer *timer) {
            (void)timer;
            void *exception = NULL;
            void *value = invoke(method, NULL, NULL, &exception);
            status = exception || !value;
            UnityPortStopHangReports();
        }];
        NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:30];
        while (status < 0 && deadline.timeIntervalSinceNow > 0)
            [NSRunLoop.currentRunLoop runMode:NSDefaultRunLoopMode beforeDate:deadline];
    }
    cleanup(domain);
    return status;
}
