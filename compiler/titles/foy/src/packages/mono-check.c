// Run just the offline layout fixture in Unity's own ARM64 Mono VM.
// Keep each assembly search path isolated in a separate process.
#include <dlfcn.h>
#include <stdio.h>

int main(int argc, char **argv) {
    if (argc != 4) return 2;
    void *lib = dlopen(argv[1], RTLD_NOW | RTLD_GLOBAL);
    if (!lib) {
        fprintf(stderr, "%s\n", dlerror());
        return 3;
    }
    int (*mono_main)(int, char **) = dlsym(lib, "mono_main");
    if (!mono_main) {
        fprintf(stderr, "%s\n", dlerror());
        return 4;
    }
    return mono_main(argc - 1, argv + 1);
}
