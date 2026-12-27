// Standalone provider build. Only the versioned C entry point is exported.
#include "padbackend.h"

extern "C" Q_DECL_EXPORT const StreamingLauncherInputV1 *streaming_launcher_input_v1() {
  return StreamingQt::LauncherInput::Bundled::api();
}
