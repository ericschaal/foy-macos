// Stand-in for Unity. Compare the incoming pointers with the process's
// original argument vector, including argv[0] and the terminating null.
#include <crt_externs.h>
#include <cstring>

extern "C" void UnityPortSteamInitializationFailed();

int PlayerMain(int argc, const char *argv[]) {
    const char *const *original = *_NSGetArgv();
    const int offset = *_NSGetArgc() > 1 && !std::strcmp(original[1], "--unity-port-play") ? 1 : 0;
    const int count = *_NSGetArgc() - offset;
    if ((argc != count && argc != count + 2) || argv[argc] || original[count + offset]) return 1;
    for (int i = 0; i < count; ++i)
        if (argv[i] != original[i == 0 ? 0 : i + offset]) return 2;
    for (int i = 1; i < count; ++i) {
        if (!std::strcmp(argv[i], "--fixture-failure")) {
            UnityPortSteamInitializationFailed();
            UnityPortSteamInitializationFailed();  // A repeated failure must not open another dialog.
        }
    }
    if (argc == count) return (offset || argv == original) ? 41 : 3;
    if (std::strcmp(argv[count], "-max-async-pso-job-count") || std::strcmp(argv[count + 1], "1"))
        return 4;
    return 42;
}
