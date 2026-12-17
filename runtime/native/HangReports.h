#pragma once

// Only started when the game's own signed entry sees the explicit opt-in.
#ifdef __cplusplus
extern "C" {
#endif

void UnityPortStartHangReports(const char *home);
void UnityPortStopHangReports(void);
unsigned UnityPortShaderPreparationSequence(void);

#ifdef __cplusplus
}
#endif
