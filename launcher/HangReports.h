#pragma once

// Only started when the game's own signed entry sees the explicit opt-in.
#ifdef __cplusplus
extern "C" {
#endif

void FOYStartHangReports(const char *home);
void FOYStopHangReports(void);
unsigned FOYShaderPreparationSequence(void);

#ifdef __cplusplus
}
#endif
