#pragma once

#ifdef __cplusplus
extern "C" {
#endif

// Only the opt-in self-sampler uses this index.
void UnityPortObserveManagedCode(const char *runtime);
void UnityPortWriteManagedRanges(int fd);
void UnityPortFinishManagedRanges(int fd);

#ifdef __cplusplus
}
#endif
