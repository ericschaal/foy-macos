#pragma once

#ifdef __cplusplus
extern "C" {
#endif

// Only the opt-in self-sampler uses this index.
void FOYObserveManagedCode(const char *runtime);
void FOYWriteManagedRanges(int fd);
void FOYFinishManagedRanges(int fd);

#ifdef __cplusplus
}
#endif
